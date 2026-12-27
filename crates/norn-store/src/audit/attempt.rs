//! Finding what an earlier call came to by the approval it carried
//! (`docs/approvals.md`, "Which record answers").
//!
//! The work follows the records that hold that one approval and the targets of
//! the one that answers, never the number of records. Where none answers, it
//! also follows the marks that recoveries left, and a person starts each of
//! those.

use norn_db::DurableRefusal;
use norn_wire::{Approval, AuditEntry, AuditRecord, RecordId, RootIdentity};

use super::read::{Reader, Targets};
use super::{AgeCutoff, Change, History, MAY_HAVE_WRITTEN, PAST_THE_LIMIT, word};

/// What a history says of the calls that carried one approval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Attempt {
    /// None of them wrote a file: there is no such record, or each was refused
    /// or failed.
    None,
    /// As [`Attempt::None`], in a history that says it may lack records.
    MayBeLost,
    /// One has no saved outcome, so what it wrote is not known.
    Pending(RecordId),
    /// The newest that wrote a file, found every one as planned, or cannot say.
    /// It holds every target.
    Ended(Box<AuditRecord>),
}

/// A call that carried the approval and has no saved outcome. The outcome's
/// index leads, which holds only the few records that are pending.
pub(super) const PENDING_ATTEMPT_SQL: &str = "SELECT id FROM records INDEXED BY records_outcome
      WHERE outcome = 'pending' AND +approval = :approval AND +root = :root
      ORDER BY position DESC LIMIT 1";

/// The newest record that answers for an approval. Its index holds none of a
/// change that wrote nothing, and hands the others out in their order.
pub(super) fn ended_attempt_sql() -> String {
    format!(
        "SELECT records.position
           FROM records INDEXED BY records_approval CROSS JOIN entries USING (position)
          WHERE records.approval = :approval AND {MAY_HAVE_WRITTEN}
            AND +records.root = :root AND NOT {PAST_THE_LIMIT}
          ORDER BY records.position DESC LIMIT 1"
    )
}

/// A mark that says records from before it may be gone: the first entry of a
/// history that replaced another, and a recovery from damage or loss, of a log
/// that was gone, or beside outcomes the history had no record of. A recovery
/// from a cause that passes, such as a full disk, lost nothing.
///
/// A mark past the age limit counts no more, since every record from before it is
/// past the limit too.
const LOSS_SQL: &str = "SELECT position FROM entries INDEXED BY entries_mark
      WHERE mark IN ('gap', 'recovery') AND at_ms >= :cutoff
        AND (mark = 'gap' OR json_extract(facts, '$.cause') IN ('damaged', 'lost')
                          OR json_extract(facts, '$.log_missing')
                          OR json_array_length(facts, '$.unsaved') > 0)
      LIMIT 1";

/// The approval of `change` as a history stores it: without its time, which a
/// template may have written into a note.
pub(super) fn stored(change: &Change<'_>) -> Option<Approval> {
    change.approval.and_then(Approval::without_time)
}

impl Reader<'_> {
    /// What the history says of the calls that carried `approval` against the
    /// vault root `root`. A record past `cutoff` is not looked at.
    ///
    /// No record holds an approval of a version this build does not write, so a
    /// caller tells one of those before it asks.
    pub fn attempt(
        &self,
        approval: &Approval,
        root: &RootIdentity,
        cutoff: AgeCutoff,
    ) -> Result<Attempt, DurableRefusal> {
        let Some(approval) = approval.without_time() else {
            return Ok(Attempt::None);
        };
        let bound = [
            (":approval", approval.as_str().to_owned().into()),
            (":root", word(root).into()),
            (":cutoff", cutoff.bound().into()),
        ];
        let pending = self.rows_of(PENDING_ATTEMPT_SQL, &bound, |row| row.get(0))?;
        if let Some(id) = pending.first() {
            return Ok(Attempt::Pending(RecordId::from_bytes(*id)));
        }
        let ended = self.rows_of(&ended_attempt_sql(), &bound, |row| row.get(0))?;
        let Some(position) = ended.first() else {
            let bound = [(":cutoff", cutoff.bound().into())];
            let lost = self.rows_of(LOSS_SQL, &bound, |row| row.get::<_, i64>(0))?;
            return Ok(match lost.is_empty() {
                true => Attempt::None,
                false => Attempt::MayBeLost,
            });
        };
        let every = Targets {
            from: 0,
            limit: Targets::EVERY,
        };
        Ok(match self.entry(*position, every, None)? {
            Some(AuditEntry::Record(record)) => Attempt::Ended(record),
            _ => {
                return Err(DurableRefusal::Damaged {
                    detail: "a record found by its approval does not stand at its place".to_owned(),
                });
            }
        })
    }
}

impl History {
    /// [`Reader::attempt`], on this handle.
    pub fn attempt(
        &self,
        approval: &Approval,
        root: &RootIdentity,
        cutoff: AgeCutoff,
    ) -> Result<Attempt, DurableRefusal> {
        Reader::over(self.database.connection()).attempt(approval, root, cutoff)
    }
}

#[cfg(test)]
#[path = "attempt_tests.rs"]
mod tests;
