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
//! | carries another ID | [`DurableRefusal::WrongIdentity`], and [`DurableRefusal::Damaged`] from then on |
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
//! Only a recovery takes that away ([`AuditHistories::forget_refusal`]). A
//! history whose whole surroundings are gone, as on a volume that is not
//! mounted, is refused as lost and not remembered.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use norn_config::ConfigDirs;
use norn_config::registry::{AuditSettings, HistoryId, Registry};
use norn_store::audit::{
    AuditError, DurableRefusal, DurableStanding, EnvironmentCause, History, Mark, mint_history_id,
};
use norn_wire::{AuditDetail, AuditFault, UnsavedMark, VaultName};

use crate::Registration;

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
}

/// One history as this host holds it. Its lock is what orders the writes to
/// it, and holds back no other vault's.
#[derive(Default)]
struct Held {
    open: Option<History>,
    /// The lasting refusal a use has met and could not write down. One written
    /// down is read from the disk at each open.
    refused: Option<DurableRefusal>,
    /// Whether this process has taken the registry change that names the
    /// history to the disk. A host that stopped between the two leaves a name
    /// a power cut could still take back.
    named_durably: bool,
}

impl AuditHistories {
    pub(crate) fn new(dirs: ConfigDirs) -> Self {
        AuditHistories {
            dirs,
            held: Mutex::default(),
            unnamed: Mutex::default(),
        }
    }

    /// Run `act` on the history `registration` names, creating it where the
    /// registration names none yet, and hand it the detail level in force.
    ///
    /// A new history is made in the order that never leaves a registration
    /// naming nothing: the database, on the disk; then the registry entry;
    /// then, before `act`, that entry on the disk.
    ///
    /// **A dormant carrier.** Its consumer is the applier's recording step,
    /// which saves a change before it publishes one and its outcome after. No
    /// write records yet, so nothing calls this outside its own cases.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the applier's recording step is its consumer")
    )]
    pub(crate) fn record<T>(
        &self,
        registration: &Registration,
        act: impl FnOnce(&mut History, AuditDetail) -> Result<T, AuditError>,
    ) -> Result<T, AuditError> {
        let settings = self.settings(&registration.name)?;
        let history = match settings.history {
            Some(history) => history,
            None => self.create(registration)?,
        };
        self.with(&history, |open| act(open, settings.detail))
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
        let saved = self.with(&history, |open| open.mark(SystemTime::now(), mark));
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
        lock(&self.held).remove(history);
    }

    /// Let the history `history` be opened again after damage or a loss.
    ///
    /// **A dormant carrier.** Its consumer is the recovery of a history, which
    /// calls this once it has found the history whole. Until that step exists
    /// a remembered refusal stands, so nothing calls this outside its own
    /// cases.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the recovery of a history is its consumer")
    )]
    pub(crate) fn forget_refusal(&self, history: &HistoryId) -> Result<(), DurableRefusal> {
        let slot = self.slot(history);
        let mut held = lock(&slot);
        History::forget_refusal(&history_file(&self.dirs, history))?;
        held.refused = None;
        Ok(())
    }

    /// The settings of the registration `name`, as the registry file holds
    /// them now, unless another registration names the same history.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn settings(&self, name: &VaultName) -> Result<AuditSettings, DurableRefusal> {
        let registry =
            norn_config::registry::read(&self.dirs).map_err(|error| registry_refusal(&error))?;
        refuse_shared(&registry, name)?;
        registry.audit(name).ok_or_else(|| not_recorded(name))
    }

    /// Make a history for `registration` and name it in the registry entry.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn create(&self, registration: &Registration) -> Result<HistoryId, AuditError> {
        let mut unnamed = lock(&self.unnamed);
        let left = unnamed
            .take()
            .filter(|(of, _)| of == registration)
            .map(|(_, history)| history)
            .filter(|history| self.with(history, |_| Ok(())).is_ok());
        let history = match left {
            Some(history) => history,
            None => self.create_database(registration)?,
        };
        *unnamed = Some((registration.clone(), history.clone()));
        let named = norn_config::registry::mutate(&self.dirs, |registry| {
            let Some(mut settings) = registry.audit(&registration.name) else {
                return Ok(Err(not_recorded(&registration.name)));
            };
            if let Err(refusal) = refuse_shared(registry, &registration.name) {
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
        let answer = self.reach(history, &mut held).and_then(act);
        if let Err(AuditError::Refused(refusal)) = &answer
            && let Some(cause) = refusal.lasting()
            && held.refused.is_none()
        {
            let file = history_file(&self.dirs, history);
            if History::remember_refusal(&file, cause, &refusal.to_string()).is_err() {
                held.refused = Some(refusal.clone());
            }
            if let Some(open) = held.open.take() {
                open.abandon();
            }
        }
        answer
    }

    /// The open history `history`, checked against its files as they stand.
    fn reach<'h>(
        &self,
        history: &HistoryId,
        held: &'h mut Held,
    ) -> Result<&'h mut History, AuditError> {
        if let Some(refusal) = &held.refused {
            return Err(refusal.clone().into());
        }
        let stands = held.open.as_ref().map(History::stands);
        if !matches!(stands, Some(Ok(true))) {
            held.open = None;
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
                Ok(closed.insert(History::open(&history_file(&self.dirs, history), history)?))
            }
        }
    }
}

/// Judge the history `history` under `dirs` and change no file: the
/// installation check's reading. One it cannot read may still open.
pub(crate) fn judge_at_rest(
    dirs: &ConfigDirs,
    history: &HistoryId,
) -> Result<DurableStanding, DurableRefusal> {
    History::inspect_at_rest(&history_file(dirs, history), history)
}

/// The fault a client is told a refusal is.
pub(crate) fn fault(refusal: &DurableRefusal) -> AuditFault {
    match refusal {
        DurableRefusal::Absent(_) => AuditFault::Lost,
        DurableRefusal::Damaged { .. } | DurableRefusal::WrongIdentity { .. } => {
            AuditFault::Damaged
        }
        DurableRefusal::Newer { .. } => AuditFault::NewerFormat,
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

fn not_recorded(name: &VaultName) -> DurableRefusal {
    DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: format!("the registry file no longer records `{name}`"),
    }
}

/// A panic inside a write rolled its transaction back, so what the lock
/// guards is whole.
fn lock<T>(guarded: &Mutex<T>) -> MutexGuard<'_, T> {
    guarded.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
#[path = "audit/tests.rs"]
mod tests;
