//! Why an apply did not end applied: the typed reasons its outcome codes
//! carry.
//!
//! **A refusal, an interruption and a fault are three different facts.** A
//! check that refuses before publication writes nothing, and answers with a
//! fresh resolved plan: [`RefusedCheck`] names each check, and
//! [`UnresolvedOperation`] each operation the fresh plan leaves for the caller
//! to dispose of. An interruption is a failure that partly landed, not a
//! refusal: [`InterruptionCause`] names what stopped publication, and sending
//! the plan again finishes it. A fault is in the plan's own shape:
//! [`PlanFault`] names it and the operations involved, by their position in
//! the plan's operation list, because an operation need not carry an
//! identifier, or, for a resolved plan whose transitions are not what its
//! operations do, the files involved.
//!
//! **An ambiguous target is spelled as a finding spells one.** A wikilink
//! rewrite whose `old`, or a delete whose `rewrite_to`, names several
//! documents carries the same bounded
//! [`CandidateHead`] a link row and the ambiguous-target refusal carry, so a
//! vault-wide ambiguity class never crosses whole. A delete left unresolved
//! for its backlinks names every holding document, each once — the documents
//! a cascade would rewrite links in, which the cascade itself carries once
//! per holder, syntax and address — so it is never longer than the plan it
//! stands in for.
//!
//! **A schema violation is spelled in the finding vocabulary.** What a plan
//! introduces is what a finding over the result would be filed under, so a
//! refused check carries the finding kind, the subject inside the document,
//! the offending value's head, the rules it cites and the message a finding
//! would, rather than a second vocabulary for the same facts. **A violation
//! cites its rules by set, as a finding row does**: one number,
//! [`SchemaViolation::rule_set`], resolving against the
//! [`RuleSet`](crate::RuleSet)s every response carrying violations carries
//! beside them, each set once. The combined constraint that tells two
//! violations apart is the gate's to compare, and stays off the wire.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::document::DocumentPath;
use crate::finding::FindingKind;
use crate::finding_row::{CANDIDATE_HEAD, CandidateHead, DocumentPathHead, ValueHead};
use crate::plan::document::{FileState, PlanCondition};
use crate::plan::match_set::PlanMatch;
use crate::plan::operation::{Operation, OperationId};
use crate::plan::value::AuthoredValue;

/// One check that refused an apply before anything was published.
///
/// On the wire a check is an object tagged `check`:
/// `{"check":"drifted","path":"notes/a.md","holds":{"state":"absent"}}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "check", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RefusedCheck {
    /// A target holds neither its before-state nor its after-state.
    #[non_exhaustive]
    Drifted {
        /// The target.
        path: DocumentPath,
        /// What it holds.
        holds: FileState,
    },
    /// A condition the plan carries does not hold: a file holds other
    /// bytes, or the plan's resolution change set, computed again, does not
    /// hold a link entry the plan records.
    #[non_exhaustive]
    ConditionFailed {
        /// The condition.
        condition: PlanCondition,
    },
    /// The plan's resolution change set, computed again, holds an entry the
    /// plan does not record: a link whose resolution the plan now changes,
    /// which it did not when it was planned.
    #[non_exhaustive]
    ConditionUnrecorded {
        /// The entry the change set holds, as the plan would have recorded
        /// it.
        condition: PlanCondition,
    },
    /// A target's result would carry a schema violation that did not stand
    /// before the plan: one whose kind, field, offending value or combined
    /// constraint no document the result was composed from carried.
    #[non_exhaustive]
    SchemaViolation {
        /// The violation.
        #[serde(flatten)]
        violation: SchemaViolation,
    },
    /// Something stands at the path a create would publish at.
    #[non_exhaustive]
    NameTaken {
        /// The path the create names.
        path: DocumentPath,
    },
    /// Other documents match than the plan expects. Read `unexpected` and
    /// `missing`, then plan again with the set you now expect.
    #[non_exhaustive]
    MatchSetDiffers {
        /// What the documents are selected by.
        #[serde(rename = "match")]
        matching: PlanMatch,
        /// The documents the plan expects.
        expected: DocumentPathHead,
        /// The documents that match, leaving out what the plan's own landed
        /// targets changed.
        found: DocumentPathHead,
        /// Expected, and not found.
        missing: DocumentPathHead,
        /// Found, and not expected.
        unexpected: DocumentPathHead,
    },
    /// Which documents match is not known, so the plan is refused rather
    /// than trusted: the vault knows no such field, the value does not read
    /// as its type, some document's fields are unknown, a matching file
    /// changed since it was indexed, files in the vault changed while the
    /// plan was being checked, or Norn could not tell in time that it had
    /// received every change made before the write, which it also cannot where
    /// the vault's root takes no new file.
    #[non_exhaustive]
    MatchSetUnknown {
        /// What the documents are selected by.
        #[serde(rename = "match")]
        matching: PlanMatch,
        /// The documents the plan expects.
        expected: DocumentPathHead,
        /// Why it is not known, and what to do, in words.
        detail: String,
    },
}

impl RefusedCheck {
    /// `matching` selects `found` where the plan expects `expected`, each in
    /// path order.
    pub fn match_set_differs(
        matching: PlanMatch,
        expected: &BTreeSet<DocumentPath>,
        found: &BTreeSet<DocumentPath>,
    ) -> Self {
        RefusedCheck::MatchSetDiffers {
            matching,
            expected: head(expected),
            found: head(found),
            missing: head(expected.difference(found)),
            unexpected: head(found.difference(expected)),
        }
    }

    /// Which documents `matching` selects, where the plan expects `expected`,
    /// is not known for `detail`.
    pub fn match_set_unknown(
        matching: PlanMatch,
        expected: &BTreeSet<DocumentPath>,
        detail: impl Into<String>,
    ) -> Self {
        RefusedCheck::MatchSetUnknown {
            matching,
            expected: head(expected),
            detail: detail.into(),
        }
    }

    /// The target at `path` drifted, holding `holds`.
    pub const fn drifted(path: DocumentPath, holds: FileState) -> Self {
        RefusedCheck::Drifted { path, holds }
    }

    /// The plan's `condition` does not hold.
    pub const fn condition_failed(condition: PlanCondition) -> Self {
        RefusedCheck::ConditionFailed { condition }
    }

    /// The plan's resolution change set holds `condition`, which the plan
    /// does not record.
    pub const fn condition_unrecorded(condition: PlanCondition) -> Self {
        RefusedCheck::ConditionUnrecorded { condition }
    }

    /// A result would carry `violation`, which did not stand before the plan.
    pub const fn violation(violation: SchemaViolation) -> Self {
        RefusedCheck::SchemaViolation { violation }
    }

    /// Something stands at `path`, where a create would publish.
    pub const fn name_taken(path: DocumentPath) -> Self {
        RefusedCheck::NameTaken { path }
    }
}

/// The head of `paths`, the whole of a set in path order.
fn head<'p>(paths: impl IntoIterator<Item = &'p DocumentPath>) -> DocumentPathHead {
    let mut total = 0;
    let mut first = Vec::new();
    for path in paths {
        if first.len() < CANDIDATE_HEAD {
            first.push(path.clone());
        }
        total += 1;
    }
    DocumentPathHead::new(first, total).expect("a total counts at least the paths beside it")
}

/// A schema violation a target's result carries: one a check refuses, or
/// one a forced plan lets through.
///
/// On the wire a violation is an object:
/// `{"path":"notes/a.md","kind":"field/not-one-of","target":"status","message":"…","value":{"text":"someday",…},"rule_set":1}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct SchemaViolation {
    /// The target whose result violates the schema.
    pub path: DocumentPath,
    /// The finding kind the violation would be filed under.
    pub kind: FindingKind,
    /// What the violation is about inside the document, as the document
    /// writes it — a field key, a tag — and `null` where it is about the
    /// whole of it.
    pub target: Option<String>,
    /// The violation in words, for a person reading a report.
    pub message: String,
    /// The offending value the violation names, as its bounded head, as a
    /// finding row carries it, and `null` for a violation about no value — a
    /// missing field, a misplaced document, a null — and for every kind but
    /// the schema rules' and the field declarations'.
    pub value: Option<ValueHead>,
    /// The set of schema rules the violation cites, by an identity resolving
    /// against the rule sets of the response carrying it, and `null` for a
    /// violation citing no rule: a type or shape mismatch, and every kind but
    /// the schema rules'. The identity is the response's own, so it is not
    /// stable across responses; within one response it names one set
    /// wherever it stands.
    pub rule_set: Option<u64>,
}

impl SchemaViolation {
    /// The result at `path` would be filed under `kind`, about `target`,
    /// described by `message`, naming no value and citing no rule.
    pub fn new(
        path: DocumentPath,
        kind: FindingKind,
        target: Option<String>,
        message: impl Into<String>,
    ) -> Self {
        SchemaViolation {
            path,
            kind,
            target,
            message: message.into(),
            value: None,
            rule_set: None,
        }
    }

    /// The same violation, naming the offending value `value`.
    #[must_use]
    pub fn with_value(mut self, value: ValueHead) -> Self {
        self.value = Some(value);
        self
    }

    /// The same violation, citing the rule set `rule_set` of the response
    /// carrying it.
    #[must_use]
    pub const fn citing(mut self, rule_set: u64) -> Self {
        self.rule_set = Some(rule_set);
        self
    }
}

/// Why an operation is left out of a fresh plan, for the caller to dispose
/// of.
///
/// On the wire a reason is an object tagged `kind`: `{"kind":"part_landed"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum UnresolvedReason {
    /// One of its targets holds its after-state and another does not.
    PartLanded {},
    /// It no longer resolves against what the vault holds: an edit whose
    /// text no longer occurs once, a move whose destination is taken, a
    /// condition its author observed that the vault no longer meets, a link
    /// rewrite into a document whose batch could not be proven within its
    /// reads, which a plan sending fewer at once may resolve — or it
    /// touches a file an unresolved operation touches, since operations on
    /// one file stand or fall together, and `detail` names that operation.
    #[non_exhaustive]
    NoLongerResolves {
        /// What no longer resolves, in words, for a person reading a report.
        detail: String,
    },
    /// It requires an operation that is unresolved, directly or through
    /// others.
    #[non_exhaustive]
    RequiresUnresolved {
        /// The identifier of the unresolved operation it requires.
        requires: OperationId,
    },
    /// It removes a document links still name, and says neither what to
    /// rewrite them to nor that they may be left broken.
    #[non_exhaustive]
    HasBacklinks {
        /// Every document holding a link that names the removed one, each
        /// once.
        holders: Vec<DocumentPath>,
        /// How many links name it, across every holder.
        total: u64,
    },
    /// A target it reads resolves to more than one document, `end` saying
    /// which: a wikilink rewrite's `old` before the plan, so which links name
    /// the document meant is not known, or a wikilink rewrite's `new` or a
    /// delete's `rewrite_to` where the plan leaves the vault, so which
    /// document the links should name is not known. A wikilink rewrite whose
    /// two ends are both ambiguous is answered for its `old`.
    #[non_exhaustive]
    AmbiguousTarget {
        /// Which end of the operation's link rewrite the target is.
        end: AmbiguousEnd,
        /// The documents the target resolves to, in the resolution ladder's
        /// order, and how many there were.
        candidates: CandidateHead,
    },
    /// It creates a document, and the schema rules matching it default a
    /// required field it is created without in ways that disagree: in one
    /// round of the defaults, or once they settle, where a default a later
    /// round brought into scope differs from a value filled earlier. Nothing
    /// is picked, since a value picked from several could bring in rules of
    /// its own.
    #[non_exhaustive]
    DefaultsConflict {
        /// Each conflicting field, in key order.
        fields: Vec<ConflictingDefault>,
    },
    /// It creates a document, and a rule default reads a capture the rule's
    /// `match.path` binds several ways in the created document's path.
    #[non_exhaustive]
    AmbiguousCapture {
        /// The rule whose default reads the capture.
        rule: String,
        /// The field the default is for.
        field: String,
        /// Two of the bindings, each a capture's name to the segment it took.
        bindings: [BTreeMap<String, String>; 2],
    },
}

/// One field rule defaults disagree on, and every value proposed for it.
///
/// On the wire a conflict is an object:
/// `{"field":"status","candidates":[{"value":"todo","rules":["wide"]},…]}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ConflictingDefault {
    /// The field.
    pub field: String,
    /// Every value proposed for it, in the order first proposed.
    pub candidates: Vec<DefaultCandidate>,
}

impl ConflictingDefault {
    /// The field `field`, proposed each of `candidates`.
    pub fn new(field: impl Into<String>, candidates: Vec<DefaultCandidate>) -> Self {
        ConflictingDefault {
            field: field.into(),
            candidates,
        }
    }
}

/// One value proposed for a field, and the rules proposing it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct DefaultCandidate {
    /// The value, filled.
    pub value: AuthoredValue,
    /// Every rule proposing it, in byte order, each once. A value already
    /// filled that a later rule's default disagrees with names the rules that
    /// proposed it when it was filled.
    pub rules: Vec<String>,
}

impl DefaultCandidate {
    /// `value`, proposed by `rules`, named in byte order, each once.
    pub fn new(value: AuthoredValue, rules: impl IntoIterator<Item = String>) -> Self {
        let mut rules: Vec<String> = rules.into_iter().collect();
        rules.sort_unstable();
        rules.dedup();
        DefaultCandidate { value, rules }
    }
}

/// Which end of an operation's link rewrite an ambiguous target is: what
/// the links it rewrites name before the plan, or what it rewrites them to
/// name after it.
///
/// On the wire an end is one word: `old` or `target`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AmbiguousEnd {
    /// What the rewritten links name before the plan: a wikilink rewrite's
    /// `old`.
    Old,
    /// What the rewritten links are to name after the plan: a wikilink
    /// rewrite's `new`, or a delete's `rewrite_to`.
    Target,
}

impl UnresolvedReason {
    /// One target landed and another did not.
    pub const fn part_landed() -> Self {
        UnresolvedReason::PartLanded {}
    }

    /// The operation no longer resolves, described by `detail`.
    pub fn no_longer_resolves(detail: impl Into<String>) -> Self {
        UnresolvedReason::NoLongerResolves {
            detail: detail.into(),
        }
    }

    /// The operation requires the unresolved operation `requires`.
    pub const fn requires_unresolved(requires: OperationId) -> Self {
        UnresolvedReason::RequiresUnresolved { requires }
    }

    /// The operation removes a document `total` links in `holders` name.
    pub const fn has_backlinks(holders: Vec<DocumentPath>, total: u64) -> Self {
        UnresolvedReason::HasBacklinks { holders, total }
    }

    /// The operation's target at `end` resolves to the documents
    /// `candidates` heads.
    pub const fn ambiguous_target(end: AmbiguousEnd, candidates: CandidateHead) -> Self {
        UnresolvedReason::AmbiguousTarget { end, candidates }
    }

    /// The document the operation creates takes rule defaults that disagree
    /// on each of `fields`.
    pub const fn defaults_conflict(fields: Vec<ConflictingDefault>) -> Self {
        UnresolvedReason::DefaultsConflict { fields }
    }

    /// A default the rule `rule` states for `field` reads a capture its
    /// `match.path` binds several ways, two of which are `bindings`.
    pub fn ambiguous_capture(
        rule: impl Into<String>,
        field: impl Into<String>,
        bindings: [BTreeMap<String, String>; 2],
    ) -> Self {
        UnresolvedReason::AmbiguousCapture {
            rule: rule.into(),
            field: field.into(),
            bindings,
        }
    }
}

/// An operation a fresh plan leaves out, and why.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct UnresolvedOperation {
    /// The operation, as the plan carried it.
    pub operation: Operation,
    /// Why it is left out.
    pub reason: UnresolvedReason,
}

impl UnresolvedOperation {
    /// `operation`, left out for `reason`.
    pub const fn new(operation: Operation, reason: UnresolvedReason) -> Self {
        UnresolvedOperation { operation, reason }
    }
}

/// What stopped publication after at least one target landed.
///
/// On the wire a cause is an object tagged `kind`:
/// `{"kind":"io_failure","detail":"…"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum InterruptionCause {
    /// The filesystem refused a publication.
    #[non_exhaustive]
    IoFailure {
        /// The failure in words, for a person reading a message or a log.
        detail: String,
    },
    /// Another writer took a create's name after it was staged.
    #[non_exhaustive]
    NameTaken {
        /// The path the create names.
        path: DocumentPath,
    },
    /// Another writer changed a target after it was staged.
    #[non_exhaustive]
    ForeignEdit {
        /// The target.
        path: DocumentPath,
    },
}

impl InterruptionCause {
    /// The filesystem refused, described by `detail`.
    pub fn io_failure(detail: impl Into<String>) -> Self {
        InterruptionCause::IoFailure {
            detail: detail.into(),
        }
    }

    /// Another writer took the name at `path`.
    pub const fn name_taken(path: DocumentPath) -> Self {
        InterruptionCause::NameTaken { path }
    }

    /// Another writer changed the target at `path`.
    pub const fn foreign_edit(path: DocumentPath) -> Self {
        InterruptionCause::ForeignEdit { path }
    }
}

/// What is wrong with a plan's own shape. Most faults are independent of
/// the vault. Transition disagreements and content cycles
/// depend on its state. A content cycle is judged at planning, since only a
/// name a document stands at makes an operation wait
/// for what vacates it, and only a document standing at planning has content
/// another target can draw on. An operation is named by its position in the
/// plan's operation list, counting from 0; a file, by its path.
///
/// On the wire a fault is an object tagged `kind`:
/// `{"kind":"duplicate_id","id":"move-a","positions":[0,3]}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PlanFault {
    /// The request approves a plan and asks for a preview. An approval belongs
    /// to a write: ask for a new preview without it, or apply it.
    ApprovalOnPreview {},
    /// More than one operation carries one identifier.
    #[non_exhaustive]
    DuplicateId {
        /// The identifier.
        id: OperationId,
        /// The positions of the operations carrying it.
        positions: Vec<usize>,
    },
    /// An operation requires an identifier no operation of the plan carries.
    #[non_exhaustive]
    UnknownRequirement {
        /// The position of the operation.
        position: usize,
        /// The identifier it requires.
        requires: OperationId,
    },
    /// Operations require each other in a cycle.
    #[non_exhaustive]
    RequiresCycle {
        /// The positions of the operations in the cycle, in the order each
        /// requires the next.
        positions: Vec<usize>,
    },
    /// The plan's content depends on itself in a cycle, so no publication
    /// order keeps every source standing until the targets drawing on it
    /// land. Either operations cannot run in any order because a cycle among
    /// them is closed by at least one operation waiting for another to vacate
    /// the name it puts a document at — alone, such as two documents
    /// exchanging places, or together with `requires` — or the moves carry
    /// each target's content from another target's before-state in a cycle,
    /// such as two documents exchanging places through a temporary name. A
    /// cycle of `requires` alone is a requires cycle. Split the plan into
    /// plans that each finish.
    #[non_exhaustive]
    ContentCycle {
        /// The positions of the operations in the cycle: for a cycle of
        /// content drawn through moves, the moves carrying it, each target's
        /// in the order they compose, then those of the target it draws on.
        positions: Vec<usize>,
    },
    /// A resolved plan's transitions are not what its operations do from its
    /// before-states: a transition is missing, added, repeated or changed, a
    /// target is at a place the vault reads no documents at, an operation does not act or is recorded out of the order
    /// its requirements allow, an author condition its operations carry is
    /// not one the plan checks, or a delete is recorded acting where its link
    /// choice leaves it unresolved — forbidding the links naming its document
    /// while the plan records one that itself named the document before the
    /// plan, or rewriting them to a `rewrite_to` naming no one document a
    /// link can be respelled toward where the plan leaves the vault, by the
    /// one rule planning resolves a delete by. Planning never makes such a
    /// plan; one sent
    /// back altered is refused whole, since none of its transitions can be
    /// trusted to say what would land. Preview its operations again.
    ///
    /// **Named by path, not by operation position**: a transition is one
    /// file's, and a file's transition is composed from every operation
    /// touching it, so the file is what disagrees.
    #[non_exhaustive]
    TransitionsDisagree {
        /// Every file the disagreement touches, sorted and each once as the
        /// constructor builds it: every transition's path that disagrees,
        /// and every path an operation writes or names that no transition or
        /// checked condition matches. An operation that does not act refuses
        /// the plan even where it names no file, so the list may be empty.
        paths: Vec<DocumentPath>,
    },
    /// A resolved plan's operations still carry what planning expands into
    /// one operation per document: a `where` target, or a folder move.
    /// Planning expands every `where` target into one operation per matched
    /// document, and every folder move into one document move per document
    /// the folder holds, each naming its document by path, so a resolved plan
    /// carrying either was not made by planning. Preview its operations
    /// again.
    #[non_exhaustive]
    UnexpandedTarget {
        /// The positions of the operations carrying a `where` target or
        /// moving a folder.
        positions: Vec<usize>,
    },
    /// A resolved plan's operations still carry a creation by rule, which
    /// planning expands into a `create_document` holding a concrete path and
    /// the content the rule composes. A resolved plan carrying one was not
    /// made by planning. Preview its operations again.
    #[non_exhaustive]
    UnexpandedRule {
        /// The positions of the operations creating a document by rule.
        positions: Vec<usize>,
    },
    /// An operation carries a link cascade where none may stand: on an
    /// operation of an authored plan, since planning generates a cascade
    /// from what the vault's links hold, or on a kind that does not cascade —
    /// anything but a document move, a document removal rewriting the links
    /// naming its document, and a wikilink rewrite. Leave the cascade out and
    /// preview the operations again.
    #[non_exhaustive]
    MisplacedCascade {
        /// The positions of the operations carrying a cascade they may not.
        positions: Vec<usize>,
    },
    /// An authored operation planning expands — one with a `where` target,
    /// or a folder move — carries an identifier or requires another
    /// operation. Planning expands it into one operation per document the
    /// vault matches, or the folder holds, before the plan, so it names no
    /// one operation another could require, and nothing it requires changes
    /// which documents it expands into. Split the plan, or name its documents
    /// by path.
    #[non_exhaustive]
    ExpandedTargetOrdered {
        /// The positions of the `where` operations and folder moves carrying
        /// an identifier or a requirement.
        positions: Vec<usize>,
    },
    /// A plan writes a vault control file beside an operation on documents.
    /// A plan that changes a control file changes nothing else: the schema
    /// and the config are what every document is judged under, so a plan
    /// changing both would judge its documents under one declaration and land
    /// them under another. Split the plan: one writing the control files,
    /// another changing the documents.
    #[non_exhaustive]
    ControlFileBesideDocuments {
        /// The positions of the operations writing a control file.
        positions: Vec<usize>,
    },
    /// A match set takes the stem of an operation that creates no document:
    /// the plan carries no operation of that `id`, or it is of another kind.
    /// Name a create operation of the same plan.
    #[non_exhaustive]
    UncreatedStem {
        /// The position of the operation carrying the condition.
        position: usize,
        /// The identifier the condition names. Absent where it names none,
        /// so its own operation, which creates nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<OperationId>,
    },
}

impl PlanFault {
    /// The operations at `positions` carry a `where` target or move a folder,
    /// which a resolved plan's operations may not.
    pub const fn unexpanded_target(positions: Vec<usize>) -> Self {
        PlanFault::UnexpandedTarget { positions }
    }

    /// The operations at `positions` create a document by rule, which a
    /// resolved plan's operations may not.
    pub const fn unexpanded_rule(positions: Vec<usize>) -> Self {
        PlanFault::UnexpandedRule { positions }
    }

    /// The operations at `positions` carry a link cascade they may not.
    pub const fn misplaced_cascade(positions: Vec<usize>) -> Self {
        PlanFault::MisplacedCascade { positions }
    }

    /// The `where` operations and folder moves at `positions` carry an
    /// identifier or a requirement, which an authored plan's operations
    /// planning expands may not.
    pub const fn expanded_target_ordered(positions: Vec<usize>) -> Self {
        PlanFault::ExpandedTargetOrdered { positions }
    }

    /// The control-file writes at `positions` stand beside an operation on
    /// documents, which a plan changing a control file may not carry.
    pub const fn control_file_beside_documents(positions: Vec<usize>) -> Self {
        PlanFault::ControlFileBesideDocuments { positions }
    }

    /// The operation at `position` carries a match set taking the stem of
    /// `operation`, or its own, and that creates no document.
    pub const fn uncreated_stem(position: usize, operation: Option<OperationId>) -> Self {
        PlanFault::UncreatedStem {
            position,
            operation,
        }
    }

    /// The operations at `positions` all carry `id`.
    pub const fn duplicate_id(id: OperationId, positions: Vec<usize>) -> Self {
        PlanFault::DuplicateId { id, positions }
    }

    /// The operation at `position` requires `requires`, which no operation
    /// carries.
    pub const fn unknown_requirement(position: usize, requires: OperationId) -> Self {
        PlanFault::UnknownRequirement { position, requires }
    }

    /// The operations at `positions` require each other in a cycle.
    pub const fn requires_cycle(positions: Vec<usize>) -> Self {
        PlanFault::RequiresCycle { positions }
    }

    /// The operations at `positions` draw content from each other in a cycle.
    pub const fn content_cycle(positions: Vec<usize>) -> Self {
        PlanFault::ContentCycle { positions }
    }

    /// A resolved plan's transitions disagree with its operations at `paths`,
    /// named each once and sorted, whatever order and repeats they are given
    /// in. Reading a fault off the wire keeps its paths as sent, as every
    /// other fault's positions are kept.
    pub fn transitions_disagree(mut paths: Vec<DocumentPath>) -> Self {
        paths.sort();
        paths.dedup();
        PlanFault::TransitionsDisagree { paths }
    }
}
