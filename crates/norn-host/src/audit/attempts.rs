//! What became of an earlier call that sent the same approval
//! (`docs/approvals.md`, "After a lost reply").
//!
//! It is asked only once an approved write's planning is not the plan approved,
//! and it can only explain that: nothing here lets a write go ahead.
//!
//! **The history is brought up to date first**, with every outcome this host
//! still knows and what it sees now of each record a stopped host left. Only
//! then does a record say what its call came to. Where that cannot be done the
//! answer is that the call could not be checked, never that there was none.

use std::time::SystemTime;

use norn_store::audit::{AgeCutoff, Attempt, AuditError, History};
use norn_wire::{Approval, AuditOutcome, EarlierAttempt, RecordId, RecordedAttempt, RootIdentity};

use super::recovery::CaughtUp;
use super::{AuditHistories, Look, fault, history_file, lock, refusal_of};
use crate::Registration;

/// What the history of a vault says of an earlier call.
#[derive(Debug)]
pub(crate) enum Earlier {
    /// No earlier call wrote a file.
    None,
    /// One finished the change.
    Applied(RecordedAttempt),
    /// One stopped part-way, or what it wrote is not known.
    Unfinished(EarlierAttempt),
}

impl AuditHistories {
    /// What became of an earlier call that sent `approval` for `registration`,
    /// whose root is `root`. `look` sees what the files of a record left
    /// pending hold now.
    ///
    /// It takes a change's turn, since it writes to the history. The caller
    /// holds the vault's claim, so every call accepted before this one has
    /// ended, and holds no turn of its own, which a recovery that waits would
    /// set against this one.
    pub(crate) fn earlier_attempt(
        &self,
        registration: &Registration,
        root: &RootIdentity,
        approval: &Approval,
        look: Look<'_>,
    ) -> Earlier {
        self.attempted(registration, root, approval, look)
            .unwrap_or_else(|(record, error)| {
                let refusal = refusal_of(&error);
                unchecked(record, Some(fault(&refusal)), refusal.to_string())
            })
    }

    /// [`AuditHistories::earlier_attempt`], or why the history could not be
    /// brought up to date, with the record that holds the approval where one
    /// can still be read.
    fn attempted(
        &self,
        registration: &Registration,
        root: &RootIdentity,
        approval: &Approval,
        look: Look<'_>,
    ) -> Result<Earlier, (Option<RecordId>, AuditError)> {
        if approval.digest().is_none() {
            let detail =
                "another version of Norn gave this approval, and this one cannot look for it";
            return Ok(unchecked(None, None, detail));
        }
        let name = &registration.name;
        let unread = |refusal| (None, AuditError::Refused(refusal));
        let _turn = self.turns.change(name).map_err(unread)?;
        let settings = self.settings(registration).map_err(unread)?;
        let Some(history) = settings.history else {
            return Ok(Earlier::None);
        };
        let cutoff = AgeCutoff::of(settings.max_age_days, SystemTime::now());
        let find = || self.with(&history, |open| Ok(open.attempt(approval, root, cutoff)?));
        lock(&self.slot(&history)).vault = Some(name.clone());
        let mut done = CaughtUp::default();
        let caught_up = self.catch_up_into(&history, look, &mut done);
        // An outcome whose record the history lacks stays known, so that this
        // call asked again is answered the same.
        let lacking = !done.missing.is_empty();
        self.owe_again(&history, done.missing);
        if caught_up.is_err() || done.saved + done.settled > 0 {
            // A look that saved nothing says nothing new of the history.
            let _ = self.noting(name, || caught_up.clone());
        }
        if let Err(error) = caught_up {
            let holding = match find() {
                Ok(Attempt::Pending(id)) => Some(id),
                Ok(Attempt::Ended(record)) => Some(record.id),
                _ => None,
            };
            return Err((holding, error));
        }
        let found = find().map_err(|error| (None, error))?;
        Ok(match found {
            Attempt::Pending(id) => {
                let detail = format!("audit record {id} has no saved outcome yet");
                unchecked(Some(id), None, detail)
            }
            ended if lacking => unchecked(
                match ended {
                    Attempt::Ended(record) => Some(record.id),
                    _ => None,
                },
                None,
                "the audit history lacks a change that this host made, as one put back from a \
                 backup does",
            ),
            // An open that finds the log gone leaves a note of it beside the
            // history until a recovery, whose mark says it from then on.
            Attempt::None => match History::log_is_missing(&history_file(&self.dirs, &history)) {
                Ok(false) => Earlier::None,
                Ok(true) => unchecked(
                    None,
                    None,
                    "the audit history's log is gone, cut short or damaged, so the records saved \
                     last may be missing",
                ),
                Err(refusal) => return Err((None, refusal.into())),
            },
            Attempt::MayBeLost => unchecked(
                None,
                None,
                "the audit history says that it may lack records, since it was damaged, lost or \
                 replaced once",
            ),
            Attempt::Ended(record) => match AuditOutcome::parse(&record.outcome) {
                Some(AuditOutcome::Complete | AuditOutcome::Unchanged) => {
                    Earlier::Applied((*record).into())
                }
                // An outcome this build does not know is one it cannot tell.
                _ => Earlier::Unfinished(EarlierAttempt::recorded((*record).into())),
            },
        })
    }
}

fn unchecked(
    record: Option<RecordId>,
    cause: Option<norn_wire::AuditFault>,
    detail: impl Into<String>,
) -> Earlier {
    Earlier::Unfinished(EarlierAttempt::unchecked(record, cause, detail))
}
