//! Release versions: `MAJOR.MINOR.PATCH[-PRE]`, ordered as semantic versions.

use std::cmp::Ordering;
use std::fmt;

/// A release version.
///
/// Ordering follows Semantic Versioning 2.0.0 precedence: the core compares
/// numerically, a final release outranks its prereleases, and prerelease
/// identifiers compare numerically when both are numeric and as ASCII
/// otherwise, a numeric identifier ranking below an alphanumeric one. Build
/// metadata is not part of a release version and is refused.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<Identifier>,
    text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Identifier {
    Numeric(u64),
    Text(String),
}

/// Why a string is not a release version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionError(String);

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a MAJOR.MINOR.PATCH[-PRE] version", self.0)
    }
}

impl std::error::Error for VersionError {}

fn numeric(part: &str) -> Option<u64> {
    let canonical = part == "0" || (!part.starts_with('0') && !part.is_empty());
    if canonical && part.bytes().all(|b| b.is_ascii_digit()) {
        part.parse().ok()
    } else {
        None
    }
}

impl Version {
    /// Parse a version, refusing leading zeroes, build metadata, empty
    /// identifiers and anything outside ASCII.
    pub fn parse(text: &str) -> Result<Version, VersionError> {
        let error = || VersionError(text.to_string());
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let mut numbers = [0u64; 3];
        for slot in &mut numbers {
            *slot = parts.next().and_then(numeric).ok_or_else(error)?;
        }
        if parts.next().is_some() {
            return Err(error());
        }
        let mut identifiers = Vec::new();
        if let Some(pre) = pre {
            for part in pre.split('.') {
                if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(error());
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    identifiers.push(Identifier::Numeric(numeric(part).ok_or_else(error)?));
                } else {
                    identifiers.push(Identifier::Text(part.to_string()));
                }
            }
        }
        Ok(Version {
            core: numbers,
            pre: identifiers,
            text: text.to_string(),
        })
    }

    /// The version as written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether this is a prerelease (`-PRE`).
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }

    /// Whether the prerelease is a nightly one: a `-nightly.` prerelease,
    /// whose first identifier is `nightly` and is followed by at least one
    /// more.
    pub fn is_nightly(&self) -> bool {
        self.pre.len() >= 2
            && matches!(self.pre.first(), Some(Identifier::Text(first)) if first == "nightly")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Ord for Identifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Identifier::Numeric(a), Identifier::Numeric(b)) => a.cmp(b),
            (Identifier::Numeric(_), Identifier::Text(_)) => Ordering::Less,
            (Identifier::Text(_), Identifier::Numeric(_)) => Ordering::Greater,
            (Identifier::Text(a), Identifier::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for Identifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                // Lexicographic over identifiers, a shorter list ranking first
                // when it is a prefix of the longer: exactly `Vec`'s order.
                (false, false) => self.pre.cmp(&other.pre),
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn versions_order_by_semantic_precedence() {
        let ordered = [
            "0.9.0",
            "0.49.0-nightly.20261216.1",
            "0.49.0-nightly.20261217.1",
            "0.49.0-nightly.20261217.2",
            "0.49.0-nightly.20261217.10",
            "0.49.0-rc.1",
            "0.49.0",
            "0.49.1",
            "0.50.0",
            "1.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-1") < v("1.0.0-alpha"));
    }

    #[test]
    fn malformed_versions_are_refused() {
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "v1.2.3",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3-01",
            "1.2.3+build",
            "1.2.3-ä",
            " 1.2.3",
            "1.2.3 ",
        ] {
            assert!(Version::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_nightly_is_named_by_its_first_prerelease_identifier() {
        assert!(v("0.51.0-nightly.20261217.1").is_nightly());
        assert!(!v("0.51.0-nightly").is_nightly());
        assert!(!v("0.51.0-rc-nightly.1").is_nightly());
        assert!(!v("0.51.0-rc.1").is_nightly());
        assert!(!v("0.51.0").is_nightly());
    }
}
