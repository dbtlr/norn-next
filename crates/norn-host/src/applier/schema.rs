//! The schema check on a composed result: a plan refuses exactly the
//! violations it introduces, unless it is forced.
//!
//! **A force bypasses this check and nothing else**, and it is loud: a forced
//! plan's violations are listed, in the shape a refusal carries them in, on
//! the forecast of its preview and on its applied report. A forced plan that
//! introduces no violation lists nothing, whatever violations stood before
//! it and still stand.
//!
//! **The judge is the derivation's own.** What a finding over a document would
//! be filed under is what [`plan_document`] concludes from its bytes under the
//! pinned declaration, so the check runs that one derivation on the composed
//! bytes and on the bytes the target held before, and compares the document
//! findings each concludes. No second reading of the schema is written for
//! the applier, so `new` without a required field, a `set` outside a
//! `one_of` and a move to a disallowed path each refuse by the finding the
//! derivation would file. Every schema finding gates whatever its severity,
//! the field declarations' type and shape mismatches included. What a link
//! resolves to is not a violation a document's bytes hold: the store judges a
//! link's health, and the type of the note it reaches against a rule's
//! `target_type`, with the changeset. So a link a plan breaks, or leaves
//! reaching a note of a type its rules do not allow, surfaces as a finding and
//! never refuses the plan.
//!
//! **A violation's identity** is its kind, the field it stands on, the
//! offending value it names and the combined constraint it breaches:
//!
//! - a schema rule's or a field declaration's finding is the identity the
//!   rule judge mints for it ([`FindingIdentity`]): an element by its
//!   equality key, the whole value a forbidden field, a shape mismatch or a
//!   conflict names by its spelling, and its combined constraint by value,
//!   never by the rules stating it;
//! - an undeclared tag is its kind and the tag under the tag fold, wherever
//!   the document writes it, in frontmatter or body;
//! - every other kind is about the whole document — its path, its bytes, its
//!   frontmatter block as a whole — and is its kind alone.
//!
//! **A violation stood before** when the same identity is concluded from the
//! bytes the target was composed from — the target's own before-state, or,
//! where it was absent, a document the plan takes away, which is where a moved
//! document's content came from. A standing violation whose identity is
//! unchanged does not refuse, even on a field the plan writes or for a tag
//! the plan writes a different number of times: a repair rewriting one
//! element of a list leaves every other element's violation as it stood.

use std::collections::BTreeSet;
use std::path::Path;

use norn_config::schema::FindingIdentity;
use norn_store::HeldBlock;
use norn_wire::{CaseFold, DocumentPath, FindingKind, RefusedCheck, RuleSet, SchemaViolation};

use crate::derivation::{
    Cause, Declared, Plan as DocumentPlan, PlannedFinding, plan_document, plan_document_schema_only,
};
use crate::evidence::count_rule_work;

/// Upper bound on total retained budget (body bytes plus per-plan struct/map
/// overhead) carried in pre-derived post-state plans from staging to changeset
/// commit so bulk edits — including many empty files — stay memory-bounded.
pub(super) const PRE_DERIVED_BODY_CAP: usize = 4 * 1024 * 1024;

/// Fixed per-plan memory charge applied beside `bytes.len()` so empty
/// documents cannot bypass [`PRE_DERIVED_BODY_CAP`].
const PRE_DERIVED_PLAN_OVERHEAD: usize = 1024;

/// A post-state derivation produced during schema judgment and reused by
/// changeset commit after disk read-back confirms the published hash.
#[derive(Debug)]
pub(crate) struct PreDerived {
    pub(crate) hash: norn_fs::ContentHash,
    pub(crate) case: CaseFold,
    pub(crate) plan: DocumentPlan,
}

/// What the derivation concludes about one document's bytes: each violation,
/// with what tells it from another and what the wire says of it.
#[derive(Clone)]
pub(super) struct Judged {
    violations: Vec<Violation>,
}

/// One violation a judgment concluded.
#[derive(Clone)]
struct Violation {
    identity: Identity,
    kind: FindingKind,
    target: Option<String>,
    message: String,
    /// The offending value as the store keeps a field value, where the
    /// violation names one.
    value: Option<String>,
    /// The rules the violation cites, by name; empty where it cites none.
    rules: BTreeSet<String>,
}

/// What tells one violation from another. See the [module](self).
#[derive(Clone, Debug, PartialEq)]
enum Identity {
    /// A schema rule's or a field declaration's finding.
    Rule(FindingIdentity),
    /// A tag's violation: its kind, and the tag under the tag fold.
    Tag(FindingKind, String),
    /// A violation about the whole document.
    Document(FindingKind),
}

impl Violation {
    /// The violation a planned finding states.
    fn of(finding: &PlannedFinding) -> Self {
        let kind = finding.cause.kind();
        let identity = match (&finding.identity, finding.cause, &finding.target) {
            (Some(identity), _, _) => Identity::Rule(identity.clone()),
            (None, Cause::TagBreach(_), Some(tag)) => {
                Identity::Tag(kind, norn_wire::fold_tag(tag).to_string())
            }
            _ => Identity::Document(kind),
        };
        Violation {
            identity,
            kind,
            message: finding.cause.message(&finding.subject),
            target: finding.target.clone(),
            value: finding.value.clone(),
            rules: finding.rules.clone(),
        }
    }
}

/// Judge `bytes` as the document at `path` under `declared`, its rules' path
/// globs comparing letters as `case` says. What the rules' judgment paid is
/// tallied as the derivation's is.
pub(super) fn judge(
    path: &DocumentPath,
    bytes: &[u8],
    declared: &Declared,
    case: CaseFold,
) -> Judged {
    let plan = plan_document_schema_only(
        Path::new(path.as_str()),
        path.as_str(),
        bytes,
        declared,
        case,
    );
    count_rule_work(plan.rule_work);
    Judged {
        violations: plan.findings.iter().map(Violation::of).collect(),
    }
}

/// Judge composed post-state `bytes` at `path`, optionally retaining the full
/// derived [`PreDerived`] plan for changeset commit when `retain_plan` is set
/// and total retained body bytes remain within [`PRE_DERIVED_BODY_CAP`].
pub(super) fn judge_after(
    path: &DocumentPath,
    bytes: &[u8],
    after_hash: Option<norn_fs::ContentHash>,
    declared: &Declared,
    case: CaseFold,
    retain_plan: bool,
    retained_bytes: &mut usize,
) -> (Judged, Option<PreDerived>) {
    let cost = bytes.len().saturating_add(PRE_DERIVED_PLAN_OVERHEAD);
    let within_cap = retain_plan
        && retained_bytes
            .checked_add(cost)
            .is_some_and(|total| total <= PRE_DERIVED_BODY_CAP);
    if !within_cap {
        return (judge(path, bytes, declared, case), None);
    }
    let hash = after_hash.unwrap_or_else(|| norn_fs::ContentHash::of(bytes));
    let plan = plan_document(
        Path::new(path.as_str()),
        path.as_str(),
        bytes,
        hash.to_string(),
        None,
        declared,
        case,
    );
    count_rule_work(plan.rule_work);
    let judged = Judged {
        violations: plan.findings.iter().map(Violation::of).collect(),
    };
    let pre = if matches!(plan.change, Some(norn_store::Change::Upsert(_))) {
        *retained_bytes += cost;
        Some(PreDerived { hash, case, plan })
    } else {
        None
    };
    (judged, pre)
}

/// Judge the frontmatter block `block` as the document at `path`'s, against
/// the schema rules and the field declarations alone
/// ([`judge_block`](crate::derivation::judge_block)): what a document a move
/// carries byte for byte is judged by at the place it leaves and the place
/// it lands, where only a rule's findings can change. What the judgment paid is tallied as the
/// derivation's is.
pub(super) fn judge_block(
    path: &DocumentPath,
    block: &HeldBlock,
    declared: &Declared,
    case: CaseFold,
) -> Judged {
    let (findings, work) = crate::derivation::judge_block(&path.into(), block, declared, case);
    count_rule_work(work);
    Judged {
        violations: findings.iter().map(Violation::of).collect(),
    }
}

/// The violations `after`, the composed result at `path`, introduces against
/// what stood in `before`, each document it was composed from: each refuses
/// an unforced plan, and a forced plan lets each through and lists it, citing
/// its rules through `citations`.
pub(super) fn introduced(
    path: &DocumentPath,
    after: Judged,
    before: &[Judged],
    citations: &mut Citations,
) -> Vec<SchemaViolation> {
    unstood(path, after.violations, citations, |identity| {
        before.iter().any(|judged| judged.concludes(identity))
    })
}

/// Each of `violations`, of the result at `path`, for which `stood` is false,
/// as the wire states it, its rules cited through `citations`.
fn unstood(
    path: &DocumentPath,
    violations: Vec<Violation>,
    citations: &mut Citations,
    stood: impl Fn(&Identity) -> bool,
) -> Vec<SchemaViolation> {
    violations
        .into_iter()
        .filter(|violation| !stood(&violation.identity))
        .map(|violation| {
            let mut wire = SchemaViolation::new(
                path.clone(),
                violation.kind,
                violation.target,
                violation.message,
            );
            if let Some(value) = violation.value {
                wire = wire.with_value(norn_store::value_head(&value));
            }
            match citations.cite(violation.rules) {
                Some(rule_set) => wire.citing(rule_set),
                None => wire,
            }
        })
        .collect()
}

impl Judged {
    /// Every finding the judgment concludes, in the judge's order.
    pub(super) fn holds(&self) -> Vec<Held> {
        self.violations
            .iter()
            .map(|violation| Held {
                kind: violation.kind,
                field: violation.target.clone(),
                value: violation.value.clone(),
                rules: violation.rules.clone(),
                identity: violation.identity.clone(),
            })
            .collect()
    }

    /// Whether the judgment concludes a violation of `identity`.
    fn concludes(&self, identity: &Identity) -> bool {
        self.violations
            .iter()
            .any(|violation| violation.identity == *identity)
    }
}

/// What the write gate concludes of one document a plan composes: the
/// violations the composed result introduces, and every finding the result
/// holds.
pub(crate) struct Verdict {
    /// The violations the result introduces against the before-state, or
    /// against the state the composition stood at before this addition
    /// ([`verdict`]); their rule-set identities are this verdict's own
    /// numbering, which no response carries.
    pub(crate) introduced: Vec<SchemaViolation>,
    /// The result, judged: what the next addition composed onto it is judged
    /// against.
    pub(crate) standing: Standing,
}

/// Every finding the judge concludes of each document a plan writes, by the
/// path it is written at: what a repair holds its plan's claims to
/// ([`crate::applier::preview_judged`]).
pub(crate) type Holdings = std::collections::BTreeMap<DocumentPath, Holding>;

/// What the judge concludes of one document a plan writes: every finding of
/// its bytes, or, for a document a move carries byte for byte, those of its
/// frontmatter block where it lands — a rule's and a field declaration's,
/// the only ones a move can change.
#[derive(Clone, Debug)]
pub(crate) struct Holding {
    holds: Vec<Held>,
    whole: bool,
}

impl Holding {
    /// What `judged`, a judgment of a document's bytes, concludes.
    pub(super) fn of_whole(judged: &Judged) -> Self {
        Holding {
            holds: judged.holds(),
            whole: true,
        }
    }

    /// What `judged`, a judgment of a frontmatter block, concludes.
    pub(super) fn of_block(judged: &Judged) -> Self {
        Holding {
            holds: judged.holds(),
            whole: false,
        }
    }

    /// Whether the judgment says anything of `finding`: every judgment of a
    /// document's bytes does, and a block's of a rule's or a field
    /// declaration's finding alone.
    pub(crate) fn judges(&self, finding: &Held) -> bool {
        self.whole || matches!(finding.identity, Identity::Rule(_))
    }

    /// Whether the document holds `finding`.
    pub(crate) fn holds(&self, finding: &Held) -> bool {
        self.holds.iter().any(|held| held.is(finding))
    }
}

/// One finding the judge concludes of a document's bytes, as a finding row
/// names it, with the identity that tells it from another (see the
/// [module](self)).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Held {
    /// The kind it is filed under.
    pub(crate) kind: FindingKind,
    /// The field it stands on, or the tag it names; `None` for one about the
    /// document as a whole or where it stands.
    pub(crate) field: Option<String>,
    /// The offending value whole, spelled as the store keeps a field value,
    /// whose head a finding row carries; `None` where it names none.
    pub(crate) value: Option<String>,
    /// The rules it cites, by name; empty where it cites none.
    pub(crate) rules: BTreeSet<String>,
    identity: Identity,
}

impl Held {
    /// Whether `other` is this finding: one identity, whatever rules state
    /// it and however its tag is spelled.
    pub(crate) fn is(&self, other: &Held) -> bool {
        self.identity == other.identity
    }
}

/// What the derivation concludes of a document's bytes, judged once: the
/// before-state a [`verdict`] compares a result to, or the result itself.
///
/// **A planner composing several results from one before-state judges it
/// once** and judges each result against it ([`verdict`]); each result's
/// judgment is the standing the next result is judged against, so no state
/// is judged twice. A standing is shared, not copied.
#[derive(Clone)]
pub(crate) struct Standing(std::sync::Arc<Judged>);

impl Standing {
    /// Every finding the judge concludes of the bytes, in the judge's order:
    /// a schema rule's or a field declaration's, an undeclared tag, and one
    /// about the document as a whole.
    pub(crate) fn holds(&self) -> Vec<Held> {
        self.0.holds()
    }
}

/// Judge `bytes`, the document at `path` as a plan composes it from, under
/// `declared`, its rules' path globs comparing letters as `case` says.
pub(crate) fn standing(
    path: &DocumentPath,
    bytes: &[u8],
    declared: &Declared,
    case: CaseFold,
) -> Standing {
    Standing(std::sync::Arc::new(judge(path, bytes, declared, case)))
}

/// Judge `after`, the document composed at `after_path`, against `before`,
/// the document it was composed from, and against `composed`, the state the
/// composition stood at before this addition, each judged by [`standing`] or
/// by an earlier verdict, under `declared`, its rules' path globs comparing
/// letters as `case` says. Against `before` it is exactly the judgment the
/// applier's schema check runs on a target edited in place ([`judge`] and
/// [`introduced`]), so a planner deciding what it may add to a plan reads the
/// one judge the applier refuses by, and no second reading of the schema.
///
/// **A violation is introduced unless it stood in both states.** Against the
/// before-state, a result the applier would refuse is refused; against the
/// composed state, an addition that brings back what an earlier addition
/// took away is refused, so a finding an earlier fix dropped is never made
/// to hold again. Where every earlier addition passed this verdict, the
/// composed state holds nothing the before-state does not, and the second
/// comparison is the stricter.
///
/// **A repair's composition reads it** (`crate::planner::repair`) for a fix
/// **edited in place**, whose composed bytes are judged where the document
/// stands, each on the running composed bytes, the before-state judged once
/// however many fixes are made and each result judged once, and the findings
/// the result holds say which of the selected findings still stand to be
/// fixed.
///
/// **A document is judged at a place other than the one it was composed at**
/// by passing that place as `after_path`: a repair's route is judged where
/// its document lands, and each fix composed after it there. Judging a moved
/// document's whole bytes
/// agrees with the applier's judgment of a carried move, which judges the
/// frontmatter block alone ([`judge_block`]): every other finding a document's
/// bytes conclude is a function of those bytes alone, the same at the place it
/// leaves and the place it lands, so with a violation introduced unless its
/// identity stood in both states, only a rule's finding, which reads where
/// the document stands, can be introduced by the move, and those are the
/// findings the block judgment concludes.
pub(crate) fn verdict(
    before: &Standing,
    composed: &Standing,
    after_path: &DocumentPath,
    after: &[u8],
    declared: &Declared,
    case: CaseFold,
) -> Verdict {
    let after = judge(after_path, after, declared, case);
    let introduced = unstood(
        after_path,
        after.violations.clone(),
        &mut Citations::default(),
        |identity| before.0.concludes(identity) && composed.0.concludes(identity),
    );
    Verdict {
        introduced,
        standing: Standing(std::sync::Arc::new(after)),
    }
}

/// The rule sets one response's violations cite, each numbered once, from 1,
/// in the order first cited.
///
/// **One numbering per response.** An apply or a preview judges its plan, and
/// a refusal its fresh plan, through the one numbering, so an identity names
/// one set wherever it stands in the answer: in a refusal's checks and in its
/// forecast's forced violations alike. Each list of violations is answered
/// beside exactly the sets it cites ([`Citations::cited_by`]), as a page of
/// finding rows is.
#[derive(Debug, Default)]
pub(crate) struct Citations {
    sets: Vec<BTreeSet<String>>,
}

impl Citations {
    /// The identity of the set `rules` in this response, numbering it where
    /// it is new; `None` where it names no rule, since a violation citing no
    /// rule cites no set.
    fn cite(&mut self, rules: BTreeSet<String>) -> Option<u64> {
        if rules.is_empty() {
            return None;
        }
        let position = match self.sets.iter().position(|set| *set == rules) {
            Some(position) => position,
            None => {
                self.sets.push(rules);
                self.sets.len() - 1
            }
        };
        Some(position as u64 + 1)
    }

    /// Every set `violations` cite, each once, in the order of its identity.
    pub(crate) fn cited_by<'a>(
        &self,
        violations: impl IntoIterator<Item = &'a SchemaViolation>,
    ) -> Vec<RuleSet> {
        let cited: BTreeSet<u64> = violations
            .into_iter()
            .filter_map(|violation| violation.rule_set)
            .collect();
        cited
            .into_iter()
            .filter_map(|id| {
                let rules = self.sets.get(usize::try_from(id).ok()?.checked_sub(1)?)?;
                RuleSet::new(id, rules.iter().cloned()).ok()
            })
            .collect()
    }

    /// Every set the schema violations among `checks` cite, each once, in the
    /// order of its identity.
    pub(crate) fn cited_by_checks(&self, checks: &[RefusedCheck]) -> Vec<RuleSet> {
        self.cited_by(checks.iter().filter_map(|check| match check {
            RefusedCheck::SchemaViolation { violation, .. } => Some(violation),
            _ => None,
        }))
    }
}
