//! Counter snapshots, and the comparisons made over them.
//!
//! Counters are the per-PR lane's currency: they say how much work a request
//! did, and unlike a clock they say the same thing on a loaded machine. A
//! snapshot is an ordered map from counter name to value, so two snapshots
//! compare name by name and a counter that appears in one and not the other
//! is a difference rather than a silent skip.
//!
//! Nothing here reads a counter from anywhere. A snapshot is handed in by
//! whatever owns the counters, which keeps the comparison primitives usable
//! before their source exists and keeps this crate out of the substrate.

use std::collections::{BTreeMap, BTreeSet};

/// One reading of a set of counters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CounterSnapshot {
    values: BTreeMap<String, u64>,
}

impl CounterSnapshot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, name: impl Into<String>, value: u64) {
        self.values.insert(name.into(), value);
    }

    /// The counter's value, or zero where the snapshot does not carry it.
    pub fn get(&self, name: &str) -> u64 {
        self.values.get(name).copied().unwrap_or(0)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The counters that moved, in name order.
    pub fn nonzero(&self) -> Vec<(&str, u64)> {
        self.values
            .iter()
            .filter(|(_, value)| **value != 0)
            .map(|(name, value)| (name.as_str(), *value))
            .collect()
    }

    /// **The zero-on-warm assertion.** A warm request derives nothing, so
    /// every derivation counter it moves is a defect.
    pub fn assert_all_zero(&self, what: &str) {
        let moved = self.nonzero();
        assert!(
            moved.is_empty(),
            "{what} moved counters that a warm path leaves at zero: {moved:?}"
        );
    }

    /// The change from this snapshot to `later`, counter by counter.
    ///
    /// Both snapshots carry the same counter names or this is an error: a
    /// counter that appears between two readings means the two readings are
    /// of different things, and subtracting across that is arithmetic on a
    /// mistake.
    pub fn delta(&self, later: &CounterSnapshot) -> Result<CounterSnapshot, String> {
        let mine: BTreeSet<&str> = self.names().collect();
        let theirs: BTreeSet<&str> = later.names().collect();
        if mine != theirs {
            return Err(format!(
                "two readings carry different counters: {:?} against {:?}",
                mine, theirs
            ));
        }
        let mut delta = CounterSnapshot::new();
        for name in mine {
            let before = self.get(name);
            let after = later.get(name);
            if after < before {
                return Err(format!(
                    "counter `{name}` fell from {before} to {after}; a counter does not run \
                     backwards within one run"
                ));
            }
            delta.set(name, after - before);
        }
        Ok(delta)
    }

    /// Where two snapshots disagree, one line each.
    ///
    /// Both snapshots carry the same counter names or that is itself the
    /// first disagreement, on the same terms as [`CounterSnapshot::delta`]: a
    /// counter one reading has and the other does not means the two readings
    /// are of different things, and reading the missing one as zero would let
    /// a renamed or dropped counter compare equal.
    pub fn differences(&self, other: &CounterSnapshot) -> Vec<String> {
        let mut problems = Vec::new();
        let mine: BTreeSet<&str> = self.names().collect();
        let theirs: BTreeSet<&str> = other.names().collect();
        if mine != theirs {
            let only_mine: Vec<&str> = mine.difference(&theirs).copied().collect();
            let only_theirs: Vec<&str> = theirs.difference(&mine).copied().collect();
            problems.push(format!(
                "the two readings carry different counters: {only_mine:?} on one side only, \
                 {only_theirs:?} on the other"
            ));
        }
        for name in mine.intersection(&theirs) {
            let (mine, theirs) = (self.get(name), other.get(name));
            if mine != theirs {
                problems.push(format!("`{name}`: {mine} against {theirs}"));
            }
        }
        problems
    }

    /// **The size-independence comparison primitive.** Two runs of the same
    /// operation move the same counters, whatever the vault around them
    /// weighs.
    pub fn assert_equal_counts(&self, other: &CounterSnapshot, what: &str) {
        let differences = self.differences(other);
        assert!(
            differences.is_empty(),
            "{what} counted differently across two runs: {differences:?}"
        );
    }
}

impl FromIterator<(String, u64)> for CounterSnapshot {
    fn from_iter<I: IntoIterator<Item = (String, u64)>>(iter: I) -> Self {
        CounterSnapshot {
            values: iter.into_iter().collect(),
        }
    }
}

impl<'a> FromIterator<(&'a str, u64)> for CounterSnapshot {
    fn from_iter<I: IntoIterator<Item = (&'a str, u64)>>(iter: I) -> Self {
        iter.into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(values: &[(&str, u64)]) -> CounterSnapshot {
        values.iter().copied().collect()
    }

    #[test]
    fn snapshot_nonzero_warm_assertion_and_delta_validation() {
        let snap = snapshot(&[("documents_parsed", 3), ("rows_upserted", 0)]);
        assert_eq!(snap.nonzero(), vec![("documents_parsed", 3)]);
        assert_eq!(snap.get("documents_parsed"), 3);
        assert_eq!(snap.get("never_recorded"), 0);

        snapshot(&[("documents_parsed", 0)]).assert_all_zero("a warm read");
        assert!(
            std::panic::catch_unwind(|| {
                snapshot(&[("documents_parsed", 1)]).assert_all_zero("a warm read")
            })
            .is_err()
        );

        assert_eq!(
            snapshot(&[("a", 1), ("b", 10)])
                .delta(&snapshot(&[("a", 4), ("b", 10)]))
                .unwrap(),
            snapshot(&[("a", 3), ("b", 0)])
        );
        assert!(
            snapshot(&[("a", 1)])
                .delta(&snapshot(&[("a", 1), ("b", 1)]))
                .unwrap_err()
                .contains("different counters")
        );
        assert!(
            snapshot(&[("a", 4)])
                .delta(&snapshot(&[("a", 1)]))
                .unwrap_err()
                .contains("does not run backwards")
        );
    }

    #[test]
    fn equal_counts_and_counter_set_differences() {
        let one = snapshot(&[("a", 2), ("b", 0)]);
        one.assert_equal_counts(&snapshot(&[("a", 2), ("b", 0)]), "a read");
        assert_eq!(
            one.differences(&snapshot(&[("a", 3), ("b", 0)])),
            vec!["`a`: 2 against 3".to_string()]
        );
        assert!(
            snapshot(&[("a", 1)]).differences(&snapshot(&[("a", 1), ("b", 0)]))[0]
                .contains("different counters")
        );
        assert!(
            std::panic::catch_unwind(|| {
                snapshot(&[("a", 1)])
                    .assert_equal_counts(&snapshot(&[("a", 1), ("b", 1)]), "a read")
            })
            .is_err()
        );
    }
}
