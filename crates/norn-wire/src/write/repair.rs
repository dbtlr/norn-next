//! `repair`: plan the fixes the vault's findings call for.
//!
//! **A repair is selected like a validate and planned in batches.** The
//! request carries validate's selection — a conjunction of predicates, the
//! kinds, fields, link targets and severity to repair, and the one rule whose
//! findings to repair — and plans the fixes for the findings it selects, by document in path
//! order. `limit` is a soft target in selected findings, read as validate's
//! page limit is: `null` leaves it to the host's default page and the host's
//! ceiling caps the request. A batch is never cut inside a document, so it
//! extends through the last findings of its last document, past the host's
//! ceiling where that one document holds more selected findings. The cursor
//! `after` continues from the last document path a batch covered.
//!
//! **A repair states its mode, as every write does.** There is no default: a
//! request naming neither `preview` nor `apply` does not read. It has no
//! `force` and no `conditions`: what a repair writes it derives from the
//! findings, and a result the schema refuses is a finding skipped, never a
//! write let through.
//!
//! **The threshold gates what the plan writes.** A fix is made at one
//! [`Confidence`]; the plan holds the fixes the threshold admits and skips
//! the others as below the threshold. A request naming none is read at
//! [`Confidence::DEFAULT_THRESHOLD`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::VaultAddress;
use crate::apply::ApplyMode;
use crate::approval::{AnswerForm, Approval};
use crate::cursor::Cursor;
use crate::finding::Severity;
use crate::finding_selector::FindingSelector;
use crate::plan::document::Confidence;
use crate::plan::operation::written;
use crate::predicate::Predicate;

// These params are what the `repair` verb carries: `Verb::Repair` names the
// verb, and the host handler `Host::repair` reads the selection from them and
// plans the fixes. The roadmap note lives here rather than in the doc comment
// schemars lifts into the published schema.
/// What a `repair` request carries.
///
/// On the wire the selection is validate's, beside the repair's own keys:
/// `{"vault":…,"mode":"preview","kinds":["document/undeclared-tag"],"threshold":"declared"}`.
/// The lists are left out where empty, and the optional keys where absent.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct RepairParams {
    /// The vault repaired.
    pub vault: VaultAddress,
    /// Whether to preview the repair or apply it. There is no default.
    pub mode: ApplyMode,
    /// The conjunction a finding's document must satisfy. Empty repairs every
    /// finding in the vault.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub predicates: Vec<Predicate>,
    /// The kinds to repair, each a kind, the shorthand or a family. A finding
    /// several entries select is repaired once. Empty repairs every kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<FindingSelector>,
    /// The frontmatter fields whose findings to repair, by exact name: a finding
    /// of a `field/` kind about any of them. A finding about a link or a tag
    /// a field holds is about that link or tag, and is not selected. Empty
    /// repairs findings whatever they are about. A field that is not in the
    /// schema and that no document carries is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// The written link targets whose findings to repair: a finding of a `link/`
    /// kind, or of `field/wrong-target-type`, about a link written to any of
    /// them. Text without `#` matches the link with any heading or block, and
    /// text with one matches that whole address. A whole `[[link]]` is
    /// read without its brackets and alias, and other text is compared to the
    /// byte with the address a finding shows: a Markdown link's path keeps its
    /// percent-encoding, its heading or block is percent-decoded, and backslash
    /// escapes and entities are resolved in both. Empty repairs findings
    /// whatever they are about. Other text holding a link's own syntax, such as
    /// `[[gone` or `a](b`, names no link and is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// The one severity to repair. `null` repairs every severity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    /// The one schema rule whose findings to repair: those citing it. `null`
    /// repairs findings whatever rules they cite, and those citing none. A
    /// rule the pinned schema does not declare is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// A soft target for how many selected findings a batch plans. `null`
    /// leaves it to the host's default page, and the host's ceiling caps the
    /// request. A batch is never cut inside a document, so it extends
    /// through the last findings of its last document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Where a batch continues from: the cursor a previous batch answered,
    /// which names the last document path it covered. `null` starts at the
    /// first document. A cursor from any other request is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Cursor>,
    /// The weakest confidence the plan writes a fix at. `null` is `derived`:
    /// declared and derived fixes are written and suggested ones are skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<Confidence>,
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

impl RepairParams {
    /// A request to `mode` the repair of every finding of every kind in
    /// `vault`, at the default threshold, from the first document.
    pub const fn new(vault: VaultAddress, mode: ApplyMode) -> Self {
        RepairParams {
            vault,
            mode,
            predicates: Vec::new(),
            kinds: Vec::new(),
            fields: Vec::new(),
            targets: Vec::new(),
            severity: None,
            rule: None,
            limit: None,
            after: None,
            threshold: None,
            answer: None,
            approve: None,
        }
    }

    /// The request filtered by `predicates`.
    #[must_use]
    pub fn with_predicates(mut self, predicates: impl IntoIterator<Item = Predicate>) -> Self {
        self.predicates = predicates.into_iter().collect();
        self
    }

    /// The request repairing `kinds` alone.
    #[must_use]
    pub fn with_kinds(
        mut self,
        kinds: impl IntoIterator<Item = impl Into<FindingSelector>>,
    ) -> Self {
        self.kinds = kinds.into_iter().map(Into::into).collect();
        self
    }

    /// The request repairing the findings about any of the frontmatter
    /// fields `fields` alone.
    #[must_use]
    pub fn with_fields(mut self, fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.fields = fields.into_iter().map(Into::into).collect();
        self
    }

    /// The request repairing the findings about a link written to any of
    /// `targets` alone.
    #[must_use]
    pub fn with_targets(mut self, targets: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.targets = targets.into_iter().map(Into::into).collect();
        self
    }

    /// The request repairing the findings at `severity` alone.
    #[must_use]
    pub const fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = Some(severity);
        self
    }

    /// The request repairing the findings citing the rule `rule` alone.
    #[must_use]
    pub fn with_rule(mut self, rule: impl Into<String>) -> Self {
        self.rule = Some(rule.into());
        self
    }

    /// The request targeting a batch of `limit` selected findings.
    #[must_use]
    pub const fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The request continuing from `after`.
    #[must_use]
    pub fn with_after(mut self, after: Cursor) -> Self {
        self.after = Some(after);
        self
    }

    /// The request writing fixes at `threshold` and stronger.
    #[must_use]
    pub const fn with_threshold(mut self, threshold: Confidence) -> Self {
        self.threshold = Some(threshold);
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

    /// The threshold the request is read at: the one it names, or
    /// [`Confidence::DEFAULT_THRESHOLD`].
    pub fn threshold(&self) -> Confidence {
        self.threshold.unwrap_or(Confidence::DEFAULT_THRESHOLD)
    }
}
