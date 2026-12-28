//! Making a history that refuses usable again, and starting a new one in its
//! place (`docs/audit.md`, "Recovery").
//!
//! **Judge first, clear last.** A recovery reads the whole history through a
//! look that changes no file, before it opens it to write. The refusal that
//! stands against a history goes only once the recovery's mark is on the disk.
//!
//! | A recovery that stops | leaves |
//! |---|---|
//! | before the first outcome or settled record is saved | everything as it was |
//! | before the mark is saved | the outcomes and settled records saved so far, and the refusal |
//! | before the refusal is cleared | the mark too, and the refusal |
//!
//! | A new history that stops | leaves |
//! |---|---|
//! | before the new database is on the disk | everything as it was |
//! | before the registry names it | an unused history, and the vault on its earlier one, still refused |
//! | after | the vault on its new history |
//!
//! Each can be run again from there.
//!
//! **The earlier history's files are only read.** The handle this host held on
//! it closes without folding its log in, and nothing is written to its
//! directory or taken away beside it.

use std::time::SystemTime;

use norn_store::audit::{
    AuditError, DurableCheck, DurableRefusal, EnvironmentCause, History, HistoryFile, KnownOutcome,
    LastingCause, Mark, mint_history_id,
};
use norn_wire::{
    AuditFault, AuditRecoveryRefusal, ErrorDetail, ErrorEnvelope, HistoryId, PreservedFile,
    RecoveryWork, ReplacedHistory, VaultName, VaultRecoverAuditReport,
};

use super::{
    AuditHistories, Look, Owed, fault, history_file, lock, refusal_of, settings_in, stop_at,
};
use crate::Registration;
use crate::registry::{HeldBy, RegistrationRefusal};

/// Why a history was not recovered or replaced.
#[derive(Debug)]
pub(crate) enum Unrecovered {
    /// The history refused, or the registry file did.
    Refused {
        history: Option<HistoryId>,
        refusal: DurableRefusal,
        new_asked_for: bool,
    },
    /// The history is damaged or lost, and a new one could not be made, for a
    /// cause that says nothing of it.
    NotStarted {
        cause: AuditFault,
        refusal: DurableRefusal,
    },
    /// Something else holds the vault.
    Held(RegistrationRefusal),
    NoHistory,
    /// A new history was asked for, and this one can be used.
    RecoveryIsEnough(HistoryId),
    /// The approval given is not `approval`, or none was given.
    Unapproved {
        replaced: Box<ReplacedHistory>,
        approval: String,
        given: bool,
    },
}

/// What a catch-up did.
#[derive(Default)]
pub(crate) struct CaughtUp {
    pub(super) saved: u64,
    pub(super) settled: u64,
    /// The outcomes of changes this host recorded and the history has no
    /// record of.
    pub(super) missing: Vec<Owed>,
}

/// While it stands, uses of the history pass what is remembered against it.
/// Dropped without [`Recovering::done`], it closes the history with its files
/// as they stand, and the refusal is in force again.
struct Recovering<'h> {
    histories: &'h AuditHistories,
    history: &'h HistoryId,
}

impl<'h> Recovering<'h> {
    fn begin(histories: &'h AuditHistories, history: &'h HistoryId) -> Self {
        let slot = histories.slot(history);
        let mut held = lock(&slot);
        held.recovering = true;
        held.recoveries += 1;
        drop(held);
        Recovering { histories, history }
    }

    /// The refusal is cleared, so the history closes as any does.
    fn done(self) {
        lock(&self.histories.slot(self.history)).close();
    }
}

impl Drop for Recovering<'_> {
    fn drop(&mut self) {
        let slot = self.histories.slot(self.history);
        let mut held = lock(&slot);
        held.recovering = false;
        if let Some(open) = held.open.take() {
            open.abandon();
        }
    }
}

impl AuditHistories {
    /// Make the history of `registration` usable again. `claim` answers a hold
    /// on the vault that keeps every other process's writes away, and is
    /// taken only for the part that writes.
    pub(crate) fn recover<C>(
        &self,
        registration: &Registration,
        look: Look<'_>,
        claim: impl FnOnce() -> Result<C, RegistrationRefusal>,
    ) -> Result<VaultRecoverAuditReport, Unrecovered> {
        let name = &registration.name;
        let _turn = self.recovery_turn(name)?;
        let history = self.history_to_recover(registration)?;
        self.stop_expiring(&history);
        let refused = |refusal: DurableRefusal| {
            let _ = self.noting::<()>(name, || Err(refusal.clone().into()));
            Unrecovered::Refused {
                history: Some(history.clone()),
                refusal,
                new_asked_for: false,
            }
        };
        let cause = self.last_refused_for(name, &history);
        let checked = self.check(&history).map_err(|refusal| {
            // Remembered, so no write tries it before the next recovery.
            let _ = self.remember(&history, &refusal);
            refused(refusal)
        })?;
        stop_at("checked");
        // Not before the check, which can be long: an attach and every change
        // of a registration wait for it.
        let _claim = claim().map_err(Unrecovered::Held)?;
        if self.history_to_recover(registration)? != history {
            return Err(refused(super::another_history_named(name)));
        }
        let recovering = Recovering::begin(self, &history);
        let mut done = CaughtUp::default();
        let saved = self.save_recovery(&history, look, cause, checked.log_missing, &mut done);
        if let Err(refusal) = saved {
            // What this host knows and the history lacks is still known.
            self.owe_again(&history, done.missing);
            let _ = self.remember(&history, &refusal);
            drop(recovering);
            return Err(refused(refusal));
        }
        recovering.done();
        lock(&self.refusing).remove(name);
        let work = RecoveryWork {
            cause,
            saved: done.saved,
            settled: done.settled,
            log_missing: checked.log_missing,
            missing_records: done.missing.into_iter().map(|owed| owed.id).collect(),
        };
        Ok(VaultRecoverAuditReport::recovered(
            name.clone(),
            history,
            work,
        ))
    }

    /// Keep what a catch-up took from this host and could not save.
    pub(super) fn owe_again(&self, history: &HistoryId, missing: Vec<Owed>) {
        for missing in missing.into_iter().rev() {
            lock(&self.slot(history)).changes.owed.push_front(missing);
        }
    }

    fn save_recovery(
        &self,
        history: &HistoryId,
        look: Look<'_>,
        cause: Option<AuditFault>,
        log_missing: bool,
        done: &mut CaughtUp,
    ) -> Result<(), DurableRefusal> {
        self.catch_up_into(history, look, done)
            .map_err(|error| refusal_of(&error))?;
        stop_at("caught-up");
        let mark = Mark::Recovery {
            cause,
            log_missing,
            unsaved: known(&done.missing),
        };
        self.with(history, |open| open.mark(SystemTime::now(), &mark))
            .map_err(|error| refusal_of(&error))?;
        stop_at("marked");
        self.forget_refusal(history)?;
        stop_at("cleared");
        Ok(())
    }

    /// Start a new history for `registration` in place of one that is damaged
    /// or lost, where `approve` is the token for exactly that. `claim` is as
    /// [`AuditHistories::recover`] takes it.
    pub(crate) fn start_new<C>(
        &self,
        registration: &Registration,
        approve: Option<&str>,
        claim: impl FnOnce() -> Result<C, RegistrationRefusal>,
    ) -> Result<VaultRecoverAuditReport, Unrecovered> {
        let name = &registration.name;
        let _turn = self.recovery_turn(name)?;
        let earlier = self.history_to_recover(registration)?;
        self.stop_expiring(&earlier);
        let refused = |refusal: DurableRefusal| Unrecovered::Refused {
            history: Some(earlier.clone()),
            refusal,
            new_asked_for: true,
        };
        let refusal = match self.check(&earlier) {
            Ok(_) => return Err(Unrecovered::RecoveryIsEnough(earlier)),
            Err(refusal) => refusal,
        };
        let cause = fault(&refusal);
        if !matches!(cause, AuditFault::Damaged | AuditFault::Lost) {
            return Err(refused(refusal));
        }
        // As a recovery does. Where that is refused, this process refuses the
        // history all the same, and the approval asks for it again.
        let _ = self.remember(&earlier, &refusal);
        let not_started = |refusal| Unrecovered::NotStarted { cause, refusal };
        let file = history_file(&self.dirs, &earlier);
        let stamp = || History::stamp_of_the_files(&file).map_err(not_started);
        let read = stamp()?;
        let files = History::files(&file).map_err(not_started)?;
        let directory = self.dirs.history_dir(&earlier);
        let directory = directory.to_string_lossy().into_owned();
        let unsaved = known(&lock(&self.slot(&earlier)).changes.owed);
        let approval = approval(registration, &earlier, cause, &files);
        let replaced = ReplacedHistory::new(
            earlier.clone(),
            (cause, refusal.to_string()),
            (
                directory.clone(),
                files
                    .into_iter()
                    .map(|file| PreservedFile::new(file.name, file.bytes))
                    .collect(),
            ),
            unsaved.iter().map(|known| known.id.clone()).collect(),
        );
        if approve != Some(approval.as_str()) {
            return Err(Unrecovered::Unapproved {
                replaced: Box::new(replaced),
                approval,
                given: approve.is_some(),
            });
        }
        // Not before the reading, which can be long: an attach and every
        // change of a registration wait for it. This host's own changes of
        // the history wait for the turn.
        let _claim = claim().map_err(Unrecovered::Held)?;
        // The approval is for what was read, so nothing may have moved since.
        if self.history_to_recover(registration)? != earlier {
            return Err(not_started(super::another_history_named(name)));
        }
        if read != stamp()? {
            return Err(not_started(DurableRefusal::Environment {
                cause: EnvironmentCause::Busy,
                detail: "the earlier history's files changed while they were read".to_owned(),
            }));
        }
        // Before anything is made, so a stop from here on leaves the vault
        // refused in every later process too.
        self.remember(&earlier, &refusal).map_err(not_started)?;
        stop_at("approved");
        let gap = Mark::Gap {
            earlier: earlier.clone(),
            cause,
            files: directory,
            unsaved,
        };
        let history = self
            .create_after(registration, &gap)
            .map_err(|error| not_started(refusal_of(&error)))?;
        stop_at("created");
        self.rename_history(registration, &earlier, &history)
            .map_err(not_started)?;
        stop_at("named");
        self.release(&earlier);
        lock(&self.refusing).remove(name);
        // The first use takes the registry's change to the disk. Where that is
        // refused the vault has its new history, and its next write asks again.
        let reached = self.noting(name, || self.with(&history, |_| Ok(())));
        lock(&self.slot(&history)).open = None;
        Ok(VaultRecoverAuditReport::started_new(
            name.clone(),
            history,
            reached.is_ok(),
            replaced,
        ))
    }

    fn recovery_turn(&self, name: &VaultName) -> Result<super::turns::Turn<'_>, Unrecovered> {
        self.turns
            .recovery(name)
            .map_err(|_| Unrecovered::Held(RegistrationRefusal::Held(HeldBy::Work)))
    }

    fn history_to_recover(&self, registration: &Registration) -> Result<HistoryId, Unrecovered> {
        self.settings(registration)
            .map_err(|refusal| Unrecovered::Refused {
                history: None,
                refusal,
                new_asked_for: false,
            })?
            .history
            .ok_or(Unrecovered::NoHistory)
    }

    /// Why the vault's writes were refused before this recovery, where that
    /// is known.
    fn last_refused_for(&self, name: &VaultName, history: &HistoryId) -> Option<AuditFault> {
        let remembered = History::remembered_refusal(&history_file(&self.dirs, history));
        match remembered {
            Ok(Some(LastingCause::Damaged)) => Some(AuditFault::Damaged),
            Ok(Some(LastingCause::Lost)) => Some(AuditFault::Lost),
            _ => lock(&self.slot(history))
                .refused
                .as_ref()
                .or(lock(&self.refusing).get(name))
                .map(fault),
        }
    }

    /// Check the whole of `history`, past what is remembered against it, and
    /// change none of its files. Damage and loss found here refuse this
    /// process's writes from then on.
    fn check(&self, history: &HistoryId) -> Result<DurableCheck, DurableRefusal> {
        let slot = self.slot(history);
        let file = history_file(&self.dirs, history);
        let held_open = {
            let mut held = lock(&slot);
            match held.open.as_ref().map(History::stands) {
                None | Some(Ok(true)) => {}
                // Its log is not at its name, so no look at the files finds
                // what it holds: closing folds that in, as the next use would.
                Some(Ok(false)) => held.close(),
                // The files stand and are refused, so they stay as they are.
                Some(Err(_)) => held.open.take().into_iter().for_each(History::abandon),
            }
            held.open.is_some()
        };
        // Without the lock, which a query of this vault takes. The recovery's
        // turn keeps this vault's changes and expiry away. An unregistration
        // takes none: the server runs one change of a vault at a time, and
        // what follows an unregistration follows that.
        let checked = History::check(&file, history, held_open);
        if let Err(refusal) = &checked
            && refusal.lasting().is_some()
        {
            let mut held = lock(&slot);
            if let Some(open) = held.open.take() {
                open.abandon();
            }
            held.refused = Some(refusal.clone());
        }
        checked
    }

    /// Remember damage or a loss that a recovery just found, for every later
    /// process, in place of what was remembered before: the files a person put
    /// back since can be wrong in another way. Nothing of a cause that can pass.
    fn remember(
        &self,
        history: &HistoryId,
        refusal: &DurableRefusal,
    ) -> Result<(), DurableRefusal> {
        match refusal.lasting() {
            None => Ok(()),
            Some(cause) => {
                let file = history_file(&self.dirs, history);
                History::replace_refusal(&file, cause, &refusal.to_string())
            }
        }
    }

    fn create_after(
        &self,
        registration: &Registration,
        gap: &Mark,
    ) -> Result<HistoryId, AuditError> {
        let history = mint_history_id()?;
        // Closed at once: nothing uses it before the registry names it.
        History::create_after_a_gap(
            &history_file(&self.dirs, &history),
            &history,
            (&registration.name, &registration.root),
            SystemTime::now(),
            gap,
        )?;
        Ok(history)
    }

    /// Name `history` in `registration`'s entry in place of `earlier`, and
    /// leave its settings as they stand.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn rename_history(
        &self,
        registration: &Registration,
        earlier: &HistoryId,
        history: &HistoryId,
    ) -> Result<(), DurableRefusal> {
        let named = norn_config::registry::mutate(&self.dirs, |registry| {
            let mut settings = match settings_in(registry, registration) {
                Ok(settings) => settings,
                Err(refusal) => return Ok(Err(refusal)),
            };
            if settings.history.as_ref() != Some(earlier) {
                return Ok(Err(super::another_history_named(&registration.name)));
            }
            if let Err(refusal) = super::demand_unpurged(&history_file(&self.dirs, history)) {
                return Ok(Err(refusal));
            }
            settings.history = Some(history.clone());
            registry.set_audit(&registration.name, settings);
            Ok(Ok(()))
        });
        match named {
            Ok(named) => named,
            // The entry names it, and its first use takes that to the disk.
            Err(norn_config::ConfigError::MutationUnconfirmed { .. }) => Ok(()),
            Err(error) => Err(super::registry_refusal(&error)),
        }
    }
}

fn known<'o>(owed: impl IntoIterator<Item = &'o Owed>) -> Vec<KnownOutcome> {
    owed.into_iter()
        .map(|owed| KnownOutcome {
            id: owed.id.clone(),
            outcome: owed.ending.outcome,
        })
        .collect()
}

/// The approval of one new history: a digest of the vault, every field of its
/// registration, the history that stops, its cause, and the name, size and
/// content of every file in its directory. A change to any of them makes a
/// token given before it stale.
fn approval(
    registration: &Registration,
    history: &HistoryId,
    cause: AuditFault,
    files: &[HistoryFile],
) -> String {
    let mut bound = format!(
        "vault_recover_audit new history\0{}\0{}\0{:?}\0{:?}\0{history}\0{cause}",
        registration.name,
        registration.root.as_path().display(),
        registration.schema_source,
        registration.poll_backend,
    );
    for file in files {
        bound.push_str(&format!(
            "\0{}\0{}\0{}",
            file.name,
            file.bytes,
            file.hash.hex()
        ));
    }
    let digest = norn_fs::ContentHash::of(bound.as_bytes()).to_hex();
    format!("new-history-{}", &digest[..16])
}

impl Unrecovered {
    /// The refusal the client of the vault `name` is answered with.
    pub(crate) fn answer(self, name: &VaultName, dirs: &norn_config::ConfigDirs) -> ErrorEnvelope {
        let command = crate::refusal::recovery_command(name);
        let (message, refused) = match self {
            Unrecovered::Held(refusal) => return refusal.answer(name),
            Unrecovered::Refused {
                history,
                refusal,
                new_asked_for,
            } => {
                let trouble = super::trouble_of(&refusal, history.is_some().then_some(name));
                let placed = history.map(|history| {
                    let directory = dirs.history_dir(&history).to_string_lossy().into_owned();
                    (history, directory)
                });
                let kept = placed.as_ref().map_or_else(String::new, |(_, directory)| {
                    format!(". The history's files stay in {directory}")
                });
                let not_offered = match (new_asked_for, trouble.cause) {
                    (false, _) | (_, AuditFault::Damaged | AuditFault::Lost) => "",
                    _ => " A new history is offered only for one that is damaged or lost.",
                };
                let message = format!(
                    "the audit history of `{name}` cannot be used, so writes to the vault stay \
                     refused: {refusal}{kept}.{not_offered} To correct it, {}",
                    trouble.remedy
                );
                (message, AuditRecoveryRefusal::unusable(trouble, placed))
            }
            Unrecovered::NotStarted { cause, refusal } => {
                let trouble = super::trouble_of(&refusal, None);
                let message = format!(
                    "a new audit history of `{name}` could not be started: {refusal}. The vault \
                     keeps its earlier one, which is {cause}, and writes to the vault stay \
                     refused. To correct it, {}. The same approval holds while nothing it covers \
                     changes",
                    trouble.remedy
                );
                (message, AuditRecoveryRefusal::unusable(trouble, None))
            }
            Unrecovered::NoHistory => (
                format!(
                    "`{name}` has no audit history yet, so there is none to recover: its next \
                     change makes one"
                ),
                AuditRecoveryRefusal::no_history(),
            ),
            Unrecovered::RecoveryIsEnough(history) => (
                format!(
                    "the audit history of `{name}` can be used, so no new one was started. If the \
                     vault's writes are refused, run `{command}`"
                ),
                AuditRecoveryRefusal::recovery_is_enough(history),
            ),
            Unrecovered::Unapproved {
                replaced,
                approval,
                given,
            } => {
                let why = if given {
                    "the approval given does not match what stands now, so nothing changed"
                } else {
                    "nothing changed"
                };
                let files = match replaced.files.len() {
                    0 => "no file of it is left".to_owned(),
                    1 => "its 1 file stays".to_owned(),
                    many => format!("its {many} files stay"),
                };
                let message = format!(
                    "{why}. A new history would take the place of history {} of `{name}` ({}): \
                     {files} in {}, and the vault's records start over. If there is a backup of \
                     that directory, put it back and recover instead. To approve exactly this, \
                     run `{command} --start-new --approve {approval}`",
                    replaced.history, replaced.detail, replaced.directory
                );
                let refused = if given {
                    AuditRecoveryRefusal::approval_stale(*replaced, approval)
                } else {
                    AuditRecoveryRefusal::new_history_unapproved(*replaced, approval)
                };
                (message, refused)
            }
        };
        ErrorEnvelope::new(
            message,
            ErrorDetail::audit_recovery_refused(name.clone(), refused),
        )
    }
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
pub(super) mod tests;
