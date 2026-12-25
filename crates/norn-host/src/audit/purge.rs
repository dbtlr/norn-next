//! Deleting one archive for good, on its own approval (`docs/audit.md`,
//! "Reading the history").
//!
//! | A purge that stops | leaves |
//! |---|---|
//! | before the mark is on the disk | the archive as it was |
//! | before the last file is gone | an archive nothing shows or reads, and the mark |
//! | before the mark is gone | the mark alone |
//!
//! From the mark on it needs no approval again: the same request finishes it,
//! and so does the first pass of a host that starts
//! ([`AuditHistories::finish_purges`]).
//!
//! **That no registration names the history is asked inside the registry
//! file's lock**, where the mark is made, since a history exists for a moment
//! before its registration names it. The write that is about to name one looks
//! for the mark under the same lock.

use std::time::SystemTime;

use norn_config::registry::{HistoryId, Registry};
use norn_store::audit::{DurableRefusal, History};
use norn_wire::{
    ArchiveFile, ArchiveToPurge, AuditPurgeParams, AuditPurgeRefusal, AuditPurgeReport,
    ErrorDetail, ErrorEnvelope,
};

use super::archive::{as_shown, naming, unknown_which_are_live};
use super::{AuditHistories, fault, history_file, lock, stop_at};

/// What a purge may go on to delete.
enum Marked {
    /// This request's approval is on the disk.
    Now(ArchiveToPurge),
    /// An earlier one's was.
    Earlier,
}

impl AuditHistories {
    /// Delete the archive `params` names, where it approves exactly that.
    /// Nothing outside the archive's own names is touched, and no reader of it
    /// is waited for.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    pub(crate) fn purge(
        &self,
        params: &AuditPurgeParams,
    ) -> Result<AuditPurgeReport, ErrorEnvelope> {
        let history = &params.history;
        // An archive that must be read whole is read here, since the approval
        // is judged inside the registry file's lock.
        let _ = self.summary(history, SystemTime::now());
        let judge = |registry: &Registry| self.mark_approved(registry, params);
        let judged = match params.approve {
            Some(_) => norn_config::registry::mutate(&self.dirs, |registry| Ok(judge(registry))),
            // It changes nothing, so it takes no lock either.
            None => norn_config::registry::read(&self.dirs).map(|registry| judge(&registry)),
        };
        let marked = judged
            .map_err(|error| unknown_which_are_live(&error))?
            .map_err(|refused| answer(history, *refused))?;
        stop_at("purge-marked");
        self.stop_expiring(history);
        self.delete_marked(history)
            .map_err(|refusal| answer(history, failed(&refusal, true)))?;
        Ok(match marked {
            Marked::Now(deleted) => AuditPurgeReport::purged(deleted),
            Marked::Earlier => AuditPurgeReport::finished(history.clone()),
        })
    }

    /// Mark the archive as purged where `params` approves it as it stands.
    fn mark_approved(
        &self,
        registry: &Registry,
        params: &AuditPurgeParams,
    ) -> Result<Marked, Box<AuditPurgeRefusal>> {
        let history = &params.history;
        let file = history_file(&self.dirs, history);
        let vaults = naming(registry, history);
        if !vaults.is_empty() {
            return Err(AuditPurgeRefusal::live(vaults).into());
        }
        let untouched = |refusal: DurableRefusal| Box::new(failed(&refusal, false));
        if History::is_purged(&file).map_err(untouched)? {
            return Ok(Marked::Earlier);
        }
        let (would_delete, approval) = self
            .to_purge(history)
            .map_err(untouched)?
            .ok_or_else(AuditPurgeRefusal::unknown)?;
        match &params.approve {
            None => Err(AuditPurgeRefusal::unapproved(would_delete, approval).into()),
            Some(given) if *given != approval => {
                Err(AuditPurgeRefusal::approval_stale(would_delete, approval).into())
            }
            Some(_) => {
                History::mark_purged(&file).map_err(|refusal| {
                    failed(&refusal, History::is_purged(&file).unwrap_or(false))
                })?;
                Ok(Marked::Now(would_delete))
            }
        }
    }

    /// The archive `history` as a purge would delete it, and the token that
    /// approves that. `None` where nothing of it is on the disk.
    ///
    /// **What the token binds.** For an archive that can be read: its ID, the
    /// vault's last name and root, the limit saved in it, when it was made,
    /// and the last place its order gave out. None of these changes while it
    /// is an archive, so a record that expires meanwhile leaves the token
    /// good. For one that cannot be read, the cause and the name and size of
    /// each file. For both, any file whose name is not one that SQLite gives
    /// this database's own.
    #[allow(clippy::type_complexity)] // The archive beside its token.
    fn to_purge(
        &self,
        history: &HistoryId,
    ) -> Result<Option<(ArchiveToPurge, String)>, DurableRefusal> {
        let file = history_file(&self.dirs, history);
        let files = History::files_left(&file)?;
        // A create that stopped can leave its directory empty.
        if files.is_empty() && !History::ids_under(&self.dirs.audit_dir())?.contains(history) {
            return Ok(None);
        }
        let directory = self.dirs.history_dir(history);
        let mut bound = format!("audit_purge\0{history}\0{}", directory.display());
        let database = file.file_name().unwrap_or_default().to_string_lossy();
        let own = ["", "-wal", "-shm", "-journal"].map(|suffix| format!("{database}{suffix}"));
        let told = self.summary(history, SystemTime::now());
        bound.push_str(&match &told {
            Ok(summary) => format!(
                "\0{}\0{}\0{:?}\0{}\0{}",
                summary.vault,
                summary.root.as_path().display(),
                summary.max_age,
                summary.created_ms,
                summary.last_position,
            ),
            Err(refusal) => format!("\0{}", fault(refusal)),
        });
        for left in &files {
            // A readable database changes size as its records expire.
            if !(told.is_ok() && own.contains(&left.name)) {
                bound.push_str(&format!("\0{}\0{}", left.name, left.bytes));
            }
        }
        let digest = norn_fs::ContentHash::of(bound.as_bytes()).to_hex();
        let files = files
            .into_iter()
            .map(|left| ArchiveFile::new(left.name, left.bytes))
            .collect();
        Ok(Some((
            ArchiveToPurge::new(
                as_shown(history.clone(), &told),
                directory.to_string_lossy(),
                files,
            ),
            format!("purge-{}", &digest[..16]),
        )))
    }

    /// Finish every purge an earlier process left. One whose history a
    /// registration names by now is left alone, and so is one that refuses,
    /// until the next pass.
    pub(super) fn finish_purges(&self, registry: &Registry) {
        let left = History::purges_left(&self.dirs.audit_dir()).unwrap_or_default();
        for history in left {
            if naming(registry, &history).is_empty() {
                let _ = self.delete_marked(&history);
            }
        }
    }

    /// Delete the files of `history`, which is marked. This process lets go of
    /// them first, so their content leaves the disk with their names.
    fn delete_marked(&self, history: &HistoryId) -> Result<(), DurableRefusal> {
        let slot = lock(&self.held).remove(history);
        if let Some(open) = slot.and_then(|slot| lock(&slot).open.take()) {
            open.abandon();
        }
        History::finish_purge(&history_file(&self.dirs, history), |step| match step {
            "directory" => stop_at("purge-directory"),
            "beside" => stop_at("purge-beside"),
            _ => stop_at("purge-done"),
        })
    }
}

fn failed(refusal: &DurableRefusal, begun: bool) -> AuditPurgeRefusal {
    AuditPurgeRefusal::failed(fault(refusal), refusal.to_string(), begun)
}

/// The refusal the client is answered with.
fn answer(history: &HistoryId, refused: AuditPurgeRefusal) -> ErrorEnvelope {
    let command = format!("norn audit purge {history}");
    let message = match &refused {
        AuditPurgeRefusal::Unknown { .. } => format!(
            "there is no archived audit history {history}. `norn audit archives` lists those \
             there are"
        ),
        AuditPurgeRefusal::Live { vaults, .. } => {
            let vaults: Vec<_> = vaults.iter().map(|name| format!("`{name}`")).collect();
            format!(
                "history {history} is in use by {}, so it is no archive and nothing was deleted",
                vaults.join(" and ")
            )
        }
        AuditPurgeRefusal::Unapproved { approval, .. } => format!(
            "nothing was deleted. A purge deletes history {history} for good: no backup of it is \
             made, and nothing can build it again. To approve exactly this, run `{command} \
             --approve {approval}`"
        ),
        AuditPurgeRefusal::ApprovalStale { approval, .. } => format!(
            "the approval given is not this archive's as it stands now, so nothing was deleted. \
             To approve exactly this, run `{command} --approve {approval}`"
        ),
        AuditPurgeRefusal::Failed { detail, begun, .. } => match begun {
            true => format!(
                "history {history} is purged and hidden, and some of its files are not deleted \
                 yet: {detail}. Correct the cause and run `{command}` again"
            ),
            false => format!("nothing of history {history} was deleted: {detail}"),
        },
        _ => format!("history {history} was not purged"),
    };
    ErrorEnvelope::new(
        message,
        ErrorDetail::audit_purge_refused(history.clone(), refused),
    )
}

#[cfg(test)]
#[path = "purge_tests.rs"]
mod tests;
