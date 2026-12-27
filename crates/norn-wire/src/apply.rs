//! `apply`: preview or apply a plan.
//!
//! **Every write is a plan, and this is the verb a plan is sent through.** A
//! request carries operations or a resolved plan, and states whether it
//! previews or applies; there is no default mode, so a request naming none
//! does not read. The vault is the one the plan names by address, which is
//! why the verb's addressing is required while its params carry no vault of
//! their own.
//!
//! **An apply answers with one of two outcomes, or with a code**, each in a
//! full and a short form ([`AnswerForm`]), or, for a repeated approved write,
//! with what the earlier call did. A preview
//! answers with the resolved plan and its forecast and writes nothing; an
//! applied plan answers with the plan, whether its changeset committed or the
//! entry is healing from what the paths hold, what each target came to, and
//! the folders it made and removed, and the link warnings it verified.
//! Both cross inside a
//! [`VaultAnswer`](crate::VaultAnswer), as a read's report does. Every other
//! outcome is an [`ErrorEnvelope`](crate::ErrorEnvelope): refused by a check
//! (`vault/plan-refused`, with a fresh plan) or by the root's identity
//! (`vault/root-changed`), interrupted after a target landed
//! (`vault/plan-interrupted`), stopped by I/O before any did
//! (`vault/write-failed`), not run for a lifecycle cause (`host/apply-not-run`),
//! dropped after publication began (`host/apply-outcome-unknown`), not the
//! plan its [`Approval`] stands for (`vault/approval-refused`), or a plan
//! whose own shape is wrong (`request/plan-invalid`). Admission refuses under
//! the codes a read would.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::approval::{AnswerForm, Approval};
use crate::attempt::RecordedAttempt;
use crate::audit::ChangeRecord;
use crate::document::DocumentPath;
use crate::plan::document::{PlanDocument, ResolvedPlan};
use crate::plan::forecast::{FilePath, FolderPath, Forecast, LinkAdvisory};
use crate::plan::operation::written;
use crate::plan::outcome::SchemaViolation;
use crate::read::validate::RuleSet;
use crate::review::{Review, ReviewSources, ReviewedRepair, ReviewedWarning};
use crate::verb::Verb;

/// Whether a request previews a plan or applies it.
///
/// On the wire a mode is the flat string itself: `"preview"`, `"apply"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {
    /// Resolve the plan and answer with it and its forecast, writing nothing.
    Preview,
    /// Apply the plan.
    Apply,
}

/// What an `apply` request carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ApplyParams {
    /// Whether to preview the plan or apply it. There is no default.
    pub mode: ApplyMode,
    /// The plan, naming the vault it is for.
    pub plan: PlanDocument,
    /// The write verb whose reviewed preview this plan is, for the change's
    /// audit record alone: a client that previewed a `move` and applies the
    /// answer says `move`. It is the caller's word, and nothing else reads it.
    /// Left out, and for any verb that writes no document, the record says
    /// `apply`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub command: Option<Verb>,
    /// How much the answer holds. Absent is `full`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "written"
    )]
    #[schemars(with = "AnswerForm")]
    pub answer: Option<AnswerForm>,
    /// Write only the plan this approval, from a preview of the same request,
    /// stands for. Refused on a preview.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "written"
    )]
    #[schemars(with = "Approval")]
    pub approve: Option<Approval>,
}

impl ApplyParams {
    /// A request to `mode` the `plan`.
    pub const fn new(mode: ApplyMode, plan: PlanDocument) -> Self {
        ApplyParams {
            mode,
            plan,
            command: None,
            answer: None,
            approve: None,
        }
    }

    /// This request, applying what a preview of `command` answered.
    #[must_use]
    pub const fn previewed_by(mut self, command: Verb) -> Self {
        self.command = Some(command);
        self
    }

    /// The request answered in `form`.
    #[must_use]
    pub const fn answered(mut self, form: AnswerForm) -> Self {
        self.answer = Some(form);
        self
    }

    /// The request writing only the plan `approval` stands for.
    #[must_use]
    pub fn approving(mut self, approval: Approval) -> Self {
        self.approve = Some(approval);
        self
    }

    /// The verb the change's audit record names.
    pub fn recorded_command(&self) -> Verb {
        self.command
            .filter(|command| {
                matches!(
                    command,
                    Verb::Set
                        | Verb::Edit
                        | Verb::New
                        | Verb::Move
                        | Verb::Delete
                        | Verb::RewriteWikilink
                        | Verb::Repair
                )
            })
            .unwrap_or(Verb::Apply)
    }
}

/// Whether an applied plan's changes are in the registration's store.
///
/// On the wire an outcome is the flat string itself: `"committed"`,
/// `"healing"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ChangesetOutcome {
    /// The apply's changes committed as one changeset.
    Committed,
    /// The changeset did not commit, and the entry heals from what the paths
    /// hold.
    Healing,
}

/// What one target of an applied plan came to.
///
/// On the wire a result is the flat string itself: `"wrote"`, `"found"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TargetResult {
    /// This apply published it.
    Wrote,
    /// It already stood at its after-state.
    Found,
}

/// One target of an applied plan, and what it came to.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AppliedTarget {
    /// The target.
    pub path: DocumentPath,
    /// What it came to.
    pub result: TargetResult,
}

impl AppliedTarget {
    /// The target at `path`, which came to `result`.
    pub const fn new(path: DocumentPath, result: TargetResult) -> Self {
        AppliedTarget { path, result }
    }
}

/// What `apply` answers with.
///
/// On the wire a report is an object tagged `outcome`:
/// `{"outcome":"previewed",…}`, `{"outcome":"applied",…}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ApplyReport {
    /// The plan was resolved and nothing was written.
    #[non_exhaustive]
    Previewed {
        /// The resolved plan. Sending it back applies it.
        plan: ResolvedPlan,
        /// What it would do beyond the transitions the plan names: the
        /// folders it makes and removes.
        forecast: Forecast,
        /// Send this back with the same request to apply exactly this plan.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<Approval>,
    },
    /// The plan was resolved and nothing was written: the short answer to a
    /// preview.
    #[non_exhaustive]
    Reviewed {
        /// Every change and every warning of the plan.
        review: Review,
    },
    /// Every target of the plan stands at its after-state.
    #[non_exhaustive]
    Applied {
        /// The resolved plan that was applied.
        plan: ResolvedPlan,
        /// Whether its changes committed as one changeset or the entry is
        /// healing from what the paths hold.
        changeset: ChangesetOutcome,
        /// Each target, and what it came to.
        targets: Vec<AppliedTarget>,
        /// The folders the plan made.
        folders_made: Vec<FolderPath>,
        /// The folders the plan's removals left empty, which it removed.
        folders_removed: Vec<FolderPath>,
        /// Every schema violation a written result introduces that the
        /// plan's force let through. Empty for a plan that is not forced, and
        /// for a forced plan that introduces no violation.
        forced: Vec<SchemaViolation>,
        /// Every rule set the violations in `forced` cite, each once, in the
        /// order of its identity; empty where none cites one.
        rule_sets: Vec<RuleSet>,
        /// Link warnings verified during the apply, grouped and ordered as in
        /// the forecast. Older reports omit this field. An empty list means
        /// the applier verified no warnings.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        links: Option<Vec<LinkAdvisory>>,
        /// Holders in plan order whose original text was unavailable when
        /// checking the rewrites. Other warnings for these files can still
        /// appear in `links`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        incomplete_link_holders: Option<Box<[DocumentPath]>>,
        /// What the vault's audit history holds of this change. Older reports
        /// omit it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<ChangeRecord>,
    },
    /// Every target of the plan stands at its after-state: the short answer
    /// to a write. An empty list is left out.
    #[non_exhaustive]
    Written {
        /// Whether the index holds the change, or the entry is healing from
        /// what the paths hold.
        changeset: ChangesetOutcome,
        /// The files this write changed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        wrote: Vec<DocumentPath>,
        /// The files that already stood as planned.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        found: Vec<DocumentPath>,
        /// The folders made.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        folders_made: Vec<FolderPath>,
        /// The folders left empty, which were removed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        folders_removed: Vec<FolderPath>,
        /// Every warning, equal warnings stated once.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<ReviewedWarning>,
        /// What the vault's audit history holds of this change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<ChangeRecord>,
        /// What a repair left for later.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repair: Option<ReviewedRepair>,
    },
    /// An earlier call with the same approval already made this change, and
    /// this one wrote nothing. It speaks of the earlier call: a file may have
    /// been edited since.
    #[non_exhaustive]
    AlreadyApplied {
        /// The earlier call, with every file of it.
        attempt: RecordedAttempt,
    },
}

impl ApplyReport {
    /// The `plan` a preview resolved, and its `forecast`.
    pub const fn previewed(plan: ResolvedPlan, forecast: Forecast) -> Self {
        ApplyReport::Previewed {
            plan,
            forecast,
            approval: None,
        }
    }

    /// The preview, approved by sending back `given`. No other report has an
    /// approval of its own.
    #[must_use]
    pub fn with_approval(mut self, given: Option<Approval>) -> Self {
        if let ApplyReport::Previewed { approval, .. } = &mut self {
            *approval = given;
        }
        self
    }

    /// The short answer in place of this one: a review for a preview, and what
    /// was written for a write that landed, `left_behind` naming the files its
    /// folder moves left.
    #[must_use]
    pub fn shortened(self, sources: &ReviewSources<'_>, left_behind: Vec<FilePath>) -> Self {
        match self {
            ApplyReport::Previewed {
                plan,
                forecast,
                approval,
            } => ApplyReport::Reviewed {
                review: Review::of(&plan, &forecast, sources).with_approval(approval),
            },
            ApplyReport::Applied {
                plan,
                changeset,
                targets,
                folders_made,
                folders_removed,
                forced,
                rule_sets,
                links,
                incomplete_link_holders,
                record,
            } => {
                let (mut wrote, mut found) = (Vec::new(), Vec::new());
                for AppliedTarget { path, result } in targets {
                    match result {
                        TargetResult::Wrote => wrote.push(path),
                        TargetResult::Found => found.push(path),
                    }
                }
                // The warnings of a landing are those its preview forecast,
                // less what `found` already says.
                let mut told = Forecast::new(Vec::new(), Vec::new(), Vec::new())
                    .with_forced(forced, rule_sets)
                    .with_links(links.unwrap_or_default())
                    .with_left_behind(left_behind);
                told.incomplete_link_holders = incomplete_link_holders;
                ApplyReport::Written {
                    changeset,
                    wrote,
                    found,
                    folders_made,
                    folders_removed,
                    warnings: ReviewedWarning::all_of(&told),
                    record,
                    repair: ReviewedRepair::of(&plan, sources),
                }
            }
            short @ (ApplyReport::Reviewed { .. }
            | ApplyReport::Written { .. }
            | ApplyReport::AlreadyApplied { .. }) => short,
        }
    }

    /// The change an earlier call, `attempt`, already made.
    pub const fn already_applied(attempt: RecordedAttempt) -> Self {
        ApplyReport::AlreadyApplied { attempt }
    }

    /// The `plan` applied, its `changeset`'s outcome, its `targets`, and the
    /// folders it made and removed, forcing nothing through.
    pub const fn applied(
        plan: ResolvedPlan,
        changeset: ChangesetOutcome,
        targets: Vec<AppliedTarget>,
        folders_made: Vec<FolderPath>,
        folders_removed: Vec<FolderPath>,
    ) -> Self {
        ApplyReport::Applied {
            plan,
            changeset,
            targets,
            folders_made,
            folders_removed,
            forced: Vec::new(),
            rule_sets: Vec::new(),
            links: None,
            incomplete_link_holders: None,
            record: None,
        }
    }

    /// The report naming `change` as what the audit history holds of it. A
    /// preview changes nothing and has no record, and neither has a repeat of a
    /// change already made.
    #[must_use]
    pub fn with_record(mut self, change: ChangeRecord) -> Self {
        if let ApplyReport::Applied { record, .. } | ApplyReport::Written { record, .. } = &mut self
        {
            *record = Some(change);
        }
        self
    }

    /// Attach the warnings from the plan's checked resolution change set.
    #[must_use]
    pub fn with_links(
        mut self,
        advisories: Vec<LinkAdvisory>,
        incomplete: Option<Box<[DocumentPath]>>,
    ) -> Self {
        match &mut self {
            ApplyReport::Applied {
                links,
                incomplete_link_holders,
                ..
            } => {
                *links = Some(advisories);
                *incomplete_link_holders = incomplete;
            }
            ApplyReport::Previewed { forecast, .. } => {
                forecast.links = advisories;
                forecast.incomplete_link_holders = incomplete;
            }
            ApplyReport::Reviewed { .. }
            | ApplyReport::Written { .. }
            | ApplyReport::AlreadyApplied { .. } => {}
        }
        self
    }

    /// The report listing `violations` as those a forced plan lets through,
    /// citing `cited`: in a preview's forecast, or in the applied report
    /// itself.
    #[must_use]
    pub fn with_forced(mut self, violations: Vec<SchemaViolation>, cited: Vec<RuleSet>) -> Self {
        match &mut self {
            ApplyReport::Applied {
                forced, rule_sets, ..
            } => {
                *forced = violations;
                *rule_sets = cited;
            }
            ApplyReport::Previewed { forecast, .. } => {
                forecast.forced = violations;
                forecast.rule_sets = cited;
            }
            ApplyReport::Reviewed { .. }
            | ApplyReport::Written { .. }
            | ApplyReport::AlreadyApplied { .. } => {}
        }
        self
    }
}
