//! The audit history as one apply job records into it.

use std::cell::{OnceCell, RefCell};
use std::time::SystemTime;

use norn_store::audit::{AuditError, Cause, Change, DurableRefusal, Unwritten, mint_record_id};
use norn_wire::{Approval, AuditDetail, ChangeRecord, HistoryId, RecordId, UnsavedOutcome, Verb};

use super::turns::Turn;
use super::{AuditHistories, Look, Running, fault, refusal_of};
use crate::Registration;
use crate::applier::{ChangeEnding, ChangeRecorder, PlannedChange, TextOf};
use crate::lifecycle::ApplyProgress;

/// Records one apply job's change, and leaves what its answer says of the
/// record in the job's progress, where every way of answering reads it.
pub(crate) struct JobRecorder<'a> {
    histories: &'a AuditHistories,
    registration: &'a Registration,
    /// The command the change was asked for by.
    command: Verb,
    build: &'a str,
    /// The approval the change was held to.
    approval: Option<&'a Approval>,
    started: SystemTime,
    progress: &'a ApplyProgress,
    look: Look<'a>,
    /// The change's turn, from before its files are staged until its outcome
    /// is saved. Without one it is refused like a history that is busy.
    turn: Result<Turn<'a>, DurableRefusal>,
    /// The history and the detail level in force when the job first had a change
    /// to record.
    named: OnceCell<Result<(HistoryId, AuditDetail), DurableRefusal>>,
    begun: RefCell<Option<Running<'a>>>,
}

impl<'a> JobRecorder<'a> {
    pub(crate) fn new(
        histories: &'a AuditHistories,
        registration: &'a Registration,
        (command, build, approval): (Verb, &'a str, Option<&'a Approval>),
        progress: &'a ApplyProgress,
        look: Look<'a>,
    ) -> Self {
        JobRecorder {
            histories,
            registration,
            command,
            build,
            approval,
            started: SystemTime::now(),
            progress,
            look,
            turn: histories.turns.change(&registration.name),
            named: OnceCell::new(),
            begun: RefCell::new(None),
        }
    }

    fn named(&self) -> Result<&(HistoryId, AuditDetail), DurableRefusal> {
        self.named
            .get_or_init(|| {
                let named = || {
                    self.turn.as_ref().map_err(Clone::clone)?;
                    self.histories.named(self.registration)
                };
                // Reaching it saves nothing, so only a refusal is noted.
                named().map_err(|error| {
                    let refused = self
                        .histories
                        .noting::<()>(&self.registration.name, || Err(error));
                    refusal_of(&refused.expect_err("the refusal just met"))
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Whether the change can reach its history, as its first use asks.
    #[cfg(test)]
    pub(super) fn reached(&self) -> Result<(), DurableRefusal> {
        self.named().map(|_| ())
    }

    fn change<'c>(&'c self, id: &'c RecordId, planned: &'c PlannedChange) -> Change<'c> {
        Change {
            id,
            started: self.started,
            command: self.command,
            forced: planned.forced,
            root: &planned.root,
            build: self.build,
            approval: self.approval,
            skipped: &planned.skipped,
            targets: &planned.targets,
        }
    }

    fn save_stopped(
        &self,
        planned: &PlannedChange,
        why: Unwritten,
        cause: &Cause,
    ) -> Result<RecordId, DurableRefusal> {
        let (history, detail) = self.named()?;
        let id = mint_record_id()?;
        self.histories
            .save_unwritten(
                &self.registration.name,
                history,
                &self.change(&id, planned),
                *detail,
                (why, cause),
                self.look,
            )
            .map_err(|error| refusal_of(&error))?;
        Ok(id)
    }
}

impl ChangeRecorder for JobRecorder<'_> {
    fn detail(&self) -> AuditDetail {
        // It is asked before the plan is known to be a change, so it makes no
        // history. Settings that cannot be read store nothing, and the save that
        // follows says why.
        let settings = self.histories.settings(self.registration);
        settings.map(|settings| settings.detail).unwrap_or_default()
    }

    fn begin(
        &self,
        planned: &PlannedChange,
        text: Option<TextOf<'_>>,
    ) -> Result<(), DurableRefusal> {
        // The level is asked again as the record is saved, so one lowered
        // while the plan was checked is in force for it. One raised meanwhile
        // finds no text kept, and is the next record's.
        let (history, detail) = self.named()?;
        let text = text.filter(|_| *detail == AuditDetail::Full);
        let id = mint_record_id()?;
        let running = self
            .histories
            .begin(
                &self.registration.name,
                history,
                &self.change(&id, planned),
                text,
                self.look,
            )
            .map_err(|error| refusal_of(&error))?;
        self.progress.recorded(ChangeRecord::saved(id));
        *self.begun.borrow_mut() = Some(running);
        super::stop_at("change-begun");
        Ok(())
    }

    fn finish(&self, ending: ChangeEnding) {
        let running = self
            .begun
            .borrow_mut()
            .take()
            .expect("a change is finished once, after it was begun");
        let id = running.id.clone();
        super::stop_at("change-ended");
        if let Err(error) = self.histories.finish(running, ending) {
            let unsaved = unsaved(&error);
            self.progress
                .recorded(ChangeRecord::unsaved(Some(id), unsaved));
        }
        super::stop_at("change-saved");
    }

    fn stopped(&self, planned: &PlannedChange, why: Unwritten, cause: &Cause) {
        self.progress
            .recorded(match self.save_stopped(planned, why, cause) {
                Ok(id) => ChangeRecord::saved(id),
                Err(refusal) => ChangeRecord::unsaved(None, unsaved(&AuditError::Refused(refusal))),
            });
    }
}

/// `error` as an answer to a write tells it.
fn unsaved(error: &AuditError) -> UnsavedOutcome {
    let refusal = refusal_of(error);
    UnsavedOutcome::new(fault(&refusal), refusal.to_string())
}
