//! Who writes to a vault's history: one change after another, a recovery
//! alone, or one batch of an expiry alone.
//!
//! A change holds its turn from before its files are staged until its outcome
//! is saved, so a recovery never runs beside a write to the same vault.
//! **A recovery that waits goes before every change that comes after it**,
//! however many wait. Both waits are bounded, and nothing else waits here:
//! a read, a preview and a detach take no turn. Neither does an
//! unregistration, nor the expiry of an archive. The server runs one change of
//! a vault at a time, which keeps an unregistration from a recovery, and a
//! history is an archive only after it.
//!
//! **An expiry never waits and is never waited for here by a change.** It
//! takes a turn for one batch, and only where no change or recovery runs. A
//! change that comes meanwhile takes its own turn at once and waits for that
//! one batch at the history's lock. No other batch begins before it ends.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use norn_store::audit::{DurableRefusal, EnvironmentCause};
use norn_wire::VaultName;

/// How long a change waits for a recovery, and a recovery for a change.
const BOUND: Duration = Duration::from_secs(5);

pub(super) struct Turns {
    vaults: Mutex<BTreeMap<VaultName, Vault>>,
    moved: Condvar,
    bound: Duration,
}

/// The turns of one vault. One with none is not kept.
#[derive(Default)]
struct Vault {
    changes: usize,
    recovering: bool,
    recoveries_waiting: usize,
    expiring: bool,
}

/// The turn did not come within the bound.
#[derive(Debug)]
pub(crate) struct Waited;

#[derive(Clone, Copy)]
enum Kind {
    Change,
    Recovery,
    Expiry,
}

/// A turn, given back when it is dropped.
pub(crate) struct Turn<'t> {
    turns: &'t Turns,
    vault: VaultName,
    kind: Kind,
}

impl Default for Turns {
    fn default() -> Self {
        Turns {
            vaults: Mutex::default(),
            moved: Condvar::new(),
            bound: BOUND,
        }
    }
}

impl Turns {
    /// Turns that wait no longer than `bound`.
    #[cfg(test)]
    pub(super) fn bounded_by(bound: Duration) -> Self {
        Turns {
            bound,
            ..Turns::default()
        }
    }

    /// The turn of a change to `vault`, or the refusal it is answered with.
    pub(super) fn change(&self, vault: &VaultName) -> Result<Turn<'_>, DurableRefusal> {
        self.take(vault, Kind::Change, self.bound)
            .map_err(|Waited| DurableRefusal::Environment {
                cause: EnvironmentCause::Busy,
                detail: "a recovery of the history has not finished".to_owned(),
            })
    }

    /// The turn of a recovery of `vault`'s history.
    pub(super) fn recovery(&self, vault: &VaultName) -> Result<Turn<'_>, Waited> {
        self.take(vault, Kind::Recovery, self.bound)
    }

    /// Whether a recovery of `vault`'s history has its turn now.
    pub(super) fn recovering(&self, vault: &VaultName) -> bool {
        self.lock().get(vault).is_some_and(|now| now.recovering)
    }

    /// The turn of one batch of an expiry, or `None` where anything else runs
    /// or waits.
    pub(super) fn expiry(&self, vault: &VaultName) -> Option<Turn<'_>> {
        self.take(vault, Kind::Expiry, Duration::ZERO).ok()
    }

    fn take(&self, vault: &VaultName, kind: Kind, bound: Duration) -> Result<Turn<'_>, Waited> {
        let deadline = Instant::now() + bound;
        let mut vaults = self.lock();
        if let Kind::Recovery = kind {
            vaults.entry(vault.clone()).or_default().recoveries_waiting += 1;
        }
        let came = loop {
            let now = vaults.entry(vault.clone()).or_default();
            let free = !now.recovering
                && match kind {
                    Kind::Change => now.recoveries_waiting == 0,
                    Kind::Recovery => now.changes == 0 && !now.expiring,
                    Kind::Expiry => {
                        now.changes == 0 && now.recoveries_waiting == 0 && !now.expiring
                    }
                };
            let left = deadline.saturating_duration_since(Instant::now());
            if free || left.is_zero() {
                break free;
            }
            vaults = self
                .moved
                .wait_timeout(vaults, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        };
        let now = vaults.entry(vault.clone()).or_default();
        match kind {
            Kind::Change => now.changes += usize::from(came),
            Kind::Recovery => {
                now.recoveries_waiting -= 1;
                now.recovering |= came;
            }
            Kind::Expiry => now.expiring |= came,
        }
        self.settle(vaults, vault);
        if !came {
            return Err(Waited);
        }
        Ok(Turn {
            turns: self,
            vault: vault.clone(),
            kind,
        })
    }

    /// Forget a vault with no turn, and wake whoever waits.
    fn settle(&self, mut vaults: MutexGuard<'_, BTreeMap<VaultName, Vault>>, vault: &VaultName) {
        if let Some(now) = vaults.get(vault)
            && now.changes == 0
            && !now.recovering
            && now.recoveries_waiting == 0
            && !now.expiring
        {
            vaults.remove(vault);
        }
        drop(vaults);
        self.moved.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<VaultName, Vault>> {
        self.vaults.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut vaults = self.turns.lock();
        if let Some(now) = vaults.get_mut(&self.vault) {
            match self.kind {
                Kind::Change => now.changes -= 1,
                Kind::Recovery => now.recovering = false,
                Kind::Expiry => now.expiring = false,
            }
        }
        self.turns.settle(vaults, &self.vault);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn notes() -> VaultName {
        VaultName::new("notes").unwrap()
    }

    /// **A recovery waits for the change that runs and goes before those that
    /// wait**, and the other vaults' turns are their own.
    #[test]
    fn a_recovery_goes_before_the_changes_that_wait() {
        let turns = Turns::bounded_by(Duration::from_secs(30));
        let running = turns.change(&notes()).unwrap();
        let (said, order) = mpsc::channel();
        std::thread::scope(|scope| {
            let (turns, said) = (&turns, &said);
            scope.spawn(move || {
                let turn = turns.recovery(&notes()).unwrap();
                said.clone().send("recovery").unwrap();
                drop(turn);
            });
            while turns
                .lock()
                .get(&notes())
                .is_none_or(|now| now.recoveries_waiting == 0)
            {
                std::thread::yield_now();
            }
            for _ in 0..8 {
                scope.spawn(move || {
                    let _turn = turns.change(&notes()).unwrap();
                    said.clone().send("change").unwrap();
                });
            }
            drop(turns.change(&VaultName::new("work").unwrap()).unwrap());
            assert!(order.try_recv().is_err(), "a turn was not waited for");
            drop(running);
        });
        let order: Vec<_> = order.try_iter().collect();
        assert_eq!(order[0], "recovery");
        assert_eq!(order.len(), 9);
        assert!(turns.lock().is_empty());
    }

    /// **A batch begins beside nothing.** A change does not wait for its turn
    /// and keeps the next batch back; a recovery waits for the batch.
    #[test]
    fn an_expiry_takes_its_turn_beside_nothing() {
        let turns = Turns::bounded_by(Duration::from_secs(30));
        let batch = turns.expiry(&notes()).unwrap();
        assert!(turns.expiry(&notes()).is_none());
        let change = turns.change(&notes()).unwrap();
        drop(batch);
        assert!(turns.expiry(&notes()).is_none());
        drop(change);

        let batch = turns.expiry(&notes()).unwrap();
        std::thread::scope(|scope| {
            let recovered = scope.spawn(|| drop(turns.recovery(&notes()).unwrap()));
            while turns.lock()[&notes()].recoveries_waiting == 0 {
                std::thread::yield_now();
            }
            assert!(!recovered.is_finished());
            drop(batch);
            recovered.join().unwrap();
        });
        let recovery = turns.recovery(&notes()).unwrap();
        assert!(turns.expiry(&notes()).is_none());
        drop(recovery);
        drop(turns.expiry(&notes()).unwrap());
        assert!(turns.lock().is_empty());
    }

    /// Neither waits for ever, and one that gave up holds nobody back.
    #[test]
    fn a_wait_is_bounded_and_leaves_nothing_behind() {
        let turns = Turns::bounded_by(Duration::from_millis(20));
        let change = turns.change(&notes()).unwrap();
        assert!(turns.recovery(&notes()).is_err());
        drop(turns.change(&notes()).unwrap());
        drop(change);
        let recovery = turns.recovery(&notes()).unwrap();
        assert!(turns.recovery(&notes()).is_err());
        assert!(matches!(
            turns.change(&notes()).map(|_| ()),
            Err(DurableRefusal::Environment {
                cause: EnvironmentCause::Busy,
                ..
            })
        ));
        drop(recovery);
        assert!(turns.lock().is_empty());
    }
}
