//! Approvals: what a write asks to have planned, the approval of a preview's
//! plan, and the comparison an approved write is held to.
//!
//! **The host keeps no plan.** An approval is a digest of the plan a preview
//! resolved ([`digest`]) and, where that plan read the clock, the reading it
//! took. An approved write is planned again inside its job, as a preview would
//! plan it, with that reading in place of the clock's, and goes ahead only where
//! the digest of the fresh plan is the approval's. The plan that is compared is
//! the plan that is staged, and it is judged once ([`crate::applier::Approving`]).
//!
//! **An approved write is planned in its job, for every command.** The job
//! holds the vault's claim, so every change accepted before it has ended. A
//! repair, a starter schema and a migration that carry no approval plan on a
//! read hold before the queue and send the plan they made.
//!
//! **What the digest covers.** The plan, less its provenance, which no check
//! reads and any edit in the vault changes; the whole forecast; the file a
//! schema write lands in, which the plan names only by its place in the vault;
//! and the clock reading. Every one of them is a function of the request, the
//! files and the index, and none holds an unordered map, so an unchanged vault
//! gives one digest. One thing outside the vault enters: the host's locale, where
//! a template writes a date in words under a schema that names no `locale`.
//!
//! **A plan that is not the one approved is explained, and never excused.** The
//! audit history says what became of an earlier call with the same approval
//! ([`answered`]). A call that finished answers for the repeat, and for no other
//! request: an approval also tells the request it was given to ([`Request`]).
//! Whatever the history says, nothing is written.
//!
//! **A short answer is cut from the full one** ([`Shaping`]), where the answer
//! is made: only planning knows which text the host worked out and which the
//! caller sent ([`WorkedOut`]).

use std::collections::BTreeMap;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use norn_config::schema::LocalTimestamp;
use norn_wire::{
    AnswerForm, ApplyMode, ApplyReport, Approval, ApprovedTime, AuthoredPlan, EarlierAttempt,
    ErrorDetail, ErrorEnvelope, FilePath, Forecast, FreshPlanning, PlanDocument, PlanFault,
    ReasonCode, RepairParams, ResolvedPlan, ReviewSources, VaultAddress,
};
use serde_json::to_writer;
use sha2::{Digest as _, Sha256};

use crate::apply::PlanGround;
use crate::audit::Earlier;
use crate::migrate::Ladders;
use crate::planner::rule::Filled;

/// One write, as its vault's queue holds it: what to plan or apply, the
/// approval it is held to, and the form of its answer.
#[derive(Clone, Debug)]
pub struct Asked {
    pub(crate) planning: Planning,
    /// The approval of a write that carries one: its job plans it, whatever it
    /// is, and applies it only where the plan is the one approved.
    pub(crate) approval: Option<Approval>,
    pub(crate) form: AnswerForm,
    /// Whether the host resolved the plan `planning` holds, on a read hold
    /// before the write was queued.
    pub(crate) host_planned: bool,
    /// Why its job cannot say that the watcher received every change made
    /// before it, in words, where it had to and could not: no match set of its
    /// plan is known then.
    pub(crate) unreceived: Option<String>,
}

/// What a request asks to have planned.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // One per request, moved a few times: a plan document is the common one.
pub(crate) enum Planning {
    /// A plan document.
    Document(PlanDocument),
    /// The next batch of a repair.
    Repair(Box<RepairParams>),
    /// The starter schema of a vault, by its pinned address.
    Starter(VaultAddress),
    /// The migration of a vault's control files, by its pinned address.
    Migration(VaultAddress, Box<Ladders>),
}

impl Planning {
    /// The vault it is planned over.
    pub(crate) fn vault(&self) -> &VaultAddress {
        match self {
            Planning::Document(plan) => plan.vault(),
            Planning::Repair(params) => &params.vault,
            Planning::Starter(vault) | Planning::Migration(vault, _) => vault,
        }
    }

    /// Whether the host writes the operations itself.
    fn is_the_hosts(&self) -> bool {
        match self {
            Planning::Document(_) => false,
            Planning::Repair(_) | Planning::Starter(_) | Planning::Migration(..) => true,
        }
    }

    const fn is_resolved(&self) -> bool {
        matches!(self, Planning::Document(PlanDocument::Resolved(_)))
    }

    /// The request, as an approval tells it.
    pub(crate) fn request(&self) -> Request {
        Request(match self {
            Planning::Document(PlanDocument::Operations(plan)) => {
                let AuthoredPlan {
                    plan: _,
                    vault: _,
                    operations,
                    force,
                    footnote,
                } = plan;
                hashed(|into| to_writer(into, &("operations", operations, force, footnote)))
            }
            Planning::Document(PlanDocument::Resolved(plan)) => {
                let ResolvedPlan {
                    plan: _,
                    vault: _,
                    root,
                    operations,
                    transitions,
                    conditions,
                    provenance: _,
                    force,
                    footnote,
                } = plan;
                let plan = (root, operations, transitions, conditions, force, footnote);
                hashed(|into| to_writer(into, &("resolved", plan)))
            }
            Planning::Repair(params) => {
                // What a later field asks for counts, unless it is named here. A
                // threshold left out is the one a repair is read at.
                let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(params) else {
                    unreachable!("a repair serializes as an object");
                };
                // Sorted, since taking a key out of a JSON object moves others.
                let mut asked: BTreeMap<_, _> = fields.into_iter().collect();
                for answering in ["vault", "mode", "answer", "approve"] {
                    asked.remove(answering);
                }
                let threshold = serde_json::to_value(params.threshold());
                let threshold = threshold.expect("a threshold serializes");
                asked.insert("threshold".to_string(), threshold);
                hashed(|into| to_writer(into, &("repair", asked)))
            }
            Planning::Starter(_) => hashed(|into| to_writer(into, "init")),
            // The ladders are this build's, and no part of what was asked.
            Planning::Migration(..) => hashed(|into| to_writer(into, "vault_migrate")),
        })
    }
}

/// What one request asks to have written, as a digest: what tells a call sent
/// again from another that carries the same approval.
///
/// **It covers what the caller asked for, as it was parsed**, so the same call
/// is the same request through any door. A command that stands for operations is
/// told by them, so an `apply` of the same ones is the same request. It leaves out how the answer is to
/// look, and the vault: an audit history is one vault's, and `init` and
/// `vault_migrate` pin their vault's address with where its schema is, which can
/// change between two equal calls.
///
/// Two requests that differ and give one plan are told apart. That costs no
/// write, because a plan that matches its approval is applied whoever asks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Request([u8; 32]);

impl Request {
    /// What this request is told by in an approval whose random number is
    /// `number`. The number is hashed with it, so that two approvals of one
    /// request do not show that they are.
    fn under(self, number: [u8; 8]) -> [u8; 8] {
        let hash = Sha256::new().chain_update(number).chain_update(self.0);
        let hash: [u8; 32] = hash.finalize().into();
        std::array::from_fn(|at| hash[at])
    }
}

/// The approval an approved write is held to, and the request that sent it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Approved<'a> {
    pub(crate) approval: &'a Approval,
    pub(crate) request: Request,
}

impl<'a> Approved<'a> {
    pub(crate) fn of(approval: &'a Approval, planning: &Planning) -> Self {
        Approved {
            approval,
            request: planning.request(),
        }
    }

    /// Whether the approval was given to this request.
    fn is_the_requests(&self) -> bool {
        let given = self.approval.given_to();
        given.is_some_and(|(number, request)| request == self.request.under(number))
    }
}

impl From<PlanDocument> for Asked {
    /// The write of `plan`, with no approval and a full answer.
    fn from(plan: PlanDocument) -> Self {
        Asked::to_write(Planning::Document(plan), None, AnswerForm::Full)
    }
}

impl Asked {
    /// The write of `planning`, held to `approval` where there is one.
    pub(crate) const fn to_write(
        planning: Planning,
        approval: Option<Approval>,
        form: AnswerForm,
    ) -> Self {
        Asked {
            planning,
            approval,
            form,
            host_planned: false,
            unreceived: None,
        }
    }

    /// The write of `plan`, which the host has just resolved.
    pub(crate) fn planned_here(plan: ResolvedPlan, form: AnswerForm) -> Self {
        let planning = Planning::Document(PlanDocument::resolved(plan));
        Asked {
            host_planned: true,
            ..Asked::to_write(planning, None, form)
        }
    }

    /// The vault the write is for.
    pub fn vault(&self) -> &VaultAddress {
        self.planning.vault()
    }

    /// Whether its job first takes in every change the watcher has seen,
    /// settled or not. An approved write does: a note saved a moment ago can
    /// join its selection or name what it moves, which no hash of a file its
    /// plan names would show.
    pub(crate) fn takes_in_every_change(&self) -> bool {
        self.approval.is_some() || self.requires_a_match_set()
    }

    /// Whether the plan asked for requires a match set.
    pub(crate) fn requires_a_match_set(&self) -> bool {
        matches!(&self.planning, Planning::Document(plan)
            if crate::planner::match_set::required_by(plan))
    }

    /// The clock reading the write is planned with in place of the clock's own:
    /// the one its preview took.
    pub(crate) fn approved_time(&self) -> Option<LocalTimestamp> {
        self.approval.as_ref()?.time().map(local)
    }
}

/// What the host worked out while it planned a request, beside the plan: what
/// a short answer shows because the caller did not send it.
#[derive(Clone, Debug, Default)]
pub(crate) struct WorkedOut {
    /// What it filled in the documents the plan creates.
    pub(crate) filled: Filled,
    /// The files a folder move leaves behind.
    pub(crate) left_behind: Vec<FilePath>,
}

/// How a request is answered: the form it asked for, and what a short answer
/// needs to know of the request.
#[derive(Clone, Debug)]
pub(crate) struct Shaping {
    pub(crate) form: AnswerForm,
    /// Whether the host wrote the operations itself.
    host_wrote: bool,
    /// Whether the request carried a resolved plan. A refusal of one keeps the
    /// full plan, since the caller cannot make the plan from its request.
    carried_a_plan: bool,
    schema_file: String,
}

impl Shaping {
    /// The answers of a request for `planning` over `ground`.
    pub(crate) fn of(planning: &Planning, form: AnswerForm, ground: &PlanGround) -> Self {
        Shaping {
            form,
            host_wrote: planning.is_the_hosts(),
            carried_a_plan: planning.is_resolved(),
            schema_file: ground.schema.lands_in().to_string_lossy().into_owned(),
        }
    }

    /// The answers of the admitted write `asked` over `ground`.
    pub(crate) fn of_write(asked: &Asked, ground: &PlanGround) -> Self {
        let shaping = Shaping::of(&asked.planning, asked.form, ground);
        Shaping {
            host_wrote: shaping.host_wrote || asked.host_planned,
            carried_a_plan: shaping.carried_a_plan && !asked.host_planned,
            ..shaping
        }
    }

    fn sources<'a>(&'a self, worked_out: &'a WorkedOut) -> ReviewSources<'a> {
        ReviewSources {
            worked_out: self.host_wrote,
            filled: &worked_out.filled,
            schema_file: &self.schema_file,
            config_file: norn_config::IN_VAULT_CONFIG_PATH,
        }
    }

    /// `report` in the form asked for.
    pub(crate) fn report(&self, report: ApplyReport, worked_out: &WorkedOut) -> ApplyReport {
        match self.form {
            AnswerForm::Full => report,
            AnswerForm::Short => {
                report.shortened(&self.sources(worked_out), worked_out.left_behind.clone())
            }
        }
    }

    /// `refused` in the form asked for.
    pub(crate) fn refusal(&self, refused: ErrorEnvelope, worked_out: &WorkedOut) -> ErrorEnvelope {
        if self.form == AnswerForm::Full || self.carried_a_plan {
            return refused;
        }
        refused.shortened(&self.sources(worked_out))
    }

    /// What an approved write is told that planning it again gave: the preview
    /// `report` of a plan other than the one approved, or that nothing is left
    /// to change. A repair's batch that is continued by a cursor leaves work,
    /// whatever it writes itself.
    pub(crate) fn fresh(&self, report: ApplyReport, worked_out: &WorkedOut) -> FreshPlanning {
        if let ApplyReport::Previewed { plan, forecast, .. } = &report
            && forecast.landed.len() == plan.transitions.len()
            && forecast.folders_made.is_empty()
            && forecast.folders_removed.is_empty()
            && !continued(plan)
        {
            return FreshPlanning::nothing_to_change();
        }
        FreshPlanning::previewed(if self.carried_a_plan {
            report
        } else {
            self.report(report, worked_out)
        })
    }
}

/// Whether `plan` is a batch of a repair that leaves more findings after it.
fn continued(plan: &ResolvedPlan) -> bool {
    let provenance = plan.provenance.as_ref();
    provenance.is_some_and(|provenance| provenance.cursor.is_some())
}

/// How a request asks to be answered, and the approval it carries.
#[derive(Clone, Debug)]
pub(crate) struct Asking {
    pub(crate) mode: ApplyMode,
    pub(crate) form: AnswerForm,
    pub(crate) approve: Option<Approval>,
}

impl Asking {
    /// A request to `mode`, answered in `form`, carrying `approve`.
    pub(crate) fn of(mode: ApplyMode, form: Option<AnswerForm>, approve: Option<Approval>) -> Self {
        Asking {
            mode,
            form: form.unwrap_or_default(),
            approve,
        }
    }

    /// The request, or the refusal of a preview that carries an approval.
    pub(crate) fn checked(self) -> Result<Self, ErrorEnvelope> {
        if self.mode == ApplyMode::Preview && self.approve.is_some() {
            return Err(ErrorEnvelope::new(
                "a preview takes no approval: leave `approve` out, or apply",
                ErrorDetail::plan_invalid(PlanFault::ApprovalOnPreview {}),
            ));
        }
        Ok(self)
    }
}

/// `report`, with a new approval where it is a preview: of its plan and
/// forecast over `ground`, given to `request`, whose planning read `time` from
/// the clock.
///
/// A machine that gives no random bytes gives a preview with no approval, and
/// the caller previews again.
pub(crate) fn approvable(
    report: ApplyReport,
    request: Request,
    ground: &PlanGround,
    time: Option<LocalTimestamp>,
) -> ApplyReport {
    let ApplyReport::Previewed { plan, forecast, .. } = &report else {
        return report;
    };
    let time = time.map(approved);
    let mut number = [0; 8];
    let approval = getrandom::fill(&mut number).ok().map(|()| {
        let digest = digest(plan, forecast, ground, time);
        Approval::of(number, request.under(number), digest, time)
    });
    report.with_approval(approval)
}

/// Whether `approval` stands for `plan` and its `forecast` over `ground`.
pub(crate) fn stands_for(
    approval: &Approval,
    plan: &ResolvedPlan,
    forecast: &Forecast,
    ground: &PlanGround,
) -> bool {
    approval
        .digest()
        .is_some_and(|approved| approved == digest(plan, forecast, ground, approval.time()))
}

/// What the write `approved` is answered with where planning it again gave
/// `fresh`, and not the plan approved, and `earlier` is what became of an
/// earlier call with the same approval. It wrote nothing.
///
/// An earlier call that made the change answers for this one, where the approval
/// was given to this request. Where it was given to another, the change asked for
/// here may never have been made. Nothing else of `earlier` is more than an
/// explanation of the refusal.
pub(crate) fn answered(
    approved: Approved<'_>,
    fresh: FreshPlanning,
    earlier: Earlier,
) -> Result<ApplyReport, ErrorEnvelope> {
    const ANOTHER_PLAN: &str = "planning this request again did not give the plan that was approved, so nothing was \
         written";
    let (message, earlier) = match earlier {
        Earlier::Applied(attempt) if approved.is_the_requests() => {
            return Ok(ApplyReport::already_applied(attempt));
        }
        Earlier::Applied(attempt) => (
            format!(
                "this approval was given for another request, and an earlier call with it \
                 finished, as audit record {} says, so this call wrote nothing: look at each of \
                 that call's files before you change anything more",
                attempt.record
            ),
            Some(EarlierAttempt::recorded(attempt)),
        ),
        Earlier::None => (ANOTHER_PLAN.to_owned(), None),
        Earlier::Unfinished(earlier) => {
            let message = match &earlier {
                EarlierAttempt::Recorded { attempt, .. } => format!(
                    "an earlier call with this approval {}, as audit record {} says, so this call \
                     wrote nothing: look at each of its files before you change anything more",
                    match attempt.outcome.as_str() {
                        "interrupted" => "stopped part-way",
                        _ => "may have written some of its files",
                    },
                    attempt.record
                ),
                EarlierAttempt::Unchecked { detail, .. } => format!(
                    "{ANOTHER_PLAN}. Whether an earlier call with this approval wrote its files \
                     could not be checked: {detail}"
                ),
                _ => ANOTHER_PLAN.to_owned(),
            };
            (message, Some(earlier))
        }
    };
    Err(ErrorEnvelope::new(
        message,
        ErrorDetail::approval_refused(fresh, earlier),
    ))
}

/// What planning an approved write again gave where it ended in `refusal`, or
/// the refusal as it is where it says that the vault could not be planned
/// against: that tells nothing of what the plan would have been, so no earlier
/// call is looked for either. Every other refusal comes from the request or
/// from what the vault holds, as another plan does.
pub(crate) fn fresh_refusal(refusal: ErrorEnvelope) -> Result<FreshPlanning, ErrorEnvelope> {
    let unplannable = matches!(
        refusal.code(),
        ReasonCode::VaultTransitionWithheld
            | ReasonCode::VaultRootChanged
            | ReasonCode::VaultWriteFailed
    ) || serde_json::to_value(refusal.code())
        .is_ok_and(|code| code.as_str().is_some_and(|code| code.starts_with("host/")));
    if unplannable {
        Err(refusal)
    } else {
        Ok(FreshPlanning::refused(refusal))
    }
}

/// The digest an approval stands for `plan`, its `forecast` and the reading
/// `time` by, over `ground`.
fn digest(
    plan: &ResolvedPlan,
    forecast: &Forecast,
    ground: &PlanGround,
    time: Option<ApprovedTime>,
) -> [u8; 32] {
    // Every field is named, so that one added to a plan is digested or left
    // out by a decision made here.
    let ResolvedPlan {
        plan: _,
        vault,
        root,
        operations,
        transitions,
        conditions,
        provenance: _,
        force,
        footnote,
    } = plan;
    let schema = crate::planner::control::control_path(norn_wire::ControlFile::Schema);
    let schema_file = transitions
        .iter()
        .any(|transition| transition.path == *schema)
        .then(|| ground.root.join(ground.schema.lands_in()));
    let schema_bytes = schema_file
        .as_deref()
        .map(|file: &Path| file.as_os_str().as_encoded_bytes());
    let covered = (
        (vault, root, operations, transitions),
        (conditions, force, footnote),
        forecast,
        schema_bytes,
        time.map(|time| (time.local_milliseconds(), time.offset_minutes())),
    );
    hashed(|into| to_writer(into, &covered))
}

/// The SHA-256 digest of what `write` writes.
fn hashed(write: impl FnOnce(&mut BufWriter<Hashing>) -> serde_json::Result<()>) -> [u8; 32] {
    let mut hashing = BufWriter::with_capacity(64 * 1024, Hashing(Sha256::new()));
    write(&mut hashing).expect("a request and a plan serialize into a hash");
    let hashing = hashing
        .into_inner()
        .unwrap_or_else(|_| unreachable!("hashing never fails to write"));
    hashing.0.finalize().into()
}

struct Hashing(Sha256);

impl Write for Hashing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The start of 1970, near enough to every year an approval holds for a
/// duration to reach it.
fn epoch() -> jiff::civil::DateTime {
    jiff::civil::date(1970, 1, 1).at(0, 0, 0, 0)
}

/// The milliseconds from the start of the year 0, which an approval counts from,
/// to [`epoch`].
const EPOCH_MILLISECONDS: i64 = 719_528 * 24 * 60 * 60 * 1_000;

/// `reading` as an approval holds it.
fn approved(reading: LocalTimestamp) -> ApprovedTime {
    const HELD: &str = "a local reading is in the years 0 to 9999";
    let (year, month, day) = reading.parts();
    let (hour, minute, second, millisecond) = reading.clock_parts();
    let part = |value: i32| i8::try_from(value).expect(HELD);
    let clock = |value: u8| i8::try_from(value).expect(HELD);
    let at = jiff::civil::date(i16::try_from(year).expect(HELD), part(month), part(day)).at(
        clock(hour),
        clock(minute),
        clock(second),
        i32::from(millisecond) * 1_000_000,
    );
    let since = at.duration_since(epoch()).as_millis() + i128::from(EPOCH_MILLISECONDS);
    ApprovedTime::new(u64::try_from(since).expect(HELD), reading.offset_minutes()).expect(HELD)
}

/// The local reading `time` holds.
fn local(time: ApprovedTime) -> LocalTimestamp {
    const HELD: &str = "an approval holds a time in the years 0 to 9999";
    let since = i64::try_from(time.local_milliseconds()).expect(HELD) - EPOCH_MILLISECONDS;
    let at = epoch()
        .checked_add(jiff::SignedDuration::from_millis(since))
        .expect(HELD);
    let part = |value: i8| u8::try_from(value).expect(HELD);
    LocalTimestamp::new(
        at.year().into(),
        part(at.month()),
        part(at.day()),
        part(at.hour()),
        part(at.minute()),
        part(at.second()),
        time.offset_minutes(),
    )
    .and_then(|reading| reading.with_millisecond(u16::try_from(at.millisecond()).expect(HELD)))
    .expect(HELD)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A reading survives its approval whole**, to the millisecond and with
    /// its offset, at both ends of the years a template can write.
    #[test]
    fn a_reading_survives_its_approval_whole() {
        for (year, month, day, hour, minute, second, millisecond, offset) in [
            (0, 1, 1, 0, 0, 0, 0, 0),
            (2024, 2, 29, 23, 59, 59, 999, -330),
            (2026, 12, 27, 4, 5, 6, 7, 120),
            (9999, 12, 31, 23, 59, 59, 999, 1_439),
        ] {
            let reading = LocalTimestamp::new(year, month, day, hour, minute, second, offset)
                .and_then(|reading| reading.with_millisecond(millisecond))
                .expect("a reading");
            assert_eq!(local(approved(reading)), reading);
        }
    }
}
