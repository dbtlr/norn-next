//! A history whose registration goes: what is saved in it first, and the list
//! of those that no registration names (`docs/audit.md`, "Unregister, reuse
//! and move").
//!
//! | An unregistration that stops | leaves |
//! |---|---|
//! | before the outcomes are saved | everything as it was |
//! | before the archive's facts are saved | the outcomes saved, and the vault registered |
//! | before the registry file is written | the facts saved too, and the vault registered |
//! | after | the archive |
//!
//! It can be asked for again from each. A registered vault goes by the
//! registry's settings, whatever is saved in its history, and the next change
//! of those settings takes a saved limit back.

use std::collections::BTreeSet;
use std::time::SystemTime;

use norn_config::registry::{HistoryId, Registry};
use norn_store::audit::{Absence, ArchiveSummary, DurableRefusal, History};
use norn_wire::{
    ArchivedHistory, ArchivedRecords, AuditArchive, AuditArchivesParams, AuditArchivesReport,
    ErrorDetail, ErrorEnvelope, ReadFailure, RecordId, VaultName,
};

use super::recovery::CaughtUp;
use super::{
    AuditHistories, Look, Owed, fault, history_file, lock, refusal_of, refuse_shared, stop_at,
};
use crate::Registration;

impl AuditHistories {
    /// Save in the history of `registration` what it must still say as an
    /// archive, before `registry` stops naming it: every outcome this host
    /// knows, what is seen now of each record still pending, the vault's name
    /// and root, and the age limit in force.
    ///
    /// The answer is the archive it becomes, or `None` where there is none:
    /// the vault has no history, or another registration goes on naming it.
    /// **A refusal for a cause that can pass is the error, and the
    /// registration must stay.** Any other cause does not hold it, and the
    /// answer says what was not saved.
    pub(crate) fn archive(
        &self,
        registry: &Registry,
        registration: &Registration,
        look: Look<'_>,
    ) -> Result<Option<ArchivedHistory>, DurableRefusal> {
        let name = &registration.name;
        let Some(settings) = registry.audit(name) else {
            return Ok(None);
        };
        let Some(history) = settings.history else {
            return Ok(None);
        };
        if refuse_shared(registry, name).is_err() {
            return Ok(None);
        }
        let limit = settings.max_age_days;
        let mut done = CaughtUp::default();
        let saved = self.noting(name, || {
            self.catch_up_into(&history, look, &mut done)?;
            stop_at("unregister-caught-up");
            self.with(&history, |open| {
                open.archive(name, &registration.root, limit)
            })
        });
        let Err(error) = saved else {
            self.expiry.archived(&history);
            stop_at("unregister-saved");
            let archived = ArchivedHistory::saved(history, limit);
            return Ok(Some(archived.lacking(ids(&done.missing))));
        };
        let refusal = refusal_of(&error);
        if fault(&refusal).can_pass() {
            self.owe_again(&history, done.missing);
            return Err(refusal);
        }
        let mut lacking = ids(&done.missing);
        lacking.extend(ids(&lock(&self.slot(&history)).changes.owed));
        let archived = ArchivedHistory::as_it_stands(history, fault(&refusal), refusal.to_string());
        Ok(Some(archived.lacking(lacking)))
    }

    /// Settle what is pending in the history of `registration` before
    /// [`AuditHistories::archive`] does, which runs under the registry file's
    /// lock: another vault's first write waits for that, and a change of many
    /// files takes long to read. What refuses here is met again there.
    pub(crate) fn settle_ahead(&self, registration: &Registration, look: Look<'_>) {
        let settings = self.settings(registration).ok();
        if let Some(history) = settings.and_then(|settings| settings.history) {
            let mut done = CaughtUp::default();
            let _ = self.catch_up_into(&history, look, &mut done);
            self.owe_again(&history, done.missing);
        }
    }

    /// One page of the histories no registration names. It changes no file.
    ///
    /// Only the archives of the page are looked into, each by its indexes. The
    /// names of all of them are listed for every page.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    pub(crate) fn archives(
        &self,
        params: &AuditArchivesParams,
    ) -> Result<AuditArchivesReport, ErrorEnvelope> {
        let limit =
            norn_store::page_limit(params.limit).map_err(crate::refusal::page_limit_refusal)?;
        // The histories first: one that is made meanwhile is named by the time
        // the registry is read, or is an unused one.
        let on_disk = History::ids_under(&self.dirs.audit_dir()).map_err(|refusal| {
            ErrorEnvelope::new(
                format!("the archived histories could not be listed: {refusal}"),
                ErrorDetail::read_failed(ReadFailure::statement(), refusal.to_string()),
            )
        })?;
        let registry = norn_config::registry::read(&self.dirs)
            .map_err(|error| unknown_which_are_live(&error))?;
        let live: BTreeSet<&HistoryId> = registry.histories().map(|(_, named)| named).collect();
        let mut left = on_disk
            .into_iter()
            .filter(|history| !live.contains(history))
            .filter(|history| params.after.as_ref().is_none_or(|after| history > after))
            .peekable();
        let page: Vec<HistoryId> = left.by_ref().take(limit).collect();
        let next = left.peek().and(page.last()).cloned();
        let archives = self.shown(page, SystemTime::now());
        Ok(AuditArchivesReport::new(archives, next))
    }

    /// What `history` says of itself.
    pub(super) fn summary(
        &self,
        history: &HistoryId,
        now: SystemTime,
    ) -> Result<ArchiveSummary, DurableRefusal> {
        let slot = self.slot(history);
        let held = lock(&slot);
        self.summary_of_held(&held, history, now)
    }

    /// [`AuditHistories::summary`], for a caller that has the history's lock.
    ///
    /// **It migrates nothing**: a list and a purge tell of an older format as
    /// it stands.
    pub(super) fn summary_of_held(
        &self,
        _held: &super::Held,
        history: &HistoryId,
        now: SystemTime,
    ) -> Result<ArchiveSummary, DurableRefusal> {
        let found_whole = self.judged_if_remembered(history)?;
        let file = history_file(&self.dirs, history);
        History::archive_summary(&file, history, found_whole, now)
    }

    /// Whether something is remembered against the archive `history` and all of
    /// it was found whole since, or the refusal of one that is not. The caller
    /// holds the history's lock.
    pub(super) fn judged_if_remembered(&self, history: &HistoryId) -> Result<bool, DurableRefusal> {
        let file = history_file(&self.dirs, history);
        let remembered = History::remembered_refusal(&file)?.is_some();
        if remembered {
            self.judge_remembered(history)?;
        }
        Ok(remembered)
    }

    /// Whether the archive `history` is whole, though it was found damaged or
    /// lost before. No recovery reaches an archive, so a backup put back is
    /// told by reading all of it, as the installation check does
    /// ([`super::judge_archive`]). The answer stands for as long as the files
    /// do, so this can take seconds once. The caller holds the history's lock.
    fn judge_remembered(&self, history: &HistoryId) -> Result<(), DurableRefusal> {
        let stamp = History::stamp_of_the_files(&history_file(&self.dirs, history))?;
        if let Some((of, found)) = lock(&self.judged).get(history)
            && *of == stamp
        {
            return found.clone();
        }
        let found = super::judge_archive(&self.dirs, history).map(|_| ());
        // What can pass is asked again.
        if found
            .as_ref()
            .err()
            .is_none_or(|refusal| refusal.lasting().is_some())
        {
            lock(&self.judged).insert(history.clone(), (stamp, found.clone()));
        }
        found
    }

    /// The archives of `page` as they are shown at `now`, without those whose
    /// look meets a purge's mark and those a purge has deleted since they were
    /// listed. One that was judged damaged before is shown from that judgment
    /// until its files change, though a purge of it has begun.
    ///
    /// A purge that finished leaves nothing that tells it from a loss. So where
    /// a look found nothing, the archives are listed once more after the last
    /// look, and one that is not among them is gone. One that was lost while the
    /// audit directory stands has its own directory or a file beside it, and is
    /// shown. Where the whole audit directory goes meanwhile, its archives are
    /// left out, as they are from every list asked for after that.
    pub(super) fn shown(&self, page: Vec<HistoryId>, now: SystemTime) -> Vec<AuditArchive> {
        let told: Vec<_> = page
            .into_iter()
            .map(|history| {
                let told = self.summary(&history, now);
                (history, told)
            })
            .collect();
        let still = told
            .iter()
            .any(|(_, told)| matches!(told, Err(DurableRefusal::Absent(_))))
            .then(|| History::ids_under(&self.dirs.audit_dir()).ok())
            .flatten();
        told.into_iter()
            .filter(|(history, told)| match told {
                Err(DurableRefusal::Absent(Absence::Purged)) => false,
                Err(DurableRefusal::Absent(_)) => {
                    still.as_ref().is_none_or(|still| still.contains(history))
                }
                _ => true,
            })
            .map(|(history, told)| as_shown(history, &told))
            .collect()
    }
}

/// The archive `history`, where `told` is what it says of itself.
pub(super) fn as_shown(
    history: HistoryId,
    told: &Result<ArchiveSummary, DurableRefusal>,
) -> AuditArchive {
    match told {
        Ok(summary) => AuditArchive::readable(
            history,
            (summary.vault.clone(), summary.root.clone()),
            ArchivedRecords {
                count: summary.records,
                started_unix_ms: summary.started_ms,
            },
            summary.max_age,
        ),
        Err(refusal) => AuditArchive::unreadable(history, fault(refusal), refusal.to_string()),
    }
}

/// The registry file did not answer, so no history can be called an archive.
pub(super) fn unknown_which_are_live(error: &norn_config::ConfigError) -> ErrorEnvelope {
    let told = crate::refusal::config_refusal_told(error);
    ErrorEnvelope::new(
        format!(
            "which audit histories are archives is not known, because the registry file did not \
             answer: {told}"
        ),
        ErrorDetail::registry_unwritable(told),
    )
}

/// The registrations of `registry` that name `history`.
pub(super) fn naming(registry: &Registry, history: &HistoryId) -> Vec<VaultName> {
    registry
        .histories()
        .filter(|(_, named)| *named == history)
        .map(|(name, _)| name.clone())
        .collect()
}

/// The records of `owed` that were saved as pending.
fn ids<'o>(owed: impl IntoIterator<Item = &'o Owed>) -> Vec<RecordId> {
    owed.into_iter()
        .filter(|owed| owed.begun)
        .map(|owed| owed.id.clone())
        .collect()
}
