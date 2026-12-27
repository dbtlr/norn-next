//! Deleting the records past a history's age limit, in the background
//! (`docs/audit.md`, "Age limit").
//!
//! **A pass goes over every history that has a limit**: a live one by the
//! registry's setting, an archive by the limit saved in it. The first pass of
//! a host looks at the others too, for text that a deletion left. It needs no
//! attachment, so a vault that is registered and idle is covered too. The
//! background lane runs it in steps ([`AuditHistories::expire_step`]), each
//! one started by the clock kept here or by a wake: a host that starts, a
//! change of a setting, and one [`INTERVAL`] after the last pass ended. No
//! poll starts one.
//!
//! **What keeps a batch apart from everything else:**
//!
//! - *The limit.* A batch runs inside the registry file's lock and reads the
//!   setting there. A change of the setting takes the same lock, so it comes
//!   before the batch, which then goes by it, or after it. An archive's limit
//!   is read in the batch's own transaction.
//! - *A recovery.* A batch of a live history takes a turn, which it gets only
//!   beside nothing else ([`super::turns`]).
//! - *A write.* A batch holds the history's lock. A write that finds one
//!   running waits for that one: the next needs a turn, and the write has
//!   its own until its outcome is saved.
//!
//! After each batch its part of the log is folded in, beside whoever writes:
//! left to grow, the log would be folded by the next write, which waits for
//! it. The pause that follows lets in whoever waits for the registry's lock.
//!
//! **A history that refuses is left as it is**, whatever for: a look that
//! changes no file goes before anything is opened to write. A cause that can
//! pass is met once more before the pass ends, and otherwise at the next one: a
//! look can meet the files just as another process closes them. Only damage met
//! inside a live history while a batch runs is remembered, as a write that met
//! it would.
//!
//! | A host that stops | leaves |
//! |---|---|
//! | inside a batch | the history as it was before that batch |
//! | after one | the records of it gone, whole. Text of a large one can be left, which no reader meets and the first pass of the next host deletes |
//! | before the log is emptied | deleted content in the log, until the history is next closed |

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use norn_config::registry::{HistoryId, Registry};
use norn_store::audit::{AuditError, DurableRefusal, Expirable, Expired, Governing, History};
use norn_wire::VaultName;

use super::archive::naming;
use super::{AuditHistories, Held, fault, history_file, lock, stop_at};
use crate::BackgroundUnit;
use crate::lifecycle::BACKGROUND_RETRY_AFTER;

/// How long after a pass ends the next one begins.
const INTERVAL: Duration = Duration::from_secs(60 * 60);

/// The shortest pause after a batch. A longer batch is followed by a pause as
/// long as itself.
const PAUSE: Duration = Duration::from_millis(5);

/// Where the deletion of old records stands.
pub(super) struct Expiry {
    /// When the next step is due. A leaf lock: the scheduler reads it.
    due: Mutex<Instant>,
    /// Whether a setting changed since the pass that runs began.
    again: Mutex<bool>,
    /// Held for the whole of a step.
    pass: Mutex<Option<Pass>>,
    /// Histories that had no limit when a look found nothing to delete in
    /// them. Only a deletion makes something, and an archive has no other
    /// limit later.
    forever: Mutex<BTreeSet<HistoryId>>,
}

impl Default for Expiry {
    /// Due at once: a host that starts looks at every history.
    fn default() -> Self {
        Expiry {
            due: Mutex::new(Instant::now()),
            again: Mutex::default(),
            pass: Mutex::default(),
            forever: Mutex::default(),
        }
    }
}

/// One pass over the histories.
struct Pass {
    left: VecDeque<HistoryId>,
    now: Option<Expiring>,
    /// The histories that refused for a cause that can pass, each of which is
    /// tried once more.
    tried: BTreeSet<HistoryId>,
}

impl Pass {
    /// Go on after `history` refused: to the next one, or to this one again
    /// where that can help.
    fn after(&mut self, history: HistoryId, can_pass: bool) -> Next {
        if can_pass && self.tried.insert(history.clone()) {
            self.left.push_back(history);
            return Next::After(BACKGROUND_RETRY_AFTER);
        }
        Next::AtOnce
    }
}

/// The history whose records are being deleted, on a connection of its own.
struct Expiring {
    history: HistoryId,
    /// The vault that names it, or `None` for an archive.
    vault: Option<VaultName>,
    /// Where the history is held, which says that this holds it too.
    slot: Arc<Mutex<Held>>,
    open: History,
    /// Where the next batch goes on, or `None` once no record is left.
    resume: Option<i64>,
}

impl Expiring {
    /// Let go of the history with its files as they stand, the log among them.
    fn abandon(self) -> HistoryId {
        let mut held = lock(&self.slot);
        self.open.abandon();
        held.expiring = false;
        self.history
    }
}

/// When the next step may run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Next {
    AtOnce,
    After(Duration),
}

/// Why a history was not looked at, or a batch deleted nothing.
#[derive(Debug)]
enum Stopped {
    /// A change or a recovery of the vault runs. The next try can succeed.
    Busy,
    /// The history is not what the pass took it for: its registration went or
    /// came, or a purge began.
    Moved,
    /// It refused, or which limit it has is not known.
    Refused { can_pass: bool },
}

impl Stopped {
    /// Nothing about the history itself is wrong, as far as is known.
    const UNKNOWN: Stopped = Stopped::Refused { can_pass: true };

    fn by(refusal: &DurableRefusal) -> Self {
        Stopped::Refused {
            can_pass: fault(refusal).can_pass(),
        }
    }
}

impl AuditHistories {
    /// When the next step is due.
    pub(crate) fn expiry_due(&self) -> Instant {
        *lock(&self.expiry.due)
    }

    /// A setting changed, so what is past its limit may have too: begin a pass
    /// now, or as soon as the one that runs has ended.
    pub(crate) fn expire_soon(&self) {
        *lock(&self.expiry.again) = true;
        let mut due = lock(&self.expiry.due);
        *due = Instant::now().min(*due);
    }

    /// One step: begin a pass, look at one history, delete one batch, or end
    /// the deletion in one history. Only a step's own time bounds it.
    pub(crate) fn expire_step(&self) -> BackgroundUnit {
        // An unwind leaves this, so the next step still comes.
        *lock(&self.expiry.due) = Instant::now() + BACKGROUND_RETRY_AFTER;
        let mut pass = lock(&self.expiry.pass);
        let next = self.step(&mut pass, SystemTime::now());
        let wait = match next {
            Next::AtOnce => Duration::ZERO,
            Next::After(wait) => wait,
        };
        let mut due = lock(&self.expiry.due);
        // A setting that changed as the pass ended is not left for the next.
        let again = pass.is_none() && *lock(&self.expiry.again);
        *due = Instant::now() + if again { Duration::ZERO } else { wait };
        drop(due);
        BackgroundUnit::Ran {
            owed: next == Next::AtOnce,
        }
    }

    fn step(&self, running: &mut Option<Pass>, now: SystemTime) -> Next {
        let Some(pass) = running else {
            *lock(&self.expiry.again) = false;
            *running = Some(self.begin_pass());
            return Next::AtOnce;
        };
        if let Some(expiring) = pass.now.take() {
            return self.delete(expiring, pass, now);
        }
        let Some(history) = pass.left.pop_front() else {
            *running = None;
            return Next::After(INTERVAL);
        };
        match self.look(&history, now) {
            Ok(found) => {
                pass.now = found;
                Next::AtOnce
            }
            Err(Stopped::Busy) => {
                pass.left.push_back(history);
                Next::After(BACKGROUND_RETRY_AFTER)
            }
            Err(Stopped::Moved) => Next::AtOnce,
            Err(Stopped::Refused { can_pass }) => pass.after(history, can_pass),
        }
    }

    /// Finish what a purge left, and list the histories that have a limit.
    /// Nothing is listed where the registry file does not say which it is.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn begin_pass(&self) -> Pass {
        let mut left = VecDeque::new();
        if let (Ok(ids), Ok(registry)) = (
            History::ids_under(&self.dirs.audit_dir()),
            norn_config::registry::read(&self.dirs),
        ) {
            self.finish_purges(&registry);
            let forever = lock(&self.expiry.forever);
            left.extend(
                ids.into_iter()
                    .filter(|history| match governing(&registry, history) {
                        Some((_, Governing::Registration(Some(_)))) => true,
                        Some(_) => !forever.contains(history),
                        None => false,
                    }),
            );
        }
        Pass {
            left,
            now: None,
            tried: BTreeSet::new(),
        }
    }

    /// Open `history` where it holds a record past its limit.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn look(&self, history: &HistoryId, now: SystemTime) -> Result<Option<Expiring>, Stopped> {
        let registry = norn_config::registry::read(&self.dirs).map_err(|_| Stopped::UNKNOWN)?;
        let (vault, governing) = governing(&registry, history).ok_or(Stopped::UNKNOWN)?;
        let _turn = self.turn_of_a_batch(vault.as_ref())?;
        let slot = self.slot(history);
        let mut held = lock(&slot);
        if let Some(refusal) = &held.refused {
            return Err(Stopped::by(refusal));
        }
        let file = history_file(&self.dirs, history);
        match History::expirable_at_rest(&file, history, governing, now) {
            Err(refusal) => Err(Stopped::by(&refusal)),
            Ok(Expirable::NoneNow) => Ok(None),
            Ok(Expirable::KeptForever) => {
                lock(&self.expiry.forever).insert(history.clone());
                Ok(None)
            }
            Ok(Expirable::Some) => {
                let open = History::open_to_expire(&file, history, held.open.is_some())
                    .map_err(|refusal| Stopped::by(&refusal))?;
                held.expiring = true;
                lock(&self.expiry.forever).remove(history);
                Ok(Some(Expiring {
                    history: history.clone(),
                    vault,
                    slot: Arc::clone(&slot),
                    open,
                    resume: Some(i64::MIN),
                }))
            }
        }
    }

    /// Delete the next batch of `expiring`, or end it where none is left, and
    /// keep it in `pass` where there is more to do in it.
    fn delete(&self, mut expiring: Expiring, pass: &mut Pass, now: SystemTime) -> Next {
        if expiring.resume.is_none() {
            self.end(expiring);
            return Next::AtOnce;
        }
        let began = Instant::now();
        let next = match self.batch(&mut expiring, now) {
            Ok(expired) => {
                expiring.resume = expired.resume;
                let _ = expiring.open.fold_log();
                Next::After(began.elapsed().max(PAUSE))
            }
            Err(Stopped::Busy) => Next::After(BACKGROUND_RETRY_AFTER),
            Err(Stopped::Moved) => {
                self.expire_soon();
                self.end(expiring);
                return Next::AtOnce;
            }
            // Its files stay as they are, the log among them.
            Err(Stopped::Refused { can_pass }) => {
                return pass.after(expiring.abandon(), can_pass);
            }
        };
        pass.now = Some(expiring);
        next
    }

    /// One batch, under its turn, the registry's lock and the history's.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn batch(&self, expiring: &mut Expiring, now: SystemTime) -> Result<Expired, Stopped> {
        let _turn = self.turn_of_a_batch(expiring.vault.as_ref())?;
        norn_config::registry::mutate(&self.dirs, |registry| {
            Ok(self.batch_by(registry, expiring, now))
        })
        .map_err(|_| Stopped::UNKNOWN)?
    }

    fn batch_by(
        &self,
        registry: &Registry,
        expiring: &mut Expiring,
        now: SystemTime,
    ) -> Result<Expired, Stopped> {
        let (vault, governing) = governing(registry, &expiring.history).ok_or(Stopped::UNKNOWN)?;
        if vault != expiring.vault {
            return Err(Stopped::Moved);
        }
        let slot = self.slot(&expiring.history);
        // Whoever has it may read for a while, and the registry's lock is what
        // every other vault's first write needs.
        let Some(mut held) = super::try_lock(&slot) else {
            return Err(Stopped::Busy);
        };
        if let Some(refusal) = &held.refused {
            return Err(Stopped::by(refusal));
        }
        // Another copy may have been put in its place.
        match expiring.open.stands() {
            Ok(true) => {}
            Ok(false) => return Err(Stopped::Moved),
            Err(refusal) => return Err(Stopped::by(&refusal)),
        }
        let expired = expiring.open.expire(governing, now, expiring.resume, || {
            stop_at("expiry-deleted");
        });
        match expired {
            Ok(expired) => {
                stop_at("expiry-committed");
                Ok(expired)
            }
            Err(AuditError::Refused(refusal)) => {
                if vault.is_some() {
                    self.remember_if_lasting(&expiring.history, &mut held, &refusal);
                }
                Err(Stopped::by(&refusal))
            }
            Err(error) => unreachable!("an expiry names no record: {error}"),
        }
    }

    fn turn_of_a_batch(
        &self,
        vault: Option<&VaultName>,
    ) -> Result<Option<super::turns::Turn<'_>>, Stopped> {
        vault
            .map(|vault| self.turns.expiry(vault).ok_or(Stopped::Busy))
            .transpose()
    }

    /// Close `expiring`, with the deleted content out of its log where that
    /// holds nobody back: only where no change of the vault runs. Otherwise
    /// whoever closes the history last does it.
    fn end(&self, expiring: Expiring) {
        let turn = self.turn_of_a_batch(expiring.vault.as_ref());
        let mut held = lock(&expiring.slot);
        if turn.is_ok() {
            let _ = expiring.open.empty_log();
        }
        drop(expiring.open);
        held.expiring = false;
    }

    /// Close what a pass holds of `history` with its files as they stand, and
    /// leave the history out of the rest of it. A step that runs is waited
    /// for. The caller keeps the next one away from the history.
    pub(super) fn stop_expiring(&self, history: &HistoryId) {
        let mut pass = lock(&self.expiry.pass);
        let Some(pass) = pass.as_mut() else {
            return;
        };
        pass.left.retain(|left| left != history);
        if let Some(expiring) = pass.now.take_if(|now| now.history == *history) {
            expiring.abandon();
        }
    }
}

/// The vault that names `history` in `registry` and the limit it goes by, or
/// `None` where two name it, so whose limit it has is not known.
fn governing(registry: &Registry, history: &HistoryId) -> Option<(Option<VaultName>, Governing)> {
    let mut vaults = naming(registry, history);
    match (vaults.pop(), vaults.is_empty()) {
        (None, _) => Some((None, Governing::Saved)),
        (Some(vault), true) => {
            let limit = registry.audit(&vault)?.max_age_days;
            Some((Some(vault), Governing::Registration(limit)))
        }
        (Some(_), false) => None,
    }
}

impl Expiry {
    /// `history` was archived just now, so what was known of it is not.
    pub(super) fn archived(&self, history: &HistoryId) {
        lock(&self.forever).remove(history);
    }
}

#[cfg(test)]
#[path = "expiry_tests.rs"]
pub(super) mod tests;
