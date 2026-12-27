//! A review: every change and every warning of one plan, in short.
//!
//! **A review is built here, beside the plan and the forecast it reads.** The
//! forecast, each operation and each operation kind are matched whole, and the
//! forecast and its link advisories are `#[non_exhaustive]` to every other
//! crate. So an operation kind, a forecast part or a link advisory minted
//! without a place in the review does not compile. The plan itself is read
//! field by field, so a field added to it needs its place here by hand. What a
//! review shows is what a caller approves, so nothing may reach a plan or its
//! forecast unshown.
//!
//! **The note text the caller sent is left out. Each field value and what the
//! host worked out are shown.** The plan alone cannot tell them apart: a created
//! document's text may be the caller's, a template's or both. The host says
//! which in [`ReviewSources`].
//!
//! **Equal changes are one entry, compared whole.** Two changes that differ
//! only in the text a review leaves out are two entries, since one entry would
//! say that one change was made to all its paths. Each change is looked up once
//! by all it holds, so grouping costs the size of the plan.
//!
//! **The entries read in the order in which each document is changed**
//! ([`Listed`]). So a change that an earlier entry equals starts another one
//! where a document it touches was changed in between. Two changes that differ
//! only in the text left out can trade places unseen.

use std::collections::{BTreeMap, HashMap};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::approval::Approval;
use crate::cursor::Cursor;
use crate::document::{DocumentPath, LinkFamily};
use crate::finding::FindingKind;
use crate::finding_row::ValueHead;
use crate::plan::advisory::RepairAdvisories;
use crate::plan::document::{CitedFinding, Confidence, Provenance, ResolvedPlan, SkipReason};
use crate::plan::forecast::{FilePath, FolderPath, Forecast, LinkAdvisory};
use crate::plan::operation::{LinkRewrite, Operation, OperationId, OperationKind};
use crate::plan::outcome::SchemaViolation;
use crate::plan::value::{AuthoredValue, ValueMap};
use crate::plan::write_target::WriteTarget;
use crate::reload::ControlFile;

/// Every change and every warning of one plan. An empty list is left out.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Review {
    /// Send this back with the same request to make exactly these changes.
    /// Absent where sending the same request again could not apply it: change
    /// the request, or preview again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    /// Every change, equal changes stated once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<ReviewedChange>,
    /// The folders made for the files created.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders_made: Vec<FolderPath>,
    /// The folders left empty, which are removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders_removed: Vec<FolderPath>,
    /// Every warning, equal warnings stated once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<ReviewedWarning>,
    /// What a repair left for later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<ReviewedRepair>,
}

impl Review {
    /// The review of `plan` and its `forecast`, with no approval.
    pub fn of(plan: &ResolvedPlan, forecast: &Forecast, sources: &ReviewSources<'_>) -> Self {
        Review {
            approval: None,
            changes: changes(plan, sources),
            folders_made: forecast.folders_made.clone(),
            folders_removed: forecast.folders_removed.clone(),
            warnings: ReviewedWarning::all_of(forecast),
            repair: ReviewedRepair::of(plan, sources),
        }
    }

    /// The review, approved by sending back `approval`.
    #[must_use]
    pub fn with_approval(mut self, approval: Option<Approval>) -> Self {
        self.approval = approval;
        self
    }
}

/// What a review reads beside the plan and its forecast.
#[derive(Clone, Copy, Debug)]
pub struct ReviewSources<'a> {
    /// Whether the host wrote the operations itself, as a repair, a starter
    /// schema and a migration do, so that every value they write is shown, and
    /// what a repair was planned from is believed.
    pub worked_out: bool,
    /// What the documents the plan creates hold beside the text the caller sent
    /// for them.
    pub filled: &'a FilledDocuments,
    /// The file a write of the vault schema lands in.
    pub schema_file: &'a str,
    /// The file a write of the vault config lands in.
    pub config_file: &'a str,
}

/// What the documents a plan creates hold beside the text the caller sent for
/// them, by the path and the whole text each is created with. A plan can create
/// at one path more than once.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FilledDocuments(BTreeMap<DocumentPath, BTreeMap<String, FilledDocument>>);

impl FilledDocuments {
    /// Add what was filled in the document created at `path` with `content`.
    /// Of two that share both, a review tells what was filled in either, which
    /// each of them holds.
    pub fn add(&mut self, path: DocumentPath, content: String, filled: FilledDocument) {
        let held = self.0.entry(path).or_default().entry(content).or_default();
        let mut fields = std::mem::take(&mut held.fields).into_entries();
        for (field, value) in filled.fields.into_entries() {
            if !fields.iter().any(|(held, _)| *held == field) {
                fields.push((field, value));
            }
        }
        held.fields = ValueMap::new(fields).expect("each field is held once");
        held.body = held.body.take().or(filled.body);
    }

    fn of(&self, path: &DocumentPath, content: &str) -> Option<&FilledDocument> {
        self.0.get(path)?.get(content)
    }
}

/// What one created document holds beside the text the caller sent for it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FilledDocument {
    /// The fields the caller sent apart from the text, and those a template or a
    /// default gave a value.
    pub fields: ValueMap,
    /// The body a template wrote.
    pub body: Option<String>,
}

/// One change, and everything it is made to.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ReviewedChange {
    /// What is changed, and how.
    #[serde(flatten)]
    pub kind: ReviewedKind,
    /// For a repair, how sure it is of the change and what the change
    /// replaces.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<ReviewedFix>,
}

/// What one change does. The value a field gets is shown. The text a request
/// sent for a document is left out, and text the host worked out is shown.
///
/// On the wire a change is an object tagged `change`, by the kind of operation
/// it is:
/// `{"change":"set_frontmatter","field":"status","value":"done","paths":["a.md"]}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReviewedKind {
    /// Documents are created.
    #[non_exhaustive]
    CreateDocument {
        /// Where.
        paths: Vec<DocumentPath>,
        /// The fields sent for it and those a default or a template filled, with
        /// their values. Frontmatter inside a text that was sent is not shown.
        #[serde(default, skip_serializing_if = "ValueMap::is_empty")]
        fields: ValueMap,
        /// The body a template wrote.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    /// One text is replaced by another.
    #[non_exhaustive]
    StrReplace {
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// Documents are moved.
    #[non_exhaustive]
    MoveDocument {
        /// Each move.
        moves: Vec<ReviewedMove>,
    },
    /// Documents are removed.
    #[non_exhaustive]
    DeleteDocument {
        /// The documents removed.
        paths: Vec<DocumentPath>,
    },
    /// A link's address is rewritten.
    #[non_exhaustive]
    RewriteLink {
        /// The syntax of the link.
        syntax: LinkFamily,
        /// The old address.
        from: String,
        /// The new address.
        to: String,
        /// Every document that holds the link.
        paths: Vec<DocumentPath>,
    },
    /// A link's heading or block is rewritten.
    #[non_exhaustive]
    RewriteAnchor {
        /// The syntax of the link.
        syntax: LinkFamily,
        /// The link's address.
        address: String,
        /// The old heading or block.
        from: String,
        /// The new one.
        to: String,
        /// Every document that holds the link.
        paths: Vec<DocumentPath>,
    },
    /// A tag is renamed.
    #[non_exhaustive]
    RewriteTag {
        /// The old tag.
        from: String,
        /// The new one.
        to: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A field is set.
    #[non_exhaustive]
    SetFrontmatter {
        /// The field.
        field: String,
        /// Its new value.
        value: AuthoredValue,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A field is removed.
    #[non_exhaustive]
    RemoveFrontmatter {
        /// The field.
        field: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A field is renamed.
    #[non_exhaustive]
    RenameFrontmatter {
        /// The old field.
        field: String,
        /// The new one.
        to: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A value is added to a list.
    #[non_exhaustive]
    PushFrontmatter {
        /// The field.
        field: String,
        /// The value.
        value: AuthoredValue,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A value is removed from a list.
    #[non_exhaustive]
    PopFrontmatter {
        /// The field.
        field: String,
        /// The value.
        value: AuthoredValue,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// Everything after the frontmatter is replaced.
    #[non_exhaustive]
    ReplaceBody {
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A section's body is replaced.
    #[non_exhaustive]
    ReplaceSection {
        /// The section's heading.
        heading: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// Text is added to a section.
    #[non_exhaustive]
    AppendToSection {
        /// The section's heading.
        heading: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// A section is removed.
    #[non_exhaustive]
    DeleteSection {
        /// The section's heading.
        heading: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// Text is inserted before a heading.
    #[non_exhaustive]
    InsertBeforeHeading {
        /// The heading.
        heading: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// Text is inserted after a heading.
    #[non_exhaustive]
    InsertAfterHeading {
        /// The heading.
        heading: String,
        /// The documents changed.
        paths: Vec<DocumentPath>,
    },
    /// The vault schema or the vault config is written.
    #[non_exhaustive]
    WriteControlFile {
        /// Which of the two.
        file: ControlFile,
        /// The file it lands in: relative to the vault root, or absolute for
        /// a schema outside the vault.
        lands_in: String,
        /// Its whole text, where the host worked it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
}

/// One document's move.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ReviewedMove {
    /// Where it stands.
    pub from: DocumentPath,
    /// Where it is moved to.
    pub to: DocumentPath,
}

/// How sure a repair is of one fix, and what the fix replaces.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ReviewedFix {
    /// How sure the repair is.
    pub confidence: Confidence,
    /// The value replaced, where the finding holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<ReviewedValue>,
}

/// A value, or as much of a long one as a finding keeps.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ReviewedValue {
    /// The value's text, at most its first 256 bytes.
    pub text: String,
    /// Written only where the text is cut: how many bytes the whole value has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_from: Option<u64>,
}

impl ReviewedValue {
    fn of(head: &ValueHead) -> Self {
        ReviewedValue {
            text: head.text().to_string(),
            cut_from: head.is_truncated().then(|| head.byte_length()),
        }
    }
}

/// One warning, and everything it is about.
///
/// On the wire a warning is an object tagged `warning`:
/// `{"warning":"drifted","paths":["a.md"]}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "warning", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReviewedWarning {
    /// These files already hold what the plan wants.
    #[non_exhaustive]
    AlreadyLanded {
        /// The files.
        paths: Vec<DocumentPath>,
    },
    /// These files held neither what the refused plan expected nor what it
    /// wanted, and may already carry its change.
    #[non_exhaustive]
    Drifted {
        /// The files.
        paths: Vec<DocumentPath>,
    },
    /// The force lets a new schema violation through.
    #[non_exhaustive]
    SchemaViolation {
        /// The finding it becomes.
        kind: FindingKind,
        /// The field, tag or link it is about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        /// The violation in words.
        message: String,
        /// The offending value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<ReviewedValue>,
        /// The schema rules it breaks.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<String>,
        /// The documents that hold it.
        paths: Vec<DocumentPath>,
    },
    /// A link to look at.
    #[non_exhaustive]
    Link {
        /// What becomes of it.
        outcome: LinkOutcome,
        /// The syntax of the link.
        syntax: LinkFamily,
        /// The link's address.
        address: String,
        /// Every document that holds it.
        paths: Vec<DocumentPath>,
    },
    /// The links of these documents could not be checked in full, so a warning
    /// may be missing.
    #[non_exhaustive]
    LinksUnchecked {
        /// The documents.
        paths: Vec<DocumentPath>,
    },
    /// A folder move leaves these files where they are.
    #[non_exhaustive]
    LeftBehind {
        /// The files.
        files: Vec<FilePath>,
    },
}

/// What becomes of a link a caller should look at.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LinkOutcome {
    /// Left as written: it names several documents.
    SkippedAmbiguous,
    /// Left as written: its syntax cannot spell the new address.
    SkippedUnrepresentable,
    /// Left as written: no address names the target alone.
    SkippedTargetHasTwin,
    /// Left as written: its frontmatter value cannot hold the new address.
    SkippedWouldCorruptFrontmatter,
    /// Left as written: its text gives no place to write an address.
    SkippedNotRewritable,
    /// Left as written: it has no place of its own in the document's text.
    SkippedUnplaced,
    /// It names nothing after the change.
    LeftBroken,
    /// It names several documents after the change.
    MadeAmbiguous,
    /// It names another document after the change.
    Retargeted,
}

impl LinkOutcome {
    const fn of(advisory: &LinkAdvisory) -> Self {
        match advisory {
            LinkAdvisory::SkippedAmbiguous { .. } => LinkOutcome::SkippedAmbiguous,
            LinkAdvisory::SkippedUnrepresentable { .. } => LinkOutcome::SkippedUnrepresentable,
            LinkAdvisory::SkippedTargetHasTwin { .. } => LinkOutcome::SkippedTargetHasTwin,
            LinkAdvisory::SkippedWouldCorruptFrontmatter { .. } => {
                LinkOutcome::SkippedWouldCorruptFrontmatter
            }
            LinkAdvisory::SkippedNotRewritable { .. } => LinkOutcome::SkippedNotRewritable,
            LinkAdvisory::SkippedUnplaced { .. } => LinkOutcome::SkippedUnplaced,
            LinkAdvisory::LeftBroken { .. } => LinkOutcome::LeftBroken,
            LinkAdvisory::MadeAmbiguous { .. } => LinkOutcome::MadeAmbiguous,
            LinkAdvisory::Retargeted { .. } => LinkOutcome::Retargeted,
        }
    }
}

impl ReviewedWarning {
    /// Every warning `forecast` holds. The folders it makes and removes are
    /// changes, which a review states beside its warnings.
    pub fn all_of(forecast: &Forecast) -> Vec<Self> {
        let Forecast {
            landed,
            drifted,
            folders_made: _,
            folders_removed: _,
            forced,
            rule_sets,
            links,
            incomplete_link_holders,
            left_behind,
        } = forecast;
        let mut warnings = Vec::new();
        if !landed.is_empty() {
            warnings.push(ReviewedWarning::AlreadyLanded {
                paths: landed.clone(),
            });
        }
        if !drifted.is_empty() {
            warnings.push(ReviewedWarning::Drifted {
                paths: drifted.clone(),
            });
        }
        let rules: BTreeMap<u64, &[String]> = rule_sets
            .iter()
            .map(|set| (set.id, set.rules.as_slice()))
            .collect();
        let mut grouped = Grouped::default();
        for violation in forced {
            let SchemaViolation {
                path,
                kind,
                target,
                message,
                value,
                rule_set,
            } = violation;
            let warning = ReviewedWarning::SchemaViolation {
                kind: *kind,
                target: target.clone(),
                message: shared_words(message, path),
                value: value.as_ref().map(ReviewedValue::of),
                rules: rule_set
                    .and_then(|id| rules.get(&id))
                    .map_or_else(Vec::new, |rules| rules.to_vec()),
                paths: Vec::new(),
            };
            let entry = grouped.entry(warning, "");
            if let ReviewedWarning::SchemaViolation { paths, .. } = entry {
                paths.push(path.clone());
            }
        }
        for advisory in links {
            let link = advisory.link();
            let warning = ReviewedWarning::Link {
                outcome: LinkOutcome::of(advisory),
                syntax: link.syntax,
                address: link.address.clone(),
                paths: Vec::new(),
            };
            let entry = grouped.entry(warning, "");
            if let ReviewedWarning::Link { paths, .. } = entry {
                paths.push(link.holder.clone());
            }
        }
        warnings.extend(grouped.entries);
        if let Some(holders) = incomplete_link_holders
            && !holders.is_empty()
        {
            warnings.push(ReviewedWarning::LinksUnchecked {
                paths: holders.to_vec(),
            });
        }
        if !left_behind.is_empty() {
            warnings.push(ReviewedWarning::LeftBehind {
                files: left_behind.clone(),
            });
        }
        warnings
    }
}

/// `message` without the name of the document it opens with, which `paths`
/// lists: the same violation in two documents is one warning.
fn shared_words(message: &str, path: &DocumentPath) -> String {
    message
        .strip_prefix(&format!("`{path}` "))
        .unwrap_or(message)
        .to_string()
}

/// What a repair left for later. None of it is covered by the approval.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ReviewedRepair {
    /// How many findings were left alone, by reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCount>,
    /// How many selected findings remain after this batch. On the first batch
    /// only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
    /// Send this as `after` for the next batch. Absent where nothing remains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Box<Cursor>>,
    /// How many advisories the repair raised about the vault's schema. Absent
    /// where it looked for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisories: Option<u64>,
}

/// What `plan` was planned from, where the host says it: a plan a caller sends
/// can hold any provenance.
fn provenance<'p>(plan: &'p ResolvedPlan, sources: &ReviewSources<'_>) -> Option<&'p Provenance> {
    plan.provenance.as_ref().filter(|_| sources.worked_out)
}

impl ReviewedRepair {
    /// What the repair that made `plan` left, where a repair made it.
    pub(crate) fn of(plan: &ResolvedPlan, sources: &ReviewSources<'_>) -> Option<Self> {
        provenance(plan, sources).map(ReviewedRepair::from_provenance)
    }

    fn from_provenance(provenance: &Provenance) -> Self {
        let Provenance {
            finding_generation: _,
            // Shown with each change it fixes.
            citations: _,
            skipped,
            remaining,
            cursor,
            advisories,
        } = provenance;
        let mut counts: Vec<SkippedCount> = Vec::new();
        for finding in skipped {
            // The reasons are a short closed list.
            match counts.iter_mut().find(|held| held.reason == finding.reason) {
                Some(held) => held.count += 1,
                None => counts.push(SkippedCount {
                    reason: finding.reason,
                    count: 1,
                }),
            }
        }
        ReviewedRepair {
            skipped: counts,
            remaining: *remaining,
            cursor: cursor.clone(),
            advisories: match advisories {
                Some(RepairAdvisories::Computed(computed)) => Some(computed.total()),
                Some(RepairAdvisories::Omitted(_)) | None => None,
            },
        }
    }
}

/// How many findings a repair left alone for one reason.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct SkippedCount {
    /// Why.
    pub reason: SkipReason,
    /// How many.
    pub count: u64,
}

/// Entries in the order first met, each found again by all it holds before
/// anything is listed under it.
struct Grouped<T> {
    entries: Vec<T>,
    at: HashMap<String, usize>,
}

impl<T> Default for Grouped<T> {
    fn default() -> Self {
        Grouped {
            entries: Vec::new(),
            at: HashMap::new(),
        }
    }
}

impl<T: Serialize> Grouped<T> {
    /// The entry equal to `bare`, which lists nothing yet, and to the text
    /// `hidden` that a review leaves out.
    fn entry(&mut self, bare: T, hidden: &str) -> &mut T {
        let key = serde_json::to_string(&(&bare, hidden)).expect("a reviewed entry serializes");
        let at = *self.at.entry(key).or_insert_with(|| {
            self.entries.push(bare);
            self.entries.len() - 1
        });
        &mut self.entries[at]
    }
}

/// The entries of a review's changes, so that those holding one document read
/// in the order in which it is changed.
///
/// A change joins the first entry that equals it and stands no earlier than any
/// entry its documents are in already. Taking the first keeps the entries few
/// where many documents get the same changes in different orders. The equal
/// entries are searched by halves, so a change costs little more however many
/// there are.
#[derive(Default)]
struct Listed {
    entries: Vec<ReviewedChange>,
    /// The places of the entries that equal one another, in order.
    at: HashMap<String, Vec<usize>>,
    /// The place of the last entry each document is in, by its path in small
    /// letters: a root can read two spellings as one document. Where it does not,
    /// an entry more than is needed says nothing false.
    last: HashMap<String, usize>,
}

impl Listed {
    /// The entry that takes a change equal to `bare`, which lists nothing yet,
    /// and to the text `hidden` that a review leaves out, made to `documents`.
    fn entry(
        &mut self,
        bare: ReviewedChange,
        hidden: &str,
        documents: &[&DocumentPath],
    ) -> &mut ReviewedChange {
        let key = serde_json::to_string(&(&bare, hidden)).expect("a reviewed entry serializes");
        let documents = documents
            .iter()
            .map(|path| path.as_str().to_ascii_lowercase());
        let documents: Vec<String> = documents.collect();
        let last = documents.iter().filter_map(|path| self.last.get(path));
        let from = last.copied().max().unwrap_or_default();
        let equals = self.at.entry(key).or_default();
        let joined = equals.partition_point(|at| *at < from);
        let at = match equals.get(joined) {
            Some(at) => *at,
            None => {
                equals.push(self.entries.len());
                self.entries.push(bare);
                self.entries.len() - 1
            }
        };
        for path in documents {
            self.last.insert(path, at);
        }
        &mut self.entries[at]
    }
}

/// Every change of `plan`: each operation's own, then the links it rewrites.
fn changes(plan: &ResolvedPlan, sources: &ReviewSources<'_>) -> Vec<ReviewedChange> {
    let cited: HashMap<&str, &[CitedFinding]> = provenance(plan, sources)
        .iter()
        .flat_map(|provenance| &provenance.citations)
        .map(|citation| (citation.operation.as_str(), citation.findings.as_slice()))
        .collect();
    let mut listed = Listed::default();
    for operation in &plan.operations {
        let Operation {
            kind,
            id,
            requires: _,
            footnote: _,
            conditions: _,
            cascade,
        } = operation;
        let fixes = fixes(
            id.as_ref()
                .and_then(|id: &OperationId| cited.get(id.as_str()))
                .copied()
                .unwrap_or_default(),
        );
        if let Some(change) = Described::of(kind, sources) {
            change.listed_in(&mut listed, fixes);
        }
        for LinkRewrite {
            path,
            syntax,
            from,
            to,
        } in cascade
        {
            Described::link(path, *syntax, from, to).listed_in(&mut listed, Vec::new());
        }
    }
    listed.entries
}

/// Each different fix among `findings`, once.
fn fixes(findings: &[CitedFinding]) -> Vec<ReviewedFix> {
    let mut grouped = Grouped::default();
    for finding in findings {
        let CitedFinding {
            finding: _,
            value,
            confidence,
            notes: _,
        } = finding;
        grouped.entry(
            ReviewedFix {
                confidence: *confidence,
                replaces: value.as_ref().map(ReviewedValue::of),
            },
            "",
        );
    }
    grouped.entries
}

/// One operation's change before it is grouped: its kind listing nothing, the
/// text the review leaves out, and what it is made to.
struct Described {
    kind: ReviewedKind,
    hidden: String,
    touched: Touched,
}

enum Touched {
    Document(DocumentPath),
    Move(ReviewedMove),
    /// The kind names its one file itself.
    Named,
}

impl Described {
    fn at(kind: ReviewedKind, hidden: String, path: &DocumentPath) -> Self {
        Described {
            kind,
            hidden,
            touched: Touched::Document(path.clone()),
        }
    }

    fn link(path: &DocumentPath, syntax: LinkFamily, from: &str, to: &str) -> Self {
        let kind = ReviewedKind::RewriteLink {
            syntax,
            from: from.to_string(),
            to: to.to_string(),
            paths: Vec::new(),
        };
        Described::at(kind, String::new(), path)
    }

    /// The change `kind` makes. `None` for a wikilink rewrite, whose changes
    /// are the links its cascade rewrites, and for a kind or a target that
    /// planning expands, which no plan with a review still carries.
    fn of(kind: &OperationKind, sources: &ReviewSources<'_>) -> Option<Self> {
        let paths = Vec::new;
        Some(match kind {
            OperationKind::CreateDocument { path, content } => {
                let filled = sources.filled.of(path, content);
                let filled = filled.cloned().unwrap_or_default();
                let kind = ReviewedKind::CreateDocument {
                    paths: paths(),
                    fields: filled.fields,
                    body: filled.body,
                };
                Described::at(kind, content.clone(), path)
            }
            OperationKind::StrReplace {
                path,
                old_str,
                new_str,
            } => Described::at(
                ReviewedKind::StrReplace { paths: paths() },
                serde_json::to_string(&(old_str, new_str)).expect("two texts serialize"),
                path,
            ),
            OperationKind::MoveDocument { from, to } => Described {
                kind: ReviewedKind::MoveDocument { moves: Vec::new() },
                hidden: String::new(),
                touched: Touched::Move(ReviewedMove {
                    from: from.clone(),
                    to: to.clone(),
                }),
            },
            // What becomes of the links naming it is shown link by link, among
            // the changes or the warnings.
            OperationKind::DeleteDocument { path, backlinks: _ } => Described::at(
                ReviewedKind::DeleteDocument { paths: paths() },
                String::new(),
                path,
            ),
            OperationKind::RewriteLink {
                path,
                syntax,
                from,
                to,
            } => Described::link(path, *syntax, from, to),
            OperationKind::RewriteAnchor {
                path,
                syntax,
                address,
                from,
                to,
            } => {
                let kind = ReviewedKind::RewriteAnchor {
                    syntax: *syntax,
                    address: address.clone(),
                    from: from.clone(),
                    to: to.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::RewriteTag { path, from, to } => {
                let kind = ReviewedKind::RewriteTag {
                    from: from.clone(),
                    to: to.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::SetFrontmatter {
                target: WriteTarget::Path(path),
                field,
                value,
            } => {
                let kind = ReviewedKind::SetFrontmatter {
                    field: field.clone(),
                    value: value.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::RemoveFrontmatter {
                target: WriteTarget::Path(path),
                field,
            } => {
                let kind = ReviewedKind::RemoveFrontmatter {
                    field: field.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::RenameFrontmatter {
                target: WriteTarget::Path(path),
                field,
                to,
            } => {
                let kind = ReviewedKind::RenameFrontmatter {
                    field: field.clone(),
                    to: to.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::PushFrontmatter {
                target: WriteTarget::Path(path),
                field,
                value,
            } => {
                let kind = ReviewedKind::PushFrontmatter {
                    field: field.clone(),
                    value: value.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::PopFrontmatter {
                target: WriteTarget::Path(path),
                field,
                value,
            } => {
                let kind = ReviewedKind::PopFrontmatter {
                    field: field.clone(),
                    value: value.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::ReplaceBody { path, content } => Described::at(
                ReviewedKind::ReplaceBody { paths: paths() },
                content.clone(),
                path,
            ),
            OperationKind::ReplaceSection {
                path,
                heading,
                content,
            } => {
                let kind = ReviewedKind::ReplaceSection {
                    heading: heading.clone(),
                    paths: paths(),
                };
                Described::at(kind, content.clone(), path)
            }
            OperationKind::AppendToSection {
                path,
                heading,
                content,
            } => {
                let kind = ReviewedKind::AppendToSection {
                    heading: heading.clone(),
                    paths: paths(),
                };
                Described::at(kind, content.clone(), path)
            }
            OperationKind::DeleteSection { path, heading } => {
                let kind = ReviewedKind::DeleteSection {
                    heading: heading.clone(),
                    paths: paths(),
                };
                Described::at(kind, String::new(), path)
            }
            OperationKind::InsertBeforeHeading {
                path,
                heading,
                content,
            } => {
                let kind = ReviewedKind::InsertBeforeHeading {
                    heading: heading.clone(),
                    paths: paths(),
                };
                Described::at(kind, content.clone(), path)
            }
            OperationKind::InsertAfterHeading {
                path,
                heading,
                content,
            } => {
                let kind = ReviewedKind::InsertAfterHeading {
                    heading: heading.clone(),
                    paths: paths(),
                };
                Described::at(kind, content.clone(), path)
            }
            OperationKind::WriteControlFile { file, content } => {
                let lands_in = match file {
                    ControlFile::Schema => sources.schema_file,
                    ControlFile::Config => sources.config_file,
                };
                Described {
                    kind: ReviewedKind::WriteControlFile {
                        file: *file,
                        lands_in: lands_in.to_string(),
                        content: sources.worked_out.then(|| content.clone()),
                    },
                    hidden: content.clone(),
                    touched: Touched::Named,
                }
            }
            OperationKind::RewriteWikilink { old: _, new: _ }
            | OperationKind::MoveFolder { from: _, to: _ }
            | OperationKind::CreateByRule {
                rule: _,
                variables: _,
                fields: _,
                body: _,
            }
            | OperationKind::SetFrontmatter {
                target: WriteTarget::Where(_),
                ..
            }
            | OperationKind::RemoveFrontmatter {
                target: WriteTarget::Where(_),
                ..
            }
            | OperationKind::RenameFrontmatter {
                target: WriteTarget::Where(_),
                ..
            }
            | OperationKind::PushFrontmatter {
                target: WriteTarget::Where(_),
                ..
            }
            | OperationKind::PopFrontmatter {
                target: WriteTarget::Where(_),
                ..
            } => return None,
        })
    }

    /// List this change under the entry of its equals, fixing `fixes`.
    fn listed_in(self, listed: &mut Listed, fixes: Vec<ReviewedFix>) {
        let Described {
            kind,
            hidden,
            touched,
        } = self;
        let documents = match (&kind, &touched) {
            // The links, headings and tags of a document are rewritten at once,
            // after every other change, whatever the order of the operations.
            (
                ReviewedKind::RewriteLink { .. }
                | ReviewedKind::RewriteAnchor { .. }
                | ReviewedKind::RewriteTag { .. },
                _,
            ) => Vec::new(),
            (_, Touched::Document(path)) => vec![path],
            (_, Touched::Move(moved)) => vec![&moved.from, &moved.to],
            (_, Touched::Named) => Vec::new(),
        };
        let entry = listed.entry(ReviewedChange { kind, fixes }, &hidden, &documents);
        match (&mut entry.kind, touched) {
            (ReviewedKind::MoveDocument { moves }, Touched::Move(moved)) => moves.push(moved),
            (
                ReviewedKind::CreateDocument { paths, .. }
                | ReviewedKind::StrReplace { paths }
                | ReviewedKind::DeleteDocument { paths }
                | ReviewedKind::RewriteLink { paths, .. }
                | ReviewedKind::RewriteAnchor { paths, .. }
                | ReviewedKind::RewriteTag { paths, .. }
                | ReviewedKind::SetFrontmatter { paths, .. }
                | ReviewedKind::RemoveFrontmatter { paths, .. }
                | ReviewedKind::RenameFrontmatter { paths, .. }
                | ReviewedKind::PushFrontmatter { paths, .. }
                | ReviewedKind::PopFrontmatter { paths, .. }
                | ReviewedKind::ReplaceBody { paths }
                | ReviewedKind::ReplaceSection { paths, .. }
                | ReviewedKind::AppendToSection { paths, .. }
                | ReviewedKind::DeleteSection { paths, .. }
                | ReviewedKind::InsertBeforeHeading { paths, .. }
                | ReviewedKind::InsertAfterHeading { paths, .. },
                Touched::Document(path),
            ) => paths.push(path),
            (ReviewedKind::WriteControlFile { .. }, Touched::Named) => {}
            (kind, _) => unreachable!("{kind:?} is described with what it is made to"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::VaultAddress;
    use crate::name::VaultName;
    use crate::plan::backlinks::Backlinks;
    use crate::plan::document::{Citation, LinkKey, SkippedFinding};
    use crate::plan::hash::ContentHash;
    use crate::plan::root::RootIdentity;
    use crate::read::validate::RuleSet;
    use serde_json::{Value, json};

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).expect("a legal document path")
    }

    fn on(text: &str) -> WriteTarget {
        WriteTarget::path(path(text))
    }

    fn plan(kinds: impl IntoIterator<Item = OperationKind>) -> ResolvedPlan {
        ResolvedPlan::new(
            VaultAddress::name(VaultName::new("notes").expect("a name")),
            RootIdentity::from_device_and_inode(1, 2),
            kinds.into_iter().map(Operation::new).collect(),
            Vec::new(),
            Vec::new(),
        )
    }

    fn no_forecast() -> Forecast {
        Forecast::new(Vec::new(), Vec::new(), Vec::new())
    }

    fn sources(filled: &FilledDocuments) -> ReviewSources<'_> {
        ReviewSources {
            worked_out: false,
            filled,
            schema_file: "/shared/schema.yaml",
            config_file: ".norn/config.toml",
        }
    }

    /// The changes of `plan` as the wire writes them.
    fn told(plan: &ResolvedPlan, sources: &ReviewSources<'_>) -> Value {
        let review = Review::of(plan, &no_forecast(), sources);
        serde_json::to_value(&review).expect("a review serializes")["changes"].clone()
    }

    fn head(text: &str) -> ValueHead {
        let hash = ContentHash::from_sha256([7; 32]);
        ValueHead::of(text, hash)
    }

    /// Every advisory on a link, each on an address of its own.
    fn every_advisory() -> Vec<LinkAdvisory> {
        let kinds: [fn(LinkKey) -> LinkAdvisory; 9] = [
            LinkAdvisory::skipped_ambiguous,
            LinkAdvisory::skipped_unrepresentable,
            LinkAdvisory::skipped_target_has_twin,
            LinkAdvisory::skipped_would_corrupt_frontmatter,
            LinkAdvisory::skipped_not_rewritable,
            LinkAdvisory::skipped_unplaced,
            LinkAdvisory::left_broken,
            LinkAdvisory::made_ambiguous,
            LinkAdvisory::retargeted,
        ];
        kinds
            .iter()
            .enumerate()
            .map(|(at, kind)| {
                kind(LinkKey::new(
                    path(&format!("shown-holder-{at}.md")),
                    LinkFamily::Wikilink,
                    format!("shown-address-{at}"),
                ))
            })
            .collect()
    }

    /// Every text of `value` that starts with `shown`.
    fn marks(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::String(text) if text.starts_with("shown") => found.push(text.clone()),
            Value::Array(items) => items.iter().for_each(|item| marks(item, found)),
            Value::Object(fields) => fields.values().for_each(|field| marks(field, found)),
            _ => {}
        }
    }

    /// **A review shows every part of a forecast.** The forecast here fills
    /// every field its schema names and holds every advisory its schema names,
    /// each with a text of its own, so a warning added to either fails here
    /// until the review shows it.
    #[test]
    fn a_review_shows_every_warning_a_forecast_can_hold() {
        let violation = SchemaViolation::new(
            path("shown-forced.md"),
            FindingKind::NotOneOf,
            Some("shown-field".to_string()),
            "shown words",
        )
        .with_value(head("shown-value"))
        .citing(4);
        let mut forecast = Forecast::new(
            vec![path("shown-drifted.md")],
            vec![FolderPath::new("shown-made").expect("a folder")],
            vec![FolderPath::new("shown-removed").expect("a folder")],
        )
        .with_forced(
            vec![violation],
            vec![RuleSet::new(4, ["shown-rule".to_string()]).expect("a set")],
        )
        .with_links(every_advisory())
        .with_left_behind(vec![FilePath::new("shown-left.png").expect("a file")]);
        forecast.landed = vec![path("shown-landed.md")];
        forecast.incomplete_link_holders = Some(vec![path("shown-unchecked.md")].into());

        let whole = serde_json::to_value(&forecast).expect("a forecast serializes");
        let schema = |schema: schemars::Schema| serde_json::to_value(schema).expect("a schema");
        let fields = schema(schemars::schema_for!(Forecast))["properties"].clone();
        for field in fields.as_object().expect("properties").keys() {
            let mut found = Vec::new();
            marks(&whole[field], &mut found);
            assert!(
                !found.is_empty(),
                "the forecast's `{field}` has no case here"
            );
        }
        let advisories = schema(schemars::schema_for!(LinkAdvisory))["oneOf"].clone();
        assert_eq!(
            advisories.as_array().expect("every advisory").len(),
            every_advisory().len(),
            "a link advisory has no case here"
        );

        let none = FilledDocuments::default();
        let review = Review::of(&plan([]), &forecast, &sources(&none));
        let told = serde_json::to_value(&review).expect("a review serializes");
        let (mut held, mut shown) = (Vec::new(), Vec::new());
        marks(&whole, &mut held);
        marks(&told, &mut shown);
        held.sort();
        shown.sort();
        assert_eq!(held, shown);

        let outcomes: Vec<&str> = told["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .filter_map(|warning| warning["outcome"].as_str())
            .collect();
        let advised: Vec<&str> = forecast.links.iter().map(LinkAdvisory::as_str).collect();
        assert_eq!(outcomes, advised, "an advisory is told under another name");
    }

    /// **Equal warnings are one entry that lists every document**, and a
    /// violation of another value stands apart.
    #[test]
    fn equal_warnings_are_stated_once_with_every_path() {
        let broken = |holder: &str| {
            LinkAdvisory::left_broken(LinkKey::new(path(holder), LinkFamily::Wikilink, "b"))
        };
        let wrong = |holder: &str, value: &str| {
            let message = format!("`{holder}` disagrees");
            SchemaViolation::new(path(holder), FindingKind::NotOneOf, None, message)
                .with_value(head(value))
        };
        let forecast = no_forecast()
            .with_links(vec![broken("a.md"), broken("c.md")])
            .with_forced(
                vec![wrong("a.md", "x"), wrong("b.md", "y"), wrong("c.md", "x")],
                Vec::new(),
            );
        let told = serde_json::to_value(ReviewedWarning::all_of(&forecast)).expect("warnings");
        let paths: Vec<&Value> = told
            .as_array()
            .expect("warnings")
            .iter()
            .map(|warning| &warning["paths"])
            .collect();
        assert_eq!(
            paths,
            [
                &json!(["a.md", "c.md"]),
                &json!(["b.md"]),
                &json!(["a.md", "c.md"])
            ]
        );
    }

    /// **One change to many documents is one entry that lists them all, and
    /// two different changes are never told as one**, though the text that
    /// sets two edits apart is left out.
    #[test]
    fn equal_changes_are_stated_once_and_different_ones_apart() {
        let set = |at: &str, value: &str| {
            OperationKind::set_frontmatter(on(at), "status", AuthoredValue::string(value))
        };
        let none = FilledDocuments::default();
        let plan = plan([
            set("a.md", "done"),
            set("b.md", "done"),
            set("c.md", "open"),
            OperationKind::str_replace(path("a.md"), "old", "secret"),
            OperationKind::str_replace(path("b.md"), "old", "secret"),
            OperationKind::str_replace(path("c.md"), "old", "other"),
        ]);
        assert_eq!(
            told(&plan, &sources(&none)),
            json!([
                {"change":"set_frontmatter","field":"status","value":"done",
                 "paths":["a.md","b.md"]},
                {"change":"set_frontmatter","field":"status","value":"open","paths":["c.md"]},
                {"change":"str_replace","paths":["a.md","b.md"]},
                {"change":"str_replace","paths":["c.md"]},
            ])
        );
    }

    /// **A cascade's rewrite gives the old and the new address and every
    /// holder**, beside the move that caused it, which gives both paths.
    #[test]
    fn a_move_tells_both_paths_and_every_link_it_rewrites() {
        let mut plan = plan([OperationKind::move_document(path("a.md"), path("z/a.md"))]);
        plan.operations[0].cascade = ["c.md", "d.md"]
            .map(|holder| LinkRewrite::new(path(holder), LinkFamily::Wikilink, "a", "z/a"))
            .to_vec();
        let none = FilledDocuments::default();
        assert_eq!(
            told(&plan, &sources(&none)),
            json!([
                {"change":"move_document","moves":[{"from":"a.md","to":"z/a.md"}]},
                {"change":"rewrite_link","syntax":"wikilink","from":"a","to":"z/a",
                 "paths":["c.md","d.md"]},
            ])
        );
    }

    /// **No note text the caller sent is told, for any kind of operation**, while
    /// each says what it changes, and a field's change gives its value.
    #[test]
    fn a_change_leaves_out_the_text_the_caller_sent() {
        let sent = || AuthoredValue::string("secret");
        let kinds = [
            OperationKind::create_document(path("a.md"), "secret"),
            OperationKind::str_replace(path("a.md"), "secret", "secret"),
            OperationKind::DeleteDocument {
                path: path("a.md"),
                backlinks: Backlinks::LeftBroken,
            },
            OperationKind::set_frontmatter(on("a.md"), "status", sent()),
            OperationKind::push_frontmatter(on("a.md"), "tags", sent()),
            OperationKind::pop_frontmatter(on("a.md"), "tags", sent()),
            OperationKind::replace_body(path("a.md"), "secret"),
            OperationKind::replace_section(path("a.md"), "Log", "secret"),
            OperationKind::append_to_section(path("a.md"), "Log", "secret"),
            OperationKind::insert_before_heading(path("a.md"), "Log", "secret"),
            OperationKind::insert_after_heading(path("a.md"), "Log", "secret"),
        ];
        let none = FilledDocuments::default();
        for kind in kinds {
            let name = kind.name();
            let told = told(&plan([kind]), &sources(&none));
            assert_eq!(told[0]["change"], name);
            assert_eq!(told[0]["paths"], json!(["a.md"]), "{name}");
            // The value a field gets is what a reader approves. Text is not told.
            let valued = name.ends_with("_frontmatter");
            assert_eq!(told[0].get("value").is_some(), valued, "{told}");
            assert_eq!(told.to_string().contains("secret"), valued, "{told}");
        }
        let control = plan([OperationKind::write_control_file(
            ControlFile::Schema,
            "secret",
        )]);
        assert_eq!(
            told(&control, &sources(&none)),
            json!([{"change":"write_control_file","file":"schema","lands_in":"/shared/schema.yaml"}])
        );
    }

    /// The changes of the plan of `kinds`, each as its kind, its value where it
    /// has one, and what it is made to.
    fn read(kinds: impl IntoIterator<Item = OperationKind>) -> Vec<String> {
        let changes = told(&plan(kinds), &sources(&FilledDocuments::default()));
        let of = |change: &Value| {
            let made_to = match &change["moves"] {
                Value::Null => &change["paths"],
                moves => moves,
            };
            format!("{} {} {made_to}", change["change"], change["value"])
        };
        changes
            .as_array()
            .expect("the changes")
            .iter()
            .map(of)
            .collect()
    }

    fn set(at: &str, value: &str) -> OperationKind {
        OperationKind::set_frontmatter(on(at), "s", AuthoredValue::string(value))
    }

    /// **The entries that hold a document read in the order it is changed**, whatever
    /// spelling of its path names it. So two orders of these values that end
    /// differently do not read the same.
    #[test]
    fn repeated_changes_of_a_document_keep_their_order() {
        let ends = |b: [&str; 2]| {
            let [first, second] = b;
            read([
                set("a.md", "draft"),
                set("b.md", first),
                set("b.md", second),
                set("a.md", "final"),
            ])
        };
        assert_ne!(ends(["draft", "final"]), ends(["final", "draft"]));
        assert_ne!(
            read([set("a.md", "one"), set("A.md", "two"), set("a.md", "one")]),
            read([set("a.md", "one"), set("a.md", "one"), set("A.md", "two")])
        );
        assert_eq!(
            read([set("a.md", "one"), set("a.md", "two"), set("a.md", "one")]),
            [
                r#""set_frontmatter" "one" ["a.md"]"#,
                r#""set_frontmatter" "two" ["a.md"]"#,
                r#""set_frontmatter" "one" ["a.md"]"#,
            ]
        );
        assert_eq!(
            read([set("a.md", "one"), set("a.md", "one"), set("b.md", "one")]),
            [r#""set_frontmatter" "one" ["a.md","a.md","b.md"]"#]
        );
    }

    /// **Many documents that get the same changes in different orders share the
    /// entries**, and so do those that are moved and then changed.
    #[test]
    fn documents_changed_in_other_orders_share_their_entries() {
        let alternating = (0..40).flat_map(|index| {
            let at = format!("n{index:02}.md");
            let (one, two) = (set(&at, "one"), set(&at, "two"));
            match index % 2 {
                0 => [one, two],
                _ => [two, one],
            }
        });
        assert_eq!(read(alternating).len(), 3);
        let moved = (0..40).flat_map(|index| {
            let [from, to] = ["old", "new"].map(|folder| format!("{folder}/n{index:02}.md"));
            [
                OperationKind::move_document(path(&from), path(&to)),
                set(&to, "one"),
            ]
        });
        assert_eq!(read(moved).len(), 2);
    }

    /// **A move is a change of both its paths**: what follows at either of them
    /// is not listed ahead of it.
    #[test]
    fn a_move_is_a_change_of_both_its_paths() {
        let create = |at: &str| OperationKind::create_document(path(at), "one\n");
        let changes = read([
            create("x.md"),
            OperationKind::move_document(path("x.md"), path("y.md")),
            create("x.md"),
            set("z.md", "one"),
            set("y.md", "one"),
        ]);
        assert_eq!(
            changes,
            [
                r#""create_document" null ["x.md"]"#,
                r#""move_document" null [{"from":"x.md","to":"y.md"}]"#,
                r#""create_document" null ["x.md"]"#,
                r#""set_frontmatter" "one" ["z.md","y.md"]"#,
            ]
        );
    }

    /// **The links a move rewrites split no entry**, since they are written after
    /// every other change. A folder move of notes that link to each other is one
    /// entry.
    #[test]
    fn rewritten_links_split_no_entry() {
        let mut plan = plan((0..4).map(|index| {
            let [from, to] = ["old", "new"].map(|folder| format!("{folder}/n{index}.md"));
            OperationKind::move_document(path(&from), path(&to))
        }));
        for (index, operation) in plan.operations.iter_mut().enumerate() {
            let holder = path(&format!("new/n{}.md", (index + 1) % 4));
            let rewrite = |from: &str, to: &str| LinkRewrite {
                path: holder.clone(),
                syntax: LinkFamily::Wikilink,
                from: from.to_string(),
                to: to.to_string(),
            };
            operation.cascade = vec![rewrite("a", "b"), rewrite("c", "d"), rewrite("a", "b")];
        }
        let changes = told(&plan, &sources(&FilledDocuments::default()));
        let kinds: Vec<&Value> = changes
            .as_array()
            .expect("the changes")
            .iter()
            .map(|change| &change["change"])
            .collect();
        assert_eq!(kinds, ["move_document", "rewrite_link", "rewrite_link"]);
    }

    /// **What a template or a default filled is told in full.** Each of two
    /// documents created at one path tells its own, and two created with one text
    /// tell what was filled in either.
    #[test]
    fn a_created_document_tells_what_was_filled() {
        let mut filled = FilledDocuments::default();
        let mut fill = |content: &str, field: &str, value: &str, body: Option<&str>| {
            let fields = [(field.to_string(), AuthoredValue::string(value))];
            let fields = ValueMap::new(fields).expect("one key");
            let body = body.map(str::to_string);
            let held = FilledDocument { fields, body };
            filled.add(path("log/7.md"), content.to_string(), held);
        };
        fill("other", "status", "shut", None);
        fill("secret", "status", "open", None);
        fill("secret", "kind", "log", Some("# Seven\n"));
        let plan = plan([OperationKind::create_document(path("log/7.md"), "secret")]);
        assert_eq!(
            told(&plan, &sources(&filled)),
            json!([{"change":"create_document","paths":["log/7.md"],
                    "fields":{"kind":"log","status":"open"},"body":"# Seven\n"}])
        );
    }

    /// **A repair tells each value it writes, how sure it is, and what it
    /// replaces, saying where that is cut**, and counts what it left alone.
    #[test]
    fn a_repair_tells_its_values_its_confidence_and_what_it_left() {
        let fix = |at: &str, id: &str| {
            Operation::new(OperationKind::set_frontmatter(
                on(at),
                "status",
                AuthoredValue::string("done"),
            ))
            .with_id(OperationId::new(id).expect("an identifier"))
        };
        let long = "x".repeat(300);
        let cited = |id: &str, value: &str| {
            Citation::new(
                OperationId::new(id).expect("an identifier"),
                vec![CitedFinding::new(1, Confidence::Derived).with_value(head(value))],
            )
        };
        let provenance = Provenance::new(
            9,
            vec![
                SkippedFinding::new(4, SkipReason::Tie),
                SkippedFinding::new(5, SkipReason::NoDeclaredFix),
                SkippedFinding::new(6, SkipReason::Tie),
            ],
        )
        .with_citations(vec![
            cited("repair-1", "Done"),
            cited("repair-2", &long),
            cited("repair-3", "Done"),
        ])
        .with_remaining(3)
        .with_advisories(RepairAdvisories::computed([], 2).expect("a total"));
        let mut plan = plan([]);
        plan.operations = vec![
            fix("a.md", "repair-1"),
            fix("b.md", "repair-2"),
            fix("c.md", "repair-3"),
        ];
        let none = FilledDocuments::default();
        let sources = ReviewSources {
            worked_out: true,
            ..sources(&none)
        };
        plan.provenance = Some(provenance);
        let told = serde_json::to_value(Review::of(&plan, &no_forecast(), &sources)).unwrap();
        assert_eq!(
            told["changes"],
            json!([
                {"change":"set_frontmatter","field":"status","value":"done",
                 "paths":["a.md","c.md"],
                 "fixes":[{"confidence":"derived","replaces":{"text":"Done"}}]},
                {"change":"set_frontmatter","field":"status","value":"done","paths":["b.md"],
                 "fixes":[{"confidence":"derived",
                           "replaces":{"text":"x".repeat(256),"cut_from":300}}]},
            ])
        );
        assert_eq!(
            told["repair"],
            json!({"skipped":[{"reason":"tie","count":2},{"reason":"no_declared_fix","count":1}],
                   "remaining":3,"advisories":2})
        );
    }
}
