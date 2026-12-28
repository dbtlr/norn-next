//! Which audit history a vault has, and the one place its files are opened to
//! be written (`docs/audit.md`).
//!
//! The registry entry names a vault's history, and this module takes it from
//! there to an open [`History`]. A registration that names none has none yet.
//! One that names a history has exactly that one: every way of not reaching it
//! is a [`DurableRefusal`], and none of them makes another history.
//!
//! | The registration's history | What a caller gets |
//! |---|---|
//! | is usable | the open [`History`] |
//! | is not there | [`DurableRefusal::Absent`], which is *lost*, and from then on where it was removed |
//! | is damaged | [`DurableRefusal::Damaged`], from then on |
//! | carries another ID, or a file of it does | [`DurableRefusal::WrongIdentity`], and [`DurableRefusal::Damaged`] from then on |
//! | was written by a later build | [`DurableRefusal::Newer`] |
//! | is named by another registration too | [`DurableRefusal::Environment`] |
//! | cannot be reached for a cause that can pass | [`DurableRefusal::Environment`], and the next call tries again |
//!
//! # Why a handle is kept
//!
//! Opening a history costs more than a commit to it, and closing the last
//! connection folds its log in, which waits for the disk again. So one handle
//! per history stays open, and each use first checks that the database and the
//! log it holds still stand at their names with their owner's modes alone. A
//! history deleted under a running host is therefore lost at the next use, not
//! written to where no one will find it. Where only its log was deleted, the
//! handle is closed, which folds that log into the database, and opened again.
//!
//! # Damage and loss are remembered
//!
//! Neither is a passing cause, so once a use has met one the history refuses
//! every later one, here and in any later process, whatever is put back in its
//! place: a file beside its directory says so ([`History::remember_refusal`]).
//! Only a recovery takes that away ([`AuditHistories::recover`]). A
//! history whose whole surroundings are gone, as on a volume that is not
//! mounted, is refused as lost and not remembered.
//!
//! # What a host still knows
//!
//! A change is saved in two commits, and either can be refused. What the
//! history then lacks is kept here, beside its handle, for as long as the host
//! runs ([`Changes`]): a detach of the vault closes nothing of it. Each new
//! record first saves what is owed and settles what a stopped host left
//! ([`AuditHistories::catch_up`]), so a history that cannot take the old
//! outcome takes no new change either.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError};
use std::time::SystemTime;

use norn_config::ConfigDirs;
use norn_config::registry::{AuditSettings, HistoryId, Registry};
use norn_store::audit::{
    AuditError, Capture, Cause, CauseKind, Change, DurableRefusal, DurableStanding, Ending,
    EnvironmentCause, History, Mark, Observed, Outcome, PendingRecord, TargetResult, Unwritten,
    mint_history_id,
};
use norn_wire::{
    AuditDetail, AuditFault, AuditLook, AuditTrouble, RecordId, UnsavedMark, VaultName,
};

use crate::Registration;
use crate::applier::{ChangeEnding, TextOf};

mod archive;
mod attempts;
mod expiry;
mod export;
mod moment;
mod purge;
mod reading;
mod recorder;
mod recovery;
mod turns;

pub(crate) use attempts::Earlier;
use expiry::Expiry;
pub(crate) use recorder::JobRecorder;
use recovery::CaughtUp;
use turns::Turns;

/// What looks at the vault's files for a record left pending
/// ([`crate::applier::observed`]).
pub(crate) type Look<'a> = &'a dyn Fn(&PendingRecord) -> Vec<Observed>;

/// The database's file, inside its history's directory.
const HISTORY_FILE: &str = "history.sqlite3";

/// Every history this host has reached for.
pub(crate) struct AuditHistories {
    dirs: ConfigDirs,
    held: Mutex<BTreeMap<HistoryId, Arc<Mutex<Held>>>>,
    /// The history last created for a registration and not known to be named
    /// by it, so a registry file that keeps refusing one vault does not leave
    /// one more unused history behind at every attempt. It covers only the
    /// last vault whose registry change failed: vaults that take turns failing
    /// each leave one at every attempt.
    unnamed: Mutex<Option<(Registration, HistoryId)>>,
    /// The last refusal each vault's history met, until a change, a recovery or
    /// an unregistration saves something: what a status shows.
    refusing: Mutex<BTreeMap<VaultName, DurableRefusal>>,
    /// Keeps a recovery, an expiry and the changes of one vault apart.
    turns: Turns,
    /// Where the deletion of old records stands.
    expiry: Expiry,
    /// What a whole reading found of each archive that something is remembered
    /// against, for the files it read ([`AuditHistories::judge_remembered`]).
    #[allow(clippy::type_complexity)] // One verdict beside what it is for.
    judged: Mutex<BTreeMap<HistoryId, (norn_store::audit::Stamp, Result<(), DurableRefusal>)>>,
}

/// One history as this host holds it. Its lock is what orders the writes to
/// it, and holds back no other vault's.
#[derive(Default)]
struct Held {
    open: Option<History>,
    /// Whether an expiry holds the history on a connection of its own. No file
    /// of a history that this process holds may be opened but through SQLite
    /// ([`History::log_lacks_entries`]).
    expiring: bool,
    /// Held to read by each look that has joined the open handle's log, and
    /// taken by whoever closes that handle ([`Held::close`]).
    reading: Arc<RwLock<()>>,
    /// The lasting refusal a use has met and could not write down. One written
    /// down is read from the disk at each open.
    refused: Option<DurableRefusal>,
    /// Whether a recovery runs, whose uses pass what is remembered.
    recovering: bool,
    /// How many recoveries have begun, which tells a look that one came while
    /// it read.
    recoveries: u64,
    /// Whether this process has taken the registry change that names the
    /// history to the disk. A host that stopped between the two leaves a name
    /// a power cut could still take back.
    named_durably: bool,
    /// The vault it was last opened for, whose rest closes it.
    vault: Option<VaultName>,
    /// Whether a look or a mark opened the handle. A vault that is not attached
    /// never rests, so nothing but the last of them would close it.
    opened_in_passing: bool,
    changes: Changes,
}

impl Held {
    /// Close the handle, once every look beside it has ended. Its close folds
    /// the log in only where nobody else reads, and where the log was taken
    /// from its name nothing else ever could.
    fn close(&mut self) {
        let _alone = self.reading.write().unwrap_or_else(PoisonError::into_inner);
        self.open = None;
    }
}

/// The changes of one history that this host has not finished with.
#[derive(Default)]
struct Changes {
    /// The records whose write is running now. None of them is settled.
    running: BTreeSet<RecordId>,
    /// The outcomes the history could not take, oldest first. A new change is
    /// begun only once this is empty, so it never holds more than a few.
    owed: VecDeque<Owed>,
}

impl Changes {
    /// Whether the record `id` is this host's to finish.
    fn knows(&self, id: &RecordId) -> bool {
        self.running.contains(id) || self.owed.iter().any(|owed| owed.id == *id)
    }
}

/// An outcome this host knows and the history does not hold.
struct Owed {
    id: RecordId,
    ended: SystemTime,
    ending: ChangeEnding,
    /// Whether the history took the record, so one it does not hold now went
    /// missing. A record it refused may never have landed.
    begun: bool,
}

/// A change saved as pending whose write is running in this process.
///
/// Dropping it without an outcome, as a write that unwinds does, leaves the
/// record to be settled like one a stopped host left.
pub(crate) struct Running<'h> {
    histories: &'h AuditHistories,
    vault: VaultName,
    history: HistoryId,
    id: RecordId,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let slot = self.histories.slot(&self.history);
        lock(&slot).changes.running.remove(&self.id);
    }
}

impl AuditHistories {
    pub(crate) fn new(dirs: ConfigDirs) -> Self {
        AuditHistories {
            dirs,
            held: Mutex::default(),
            unnamed: Mutex::default(),
            refusing: Mutex::default(),
            turns: Turns::default(),
            expiry: Expiry::default(),
            judged: Mutex::default(),
        }
    }

    /// The history `registration` names, created where it names none yet, and
    /// the detail level in force.
    ///
    /// A new history is made in the order that never leaves a registration
    /// naming nothing: the database, on the disk; then the registry entry;
    /// then, before the history is used, that entry on the disk.
    pub(crate) fn named(
        &self,
        registration: &Registration,
    ) -> Result<(HistoryId, AuditDetail), AuditError> {
        let settings = self.settings(registration)?;
        let history = match settings.history {
            Some(history) => history,
            None => self.create(registration)?,
        };
        Ok((history, settings.detail))
    }

    /// Run `act` on the history `registration` names, as a recorded change
    /// reaches it.
    #[cfg(test)]
    pub(crate) fn record<T>(
        &self,
        registration: &Registration,
        act: impl FnOnce(&mut History, AuditDetail) -> Result<T, AuditError>,
    ) -> Result<T, AuditError> {
        let (history, detail) = self.named(registration)?;
        self.with(&history, |open| act(open, detail))
    }

    /// Save `change` as pending in `history`, the history of `vault`, once
    /// everything owed to it is saved. Until this answers, nothing of the
    /// change may be published.
    pub(crate) fn begin(
        &self,
        vault: &VaultName,
        history: &HistoryId,
        change: &Change<'_>,
        text: Option<TextOf<'_>>,
        look: Look<'_>,
    ) -> Result<Running<'_>, AuditError> {
        self.noting(vault, || {
            self.catch_up(history, look)?;
            // Named as running first, so that no settling meets the record
            // and takes it for one a stopped host left.
            let running = Running {
                histories: self,
                vault: vault.clone(),
                history: history.clone(),
                id: change.id.clone(),
            };
            let slot = self.slot(history);
            {
                let mut held = lock(&slot);
                held.vault = Some(vault.clone());
                held.changes.running.insert(change.id.clone());
            }
            let saved = self.with(history, |open| open.begin(change, capture(text)));
            if saved.is_err() {
                // A refused commit can have landed all the same. Nothing of
                // the change is written now, and the history is told so
                // before its next record, or finds it has no such record.
                lock(&slot)
                    .changes
                    .owed
                    .push_back(Owed::unbegun(change.id, change.targets.len()));
            }
            saved.map(|()| running)
        })
    }

    /// Make `begin` land in `history` and be refused all the same, as a disk
    /// that failed the last flush can, and keep what [`AuditHistories::begin`]
    /// keeps then.
    #[cfg(test)]
    pub(crate) fn begin_that_lands_and_is_refused(
        &self,
        history: &HistoryId,
        id: &RecordId,
        begin: impl FnOnce(&mut History) -> Result<(), AuditError>,
    ) {
        self.with(history, begin).expect("the beginning lands");
        lock(&self.slot(history))
            .changes
            .owed
            .push_back(Owed::unbegun(id, 0));
    }

    /// Save how the change `running` ended. An outcome its history cannot
    /// take is kept, and saved before the vault's next change.
    pub(crate) fn finish(
        &self,
        running: Running<'_>,
        ending: ChangeEnding,
    ) -> Result<(), AuditError> {
        let owed = Owed::of(&running.id, ending);
        self.noting(&running.vault, || {
            let saved = self.with(&running.history, |open| owed.save(open));
            if let Err(AuditError::Refused(_)) = &saved {
                lock(&self.slot(&running.history))
                    .changes
                    .owed
                    .push_back(owed);
            }
            saved
        })
    }

    /// Save a change that was never begun, once everything owed to its
    /// history is saved.
    pub(crate) fn save_unwritten(
        &self,
        vault: &VaultName,
        history: &HistoryId,
        change: &Change<'_>,
        detail: AuditDetail,
        (why, cause): (Unwritten, &Cause),
        look: Look<'_>,
    ) -> Result<(), AuditError> {
        self.noting(vault, || {
            self.catch_up(history, look)?;
            lock(&self.slot(history)).vault = Some(vault.clone());
            // Nothing was staged, so there is no text to store.
            let mut no_text = |_| norn_store::audit::TargetText::default();
            let capture = match detail {
                AuditDetail::Metadata => Capture::Metadata,
                AuditDetail::Full => Capture::Full(&mut no_text),
            };
            self.with(history, |open| {
                open.save_unwritten(change, capture, SystemTime::now(), why, cause)
            })
        })
    }

    /// Save every outcome this host still knows in `history`, and settle each
    /// record a stopped host left pending with what `look` sees of its
    /// targets now.
    ///
    /// A record whose write is running in this process is left alone, and so is
    /// one whose outcome that write could not save meanwhile. A refusal leaves
    /// what was not saved to the next call.
    pub(crate) fn catch_up(&self, history: &HistoryId, look: Look<'_>) -> Result<(), AuditError> {
        self.catch_up_into(history, look, &mut CaughtUp::default())
    }

    /// [`AuditHistories::catch_up`], saying in `done` what it did, also where
    /// it is refused part-way.
    fn catch_up_into(
        &self,
        history: &HistoryId,
        look: Look<'_>,
        done: &mut CaughtUp,
    ) -> Result<(), AuditError> {
        let slot = self.slot(history);
        // Each is taken under a lock given back before it is saved, which
        // takes the same lock again.
        let next = || lock(&slot).changes.owed.pop_front();
        while let Some(owed) = next() {
            match self.with(history, |open| owed.save(open)) {
                Err(refused @ AuditError::Refused(_)) => {
                    lock(&slot).changes.owed.push_front(owed);
                    return Err(refused);
                }
                Ok(()) => done.saved += 1,
                // The history has no such record to finish: its change was
                // refused and had not landed, or the record went missing.
                Err(AuditError::NotPending | AuditError::TargetCount { .. }) => {
                    done.missing.extend(owed.begun.then_some(owed));
                }
            }
        }
        let pending = self.with(history, |open| open.pending())?;
        for record in pending {
            if lock(&slot).changes.knows(&record.id) {
                continue;
            }
            let seen = look(&record);
            let settled = self.with(history, |open| {
                open.settle(&record.id, SystemTime::now(), &seen)
            });
            match settled {
                Ok(()) => done.settled += 1,
                // It has its outcome by now.
                Err(AuditError::NotPending) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Run `act`, which saves something for `vault`, and keep its refusal for
    /// a status until another that runs here saves something.
    pub(crate) fn noting<T>(
        &self,
        vault: &VaultName,
        act: impl FnOnce() -> Result<T, AuditError>,
    ) -> Result<T, AuditError> {
        let answer = act();
        let mut refusing = lock(&self.refusing);
        match &answer {
            Ok(_) => {
                refusing.remove(vault);
            }
            Err(error) => {
                refusing.insert(vault.clone(), refusal_of(error));
            }
        }
        drop(refusing);
        answer
    }

    /// What is wrong with the history of the vault `name`, or `None` where
    /// nothing is known to be. Nothing of the history is changed.
    ///
    /// The last refusal this host met stands until a change, a recovery or an
    /// unregistration saves something, beside what a look finds now: the cause
    /// may have passed. A mark of a setting or of a root does not clear it. A
    /// look alone tells of a history this host has not reached for.
    pub(crate) fn trouble(&self, registry: &Registry, name: &VaultName) -> Option<AuditTrouble> {
        let met = lock(&self.refusing).get(name).cloned();
        if let Err(shared) = refuse_shared(registry, name) {
            // Which vault's the history is comes before what is wrong with it.
            return Some(trouble_of(&shared, None));
        }
        let Some(history) = registry.audit(name)?.history else {
            return Some(trouble_of(&met?, None));
        };
        let slot = self.slot(&history);
        let Ok(held) = slot.try_lock() else {
            // A history busy with a write is one that takes records.
            return Some(trouble_of(&met?, Some(name)));
        };
        let file = history_file(&self.dirs, &history);
        let stands = held.open.as_ref().map(History::stands);
        let (standing, found) = match &stands {
            Some(stands) => (None, stands.clone().err()),
            None => match judge_at_rest(&self.dirs, &history) {
                Ok(_) => (None, None),
                Err(refusal) => {
                    let now = History::inspect_past_the_refusal(&file, &history);
                    (Some(refusal), now.err())
                }
            },
        };
        // A look that could not read it says nothing certain of it.
        let certain = |refusal: &DurableRefusal| {
            !matches!(
                fault(refusal),
                AuditFault::Io | AuditFault::Busy | AuditFault::NoSpace
            )
        };
        let refusing = met
            .or_else(|| held.refused.clone())
            .or(standing.filter(certain))
            .or_else(|| found.clone().filter(certain));
        let log_missing = match stands {
            None if !held.expiring => matches!(History::log_lacks_entries(&file), Ok(true)),
            // Its next open or recovery reads what the log holds.
            None | Some(Ok(true)) => matches!(History::log_is_missing(&file), Ok(true)),
            // A log taken from under an open handle is saved when that closes.
            Some(_) => false,
        };
        let trouble = match refusing {
            Some(refusal) => trouble_of(&refusal, Some(name)),
            None if log_missing => entries_may_be_missing(name),
            None => return None,
        };
        Some(trouble.with_look(match &found {
            Some(refusal) => AuditLook::trouble(fault(refusal), refusal.to_string()),
            None => AuditLook::nothing_wrong(),
        }))
    }

    /// The trouble of every vault while the registry file gives `error`: each
    /// write reads the file first, to learn which history its vault has.
    pub(crate) fn registry_trouble(error: &norn_config::ConfigError) -> AuditTrouble {
        // A recovery reads the same file first, so it cannot help.
        trouble_of(&registry_refusal(error), None)
    }

    /// Close the history of the vault `name`, which no longer holds its files
    /// open either. What this host still knows of its changes stays, and the
    /// next one opens it again.
    ///
    /// A history in use is passed over, since waiting for it would hold this
    /// vault back for another's. Where it is this vault's own, it stays open
    /// until the vault next rests or is unregistered.
    pub(crate) fn rest(&self, name: &VaultName) {
        let slots: Vec<_> = lock(&self.held).values().cloned().collect();
        for slot in slots {
            let mut held = match slot.try_lock() {
                Ok(held) => held,
                Err(TryLockError::Poisoned(held)) => held.into_inner(),
                Err(TryLockError::WouldBlock) => continue,
            };
            // One a recovery uses is opened again by its next step.
            if held.vault.as_ref() == Some(name) {
                held.close();
            }
        }
    }

    /// Forget what a status shows of the vault `name`, which is no longer
    /// registered.
    pub(crate) fn forget_vault(&self, name: &VaultName) {
        lock(&self.refusing).remove(name);
    }

    /// Save `mark` in the history `registry`'s entry for `name` names, before
    /// the change it describes is made.
    ///
    /// Nothing is saved, and none is made, where the entry names no history.
    /// A history refusing for a cause that can pass is the error, and the
    /// change must not be made. Any other refusal does not hold the change
    /// back, and is answered as what was not saved.
    pub(crate) fn mark_change(
        &self,
        registry: &Registry,
        name: &VaultName,
        mark: &Mark,
    ) -> Result<Option<UnsavedMark>, DurableRefusal> {
        let Some(history) = registry.audit(name).and_then(|settings| settings.history) else {
            return Ok(None);
        };
        refuse_shared(registry, name)?;
        let slot = self.slot(&history);
        let passing = {
            let mut held = lock(&slot);
            held.vault = Some(name.clone());
            held.opened_in_passing || held.open.is_none()
        };
        let saved = self.with(&history, |open| open.mark(SystemTime::now(), mark));
        // Where the mark opened the handle, it is no change's.
        lock(&slot).opened_in_passing = passing;
        self.close_unused(name, &history);
        match saved {
            Ok(()) => Ok(None),
            Err(AuditError::Refused(refusal)) if fault(&refusal).can_pass() => Err(refusal),
            Err(error) => {
                let cause = match &error {
                    AuditError::Refused(refusal) => fault(refusal),
                    AuditError::NotPending | AuditError::TargetCount { .. } => {
                        unreachable!("a mark names no record: {error}")
                    }
                };
                Ok(Some(UnsavedMark::new(cause, error.to_string())))
            }
        }
    }

    /// Close the handle on `history`, which its registration no longer names.
    /// Its files stay as they are.
    pub(crate) fn release(&self, history: &HistoryId) {
        self.stop_expiring(history);
        // A pass may have read the limit the vault had before its last change.
        self.expiry.archived(history);
        lock(&self.held).remove(history);
    }

    /// Let the history `history` be opened again after damage or a loss, once
    /// a recovery has found it whole.
    fn forget_refusal(&self, history: &HistoryId) -> Result<(), DurableRefusal> {
        let slot = self.slot(history);
        let mut held = lock(&slot);
        History::forget_refusal(&history_file(&self.dirs, history))?;
        held.refused = None;
        Ok(())
    }

    /// The settings of `registration`, as the registry file holds them now
    /// ([`settings_in`]).
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn settings(&self, registration: &Registration) -> Result<AuditSettings, DurableRefusal> {
        let registry =
            norn_config::registry::read(&self.dirs).map_err(|error| registry_refusal(&error))?;
        settings_in(&registry, registration)
    }

    /// Make a history for `registration` and name it in the registry entry.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn create(&self, registration: &Registration) -> Result<HistoryId, AuditError> {
        let mut unnamed = lock(&self.unnamed);
        let left = unnamed.take().and_then(|(of, history)| {
            let usable = of == *registration && self.with(&history, |_| Ok(())).is_ok();
            if !usable {
                // Nothing takes it up again, and no vault's rest closes it.
                self.release(&history);
            }
            usable.then_some(history)
        });
        let history = match left {
            Some(history) => history,
            None => self.create_database(registration)?,
        };
        *unnamed = Some((registration.clone(), history.clone()));
        let named = norn_config::registry::mutate(&self.dirs, |registry| {
            let mut settings = match settings_in(registry, registration) {
                Ok(settings) => settings,
                Err(refusal) => return Ok(Err(refusal)),
            };
            // Until its name is written it is an archive, and one a person
            // purged meanwhile must not be named.
            let file = history_file(&self.dirs, &history);
            if settings.history.is_none()
                && let Err(refusal) = demand_unpurged(&file)
            {
                return Ok(Err(refusal));
            }
            // One another call named meanwhile is the registration's.
            let named = settings.history.get_or_insert(history.clone()).clone();
            registry.set_audit(&registration.name, settings);
            Ok(Ok(named))
        });
        let named = match named {
            Ok(named) => named?,
            // The entry names it. Its first use takes that to the disk.
            Err(norn_config::ConfigError::MutationUnconfirmed { .. }) => history,
            Err(error) => return Err(registry_refusal(&error).into()),
        };
        *unnamed = None;
        // Whatever this process confirmed before now, it was not this change.
        lock(&self.slot(&named)).named_durably = false;
        Ok(named)
    }

    fn create_database(&self, registration: &Registration) -> Result<HistoryId, AuditError> {
        let history = mint_history_id()?;
        let created = History::create(
            &history_file(&self.dirs, &history),
            &history,
            &registration.name,
            &registration.root,
            SystemTime::now(),
        )?;
        lock(&self.slot(&history)).open = Some(created);
        Ok(history)
    }

    fn slot(&self, history: &HistoryId) -> Arc<Mutex<Held>> {
        Arc::clone(lock(&self.held).entry(history.clone()).or_default())
    }

    /// Run `act` on the history `history`, opened where it is not open, and
    /// remember damage or a loss, whoever met it.
    fn with<T>(
        &self,
        history: &HistoryId,
        act: impl FnOnce(&mut History) -> Result<T, AuditError>,
    ) -> Result<T, AuditError> {
        let slot = self.slot(history);
        let mut held = lock(&slot);
        held.opened_in_passing &= held.open.is_some();
        let answer = self.reach(history, &mut held).and_then(act);
        if let Err(AuditError::Refused(refusal)) = &answer {
            self.remember_if_lasting(history, &mut held, refusal);
        }
        answer
    }

    /// Refuse every later use of `history` where `refusal` is no passing
    /// cause, and close it with its files as they stand.
    fn remember_if_lasting(&self, history: &HistoryId, held: &mut Held, refusal: &DurableRefusal) {
        let Some(cause) = refusal.lasting().filter(|_| held.refused.is_none()) else {
            return;
        };
        let file = history_file(&self.dirs, history);
        if History::remember_refusal(&file, cause, &refusal.to_string()).is_err() {
            held.refused = Some(refusal.clone());
        }
        if let Some(open) = held.open.take() {
            open.abandon();
        }
    }

    /// The open history `history`, checked against its files as they stand.
    fn reach<'h>(
        &self,
        history: &HistoryId,
        held: &'h mut Held,
    ) -> Result<&'h mut History, AuditError> {
        if let Some(refusal) = held.refused.as_ref().filter(|_| !held.recovering) {
            return Err(refusal.clone().into());
        }
        let stands = held.open.as_ref().map(History::stands);
        if !matches!(stands, Some(Ok(true))) {
            held.close();
        }
        if let Some(Err(refusal)) = stands {
            return Err(refusal.into());
        }
        if !held.named_durably {
            norn_config::registry::confirm_durable(&self.dirs)
                .map_err(|error| registry_refusal(&error))?;
            held.named_durably = true;
        }
        match &mut held.open {
            Some(open) => Ok(open),
            closed => {
                let file = history_file(&self.dirs, history);
                let open = match held.recovering {
                    // It has the history to itself.
                    true => History::open_past_the_refusal(&file, history),
                    false if held.expiring => History::open_beside(&file, history),
                    false => History::open(&file, history),
                };
                Ok(closed.insert(open?))
            }
        }
    }
}

impl Owed {
    fn of(id: &RecordId, ending: ChangeEnding) -> Self {
        Owed {
            id: id.clone(),
            ended: SystemTime::now(),
            ending,
            begun: true,
        }
    }

    /// The outcome of a change of `targets` entries whose record was refused,
    /// so nothing of it was written.
    fn unbegun(id: &RecordId, targets: usize) -> Self {
        Owed {
            begun: false,
            ..Owed::of(id, nothing_written(targets))
        }
    }

    fn save(&self, history: &mut History) -> Result<(), AuditError> {
        history.finish(
            &self.id,
            &Ending {
                ended: self.ended,
                outcome: self.ending.outcome,
                cause: self.ending.cause.as_ref(),
                results: &self.ending.results,
                folders_made: &self.ending.folders_made,
                folders_removed: &self.ending.folders_removed,
            },
        )
    }
}

/// The ending of a change of `targets` entries whose record was refused.
fn nothing_written(targets: usize) -> ChangeEnding {
    ChangeEnding {
        outcome: Outcome::Failed,
        cause: Some(Cause::of(CauseKind::Io)),
        results: vec![TargetResult::NotWritten; targets],
        folders_made: Vec::new(),
        folders_removed: Vec::new(),
    }
}

fn capture<'a>(text: Option<TextOf<'a>>) -> Capture<'a> {
    match text {
        None => Capture::Metadata,
        Some(text) => Capture::Full(text),
    }
}

/// `error` as the refusal a client is told of.
pub(crate) fn refusal_of(error: &AuditError) -> DurableRefusal {
    match error {
        AuditError::Refused(refusal) => refusal.clone(),
        AuditError::NotPending | AuditError::TargetCount { .. } => DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: format!("the history no longer holds this change as it was saved: {error}"),
        },
    }
}

/// `refusal` as a status tells it. `name` is the vault a recovery would help,
/// and `None` where there is no history to recover.
fn trouble_of(refusal: &DurableRefusal, name: Option<&VaultName>) -> AuditTrouble {
    let cause = fault(refusal);
    let remedy = crate::refusal::audit_remedy(cause, name);
    AuditTrouble::new(cause, refusal.to_string(), remedy)
}

/// The trouble of a history whose log lacks entries and which refuses nothing.
fn entries_may_be_missing(name: &VaultName) -> AuditTrouble {
    let command = crate::refusal::recovery_command(name);
    AuditTrouble::new(
        AuditFault::Io,
        "its write-ahead log is gone, cut short or damaged, so entries saved last may be missing",
        format!(
            "put a complete backup of the history's directory back if there is one, and run \
             `{command}`, which marks the place in the history"
        ),
    )
    .with_writes_accepted()
}

/// Judge the history `history` under `dirs` and change no file: the
/// installation check's reading. One it cannot read may still open.
pub(crate) fn judge_at_rest(
    dirs: &ConfigDirs,
    history: &HistoryId,
) -> Result<DurableStanding, DurableRefusal> {
    History::inspect_at_rest(&history_file(dirs, history), history)
}

/// Judge the history `history`, which no registration names, and change no
/// file. An older format is sound: a reader of its records migrates it. No
/// recovery takes back what is remembered against an archive, so one
/// found damaged or lost before is read whole: that alone tells a backup put
/// back from the files that were refused.
pub(crate) fn judge_archive(
    dirs: &ConfigDirs,
    history: &HistoryId,
) -> Result<DurableStanding, DurableRefusal> {
    let file = history_file(dirs, history);
    match History::remembered_refusal(&file)? {
        None => History::inspect_archive(&file, history),
        Some(_) => History::check(&file, history, false).map(|checked| checked.standing),
    }
}

/// The fault a client is told a refusal is.
pub(crate) fn fault(refusal: &DurableRefusal) -> AuditFault {
    match refusal {
        DurableRefusal::Absent(_) => AuditFault::Lost,
        DurableRefusal::Damaged { .. } | DurableRefusal::WrongIdentity { .. } => {
            AuditFault::Damaged
        }
        DurableRefusal::Newer { .. } => AuditFault::NewerFormat,
        // Whoever reads the records migrates it first, so this is told only of
        // one that could not be.
        DurableRefusal::Older { .. } => AuditFault::Io,
        DurableRefusal::Environment { cause, .. } => match cause {
            EnvironmentCause::Busy => AuditFault::Busy,
            EnvironmentCause::NoSpace => AuditFault::NoSpace,
            EnvironmentCause::NotPermitted => AuditFault::NotPermitted,
            EnvironmentCause::Io => AuditFault::Io,
        },
    }
}

fn history_file(dirs: &ConfigDirs, history: &HistoryId) -> PathBuf {
    dirs.history_dir(history).join(HISTORY_FILE)
}

/// The registry file did not answer, so which history the vault has is not
/// known. It says nothing about the history.
fn registry_refusal(error: &norn_config::ConfigError) -> DurableRefusal {
    DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: crate::refusal::config_refusal_told(error),
    }
}

/// Every registration but `name` that names the history `name` names.
pub(crate) fn sharing(registry: &Registry, name: &VaultName) -> Vec<VaultName> {
    let Some(history) = registry.audit(name).and_then(|settings| settings.history) else {
        return Vec::new();
    };
    registry
        .histories()
        .filter(|(other, named)| *other != name && **named == history)
        .map(|(other, _)| other.clone())
        .collect()
}

/// Refuse where another registration names the history `name` names: which
/// vault's it is cannot be known, and a record in it would say nothing of
/// which vault it is about. It says nothing about the history, and the other
/// registrations of the file are not affected.
fn refuse_shared(registry: &Registry, name: &VaultName) -> Result<(), DurableRefusal> {
    let others = sharing(registry, name);
    if others.is_empty() {
        return Ok(());
    }
    Err(DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: shared_told(name, &others),
    })
}

/// That `name` and `others` name one history, and what ends it.
pub(crate) fn shared_told(name: &VaultName, others: &[VaultName]) -> String {
    let others = others
        .iter()
        .map(|other| format!("`{other}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "the registry file names one audit history for `{name}` and for {others}, so whose it is \
         is not known: remove `audit_history` from the entry of each vault it does not belong to, \
         and that vault gets a new history at its next change"
    )
}

/// The settings `registry` holds for `registration`.
///
/// Refused where the file gives the name to another root than the one this
/// host serves, as a file edited behind it can: the history named there is
/// then another vault's, for all that is known. Refused too where another
/// registration names the same history. Neither says anything of a history,
/// so neither is remembered against one.
fn settings_in(
    registry: &Registry,
    registration: &Registration,
) -> Result<AuditSettings, DurableRefusal> {
    let name = &registration.name;
    let entry = registry.get(name).ok_or_else(|| not_recorded(name))?;
    if entry.root != registration.root {
        return Err(DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: format!(
                "which history `{name}` has is not known: the registry file now gives it another \
                 root than the one this host serves, so correct the file or restart the host"
            ),
        });
    }
    refuse_shared(registry, name)?;
    registry.audit(name).ok_or_else(|| not_recorded(name))
}

/// The registry file names another history for `name` than the one judged.
fn another_history_named(name: &VaultName) -> DurableRefusal {
    DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: format!("the registry file now names another history for `{name}`"),
    }
}

/// Refuse to name the new history at `file` where a person has purged it
/// meanwhile.
fn demand_unpurged(file: &std::path::Path) -> Result<(), DurableRefusal> {
    if !History::is_purged(file)? && !History::files_left(file)?.is_empty() {
        return Ok(());
    }
    Err(DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: "the vault's new history was purged before its first use, and the next change \
                 makes another"
            .to_owned(),
    })
}

fn not_recorded(name: &VaultName) -> DurableRefusal {
    DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: format!("the registry file no longer records `{name}`"),
    }
}

/// End the process at `step` where a suite armed it, as a kill there would.
#[cfg(feature = "induced-failure")]
pub(crate) fn stop_at(step: &str) {
    if std::env::var("NORN_AUDIT_STOP_AT").as_deref() == Ok(step) {
        std::process::abort();
    }
}

#[cfg(not(feature = "induced-failure"))]
pub(crate) fn stop_at(_: &str) {}

/// A panic inside a write rolled its transaction back, so what the lock
/// guards is whole.
fn lock<T>(guarded: &Mutex<T>) -> MutexGuard<'_, T> {
    guarded.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What [`lock`] answers, or `None` where another has it.
fn try_lock<T>(mutex: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(held) => Some(held),
        Err(TryLockError::Poisoned(held)) => Some(held.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

#[cfg(test)]
#[path = "audit/format_tests.rs"]
mod format_tests;
#[cfg(test)]
#[path = "audit/mixed_tests.rs"]
mod mixed_tests;
#[cfg(test)]
#[path = "audit/tests.rs"]
mod tests;
