//! Reading a history for a query, and which one a request may read
//! (`docs/audit.md`, "Reading the history").
//!
//! It needs no index and no entry's attachment, so it answers for a vault that
//! is still being built, that is parked or whose writes are refused.
//!
//! # What keeps a read and a write apart
//!
//! | The history | How it is read | Who waits |
//! |---|---|---|
//! | is a vault's, and can be opened | beside this host's open handle, joining the log | nobody |
//! | is a vault's, and refuses to be opened | at rest, under its lock | a write, which the same cause refuses |
//! | is an archive | at rest, under its lock | a purge of it, the archive list, and another read of it |
//! | is an archive of an older format | the same, once it is migrated under that lock | the same |
//!
//! Each of those waits for one look, which is a page or a part of an export. A
//! batch of an archive's expiry does not: it comes back later. Nobody waits for
//! a look while holding the registry file's lock, which other vaults' first
//! writes need.
//!
//! A read at rest takes no lock of the database's, so a writer beside it could
//! hand it changed pages. That is why the history's own lock is held for each
//! such look, and never from one page to the next. The one writer that an
//! archive meets beside its expiry is the migration to this build's format,
//! which the first read of its records runs, whole or not at all
//! ([`History::migrate_archive`]).
//!
//! **A look beside the open handle that meets damage has later writes
//! refused**, as a write that met it would: it has joined the log and reads one
//! snapshot, so what it met is in the files. No other look does. One at rest
//! can meet pages that change under it, and an archive takes no records.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use jiff::tz::TimeZone;
use norn_config::registry::{AuditMaxAge, HistoryId, Registry};
use norn_store::audit::{
    Absence, AgeCutoff, DurableRefusal, History, Order, Reader, Selected, Span, Targets, TextBudget,
};
use norn_wire::{
    AuditEntry, AuditFault, AuditParams, AuditReadRefusal, AuditReport, AuditSelection, Cursor,
    CursorKey, ErrorDetail, ErrorEnvelope, PagedRows, Snapshot, VaultName,
};

use super::archive::{naming, unknown_which_are_live};
use super::{AuditHistories, fault, history_file, lock, moment};
use crate::Registration;

/// The targets of one record a list shows.
const LISTED_TARGETS: usize = 20;

/// The folders a record made that a list shows, and as many that it removed.
const LISTED_FOLDERS: usize = 20;

/// The targets shown of a record that is named.
const NAMED_TARGETS: usize = 1_000;

/// The looks beside an open handle that a write may end before one is taken
/// under the history's lock.
const LOOKS: usize = 3;

/// A history a request may read.
pub(super) struct Readable {
    pub(super) history: HistoryId,
    /// The vault it is asked for by, or `None` for an archive.
    pub(super) vault: Option<VaultName>,
    /// The vault's age limit. An archive's is saved in it.
    limit: Option<AuditMaxAge>,
}

impl Readable {
    /// The age limit that governs the history `reader` reads.
    pub(super) fn limit(&self, reader: &Reader<'_>) -> Result<Option<AuditMaxAge>, DurableRefusal> {
        match &self.vault {
            Some(_) => Ok(self.limit),
            None => reader.told().map(|told| told.max_age),
        }
    }
}

impl AuditHistories {
    /// One page of the records and marks `params` selects, newest first.
    /// `registration` is the vault it names, where it names one.
    pub(crate) fn query(
        &self,
        registration: Option<&Registration>,
        params: &AuditParams,
    ) -> Result<AuditReport, ErrorEnvelope> {
        let limit =
            norn_store::page_limit(params.limit).map_err(crate::refusal::page_limit_refusal)?;
        let asked = selected(&params.selection);
        let Some(readable) = self.readable(registration, &params.selection)? else {
            return match &params.after {
                Some(cursor) => Err(another_querys(cursor)),
                None => Ok(AuditReport::new(None, Vec::new(), None)),
            };
        };
        let history = &readable.history;
        let digest = digest(&asked);
        let through = match &params.after {
            None => i64::MAX,
            Some(cursor) => stopped_at(cursor, history, &digest)? - 1,
        };
        let now = SystemTime::now();
        let read = self.read_once(&readable, |reader| {
            let cutoff = AgeCutoff::of(readable.limit(reader)?, now);
            let span = Span { after: 0, through };
            let mut found =
                reader.positions(&asked, cutoff, span, Order::NewestFirst, limit + 1)?;
            let more = found.len() > limit;
            found.truncate(limit);
            let entries = shown(reader, &found, &asked)?;
            Ok((entries, found.last().copied().filter(|_| more)))
        });
        let (entries, stopped) = read.map_err(|refusal| self.unread(&readable, &refusal))?;
        let next = stopped.map(|position| {
            Cursor::new(
                Snapshot::new(history.as_str(), 0, None, None),
                CursorKey::audit_entry(digest, position.unsigned_abs()),
            )
        });
        Ok(AuditReport::new(Some(history.clone()), entries, next))
    }

    /// The history `selection` names, or `None` for a vault that has none yet.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    pub(super) fn readable(
        &self,
        registration: Option<&Registration>,
        selection: &AuditSelection,
    ) -> Result<Option<Readable>, ErrorEnvelope> {
        if let Some(registration) = registration {
            let settings = self.settings(registration).map_err(|refusal| {
                let vault = registration.name.clone();
                let refused = AuditReadRefusal::unreadable(
                    Some(vault.clone()),
                    None,
                    fault(&refusal),
                    refusal.to_string(),
                );
                refused_as(
                    format!("the audit history of `{vault}` was not read: {refusal}"),
                    refused,
                )
            })?;
            return Ok(settings.history.map(|history| Readable {
                history,
                vault: Some(registration.name.clone()),
                limit: settings.max_age_days,
            }));
        }
        let Some(history) = selection.history.clone() else {
            unreachable!("a selection names a vault or an archive");
        };
        let registry = norn_config::registry::read(&self.dirs)
            .map_err(|error| unknown_which_are_live(&error))?;
        let archive = readable_now(&registry, history);
        if let Some(vault) = &archive.vault {
            let vaults = naming(&registry, &archive.history);
            return Err(refused_as(
                format!(
                    "history {} is in use by `{vault}`, so it is no archive. Read it by its vault, \
                     as `norn audit --vault {vault}` does",
                    archive.history
                ),
                AuditReadRefusal::live(archive.history, vaults),
            ));
        }
        if self.is_gone(&archive.history) {
            return Err(no_archive(archive.history));
        }
        Ok(Some(archive))
    }

    /// Read `readable` in one look.
    pub(super) fn read_once<T>(
        &self,
        readable: &Readable,
        mut read: impl FnMut(&Reader<'_>) -> Result<T, DurableRefusal>,
    ) -> Result<T, DurableRefusal> {
        match &readable.vault {
            Some(vault) => self.look_beside_writers(vault, &readable.history, &mut read),
            None => self.look_at_archive(&readable.history, &mut read),
        }
    }

    /// Read the archive `history` in one look, under its lock: the one place
    /// that decides whether an archive may be read. One that something is
    /// remembered against is read whole first, once for as long as its files
    /// stand.
    ///
    /// **One of an older format is migrated first**, under the same lock. So of
    /// two readers one migrates it and the other finds it done, a purge of it
    /// begins before that or after it, and an expiry, which opens the archive
    /// under this lock too, has either migrated it itself or finds it done.
    fn look_at_archive<T>(
        &self,
        history: &HistoryId,
        mut read: impl FnMut(&Reader<'_>) -> Result<T, DurableRefusal>,
    ) -> Result<T, DurableRefusal> {
        let slot = self.slot(history);
        let _held = lock(&slot);
        let found_whole = self.judged_if_remembered(history)?;
        let file = history_file(&self.dirs, history);
        match History::read_archive(&file, history, found_whole, &mut read) {
            Err(DurableRefusal::Older { .. }) => {
                History::migrate_archive(&file, history, found_whole)?;
                History::read_archive(&file, history, found_whole, read)
            }
            answer => answer,
        }
    }

    /// Read the history `history` of `vault` in one look, and make no write
    /// wait that could succeed.
    ///
    /// The handle is opened first where it is not open, which migrates an older
    /// format as any use does. It stands until the look has joined the log. One
    /// opened for a look is closed after the last look beside it.
    /// A recovery that runs relies on which handles are open, so nothing is
    /// opened or closed beside one.
    fn look_beside_writers<T>(
        &self,
        vault: &VaultName,
        history: &HistoryId,
        mut read: impl FnMut(&Reader<'_>) -> Result<T, DurableRefusal>,
    ) -> Result<T, DurableRefusal> {
        let file = history_file(&self.dirs, history);
        let mut met = None;
        for _ in 0..LOOKS {
            let slot = self.slot(history);
            let mut held = lock(&slot);
            held.opened_in_passing |= held.open.is_none();
            if self.turns.recovering(vault) {
                break;
            }
            let recoveries = held.recoveries;
            if let Err(error) = self.reach(history, &mut held).map(|_| ()) {
                let refusal = super::refusal_of(&error);
                self.remember_if_lasting(history, &mut held, &refusal);
                match refusal.lasting() {
                    Some(_) => return Err(refusal),
                    None => met = Some(refusal),
                }
                break;
            }
            // So that a handle left open is closed once the vault rests.
            held.vault = Some(vault.clone());
            let reading = Arc::clone(&held.reading);
            let beside = reading.read().unwrap_or_else(PoisonError::into_inner);
            let mut held = Some(held);
            let answer = History::read_at_rest(&file, history, |reader| {
                held.take();
                super::stop_at("reading");
                read(reader)
            });
            drop(held);
            drop(beside);
            if let Err(refusal) = &answer {
                self.remember_what_a_look_met(vault, history, (&slot, recoveries), refusal);
            }
            self.close_unused(vault, history);
            // A write that began meanwhile can end a look that had not joined
            // its log. The next look does.
            if !matches!(&answer, Err(refusal) if fault(refusal) == AuditFault::Busy) {
                return answer;
            }
        }
        // What refuses the handle refuses a write too, and a recovery holds
        // every write back, so the lock holds none back that could go on.
        let slot = self.slot(history);
        let _held = lock(&slot);
        match (History::read_at_rest(&file, history, read), met) {
            // What kept it from being migrated is what there is to correct.
            (Err(DurableRefusal::Older { .. }), Some(met)) => Err(met),
            (answer, _) => answer,
        }
    }

    /// Refuse later writes for the damage or the loss a look beside the open
    /// handle met. It read one snapshot, so what it met is in the files.
    ///
    /// A recovery that has begun since reads the whole history and decides. A
    /// history let go of since is no longer the vault's.
    fn remember_what_a_look_met(
        &self,
        vault: &VaultName,
        history: &HistoryId,
        (slot, recoveries): (&Arc<Mutex<super::Held>>, u64),
        refusal: &DurableRefusal,
    ) {
        let now = lock(&self.held).get(history).cloned();
        let kept = now.is_some_and(|now| Arc::ptr_eq(&now, slot));
        if refusal.lasting().is_none() || !kept {
            return;
        }
        let mut held = lock(slot);
        if !self.turns.recovering(vault) && held.recoveries == recoveries {
            self.remember_if_lasting(history, &mut held, refusal);
        }
    }

    /// Close the handle of `history` that a look or a mark opened, where nothing
    /// uses it by now. It waits for no other look, since a write would wait with it.
    pub(super) fn close_unused(&self, vault: &VaultName, history: &HistoryId) {
        let slot = self.slot(history);
        let mut held = lock(&slot);
        let settled = held.changes.running.is_empty() && held.changes.owed.is_empty();
        let reading = Arc::clone(&held.reading);
        if settled
            && held.opened_in_passing
            && !self.turns.recovering(vault)
            && let Ok(_alone) = reading.try_write()
        {
            held.open = None;
        }
    }

    /// Whether the archive list has no `history`. One that cannot be told is
    /// not gone, and the read says why.
    fn is_gone(&self, history: &HistoryId) -> bool {
        matches!(History::ids_under(&self.dirs.audit_dir()), Ok(known) if !known.contains(history))
    }

    /// The refusal of a read that `refusal` ended.
    pub(super) fn unread(&self, readable: &Readable, refusal: &DurableRefusal) -> ErrorEnvelope {
        let history = readable.history.clone();
        let purged = matches!(refusal, DurableRefusal::Absent(Absence::Purged))
            || matches!(refusal, DurableRefusal::Absent(_))
                && readable.vault.is_none()
                && self.is_gone(&history);
        if purged {
            return refused_as(
                format!("history {history} was purged, so nothing of it is read any more"),
                AuditReadRefusal::unknown(history),
            );
        }
        let cause = fault(refusal);
        let whose = match &readable.vault {
            Some(vault) => format!("the audit history of `{vault}`"),
            None => format!("the archived audit history {history}"),
        };
        refused_as(
            format!(
                "{whose} was not read: {refusal}. To correct it, {}",
                crate::refusal::audit_remedy(cause, readable.vault.as_ref())
            ),
            AuditReadRefusal::unreadable(
                readable.vault.clone(),
                Some(history),
                cause,
                refusal.to_string(),
            ),
        )
    }
}

/// `history` as the registry names it now: a vault's, or an archive.
pub(super) fn readable_now(registry: &Registry, history: HistoryId) -> Readable {
    let vault = naming(registry, &history).into_iter().next();
    let settings = vault.as_ref().and_then(|vault| registry.audit(vault));
    Readable {
        history,
        vault,
        limit: settings.and_then(|settings| settings.max_age_days),
    }
}

/// What `selection` asks of a history, its days and times as instants.
pub(super) fn selected(selection: &AuditSelection) -> Selected {
    let zone = TimeZone::system();
    let since = selection.since.as_ref();
    let until = selection.until.as_ref();
    let mut outcomes = selection.outcomes.clone();
    outcomes.sort_unstable_by_key(|outcome| outcome.as_str());
    outcomes.dedup();
    Selected {
        range: (
            since.map_or(i64::MIN, |since| moment::first(since, &zone)),
            until.map_or(i64::MAX, |until| moment::last(until, &zone)),
        ),
        path: selection.path.clone(),
        record: selection.record.clone(),
        outcomes,
    }
}

/// The entries at `positions` as an answer shows them. **A list never carries
/// text**, and shows a part of a long record: only a request that names the
/// record gets either.
fn shown(
    reader: &Reader<'_>,
    positions: &[i64],
    asked: &Selected,
) -> Result<Vec<AuditEntry>, DurableRefusal> {
    if asked.record.is_some() {
        let named = positions.iter().map(|at| with_its_text(reader, *at));
        return named.filter_map(Result::transpose).collect();
    }
    let mut entries = reader.listed(positions, LISTED_TARGETS, asked.path.as_deref())?;
    for entry in &mut entries {
        if let AuditEntry::Record(record) = entry {
            record.folders_made.truncate(LISTED_FOLDERS);
            record.folders_removed.truncate(LISTED_FOLDERS);
        }
    }
    Ok(entries)
}

/// The entry at `position` with the text its record stores, bounded as `get`
/// bounds the bodies it answers.
fn with_its_text(reader: &Reader<'_>, position: i64) -> Result<Option<AuditEntry>, DurableRefusal> {
    let mut text = TextBudget::new(
        norn_store::BODY_ROW_CEILING,
        norn_store::ANSWER_BODY_CEILING,
    );
    let targets = Targets {
        limit: NAMED_TARGETS,
        ..Targets::default()
    };
    reader.entry(position, targets, Some(&mut text))
}

/// What tells one selection from another, whichever way it was written.
fn digest(asked: &Selected) -> String {
    let bound = serde_json::json!([asked.range, asked.path, asked.record, asked.outcomes]);
    norn_fs::ContentHash::of(bound.to_string().as_bytes()).to_hex()[..16].to_owned()
}

/// The place `cursor` stopped at, where it is of this selection in this
/// history.
fn stopped_at(cursor: &Cursor, history: &HistoryId, digest: &str) -> Result<i64, ErrorEnvelope> {
    match cursor.key() {
        CursorKey::AuditEntry {
            selection,
            position,
            ..
        } if selection == digest && cursor.snapshot().epoch == history.as_str() => {
            Ok(i64::try_from(*position).unwrap_or(i64::MAX))
        }
        _ => Err(another_querys(cursor)),
    }
}

fn another_querys(cursor: &Cursor) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "the cursor belongs to another query or another history: repeat the request it came from \
         with the same filters, or begin this one without a cursor",
        ErrorDetail::cursor_not_taken(cursor.key().rows(), PagedRows::AuditEntry),
    )
}

pub(super) fn no_archive(history: HistoryId) -> ErrorEnvelope {
    refused_as(
        format!(
            "there is no archived audit history {history}. `norn audit archives` lists those there \
             are"
        ),
        AuditReadRefusal::unknown(history),
    )
}

pub(super) fn refused_as(message: String, refused: AuditReadRefusal) -> ErrorEnvelope {
    ErrorEnvelope::new(message, ErrorDetail::audit_read_refused(refused))
}

#[cfg(test)]
#[path = "reading_tests.rs"]
pub(super) mod tests;
