//! Declared fixes: what the schema's owner wrote as the answer to a finding,
//! and the derived fixes beside them, composed into a document one fix at a
//! time and judged as the applier will judge it.
//!
//! **Four kinds of finding have a declared fix.** The candidates for a
//! selected finding are what the rules its judgment cites — the combined
//! constraint's contributing rules, read on the composed document — declare
//! for it, and a rule declaring nothing for it proposes nothing:
//!
//! - a missing required field (`field/required-missing`) fills from the
//!   default the rules requiring it declare, each filled as the defaults
//!   fixpoint fills one
//!   ([`Rule::fill_default`](norn_config::schema::Rule::fill_default), the one
//!   way a default is bound to its path and filled): a
//!   `{{path.<name>}}` from what the rule's own `match.path` binds in the
//!   document's path, and a clock token from the plan's one reading. The
//!   candidates agree only as one written value, as the fixpoint's do: `1`
//!   and `1.0` write different bytes, so they disagree. Repair fills that one
//!   field and cascades nothing: a default whose fill brings in a rule
//!   requiring another field does not fill that field too (the fixpoint is
//!   `new`'s and inbox capture's alone);
//! - a value outside a closed set (`field/not-one-of`) is replaced by the
//!   member a rule's synonym for it maps to ([`closed_set`]), the candidates
//!   agreeing as the field's typed equality reads them;
//! - a forbidden field (`field/forbidden`) is removed or renamed as a rule
//!   declares ([`forbidden`]);
//! - a misplaced document (`document/misplaced`) is moved to where the
//!   placement rules it cites route it, keeping its file name unless the route
//!   names the file ([`routes`]). A misplaced finding no rule its row cites routes is
//!   decided from the batch's rule sets ([`has_fix`]), its document unread.
//!
//! **Four kinds have derived fixes, made at
//! [`Confidence::Derived`]** ([`derived`]): a shape mismatch is wrapped or
//! unwrapped; a type mismatch on a boolean field whose string spells a
//! boolean but for its case is written as the boolean, and one on a link
//! field whose bare value resolves to one document is written as that link
//! ([`bare_link`]). An unquoted wikilink on a link field is written as the
//! link it spells: exactly `[["s"]]` as a non-list field's whole value or
//! a declared list's element becomes the string `"[[s]]"`.
//! A value outside a closed set that differs from exactly
//! one member only by case and white space is replaced by that member
//! ([`closed_set`]); and a broken link follows one tombstone to one live
//! holder of its hash ([`move_following`]).
//! **A broken link's single best similar stem is a suggestion, made at
//! [`Confidence::Suggested`].** Both share spelling, judgment and address
//! conditions; only a follow guards a hash.
//! A link fix is the exception to
//! finding order: its answer rests on the batch's settled routes, so a
//! document's link fixes compose last, after the routes of the batch are
//! settled ([`Decided::emit`]). A
//! refused wrap or unwrap composes with the element fixes it exposes, judged
//! afresh as one addition at the weakest level of the shape and element
//! fixes, carrying the element notes. An exposed element whose proposal
//! skips gives the shape finding its reason and decision data, unless the
//! plain reshape brings in required fields or introduces another violation,
//! which keeps the plain refusal ([`derived::reshape`]). An exposed link
//! type mismatch waits for the link phase; an admitted plain link reshape
//! stays in finding order.
//! A type mismatch on a `date`, `number` or `boolean` field no derived fix
//! answers is an excluded class. Every link any fix writes is recorded with
//! what it resolves to once the plan has landed ([`Decided::emit`]).
//!
//! **Three families suggest deterministic best answers.** A missing heading
//! anchor takes its uniquely closest indexed heading by trigram Jaccard and
//! writes an anchor with the target's snapshot hash as an author condition
//! ([`anchors`]). A text-compared closed-set value with no declared or
//! derived answer takes its nearest member by bounded OSA ([`closed_set`]).
//! An undeclared tag takes the one literal declared tag exactly one OSA edit
//! away under the tag fold ([`tags`]). All are made at Suggested, each score
//! carried as note text; equal best candidates tie only at an admitted level.
//! The fourth, a broken link's most similar stem, is read with move-following
//! and composed through it ([`move_following`]).
//!
//! **Every candidate at or above the request's threshold is pooled for a
//! finding, and the strongest level present decides.** A declared fix counts
//! even where it fails the combined constraint or the judge: it blocks the
//! derived answer, and the finding skips with every candidate. Where a
//! declared fix decides and the derived answer differs, the citation notes
//! the derived answer. A derived or suggested fix below the threshold is judged
//! all the same, then skipped as [`SkipReason::BelowThreshold`], carrying the
//! operation a lower threshold writes for it where this plan's routes leave the
//! document: composed again at its confidence level
//! ([`Reckoned::propose_lowered`]), so each
//! element of a list proposes the one write of the field every admitted
//! element composes into, and a fix that composition refuses skips with its
//! reason.
//!
//! **A document is drafted alone, its routes judged together.** Each
//! document's draft composes its fixes where it stands and, where its route
//! passes its own judgment, the route first and every fix after it where it
//! lands ([`draft`]). The batch's routes are then judged together: a route
//! whose cascade may respell a frontmatter wikilink a rule reads by value is
//! skipped ([`respells`]), and a destination is claimed in batch order
//! ([`colliding`]). Each document takes the composition its route's fate
//! decides ([`Draft::decide`]), its link fixes composed onto it and its
//! skipped findings settled against the state it leaves ([`Decided::emit`]).
//!
//! **Each kind's candidates agree by its own rule.** Defaults agree as one
//! written value (`1` and `1.0` disagree). Synonyms agree by the field's typed
//! equality (`4` and `4.0` are one number under a `number` field), and where
//! rules agree typed but spell the member differently, the member is written
//! as the first rule in name order spells it. Forbidden fixes agree when every
//! one removes the field, or every one renames it to the same field.
//!
//! **What is skipped, and with what.** No fix declared is
//! [`SkipReason::NoDeclaredFix`], with the value the finding judged; defaults
//! that disagree are [`SkipReason::ConflictingDefaults`], and synonyms,
//! forbidden fixes or routes that disagree are [`SkipReason::Tie`], each with
//! every candidate and the rule proposing it; a default or a route reading a
//! capture its rule's `match.path` binds several ways is
//! [`SkipReason::AmbiguousCapture`], noting two of the bindings; a route's
//! destination something stands at, or another route of the batch claims, is
//! [`SkipReason::DestinationTaken`]; a route whose cascade may respell a link
//! a rule reads by value is [`SkipReason::RespellsAJudgedLink`]; a route
//! reading a field that gives it no name, or that another fix would
//! change, is [`SkipReason::RouteFieldUnusable`]; a rename onto
//! a field the composed document already
//! holds is [`SkipReason::RenameOntoOccupiedField`]; a fix that brings in a
//! required field the document lacks is [`SkipReason::BringsInRequiredFields`],
//! naming each such field and the default its rules declare (none, with the
//! note saying so, where its rules declare differing defaults), whatever else
//! it introduces; and a fix that introduces any other violation, or that cannot
//! be set into the document, is [`SkipReason::JudgeWouldRefuse`], with its
//! candidates. **A default or a route reading a clock that gives no reading
//! is no skip**: the repair is refused as a creation is, its operation left
//! unresolved ([`Planned::unresolved`]). Every skip carries the value its
//! finding judged, where the finding names one.
//!
//! **Composition.** A document's findings are taken in finding order — kind,
//! field, offending value — and each fix is set into the bytes the earlier
//! fixes left ([`edited`], the composition a `set` writes a field by), then
//! judged there by the applier's one judge ([`verdict`]) against the
//! document's own before-state and against the state it composes onto: the
//! plan the fixes resolve to is refused exactly where a fix introduces a
//! violation against the before-state, and a fix introducing one against the
//! composed state would bring back what an earlier fix took away, so either
//! is skipped and the next composes without it. A fix after which the document
//! still holds the finding it answers — a synonym mapping a value onto itself,
//! outside the set co-selecting rules narrow the field to — is no fix, and
//! skips as [`SkipReason::JudgeWouldRefuse`] too. What a finding is, and
//! whether the composed document still holds it, are read off the same
//! judgment: a row names the finding the before-state's judgment concludes of
//! its kind on its field or tag whose offending value has the row's head — its
//! bytes, length and hash, so a head cut short still names one value — and the
//! composition asks after that finding by its identity. A selected finding of
//! that judgment the composed document no longer holds is dropped, neither
//! fixed nor skipped, whichever the judgment concludes: a rule's, an
//! undeclared tag, or one about the document whole, each decided against the
//! document as the last fix leaves it. A link finding is no conclusion of it,
//! and without a move-following or similarity fix is skipped here as its row reads; the
//! resolved plan settles it
//! afterwards, dropping the finding where the plan's final state no longer holds
//! it ([`super::held_links`]); a missing-anchor link that comes to resolve to
//! one document keeps its finding.
//!
//! **A list's elements are fixed one by one into one change to the field**
//! ([`elements`]). Every selected `field/not-one-of` finding of one field, and
//! every selected `field/type-mismatch` finding of a boolean or link field, composes
//! into one `set_frontmatter` of the whole list, each element's replacement
//! judged on the state the earlier ones left; an element whose fix is skipped
//! stands, and never blocks its neighbours'. The one operation cites every
//! finding it fixes, each at the level of its own fix.

mod anchors;
mod bare_link;
mod closed_set;
mod derived;
mod elements;
mod forbidden;
mod move_following;
mod names;
mod respells;
mod routes;
mod tags;

use std::collections::BTreeSet;
use std::sync::Arc;

use norn_config::schema::{
    FillRefusal, LocalTimestamp, Locale, NotALocalTimestamp, PathBindings, Rule, RuleWork,
    VaultSchema,
};
use norn_wire::{
    AuthoredValue, Captures, Citation, CitedFinding, Confidence, DocumentPath, FindingKind,
    FindingRow, LinkFamily, LinkKey, Operation, OperationId, OperationKind, PlanCondition,
    RequiredField, RequiredFieldHead, Resolves, SchemaViolation, SkipReason, SkippedCandidates,
    SkippedFinding, UnresolvedOperation, UnresolvedReason, ValueCandidate, ValueCandidateHead,
    ValueHead, WriteTarget,
};

#[cfg(test)]
pub(crate) use respells::blinded;
pub(super) use respells::{Left, Respellable, respelling};
pub(super) use routes::colliding;

use norn_store::PathOverlay;

use super::{Before, Claim, Namings, Planned, Reading, Repairing, Written, naming_of, skip};
use crate::applier::{Held, Standing, standing, verdict};
use crate::derivation::{judged_by_bytes, stored_spelling, written_fields};
use crate::evidence::count_rule_work;
use crate::planner::edit::edited;

/// The plan the batch's routes settle to as the vault's documents see it: a
/// document gone from where each route that passed moves it from, and
/// standing where it lands, as the applier draws every target of a plan at
/// its after-state alone. Every link a fix writes is resolved over it.
/// The accompanying map names those same routes' sources and destinations,
/// so a followed document is spelled toward where its route lands it.
pub(super) fn settled(
    drafts: &[Draft<'_>],
    refused: &std::collections::BTreeMap<usize, SkippedFinding>,
) -> (
    PathOverlay,
    std::collections::BTreeMap<DocumentPath, DocumentPath>,
) {
    let routes: std::collections::BTreeMap<_, _> = drafts
        .iter()
        .enumerate()
        .filter(|(at, _)| !refused.contains_key(at))
        .filter_map(|(_, draft)| draft.passed())
        .map(|(passed, _)| (passed.from.clone(), passed.to.clone()))
        .collect();
    let overlay = crate::planner::links::moved_overlay(routes.iter());
    (overlay, routes)
}

/// Whether `row` is a finding a fix may answer, so its document's bytes are
/// read: a missing required field, a value outside a closed set, a forbidden
/// field, a shape mismatch, a type mismatch on a boolean or link field, or a
/// misplaced document a rule its row cites declares a route for, a missing
/// heading anchor resolving to one document, or an undeclared tag one edit
/// from a literal declared tag when both pass the three-character floor.
/// A document holding only findings without a fix is not read.
pub(super) fn has_fix(row: &FindingRow, repairing: &Repairing<'_>) -> bool {
    match row.kind {
        FindingKind::RequiredMissing
        | FindingKind::NotOneOf
        | FindingKind::Forbidden
        | FindingKind::ShapeMismatch => true,
        FindingKind::TypeMismatch => row.target.as_deref().is_some_and(|field| {
            derived::is_boolean(repairing.declared.schema(), field)
                || bare_link::is_link_mismatch(repairing.declared.schema(), row)
        }),
        FindingKind::MissingHeading => {
            // An anchor written `#%5Eid` is a heading's that reads as a
            // block's, and no heading is suggested for it.
            row.head.total() == 1
                && row.head.candidates().len() == 1
                && row
                    .target
                    .as_deref()
                    .and_then(|target| target.split_once('#'))
                    .is_some_and(|(_, anchor)| !anchor.is_empty() && !anchor.starts_with('^'))
        }
        FindingKind::UndeclaredTag => row.target.as_deref().is_some_and(|from| {
            repairing
                .declared
                .schema()
                .tags()
                .declared()
                .any(|tag| tags::one_edit(repairing, from, tag))
        }),
        FindingKind::Misplaced => super::routes_declared(row, repairing),
        _ => false,
    }
}

/// The finding `row` left alone for want of a fix, decided from the row and
/// the declaration alone: an excluded class where a type mismatch is one
/// ([`derived::excluded`]), otherwise as [`super::skipped`] reads it.
fn unfixed(row: &FindingRow, repairing: &Repairing<'_>) -> SkippedFinding {
    derived::excluded(row, repairing.declared.schema()).unwrap_or_else(|| super::skipped(row))
}

/// One document's draft: what its rows, in batch order, were decided from
/// the rows alone, or what its fixes compose to.
pub(super) struct Draft<'d> {
    drafted: Drafted<'d>,
}

/// What a document's draft holds.
enum Drafted<'d> {
    /// Each row's decision, the document unread: none of its rows has a fix,
    /// or it does not read.
    Alone(Vec<SkippedFinding>),
    /// The document read, its fixes composed.
    Composed(Box<Compositions<'d>>),
}

/// A document's compositions: where it stands, and, where its route passes
/// its own judgment, where the route lands.
struct Compositions<'d> {
    reckoned: Reckoned<'d>,
    /// Every fix composed where the document stands.
    origin: Composed,
    /// The position of the selected misplaced finding its route answers,
    /// where the document holds one.
    misplaced: Option<usize>,
    /// The route, where a rule declares one for the misplaced finding.
    route: Option<routes::Routed>,
    /// The route's move, then every fix composed where it lands, where the
    /// route passes its own judgment.
    destination: Option<Composed>,
}

/// Draft the declared fixes of `document` — one document's findings, in
/// batch order — reading its bytes through `vault` where a row may have a
/// fix: every fix composed where it stands and, where a route passes its own
/// judgment ([`routes::route`]), the route first and every fix after it where
/// it lands.
pub(super) fn draft<'d, R: Reading>(
    document: &'d [FindingRow],
    repairing: &'d Repairing<'d>,
    vault: &R,
    follows: &super::broken_links::Answers,
) -> Result<Draft<'d>, R::Error> {
    let alone = |decide: &dyn Fn(&FindingRow) -> SkippedFinding| Draft {
        drafted: Drafted::Alone(document.iter().map(decide).collect()),
    };
    if !document
        .iter()
        .any(|row| has_fix(row, repairing) || follows.get(&row.id).is_some_and(Result::is_ok))
    {
        return Ok(alone(&|row| unfixed(row, repairing)));
    }
    let bytes = match vault.before(&document[0].path)? {
        Before::Held(bytes) => bytes,
        Before::Unread => {
            return Ok(alone(&|row| {
                if has_fix(row, repairing) || follows.get(&row.id).is_some_and(Result::is_ok) {
                    skip(row, SkipReason::Unreadable)
                } else {
                    unfixed(row, repairing)
                }
            }));
        }
    };
    let reckoned = Reckoned::of(document, &bytes, repairing);
    let origin = reckoned.compose(&reckoned.document, reckoned.start.clone(), Vec::new());
    let misplaced = reckoned.misplaced();
    let route = match misplaced {
        Some(at) if has_fix(&document[at], repairing) => {
            Some(routes::route(&reckoned, at, &origin.state, vault)?)
        }
        Some(at) => Some(routes::Routed::Skipped(Box::new(super::skipped(
            &document[at],
        )))),
        None => None,
    };
    let (route, destination) = match route {
        Some(routes::Routed::Passed(passed)) => {
            let composed = reckoned.compose(
                &reckoned.document,
                passed.state.clone(),
                vec![passed.moved.clone()],
            );
            match passed.outdated(&reckoned, &composed.state, &origin.state) {
                Some(skipped) => (Some(routes::Routed::Skipped(Box::new(skipped))), None),
                None => (Some(routes::Routed::Passed(passed)), Some(composed)),
            }
        }
        route => (route, None),
    };
    Ok(Draft {
        drafted: Drafted::Composed(Box::new(Compositions {
            reckoned,
            origin,
            misplaced,
            route,
            destination,
        })),
    })
}

impl<'d> Draft<'d> {
    /// The route that passed its own judgment, with the document's
    /// compositions, where there is one.
    fn passed(&self) -> Option<(&routes::Passed, &Compositions<'_>)> {
        match &self.drafted {
            Drafted::Composed(compositions) => match &compositions.route {
                Some(routes::Routed::Passed(passed)) => Some((passed, compositions)),
                _ => None,
            },
            Drafted::Alone(_) => None,
        }
    }

    /// The document's compositions, where it was read.
    fn compositions(&self) -> Option<&Compositions<'_>> {
        match &self.drafted {
            Drafted::Composed(compositions) => Some(compositions),
            Drafted::Alone(_) => None,
        }
    }

    /// The composition its route's fate decides: its route skipped as
    /// `refused` says where the batch's judgment of its routes together
    /// refused it, so composed where it stands; otherwise where its route
    /// lands, where it passed its own judgment. Its link fixes are not
    /// composed yet: they are resolved with the batch's settled routes
    /// ([`Decided::emit`]).
    pub(super) fn decide(self, refused: Option<SkippedFinding>) -> Decided<'d> {
        let compositions = match self.drafted {
            Drafted::Alone(decided) => {
                return Decided {
                    decided: Deciding::Alone(decided),
                };
            }
            Drafted::Composed(compositions) => *compositions,
        };
        let Compositions {
            reckoned,
            origin,
            misplaced,
            route,
            destination,
        } = compositions;
        let (mut composed, decision) = match (route, destination, refused) {
            (Some(routes::Routed::Passed(_)), Some(destination), None) => (destination, None),
            (Some(routes::Routed::Passed(_)), _, Some(refused)) => {
                (origin, Some(Routing::Skipped(Box::new(refused))))
            }
            (Some(routes::Routed::Skipped(skip)), _, _) => (origin, Some(Routing::Skipped(skip))),
            (Some(routes::Routed::Unresolved(moved)), _, _) => {
                let mut origin = origin;
                origin.made.insert(0, *moved);
                (origin, Some(Routing::Unresolved))
            }
            (Some(routes::Routed::Passed(_)), None, None) | (None, _, _) => (origin, None),
        };
        if let (Some(at), Some(decision)) = (misplaced, decision) {
            composed.route_left(at, decision);
        }
        Decided {
            decided: Deciding::Composed(Box::new((reckoned, composed))),
        }
    }
}

/// One document's decided composition, its link fixes still to compose.
pub(super) struct Decided<'d> {
    decided: Deciding<'d>,
}

/// What a document's decided composition holds: what its rows were decided
/// from the rows alone, or the document read and the composition its route's
/// fate decides.
enum Deciding<'d> {
    Alone(Vec<SkippedFinding>),
    Composed(Box<(Reckoned<'d>, Composed)>),
}

impl Decided<'_> {
    /// Add to `probes` each broken-link answer's candidates and replaced address,
    /// and record its candidates in `asked`, from the holder where this
    /// document's settled route leaves it. Only a read document with a
    /// single answer contributes probes.
    pub(super) fn broken_link_probes(
        &self,
        follows: &super::broken_links::Answers,
        asked: &mut super::broken_links::Asked,
        probes: &mut Vec<LinkKey>,
    ) {
        if let Deciding::Composed(composed) = &self.decided {
            let (reckoned, composed) = &**composed;
            for row in reckoned.rows {
                if let Some(Ok(follow)) = follows.get(&row.id) {
                    super::broken_links::ask(follow, &composed.state.at, asked, probes);
                }
            }
        }
    }

    /// Add to `written` every wikilink the document's fixes may write, by
    /// where the document stands once the plan has landed and the address
    /// written: what its operations set ([`written_links`]), and what its
    /// link fixes may write — bare values, unquoted wikilinks, and every link
    /// the field it writes already holds, including a deferred shape fix.
    pub(super) fn written(&self, written: &mut BTreeSet<Written>) {
        let Deciding::Composed(composed) = &self.decided else {
            return;
        };
        let (reckoned, composed) = &**composed;
        for made in &composed.made {
            if let Made::Fixed { operations, .. } = made {
                written.extend(operations.iter().flat_map(written_links));
            }
        }
        reckoned.link_writes(composed, written);
    }

    /// Record snapshot documents whose admitted or proposed tag rewrite changes
    /// body text, so anchor suggestions match what lowering the threshold writes.
    pub(super) fn tagged(&self, tagged: &mut BTreeSet<DocumentPath>) {
        if let Deciding::Composed(composed) = &self.decided {
            let (reckoned, composed) = &**composed;
            let admitted = composed.made.iter().any(|made| match made {
                Made::Fixed { operations, .. } => operations
                    .iter()
                    .any(|kind| matches!(kind, OperationKind::RewriteTag { .. })),
                Made::Unresolved { .. } | Made::Followed { .. } => false,
            });
            let proposed = composed.decided.iter().flatten().any(|skip| {
                skip.reason == SkipReason::BelowThreshold
                    && matches!(
                        skip.proposed.as_ref().map(|operation| &operation.kind),
                        Some(OperationKind::RewriteTag { .. })
                    )
            });
            if admitted || proposed {
                tagged.insert(reckoned.start.at.clone());
            }
        }
    }

    /// Add the document to `planned`: its link fixes composed last onto the
    /// composition its route's fate decided, each resolved as `namings`
    /// answers ([`Reckoned::link_fixes`]), then its closest-heading anchor
    /// fixes, read through `vault` and scoring no target in `tagged`, and
    /// its move-following fixes from `follows`; the operations of that
    /// composition, numbered on from the plan's, each cited for the findings
    /// it fixes and recording what each link it writes resolves to; its
    /// skipped findings settled against the state the composition leaves;
    /// and what the plan claims of each finding. A link or heading fix
    /// bringing the document under a rule that a link of `respellable` — one
    /// a settled route may respell — would break is skipped ([`respells`]).
    #[allow(clippy::too_many_arguments)] // The plan-wide answers each phase of the emission reads, named at its one call.
    pub(super) fn emit<R: Reading>(
        self,
        planned: &mut Planned,
        namings: &Namings,
        respellable: Option<&Respellable>,
        follows: &super::broken_links::Answers,
        asked: &super::broken_links::Asked,
        resolutions: &std::collections::BTreeMap<crate::planner::links::EntryKey, Resolves>,
        vault: &R,
        tagged: &BTreeSet<DocumentPath>,
    ) -> Result<(), R::Error> {
        let (reckoned, mut composed) = match self.decided {
            Deciding::Alone(decided) => {
                planned.skipped.extend(decided.into_iter().map(|skipped| {
                    match follows.get(&skipped.finding) {
                        Some(Err(failed)) => failed.clone(),
                        Some(Ok(answer)) => answer.skipped(skipped),
                        None => skipped,
                    }
                }));
                return Ok(());
            }
            Deciding::Composed(composed) => *composed,
        };
        reckoned.link_fixes(&reckoned.document, &mut composed, namings, respellable);
        anchors::fixes(&reckoned, &mut composed, vault, tagged, respellable)?;
        reckoned.broken_link_fixes(
            &reckoned.document,
            &mut composed,
            follows,
            asked,
            resolutions,
            respellable,
        );
        if !composed.made.is_empty() {
            let left = &composed.state;
            planned
                .composed
                .insert(left.at.clone(), Arc::clone(&left.bytes));
        }
        let claims = reckoned.settle(&mut composed);
        reckoned.propose_lowered(
            &mut composed,
            namings,
            respellable,
            follows,
            asked,
            resolutions,
        );
        for made in composed.made {
            push(planned, made, namings);
        }
        planned
            .skipped
            .extend(composed.decided.into_iter().flatten());
        planned.claims.extend(claims);
        Ok(())
    }
}

/// What became of a document's route, beside its fixes composed where it
/// stands.
#[derive(Clone)]
enum Routing {
    /// It is skipped, for the reason and with the data it names.
    Skipped(Box<SkippedFinding>),
    /// It reads a clock that gives no reading: neither made nor skipped.
    Unresolved,
}

/// One document's selected findings, read and judged where it stands once:
/// what each of its compositions starts from.
struct Reckoned<'d> {
    rows: &'d [FindingRow],
    document: Document<'d>,
    /// Where the document stands, as it stands.
    start: State,
    /// The finding each row names, as the before-state holds it; a row it
    /// does not hold, or of a kind no judgment of the bytes concludes,
    /// names none.
    found: Vec<Option<Held>>,
    /// The rows' positions in finding order.
    order: Vec<usize>,
}

/// What one composition of a document makes: its operations and the
/// operations left unresolved, in order; each row's decision, its misplaced
/// finding left to its route; the rows left unresolved; and the state it
/// leaves.
struct Composed {
    made: Vec<Made>,
    decided: Vec<Option<SkippedFinding>>,
    unresolved: BTreeSet<usize>,
    /// Shape fixes whose exposed bare link awaits the settled routes.
    link_shapes: Vec<usize>,
    state: State,
    /// The state the composition started from and the additions made
    /// before it: what it is composed again from at a lowered threshold.
    began: (State, Vec<Made>),
    /// The misplaced finding's position and what became of its route, where
    /// the route left the document in place ([`Composed::route_left`]).
    left: Option<(usize, Routing)>,
}

impl Composed {
    /// Decide the misplaced finding at `at` as `routing`, the fate of a route
    /// that left the document in place, says. A composition begun again from
    /// this one is decided the same way: no fix of the document answers the
    /// finding, so composing decides nothing about it.
    fn route_left(&mut self, at: usize, routing: Routing) {
        match &routing {
            Routing::Skipped(skip) => self.decided[at] = Some((**skip).clone()),
            Routing::Unresolved => {
                self.unresolved.insert(at);
            }
        }
        self.left = Some((at, routing));
    }
}

/// One addition a composition makes.
#[derive(Clone)]
enum Made {
    /// A broken-link answer: one rewrite answering every finding `cited`,
    /// carrying both address `conditions` and a followed hash where applicable.
    Followed {
        operation: Operation,
        cited: Vec<CitedFinding>,
        conditions: Vec<PlanCondition>,
    },
    /// A fix: its operations, in order, each answering the findings `cited`.
    Fixed {
        operations: Vec<OperationKind>,
        conditions: Vec<norn_wire::AuthorCondition>,
        cited: Vec<CitedFinding>,
        removed_field: Option<(DocumentPath, String)>,
    },
    /// The operation a fix would have been, which reads a clock that gives
    /// no reading, and why it does not resolve.
    Unresolved {
        operation: OperationKind,
        reason: UnresolvedReason,
    },
}

impl<'d> Reckoned<'d> {
    /// The rows `document` of a document holding `before`, judged where it
    /// stands under `repairing`, once, however many compositions start from
    /// it.
    fn of(document: &'d [FindingRow], before: &Arc<[u8]>, repairing: &'d Repairing<'d>) -> Self {
        let path = &document[0].path;
        let composing = Document {
            before: standing(path, before, repairing.declared, repairing.case),
            repairing,
            threshold: repairing.threshold,
        };
        let start = State::of(path.clone(), Arc::clone(before), composing.before.clone());
        let found: Vec<Option<Held>> = document
            .iter()
            .map(|row| {
                judged_by_bytes(row.kind)
                    .then(|| {
                        if row.kind == FindingKind::UndeclaredTag {
                            row.target
                                .as_deref()
                                .and_then(|tag| start.tags.get(&norn_wire::fold_tag(tag)))
                                .map(|&at| &start.holds[at])
                                .filter(|held| {
                                    held.field == row.target
                                        && held.value.as_deref().map(norn_store::value_head)
                                            == row.value
                                })
                                .cloned()
                        } else {
                            holding(row, &start.holds).cloned()
                        }
                    })
                    .flatten()
            })
            .collect();
        let order = finding_order(document, &found);
        Reckoned {
            rows: document,
            document: composing,
            start,
            found,
            order,
        }
    }

    /// Whether the findings of `kind` on `field` are fixed element by
    /// element into one write of the field: a value outside a closed set,
    /// and a string a boolean field holds that is no boolean.
    fn fixed_by_elements(&self, kind: FindingKind, field: &str) -> bool {
        match kind {
            FindingKind::NotOneOf => true,
            FindingKind::TypeMismatch => derived::is_boolean(self.document.schema(), field),
            _ => false,
        }
    }

    /// The selected findings of the field the row at position `first` of the
    /// finding order is about, which the order keeps together: they are one
    /// list's elements. The elements the before-state holds a finding for,
    /// and how many rows after `first` the run has.
    fn field_run(&self, first: usize) -> (Vec<elements::Element<'_>>, usize) {
        let document = self.rows;
        let row = &document[self.order[first]];
        let siblings = self.order[first + 1..]
            .iter()
            .take_while(|&&other| {
                document[other].kind == row.kind && document[other].target == row.target
            })
            .count();
        let rows = self.order[first..=first + siblings]
            .iter()
            .filter_map(|&at| {
                Some(elements::Element {
                    at,
                    row: &document[at],
                    finding: self.found[at].as_ref()?,
                })
            })
            .collect();
        (rows, siblings)
    }

    /// The position of the selected misplaced finding the document holds as
    /// it stands, where it holds one: the finding its route answers.
    fn misplaced(&self) -> Option<usize> {
        self.rows.iter().zip(&self.found).position(|(row, found)| {
            row.kind == FindingKind::Misplaced
                && found
                    .as_ref()
                    .is_some_and(|found| self.start.holding(found).is_some())
        })
    }

    /// Compose every fix of the document onto `from`, after the additions
    /// `made` already made, as `composing` — the document at a threshold —
    /// makes them: its findings taken in finding order, each fix set into the
    /// bytes the earlier ones left and judged where `from` stands
    /// ([`Document::admit`]). A misplaced finding is left undecided: its
    /// route decides it.
    fn compose(&self, composing: &Document<'_>, from: State, mut made: Vec<Made>) -> Composed {
        let began = (from.clone(), made.clone());
        let document = self.rows;
        let mut state = from;
        let mut decided = vec![None; document.len()];
        // The rows whose fix reads a clock that gives no reading: neither
        // fixed nor skipped, and still held.
        let mut unresolved = BTreeSet::new();
        let mut link_shapes = Vec::new();
        let order = &self.order;
        let mut next = 0;
        while let Some(&at) = order.get(next) {
            next += 1;
            let row = &document[at];
            if row.kind == FindingKind::Misplaced {
                continue;
            }
            if !judged_by_bytes(row.kind) {
                decided[at] = Some(super::skipped(row));
                continue;
            }
            // A link fix's answer rests on the batch's settled routes, so
            // it is composed last, once they are settled ([`bare_link`]).
            let link_mismatch = bare_link::is_link_mismatch(composing.schema(), row);
            let unquoted = row
                .target
                .as_deref()
                .filter(|_| link_mismatch)
                .and_then(|field| {
                    field_of(&state.bytes, field).flatten().and_then(|value| {
                        derived::unquoted_field(composing.schema(), field, &value)
                    })
                });
            if link_mismatch && unquoted.is_none() {
                continue;
            }
            if let Some(field) = row.target.as_deref()
                && self.fixed_by_elements(row.kind, field)
            {
                let (rows, siblings) = self.field_run(next - 1);
                next += siblings;
                let mapped = match row.kind {
                    FindingKind::NotOneOf => {
                        let mut folds = derived::FoldCache::default();
                        elements::fix_field(
                            composing,
                            &state,
                            field,
                            &rows,
                            &mut |offending| {
                                closed_set::propose(composing, field, &mut folds, offending)
                            },
                            &|_| None,
                        )
                    }
                    _ => elements::fix_field(
                        composing,
                        &state,
                        field,
                        &rows,
                        &mut |offending| derived::boolean_case(composing, offending),
                        &|_| None,
                    ),
                };
                decided_skips(&mut decided, mapped.skipped);
                if let Some(fix) = mapped.fix {
                    state = fix.made(&mut made);
                }
                continue;
            }
            if row.kind == FindingKind::UndeclaredTag {
                let rows: Vec<_> = order[next - 1..]
                    .iter()
                    .copied()
                    .take_while(|&at| document[at].kind == FindingKind::UndeclaredTag)
                    .collect();
                next += rows.len() - 1;
                let mut batch = Composed {
                    made,
                    decided,
                    unresolved,
                    state,
                    began: began.clone(),
                    link_shapes,
                    left: None,
                };
                tags::fixes(self, composing, &mut batch, &rows);
                made = batch.made;
                decided = batch.decided;
                unresolved = batch.unresolved;
                state = batch.state;
                link_shapes = batch.link_shapes;
                continue;
            }
            // A row whose finding the composed document no longer holds is dropped.
            let Some(finding) = &self.found[at] else {
                continue;
            };
            let Some(held) = state.holding(finding) else {
                continue;
            };
            let (true, Some(field)) = (
                matches!(
                    row.kind,
                    FindingKind::RequiredMissing
                        | FindingKind::Forbidden
                        | FindingKind::ShapeMismatch
                ) || (row.kind == FindingKind::TypeMismatch && unquoted.is_some()),
                row.target.as_deref(),
            ) else {
                decided[at] = Some(unfixed(row, composing.repairing));
                continue;
            };
            let rules = held.rules.clone();
            let fixed = match row.kind {
                FindingKind::Forbidden => {
                    forbidden::fix(composing, &state, row, finding, field, &rules)
                        .map_err(Unmade::Skipped)
                }
                FindingKind::ShapeMismatch => {
                    match derived::reshape(composing, &state, row, finding, field, None, &|_| None)
                    {
                        Ok(derived::Reshaping::Fixed(fix)) => Ok(*fix),
                        Ok(derived::Reshaping::NeedsLinks) => {
                            link_shapes.push(at);
                            continue;
                        }
                        Err(skip) => Err(Unmade::Skipped(skip)),
                    }
                }
                FindingKind::TypeMismatch => derived::fix_value(
                    composing,
                    &state,
                    row,
                    finding,
                    field,
                    derived::replacement(unquoted.expect("the whole unquoted link was recognized")),
                    &|_| None,
                )
                .map_err(Unmade::Skipped),
                _ => Composing {
                    document: composing,
                    state: &state,
                    row,
                    finding,
                    field,
                }
                .defaulted(&rules),
            };
            match fixed {
                Ok(fix) => state = fix.made(&mut made),
                Err(Unmade::Skipped(skip)) => decided[at] = Some(*skip),
                // The repair is refused, as a creation is: the finding is
                // neither fixed nor skipped.
                Err(Unmade::ClockUnread(left)) => {
                    unresolved.insert(at);
                    made.push(*left);
                }
            }
        }
        Composed {
            made,
            decided,
            unresolved,
            link_shapes,
            state,
            began,
            left: None,
        }
    }

    /// Make each fix of `composed` skipped below the threshold carry what
    /// lowering the threshold writes: the document composed again from where
    /// `composed` began, at the threshold lowered to the fix's level
    /// ([`Document::lowered`]), its link fixes resolved as `namings` answers
    /// and judged against `respellable` as the plan's are. **A proposal is the
    /// write a lower threshold makes where this plan's routes leave the
    /// document.** A fix admitted at that threshold can change a field the
    /// route reads; the route then waits, and the fix is written where the
    /// document stands. Each element of a list proposes
    /// the one write of the field every admitted element composes into, and
    /// a fix after an earlier below-threshold fix of the document proposes
    /// what it writes onto that one. Where the lowered composition skips the
    /// fix, the skip is its; where it drops the finding, the proposal is the
    /// fix's own. Composed only where a fix is skipped below the threshold.
    fn propose_lowered(
        &self,
        composed: &mut Composed,
        namings: &Namings,
        respellable: Option<&Respellable>,
        follows: &super::broken_links::Answers,
        asked: &super::broken_links::Asked,
        resolutions: &std::collections::BTreeMap<crate::planner::links::EntryKey, Resolves>,
    ) {
        // An anchor proposal is already one complete operation with its
        // evidence; field proposals need their grouped lowered composition.
        let below = |decision: &Option<SkippedFinding>| {
            decision.as_ref().is_some_and(|skipped| {
                skipped.reason == SkipReason::BelowThreshold
                    && !matches!(
                        skipped.proposed.as_ref().map(|operation| &operation.kind),
                        Some(OperationKind::RewriteAnchor { .. })
                    )
            })
        };
        if !composed.decided.iter().any(below) {
            return;
        }
        let mut pending: BTreeSet<usize> = composed
            .decided
            .iter()
            .enumerate()
            .filter(|(_, decision)| below(decision))
            .map(|(at, _)| at)
            .collect();
        for level in [Confidence::Derived, Confidence::Suggested] {
            if self.document.admits(level) {
                continue;
            }
            if pending.is_empty() {
                break;
            }
            let lowered_document = self.document.lowered(level);
            let (from, made) = composed.began.clone();
            let mut lowered = self.compose(&lowered_document, from, made);
            if let Some((at, routing)) = composed.left.clone() {
                lowered.route_left(at, routing);
            }
            self.link_fixes(&lowered_document, &mut lowered, namings, respellable);
            self.broken_link_fixes(
                &lowered_document,
                &mut lowered,
                follows,
                asked,
                resolutions,
                respellable,
            );
            self.settle(&mut lowered);
            for at in pending.clone() {
                let id = self.rows[at].id;
                let fixes = |cited: &[CitedFinding]| cited.iter().any(|cited| cited.finding == id);
                let written = lowered.made.iter().find_map(|made| match made {
                    Made::Fixed {
                        operations,
                        conditions,
                        cited,
                        ..
                    } if fixes(cited) => match operations.as_slice() {
                        [kind] => {
                            Some(Operation::new(kind.clone()).with_conditions(conditions.clone()))
                        }
                        _ => None,
                    },
                    Made::Followed {
                        operation, cited, ..
                    } if fixes(cited) => Some(operation.clone()),
                    _ => None,
                });
                match (written, lowered.decided[at].take()) {
                    (Some(operation), _) => {
                        composed.decided[at]
                            .as_mut()
                            .expect("a below-threshold skip")
                            .proposed = Some(operation);
                        pending.remove(&at);
                    }
                    (None, Some(skipped)) if skipped.reason == SkipReason::BelowThreshold => {}
                    (None, Some(skipped)) => {
                        composed.decided[at] = Some(skipped);
                        pending.remove(&at);
                    }
                    (None, None) => {
                        pending.remove(&at);
                    }
                }
            }
        }
    }

    /// Settle `composed`'s decisions against the state it leaves, and what
    /// the plan claims of each finding the judgment of the document's bytes
    /// names, in row order.
    ///
    /// **Every finding is decided against the composed document at the
    /// end.** A row names its finding by the before-state's judgment, and
    /// the composition asks after that finding by its identity; a skipped
    /// finding the composed document no longer holds — one a later fix
    /// eliminated, or of a kind no fix answers that a fix eliminated, or one
    /// a route left behind — is dropped. Each addition is judged against the
    /// state it composes onto as well ([`verdict`]), so a finding fixed or
    /// dropped never holds again.
    fn settle(&self, composed: &mut Composed) -> Vec<Claim> {
        let mut claims = Vec::new();
        let state = &composed.state;
        for (at, (decision, finding)) in composed.decided.iter_mut().zip(&self.found).enumerate() {
            let Some(finding) = finding else {
                continue;
            };
            if composed.unresolved.contains(&at) {
                continue;
            }
            let stands = state.holding(finding).is_some();
            if decision.is_some() && !stands {
                *decision = None;
            }
            // Each addition introduces nothing against the state it composed
            // onto, so a finding fixed or dropped on the way holds at the end
            // only through a defect of the composition.
            debug_assert!(
                decision.is_some() || !stands,
                "a finding fixed or dropped holds again on the composed document: {finding:?}"
            );
            claims.push(Claim {
                finding: self.rows[at].id,
                at: state.at.clone(),
                held: finding.clone(),
                standing: decision.is_some(),
            });
        }
        claims
    }
}

/// Record each skip of `skipped` against the row position it is for.
fn decided_skips(decided: &mut [Option<SkippedFinding>], skipped: Vec<(usize, SkippedFinding)>) {
    for (at, skip) in skipped {
        decided[at] = Some(skip);
    }
}

/// Add `made` to `planned`: each operation of a fix numbered and cited for
/// the findings the fix answers, a later one requiring the one before it,
/// recording the address resolution of every link it writes as `namings`
/// answers it; or the operation left unresolved, numbered in its place.
fn push(planned: &mut Planned, made: Made, namings: &Namings) {
    match made {
        Made::Followed {
            operation,
            cited,
            conditions,
        } => {
            let id = next_id(planned);
            planned.operations.push(operation.with_id(id.clone()));
            planned.citations.push(Citation::new(id, cited));
            planned.conditions.extend(conditions);
        }
        Made::Fixed {
            operations,
            conditions,
            cited,
            removed_field,
        } => {
            let mut earlier: Option<OperationId> = None;
            for kind in operations {
                planned
                    .conditions
                    .extend(written_links(&kind).into_iter().map(|written| {
                        let resolves = naming_of(namings, &written).resolves.clone();
                        let (holder, address) = written;
                        PlanCondition::address_resolution(
                            LinkKey::new(holder, LinkFamily::Wikilink, address),
                            resolves,
                        )
                    }));
                let id = next_id(planned);
                let operation = Operation::new(kind)
                    .with_conditions(conditions.clone())
                    .with_id(id.clone());
                planned.operations.push(match earlier.take() {
                    Some(earlier) => operation.with_requires(vec![earlier]),
                    None => operation,
                });
                planned
                    .citations
                    .push(Citation::new(id.clone(), cited.clone()));
                earlier = Some(id);
            }
            planned.removed_fields.extend(removed_field);
        }
        Made::Unresolved { operation, reason } => {
            let id = next_id(planned);
            planned.unresolved.push(UnresolvedOperation::new(
                Operation::new(operation).with_id(id),
                reason,
            ));
        }
    }
}

/// Every wikilink the operation `kind` writes, by the document it writes and
/// the address written: each `[[…]]` token a string of a value it sets holds,
/// at any depth, as the derivation reads a frontmatter's links
/// ([`norn_text::Document::frontmatter_wikilinks`]). A link to a place in its
/// own document names no other document, and is none of them.
///
/// **The one definition of a link the plan conditions on**: the batch's links
/// are asked of the index as these ([`Decided::written`]) and each is
/// recorded as one of these ([`push`]). Each is a wikilink, which the index
/// probes, and an address with a protocol is written back as the
/// `protocol://target` the probe splits again, so a link naming no document
/// of the vault — `[[https://example.com]]` — is answered as resolving to
/// none and recorded so, as the applier probes it again.
fn written_links(kind: &OperationKind) -> Vec<Written> {
    let OperationKind::SetFrontmatter {
        target: WriteTarget::Path(holder),
        value,
        ..
    } = kind
    else {
        return Vec::new();
    };
    let mut texts = Vec::new();
    strings_of(value, &mut texts);
    texts
        .into_iter()
        .flat_map(norn_text::parse_wikilinks_in_text)
        .filter(|link| !link.target.is_empty())
        .map(|link| {
            let address = match &link.protocol {
                Some(protocol) => format!("{protocol}://{}", link.target),
                None => link.target,
            };
            (holder.clone(), address)
        })
        .collect()
}

/// Every string `value` holds, at any depth, in order.
fn strings_of<'v>(value: &'v AuthoredValue, texts: &mut Vec<&'v str>) {
    match value {
        AuthoredValue::String(text) => texts.push(text),
        AuthoredValue::List(items) => items.iter().for_each(|item| strings_of(item, texts)),
        AuthoredValue::Map(map) => map
            .entries()
            .iter()
            .for_each(|(_, item)| strings_of(item, texts)),
        AuthoredValue::Null
        | AuthoredValue::Bool(_)
        | AuthoredValue::Integer(_)
        | AuthoredValue::Float(_) => {}
    }
}

/// The id the next operation of `planned` takes: `repair-1`, `repair-2` and
/// on, in plan order, an operation left unresolved holding its place.
fn next_id(planned: &Planned) -> OperationId {
    let taken = planned.operations.len() + planned.unresolved.len();
    OperationId::new(format!("repair-{}", taken + 1)).expect("a repair's operation id is not empty")
}

/// The positions of `document`'s rows in finding order: kind, field,
/// offending value, and identity.
///
/// **A value is compared whole**: as the finding `found` names for the row
/// holds it, so two values sharing a head longer than a row carries compare
/// by what follows; a row naming no held finding, by its head.
fn finding_order(document: &[FindingRow], found: &[Option<Held>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..document.len()).collect();
    let key = |at: usize| {
        let row = &document[at];
        let value = found[at]
            .as_ref()
            .and_then(|held| held.value.as_deref())
            .or_else(|| row.value.as_ref().map(ValueHead::text));
        (row.kind.as_str(), row.target.as_deref(), value, row.id)
    };
    order.sort_by(|&left, &right| key(left).cmp(&key(right)));
    order
}

/// The finding of `holds` that `row` names: its kind, its field or tag, and
/// the offending value whose head the row carries.
fn holding<'h>(row: &FindingRow, holds: &'h [Held]) -> Option<&'h Held> {
    holds.iter().find(|held| {
        held.kind == row.kind
            && held.field == row.target
            && held.value.as_deref().map(norn_store::value_head) == row.value
    })
}

/// The bytes `edit` writes into `bytes` ([`edited`]), or why it cannot be
/// made. A repair writes a field's whole value, so what stands beside the part
/// it fixes can nest deeper than a plan can hold: a plan holding it could be
/// shown and never sent back.
fn set_into(edit: &OperationKind, bytes: &Arc<[u8]>) -> Result<Arc<[u8]>, String> {
    if let OperationKind::SetFrontmatter { value, .. } = edit {
        value.writable().map_err(|deep| deep.to_string())?;
    }
    edited(edit, bytes)
}

/// The value the fields of the document `bytes` spell hold under `name`: none
/// where the document's fields cannot be read, and none (inside) where it
/// holds no such field.
fn field_of(bytes: &[u8], name: &str) -> Option<Option<AuthoredValue>> {
    let fields = written_fields(bytes)?;
    Some(
        fields
            .entries()
            .iter()
            .find(|(held, _)| held == name)
            .map(|(_, value)| value.clone()),
    )
}

/// The citation of the finding `row` fixed at `level`, with `notes` about
/// the fix.
fn cited(row: &FindingRow, level: Confidence, notes: Vec<String>) -> CitedFinding {
    let cited = CitedFinding::new(row.id, level);
    let cited = match &row.value {
        Some(value) => cited.with_value(value.clone()),
        None => cited,
    };
    cited.with_notes(notes)
}

/// One document being composed: what it held before any fix, what the
/// fixes are made under, and the weakest level a fix is written at — the
/// request's threshold, or the level a fix below it is made at, where the
/// write lowering the threshold makes is composed ([`Document::lowered`]).
#[derive(Clone)]
struct Document<'c> {
    before: Standing,
    repairing: &'c Repairing<'c>,
    threshold: Confidence,
}

/// What the fixes made so far have composed: where the document stands, its
/// bytes, their judgment there, and the findings that judgment concludes.
#[derive(Clone)]
struct State {
    at: DocumentPath,
    bytes: Arc<[u8]>,
    standing: Standing,
    holds: Vec<Held>,
    /// Tag identities indexed once for the holder's batched name decisions.
    tags: std::collections::HashMap<String, usize>,
}

impl State {
    /// The document standing at `at` holding `bytes`, judged as `standing`.
    fn of(at: DocumentPath, bytes: Arc<[u8]>, standing: Standing) -> Self {
        let holds = standing.holds();
        let tags = holds
            .iter()
            .enumerate()
            .filter(|(_, held)| held.kind == FindingKind::UndeclaredTag)
            .filter_map(|(at, held)| {
                held.field
                    .as_deref()
                    .map(|tag| (norn_wire::fold_tag(tag), at))
            })
            .collect();
        State {
            at,
            bytes,
            holds,
            standing,
            tags,
        }
    }

    /// The finding `finding` is, as this state holds it: by its identity,
    /// whatever rules state it here; `None` where the state no longer holds
    /// it.
    fn holding(&self, finding: &Held) -> Option<&Held> {
        if finding.kind == FindingKind::UndeclaredTag {
            return finding
                .field
                .as_deref()
                .and_then(|tag| self.tags.get(&norn_wire::fold_tag(tag)))
                .map(|&at| &self.holds[at])
                .filter(|held| held.is(finding));
        }
        self.holds.iter().find(|held| held.is(finding))
    }
}

impl Document<'_> {
    /// The schema the document is judged under.
    fn schema(&self) -> &VaultSchema {
        self.repairing.declared.schema()
    }

    /// Whether the threshold admits a fix made at `level`.
    fn admits(&self, level: Confidence) -> bool {
        self.threshold.admits(level)
    }

    /// Compose at the proposed fix's confidence, after the earlier fixes
    /// that lowering to that level admits.
    fn lowered(&self, level: Confidence) -> Self {
        Document {
            threshold: level,
            ..self.clone()
        }
    }

    /// `Ok` where a fix made at `level` is one the threshold writes;
    /// otherwise the skip of the finding `row` as below the threshold,
    /// carrying `proposed`, the fix's own operation, asked once the judge
    /// has admitted the fix where it stands: [`Reckoned::propose_lowered`]
    /// replaces `proposed` with the write lowering the threshold makes, or the
    /// skip with the lowered composition's where that composition refuses it.
    fn within_threshold(
        &self,
        level: Confidence,
        row: &FindingRow,
        proposed: &OperationKind,
    ) -> Result<(), Box<SkippedFinding>> {
        if self.admits(level) {
            return Ok(());
        }
        Err(Box::new(
            skip(row, SkipReason::BelowThreshold).with_proposed(Operation::new(proposed.clone())),
        ))
    }

    /// The operation setting `field` of the document standing at `at` to
    /// `value`.
    fn set(&self, at: &DocumentPath, field: &str, value: AuthoredValue) -> OperationKind {
        OperationKind::set_frontmatter(WriteTarget::path(at.clone()), field, value)
    }

    /// The operation removing `field` from the document standing at `at`.
    fn remove(&self, at: &DocumentPath, field: &str) -> OperationKind {
        OperationKind::remove_frontmatter(WriteTarget::path(at.clone()), field)
    }

    /// The state `edits` compose `from` to, each set into the bytes the one
    /// before left and the result judged where `from` stands
    /// ([`Self::judged`]); or the skip of the finding `fixing` names, with
    /// its candidates, where an edit cannot be set into the document or the
    /// judgment refuses the result.
    fn admit(
        &self,
        from: &State,
        edits: &[OperationKind],
        fixing: Fixing<'_>,
    ) -> Result<State, Box<SkippedFinding>> {
        self.admit_over(from, &from.bytes, edits, fixing)
    }

    /// [`Self::admit`], composing `edits` over `bytes`, an earlier state of
    /// the document, where they write again everything `from` holds past it.
    fn admit_over(
        &self,
        from: &State,
        bytes: &Arc<[u8]>,
        edits: &[OperationKind],
        fixing: Fixing<'_>,
    ) -> Result<State, Box<SkippedFinding>> {
        let mut composed = Arc::clone(bytes);
        for edit in edits {
            let changed = match edit {
                OperationKind::RewriteTag { .. } => crate::planner::edit::rewritten_names(
                    &[edit],
                    &composed,
                    crate::planner::edit::ListWrites::Items,
                )
                .map_err(|reason| reason.detail(edit))
                .and_then(|(bytes, outcomes)| {
                    outcomes
                        .into_iter()
                        .next()
                        .expect("one name edit")
                        .map(|()| bytes)
                        .map_err(|reason| reason.detail(edit))
                }),
                _ => set_into(edit, &composed),
            };
            composed = changed.map_err(|detail| {
                Box::new(
                    skip(fixing.row, SkipReason::JudgeWouldRefuse)
                        .with_candidates(fixing.candidates.clone())
                        .with_note(format!("the fix cannot be set into the document: {detail}")),
                )
            })?;
        }
        self.judged(
            from,
            &from.at,
            composed,
            fixing,
            "the fix leaves it still standing",
        )
    }

    /// The state the document holding `composed` at `at` is, judged there by
    /// the applier's one judge ([`verdict`]) against its before-state and
    /// against `from`, the state it was composed from; or the skip of the
    /// finding `fixing` names, with its candidates, for the reason the
    /// judgment gives: a fix that brings in required fields the document
    /// lacks, one that introduces any other violation, or one after which
    /// the document still holds the finding, noted as `still`.
    fn judged(
        &self,
        from: &State,
        at: &DocumentPath,
        composed: Arc<[u8]>,
        fixing: Fixing<'_>,
        still: &str,
    ) -> Result<State, Box<SkippedFinding>> {
        let (state, introduced) = self.assessed(from, at, composed);
        self.admitted(state, &introduced, fixing, still)
    }

    /// The result's state and the violations it introduces, from the one
    /// applier judgment, retained where a refused reshape exposes element fixes.
    fn assessed(
        &self,
        from: &State,
        at: &DocumentPath,
        composed: Arc<[u8]>,
    ) -> (State, Vec<SchemaViolation>) {
        let verdict = verdict(
            &self.before,
            &from.standing,
            at,
            &composed,
            self.repairing.declared,
            self.repairing.case,
        );
        (
            State::of(at.clone(), composed, verdict.standing),
            verdict.introduced,
        )
    }

    /// Judge a composed change with required-field refusals before other
    /// introduced violations, shared by byte-judged fixes and name edits.
    fn judged_change(
        &self,
        from: &State,
        at: &DocumentPath,
        composed: Arc<[u8]>,
        row: &FindingRow,
        candidates: &SkippedCandidates,
    ) -> Result<State, Box<SkippedFinding>> {
        let (state, introduced) = self.assessed(from, at, composed);
        self.introducing(&state, &introduced, row, Some(candidates))?;
        Ok(state)
    }

    /// Admit an already judged state, or the refusal of the finding it fixes.
    fn admitted(
        &self,
        state: State,
        introduced: &[SchemaViolation],
        fixing: Fixing<'_>,
        still: &str,
    ) -> Result<State, Box<SkippedFinding>> {
        let Fixing {
            row,
            finding,
            candidates,
        } = fixing;
        self.introducing(&state, introduced, row, Some(candidates))?;
        // A fix is cited only for a finding the result no longer holds.
        if state.holding(finding).is_some() {
            return Err(Box::new(
                skip(row, SkipReason::JudgeWouldRefuse)
                    .with_candidates(candidates.clone())
                    .with_note(still.to_string()),
            ));
        }
        Ok(state)
    }

    /// The refusal of a change introducing `introduced` on `state`, if any:
    /// required fields brought in first, with their defaults and any
    /// disagreement noted, then any other violation, carrying `candidates`
    /// where the fix has them.
    fn introducing(
        &self,
        state: &State,
        introduced: &[SchemaViolation],
        row: &FindingRow,
        candidates: Option<&SkippedCandidates>,
    ) -> Result<(), Box<SkippedFinding>> {
        let brought = brought_in(introduced);
        if !brought.is_empty() {
            let (fields, differing) = required_fields(&brought, &state.holds, self.schema());
            let skipped =
                skip(row, SkipReason::BringsInRequiredFields).with_required_fields(fields);
            return Err(Box::new(if differing.is_empty() {
                skipped
            } else {
                skipped.with_note(format!(
                    "the rules requiring {} declare differing defaults, so no default is named",
                    differing
                        .iter()
                        .map(|field| format!("`{field}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }));
        }
        if !introduced.is_empty() {
            let skipped = skip(row, SkipReason::JudgeWouldRefuse);
            return Err(Box::new(match candidates {
                Some(candidates) => skipped.with_candidates(candidates.clone()),
                None => skipped,
            }));
        }
        Ok(())
    }
}

/// What one fix answers: the selected finding `row`, the finding it names
/// as the before-state holds it, and the candidates a skip of it carries.
#[derive(Clone, Copy)]
struct Fixing<'f> {
    row: &'f FindingRow,
    finding: &'f Held,
    candidates: &'f SkippedCandidates,
}

/// Why a fix is not made.
enum Unmade {
    /// The finding is left alone, for the reason and with the data it names.
    Skipped(Box<SkippedFinding>),
    /// The fix reads a clock that gives no reading, so the repair is refused
    /// as a creation is: the operation the fix would have been, as its
    /// default is written, left unresolved, and why ([`Made::Unresolved`]).
    ClockUnread(Box<Made>),
}

/// A fix the judge admits: the operations it makes, in order, each answering
/// the findings `cited`, and the state they compose to.
struct Fix {
    operations: Vec<OperationKind>,
    cited: Vec<CitedFinding>,
    state: State,
    removed_field: Option<(DocumentPath, String)>,
}

impl Fix {
    /// Add the fix to `made`; the state it composes to.
    fn made(self, made: &mut Vec<Made>) -> State {
        made.push(Made::Fixed {
            operations: self.operations,
            conditions: Vec::new(),
            cited: self.cited,
            removed_field: self.removed_field,
        });
        self.state
    }
}

/// One value a rule's declaration proposes for a fix: a default's value, a
/// synonym's member, or a route's destination.
struct Proposal<T = AuthoredValue> {
    value: T,
    rule: String,
    clocked: bool,
}

/// One missing required field's fix being composed: a selected finding's, on
/// the state the earlier fixes left.
struct Composing<'c> {
    document: &'c Document<'c>,
    state: &'c State,
    row: &'c FindingRow,
    finding: &'c Held,
    field: &'c str,
}

/// Why the declarations of a fix's rules fill to nothing a fix is made from.
enum Unproposed<'s> {
    /// A declaration reading a capture its rule's `match.path` binds several
    /// ways.
    AmbiguousCapture {
        rule: String,
        bindings: Box<[Captures; 2]>,
    },
    /// A declaration reading the clock, which gives no reading a template can
    /// fill: the rule declaring it.
    NoClockReading { rule: &'s Rule },
    /// A declaration that fills to no value a fix can write: why, and the
    /// field of the document at fault, where one is.
    Unfillable {
        rule: String,
        why: String,
        field: Option<String>,
    },
}

/// What each of `rules`, in name order, declares for the fix, filled by
/// `fill` — [`Rule::fill_default`](norn_config::schema::Rule::fill_default)
/// or [`Rule::fill_route`](norn_config::schema::Rule::fill_route), the one
/// way each is filled — for a document under `repairing`; a rule declaring
/// nothing proposes nothing. The first declaration in rule name order that
/// fills to no value answers for them all.
///
/// **One way to propose**: the clock is read through the plan's one reading,
/// and only for a declaration reading it; every rule's `match.path` is bound
/// at most once for the pass, through one memo shared across the rules as
/// the defaults fixpoint shares one across a path's fields (a binding is a
/// rule's own, so sharing it costs and answers the same as one memo per
/// rule, and one rule is never bound twice); and the work is tallied on the
/// logical rule counters.
fn proposed<'s, T>(
    schema: &'s VaultSchema,
    rules: &BTreeSet<String>,
    repairing: &Repairing<'_>,
    fill: impl Fn(
        &'s Rule,
        &mut dyn FnMut() -> Result<LocalTimestamp, NotALocalTimestamp>,
        &mut dyn FnMut() -> Locale,
        &mut PathBindings<'s>,
        &mut RuleWork,
    ) -> Option<Result<T, FillRefusal>>,
) -> Result<Vec<Proposal<T>>, Unproposed<'s>> {
    let mut proposals = Vec::new();
    let mut bindings = PathBindings::default();
    for name in rules {
        let Some(rule) = schema.rule(name) else {
            continue;
        };
        let mut clocked = false;
        let mut work = RuleWork::default();
        let filled = fill(
            rule,
            &mut || {
                clocked = true;
                repairing.clock.get()
            },
            &mut || schema.effective_locale(|| repairing.clock.locale()),
            &mut bindings,
            &mut work,
        );
        count_rule_work(work);
        // Schema read holds a default's tokens to the clock's and its own
        // rule's captures, so a default fills; a failure is answered as a
        // skip, never a panic.
        match filled {
            None => {}
            Some(Ok(value)) => proposals.push(Proposal {
                value,
                rule: name.clone(),
                clocked,
            }),
            Some(Err(FillRefusal::AmbiguousCapture { bindings })) => {
                return Err(Unproposed::AmbiguousCapture {
                    rule: name.clone(),
                    bindings,
                });
            }
            Some(Err(FillRefusal::NoClockReading(_))) => {
                return Err(Unproposed::NoClockReading { rule });
            }
            Some(Err(
                refusal @ (FillRefusal::Unfillable(_) | FillRefusal::OutsideAllowedPaths { .. }),
            )) => {
                return Err(Unproposed::Unfillable {
                    rule: name.clone(),
                    why: refusal.to_string(),
                    field: match &refusal {
                        FillRefusal::Unfillable(error) => error.field().map(str::to_string),
                        _ => None,
                    },
                });
            }
        }
    }
    Ok(proposals)
}

impl Composing<'_> {
    /// The fix of a missing required field — the default `rules`, the rules
    /// requiring it, declare — or why it is not made.
    fn defaulted(&self, rules: &BTreeSet<String>) -> Result<Fix, Unmade> {
        let row = self.row;
        let skipped = |finding| Err(Unmade::Skipped(Box::new(finding)));
        let repairing = self.document.repairing;
        let at = self.state.at.as_str();
        let proposals = match proposed(
            self.document.schema(),
            rules,
            repairing,
            |rule, clock, locale, bindings, work| {
                rule.fill_default(
                    self.field,
                    at,
                    repairing.case,
                    clock,
                    locale,
                    bindings,
                    work,
                )
            },
        ) {
            Ok(proposals) => proposals,
            Err(Unproposed::AmbiguousCapture { rule, bindings }) => {
                return skipped(skip(row, SkipReason::AmbiguousCapture).with_note(format!(
                    "the rule `{rule}` defaults `{}` from a capture its `match.path` binds \
                     several ways in `{}`: {} and {}",
                    self.field,
                    self.state.at,
                    spelled(&bindings[0]),
                    spelled(&bindings[1]),
                )));
            }
            Err(Unproposed::NoClockReading { rule }) => {
                let source = rule
                    .required()
                    .find(|(required, _)| *required == self.field)
                    .and_then(|(_, default)| default)
                    .expect("a default reading the clock is declared")
                    .source();
                return Err(Unmade::ClockUnread(Box::new(Made::Unresolved {
                    operation: self.document.set(&self.state.at, self.field, source),
                    reason: UnresolvedReason::no_longer_resolves(crate::clock::cannot_fill(
                        &format!("the rule default for `{}`", self.field),
                    )),
                })));
            }
            Err(Unproposed::Unfillable { rule, why, .. }) => {
                return skipped(skip(row, SkipReason::JudgeWouldRefuse).with_note(format!(
                    "the rule `{rule}` defaults `{}` to no value in `{}`: {why}",
                    self.field, self.state.at,
                )));
            }
        };
        let Some((first, rest)) = proposals.split_first() else {
            return skipped(skip(row, SkipReason::NoDeclaredFix));
        };
        if rest.iter().any(|proposal| proposal.value != first.value) {
            return skipped(
                skip(row, SkipReason::ConflictingDefaults).with_candidates(candidates(&proposals)),
            );
        }
        let set = self
            .document
            .set(&self.state.at, self.field, first.value.clone());
        let state = self
            .document
            .admit(
                self.state,
                std::slice::from_ref(&set),
                Fixing {
                    row: self.row,
                    finding: self.finding,
                    candidates: &candidates(&proposals),
                },
            )
            .map_err(Unmade::Skipped)?;
        let notes = if proposals.iter().any(|proposal| proposal.clocked) {
            vec![format!(
                "`{}` is filled from a rule default reading the clock, so the value is the \
                 repair's time",
                self.field
            )]
        } else {
            Vec::new()
        };
        Ok(Fix {
            removed_field: None,
            operations: vec![set],
            cited: vec![cited(self.row, Confidence::Declared, notes)],
            state,
        })
    }
}

/// Each field a missing-required violation among `introduced` names, once,
/// in key order.
fn brought_in(introduced: &[SchemaViolation]) -> BTreeSet<&str> {
    introduced
        .iter()
        .filter(|violation| violation.kind == FindingKind::RequiredMissing)
        .filter_map(|violation| violation.target.as_deref())
        .collect()
}

/// The fields `brought` names, each with the default the rules requiring it
/// on the composed document — those its finding among `holds` cites —
/// declare, as the schema writes it, where they declare one and agree on it;
/// and the fields whose rules declare differing defaults, which are named
/// with none.
fn required_fields<'b>(
    brought: &BTreeSet<&'b str>,
    holds: &[Held],
    schema: &VaultSchema,
) -> (RequiredFieldHead, Vec<&'b str>) {
    let mut differing = Vec::new();
    let fields = brought.iter().map(|field| {
        let rules = holds
            .iter()
            .find(|held| {
                held.kind == FindingKind::RequiredMissing && held.field.as_deref() == Some(field)
            })
            .map(|held| &held.rules);
        let declared: Vec<AuthoredValue> = rules
            .into_iter()
            .flatten()
            .filter_map(|name| schema.rule(name))
            .filter_map(|rule| {
                rule.required()
                    .find(|(required, _)| required == field)
                    .and_then(|(_, default)| default)
                    .map(|default| default.source())
            })
            .collect();
        let required = RequiredField::new(*field);
        match declared.split_first() {
            Some((first, rest)) if rest.iter().all(|value| value == first) => {
                required.with_default(head(first))
            }
            Some(_) => {
                differing.push(*field);
                required
            }
            None => required,
        }
    });
    let head = RequiredFieldHead::new(fields.collect::<Vec<_>>(), brought.len() as u64)
        .expect("a head of every field it names");
    (head, differing)
}

/// Every proposal, as the value candidates a skip carries.
fn candidates(proposals: &[Proposal]) -> SkippedCandidates {
    spelled_candidates(
        proposals
            .iter()
            .map(|proposal| (head(&proposal.value), proposal.rule.as_str())),
    )
}

/// The candidates `proposed` names, each a value head and the rule proposing
/// it, as a skip carries them.
fn spelled_candidates<'p>(
    proposed: impl Iterator<Item = (ValueHead, &'p str)>,
) -> SkippedCandidates {
    value_candidates(proposed.map(|(value, rule)| ValueCandidate::new(value).by_rule(rule)))
}

/// Every one of `candidates`, in order, as the values a skip carries: the
/// one way a skip's value candidates are headed, whether a named rule
/// proposed each or none did.
fn value_candidates(candidates: impl Iterator<Item = ValueCandidate>) -> SkippedCandidates {
    let candidates: Vec<ValueCandidate> = candidates.collect();
    let total = candidates.len() as u64;
    SkippedCandidates::values(
        ValueCandidateHead::new(candidates, total).expect("a head of every candidate it names"),
    )
}

/// `value`'s head, spelled as the store keeps a field value. A default is
/// never null, which alone has no spelling.
fn head(value: &AuthoredValue) -> ValueHead {
    norn_store::value_head(&stored_spelling(value).unwrap_or_default())
}

/// One binding of a rule's captures, as a note names it.
fn spelled(captures: &Captures) -> String {
    let named: Vec<String> = captures
        .iter()
        .map(|(name, segment)| format!("{name}={segment}"))
        .collect();
    format!("{{{}}}", named.join(", "))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    use norn_config::schema::{LocalTimestamp, NotALocalTimestamp, VaultSchema};
    use norn_wire::{CandidateHead, RuleSet, Severity};

    use super::super::testing::{assert_identified, unidentified};
    use super::super::{Before, Destination, Over, Planned, Reading, Unread, plan};
    use super::*;
    use crate::clock::OneReading;
    use crate::derivation::Declared;
    use crate::planner::links::testing::EmptyStore;
    use crate::planner::view::VaultView;
    use crate::planner::view::memory::MemoryVault;

    /// The one reading every case's clock gives: 1 October 2026, 09:30:15,
    /// two hours east of UTC.
    fn reading() -> LocalTimestamp {
        LocalTimestamp::new(2026, 10, 1, 9, 30, 15, 120).expect("a reading")
    }

    /// The vault the cases plan over: its schema, and the bytes each document
    /// holds.
    struct Vault {
        declared: Declared,
        documents: BTreeMap<String, Arc<[u8]>>,
        /// The same documents as a view reads them: what a route's
        /// destination is read on.
        files: MemoryVault,
        /// The rule sets the batch's rows cite: [`RULE_SET`] names `rules`.
        rule_sets: Vec<RuleSet>,
        /// The threshold the plan is made at.
        threshold: Confidence,
    }

    impl Vault {
        fn of(schema: &str, documents: &[(&str, &str)]) -> Self {
            Vault {
                declared: Declared::pinned(
                    VaultSchema::parse(schema.as_bytes()).expect("a schema"),
                    "a fingerprint",
                ),
                documents: documents
                    .iter()
                    .map(|(path, text)| (path.to_string(), Arc::from(text.as_bytes())))
                    .collect(),
                files: MemoryVault::with(documents),
                rule_sets: Vec::new(),
                threshold: Confidence::DEFAULT_THRESHOLD,
            }
        }

        /// The vault planned at `threshold`.
        fn at(mut self, threshold: Confidence) -> Self {
            self.threshold = threshold;
            self
        }

        /// The vault, its batch citing as [`RULE_SET`] the rules `names`.
        fn citing(mut self, names: &[&str]) -> Self {
            self.rule_sets = vec![
                RuleSet::new(RULE_SET, names.iter().map(|name| name.to_string()))
                    .expect("a rule set"),
            ];
            self
        }

        /// The vault on a root folding ASCII case.
        fn folding_case(mut self) -> Self {
            self.files = self.files.folding_case();
            self
        }

        /// `rows` planned over the vault, the clock giving the one reading
        /// and counting how often it is read in `clock_reads`; and every
        /// document read, in the order read.
        fn planned(
            &self,
            rows: &[FindingRow],
            clock_reads: &Cell<usize>,
        ) -> (Planned, Vec<String>) {
            let clock = || -> Result<LocalTimestamp, NotALocalTimestamp> {
                clock_reads.set(clock_reads.get() + 1);
                Ok(reading())
            };
            self.planned_by(rows, &clock)
        }

        /// `rows` planned over the vault, its clock read through `clock`;
        /// and every document read, in the order read.
        fn planned_by(
            &self,
            rows: &[FindingRow],
            clock: &dyn Fn() -> Result<LocalTimestamp, NotALocalTimestamp>,
        ) -> (Planned, Vec<String>) {
            let one = OneReading::of(clock);
            let repairing = Repairing {
                work: std::cell::Cell::new(crate::evidence::RepairSuggestionsCost::default()),
                declared: &self.declared,
                case: if self.files.normalizer().case_sensitivity()
                    == norn_fs::CaseSensitivity::Insensitive
                {
                    norn_wire::CaseFold::Ascii
                } else {
                    norn_wire::CaseFold::Exact
                },
                clock: &one,
                rule_sets: &self.rule_sets,
                threshold: self.threshold,
            };
            let index = (EmptyStore::new(), std::marker::PhantomData);
            let reading = Read {
                vault: self,
                over: Over {
                    view: &self.files,
                    index: &index,
                },
                reads: RefCell::new(Vec::new()),
            };
            let planned = match plan(rows, &BTreeMap::new(), &repairing, &reading) {
                Ok(planned) => planned,
                Err(Unread::View(never) | Unread::Index(never)) => match never {},
            };
            assert_identified(rows, &planned.skipped);
            (planned, reading.reads.into_inner())
        }

        /// `rows` planned over the vault.
        fn plan(&self, rows: &[FindingRow]) -> Planned {
            self.planned(rows, &Cell::new(0)).0
        }

        /// `rows` planned over the vault, the clock giving no reading.
        fn planned_unread(&self, rows: &[FindingRow]) -> Planned {
            let clock =
                || -> Result<LocalTimestamp, NotALocalTimestamp> { Err(NotALocalTimestamp) };
            self.planned_by(rows, &clock).0
        }
    }

    /// The index a case's links are judged on: an empty store's, every link
    /// a plan reaches being one its own documents hold.
    type Index = (
        EmptyStore,
        std::marker::PhantomData<std::convert::Infallible>,
    );

    /// The vault as a repair reads it, each document whose bytes are read
    /// noted in order; what stands at a destination, and the links, read
    /// through the view and the index.
    struct Read<'v> {
        vault: &'v Vault,
        over: Over<'v, MemoryVault, Index>,
        reads: RefCell<Vec<String>>,
    }

    impl Reading for Read<'_> {
        type Error = Unread<std::convert::Infallible, std::convert::Infallible>;

        fn headings(
            &self,
            path: &DocumentPath,
        ) -> Result<Option<norn_store::HeldHeadings>, Self::Error> {
            self.over.headings(path)
        }
        fn tombstones(
            &self,
            _: &norn_wire::LinkKey,
        ) -> Result<Vec<norn_store::MovedTombstone>, Self::Error> {
            Ok(Vec::new())
        }
        fn candidate_head(
            &self,
            _: &[DocumentPath],
            total: u64,
        ) -> Result<norn_wire::CandidateHead, Self::Error> {
            Ok(norn_wire::CandidateHead::new([], total).expect("an empty head"))
        }
        fn similar_stems(&self, stem: &str) -> Result<norn_store::SimilarStems, Self::Error> {
            Ok(norn_store::SimilarStems {
                matches: norn_store::StemMatches::Candidates(Vec::new()),
                query_trigrams: norn_store::similarity::trigrams(stem).len(),
                work: norn_store::SimilarStemsWork::default(),
            })
        }
        fn live_holders(&self, _: &str) -> Result<Vec<norn_wire::DocumentPath>, Self::Error> {
            Ok(Vec::new())
        }
        fn resolutions(
            &self,
            _: &norn_store::PathOverlay,
            _: &[norn_wire::LinkKey],
        ) -> Result<
            std::collections::BTreeMap<crate::planner::links::EntryKey, norn_wire::Resolves>,
            Self::Error,
        > {
            Ok(std::collections::BTreeMap::new())
        }

        fn before(&self, path: &DocumentPath) -> Result<Before, Self::Error> {
            self.reads.borrow_mut().push(path.as_str().to_string());
            Ok(match self.vault.documents.get(path.as_str()) {
                Some(bytes) => Before::Held(Arc::clone(bytes)),
                None => Before::Unread,
            })
        }

        fn destination(&self, path: &DocumentPath) -> Result<Destination, Self::Error> {
            self.over.destination(path)
        }

        fn place(&self, path: &DocumentPath) -> norn_fs::NormalizedPath {
            self.over.place(path)
        }

        fn links(
            &self,
            overlay: &norn_store::PathOverlay,
            probed: &[norn_store::ProbedLink],
            each: &mut dyn FnMut(norn_store::LinkChange),
        ) -> Result<(), Self::Error> {
            self.over.links(overlay, probed, each)
        }

        fn namings(
            &self,
            overlay: &norn_store::PathOverlay,
            written: &BTreeSet<Written>,
        ) -> Result<Namings, Self::Error> {
            self.over.namings(overlay, written)
        }
    }

    /// The finding `id`: `field`, which the rules of the document at `at`
    /// require, missing.
    fn missing(id: u64, at: &str, field: &str) -> FindingRow {
        finding(id, FindingKind::RequiredMissing, at, field)
    }

    /// The finding `id` of `kind` on `field` of the document at `at`, naming
    /// no value.
    fn finding(id: u64, kind: FindingKind, at: &str, field: &str) -> FindingRow {
        FindingRow::new(
            id,
            kind,
            Severity::Error,
            DocumentPath::new(at).expect("a document path"),
            Some(field.to_string()),
            None,
            CandidateHead::new([], 0).expect("an empty head"),
            None,
            "a finding",
            1,
        )
    }

    /// The operation `repair-<n>`, setting `field` of `at` to `value`.
    fn set(n: usize, at: &str, field: &str, value: &str) -> Operation {
        Operation::new(OperationKind::set_frontmatter(
            WriteTarget::path(DocumentPath::new(at).expect("a document path")),
            field,
            AuthoredValue::string(value),
        ))
        .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
    }

    /// The citation of `repair-<n>` fixing the findings `ids`, each about no
    /// value, at the declared level.
    fn citing(n: usize, ids: &[u64]) -> Citation {
        Citation::new(
            OperationId::new(format!("repair-{n}")).expect("an id"),
            ids.iter()
                .map(|id| CitedFinding::new(*id, Confidence::Declared))
                .collect(),
        )
    }

    /// The candidates `values`, each with the rule proposing it.
    fn values(values: &[(&str, &str)]) -> SkippedCandidates {
        SkippedCandidates::values(
            ValueCandidateHead::new(
                values.iter().map(|(value, rule)| {
                    ValueCandidate::new(norn_store::value_head(value)).by_rule(*rule)
                }),
                values.len() as u64,
            )
            .expect("a head"),
        )
    }

    const TASKS: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n";

    /// **A missing required field fills from its rule default**: one
    /// `set_frontmatter` of the default, cited at the declared level.
    #[test]
    fn a_missing_required_field_fills_from_its_rule_default() {
        let vault = Vault::of(TASKS, &[("a.md", "---\ntype: task\n---\n# A\n")]);

        let planned = vault.plan(&[missing(7, "a.md", "status")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "status", "todo")]);
        assert_eq!(planned.citations, vec![citing(1, &[7])]);
        assert!(planned.skipped.is_empty());
    }

    /// **A required field no rule declares a default for has no fix**, and
    /// is skipped as such.
    #[test]
    fn a_required_field_no_rule_defaults_skips_as_no_declared_fix() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status:\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]);

        let planned = vault.plan(&[missing(7, "a.md", "status")]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![SkippedFinding::new(7, SkipReason::NoDeclaredFix)]
        );
    }

    /// **Co-selecting rules whose defaults disagree skip the field as
    /// conflicting defaults, naming both candidates and their rules, while an
    /// unrelated fix on the same document applies.** `1` and `1.0` would
    /// disagree too: candidates agree only as one written value.
    #[test]
    fn disagreeing_defaults_skip_as_conflicting_defaults_while_an_unrelated_fix_applies() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n      priority: {default: normal}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: doing}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]);

        let planned = vault.plan(&[missing(1, "a.md", "priority"), missing(2, "a.md", "status")]);

        assert_eq!(
            planned.operations,
            vec![set(1, "a.md", "priority", "normal")]
        );
        assert_eq!(planned.citations, vec![citing(1, &[1])]);
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(2, SkipReason::ConflictingDefaults)
                    .with_candidates(values(&[("todo", "a-rule"), ("doing", "b-rule")]))
            ]
        );
    }

    /// **Co-selecting rules agreeing on a default fill the field once, cited
    /// once.** A third co-selecting rule requiring the field with no default
    /// proposes nothing, so it neither disagrees nor skips the field.
    #[test]
    fn agreeing_defaults_of_co_selecting_rules_fill_the_field_once() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n  c-rule:\n    match: {frontmatter: {type: task}}\n    required:\n      status:\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]);

        let planned = vault.plan(&[missing(2, "a.md", "status")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "status", "todo")]);
        assert_eq!(planned.citations, vec![citing(1, &[2])]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **A default reading a capture its rule's `match.path` binds several
    /// ways skips as an ambiguous capture**, noting two of the bindings.
    #[test]
    fn a_default_reading_a_capture_bound_several_ways_skips_as_ambiguous_capture() {
        let schema = "version: 1\nrules:\n  areas:\n    match: {path: '**/<area>/**'}\n    required:\n      area: {default: '{{path.area}}'}\n";
        let vault = Vault::of(schema, &[("red/blue/a.md", "---\ntitle: A\n---\n")]);

        let planned = vault.plan(&[missing(3, "red/blue/a.md", "area")]);

        assert!(planned.operations.is_empty());
        let [skipped] = planned.skipped.as_slice() else {
            panic!("one skip: {:?}", planned.skipped);
        };
        assert_eq!(skipped.reason, SkipReason::AmbiguousCapture);
        let note = skipped
            .note
            .as_deref()
            .expect("the skip notes the bindings");
        assert!(
            note.contains("{area=red}") && note.contains("{area=blue}"),
            "{note}"
        );
    }

    /// **A default fill bringing a document under a forbidding rule skips as
    /// one the judge would refuse**, with its candidate: `kind: special`
    /// brings in the rule forbidding the `scratch` the document holds.
    #[test]
    fn a_default_fill_bringing_a_document_under_a_forbidding_rule_skips_as_judge_would_refuse() {
        let schema = "version: 1\nrules:\n  kinds:\n    match: {frontmatter: {type: task}}\n    required:\n      kind: {default: special}\n  specials:\n    match: {frontmatter: {kind: special}}\n    forbidden:\n      scratch:\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nscratch: x\n---\n")]);

        let planned = vault.plan(&[missing(4, "a.md", "kind")]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(4, SkipReason::JudgeWouldRefuse)
                    .with_candidates(values(&[("special", "kinds")]))
            ]
        );
    }

    const KINDS: &str = "version: 1\nrules:\n  kinds:\n    match: {frontmatter: {type: work}}\n    required:\n      kind: {default: task}\n  tasks:\n    match: {frontmatter: {kind: task}}\n    required:\n      status: {default: todo}\n";

    /// **Filling `kind` where `kind: task` brings in a rule requiring
    /// `status` skips as bringing in required fields, naming `status` and
    /// its declared default, and fills no `status`**: repair cascades no
    /// default.
    #[test]
    fn filling_kind_that_brings_in_a_rule_requiring_status_skips_as_brings_in_required_fields() {
        let vault = Vault::of(KINDS, &[("a.md", "---\ntype: work\n---\n")]);

        let planned = vault.plan(&[missing(5, "a.md", "kind")]);

        assert!(planned.operations.is_empty());
        assert!(planned.citations.is_empty());
        let fields = RequiredFieldHead::new(
            [RequiredField::new("status").with_default(norn_store::value_head("todo"))],
            1,
        )
        .expect("a head");
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(5, SkipReason::BringsInRequiredFields)
                    .with_required_fields(fields)
            ]
        );
    }

    /// **A brought-in required field whose rules declare differing defaults
    /// names no default, and the skip says why**: `status` is required by two
    /// rules the filled `kind` brings in, which default it differently.
    #[test]
    fn a_brought_in_field_whose_rules_disagree_on_its_default_names_none_and_says_so() {
        let schema = "version: 1\nrules:\n  kinds:\n    match: {frontmatter: {type: work}}\n    required:\n      kind: {default: task}\n  a-tasks:\n    match: {frontmatter: {kind: task}}\n    required:\n      status: {default: todo}\n  b-tasks:\n    match: {frontmatter: {kind: task}}\n    required:\n      status: {default: doing}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: work\n---\n")]);

        let planned = vault.plan(&[missing(5, "a.md", "kind")]);

        assert!(planned.operations.is_empty());
        let fields = RequiredFieldHead::new([RequiredField::new("status")], 1).expect("a head");
        let expected =
            SkippedFinding::new(5, SkipReason::BringsInRequiredFields).with_required_fields(fields);
        let skips = unidentified(&planned.skipped);
        let [skipped] = skips.as_slice() else {
            panic!("one skip: {skips:?}");
        };
        let note = skipped.note.as_deref().expect("the skip says why");
        assert!(
            note.contains("`status`") && note.contains("differing defaults"),
            "{note}"
        );
        assert_eq!(
            &SkippedFinding {
                note: None,
                ..skipped.clone()
            },
            &expected
        );
    }

    /// **A default's path capture is bound and tallied as the defaults
    /// fixpoint's is**: one binding on the logical rule counters.
    #[test]
    fn a_default_reading_a_capture_tallies_its_binding_on_the_rule_counters() {
        let schema = "version: 1\nrules:\n  areas:\n    match: {path: '<area>/**'}\n    required:\n      area: {default: '{{path.area}}'}\n";
        let vault = Vault::of(schema, &[("red/a.md", "---\ntitle: A\n---\n")]);

        let (planned, work) =
            crate::evidence::rule_work_of(|| vault.plan(&[missing(1, "red/a.md", "area")]));

        assert_eq!(planned.operations, vec![set(1, "red/a.md", "area", "red")]);
        assert_eq!(work.captures_bound, 1, "{work:?}");
    }

    const COMPOSED: &str = "version: 1\nrules:\n  base:\n    match: {frontmatter: {type: task}}\n    required:\n      a_owner: {default: me}\n      kind: {default: special}\n      z_due: {default: soon}\n  specials:\n    match: {frontmatter: {kind: special}}\n    forbidden:\n      scratch:\n";

    /// **Fixes compose in finding order, and a fix the judge refuses skips
    /// while earlier ones stand**: `a_owner` fills, `kind` would bring in
    /// the rule forbidding `scratch` and skips, and `z_due` composes without
    /// it — whatever order the batch read the rows in. The ids run against
    /// the field order (`a_owner` 9, `kind` 8, `z_due` 7), so the field
    /// component of the order is told from the id that breaks its ties.
    #[test]
    fn fixes_compose_in_finding_order_and_a_fix_the_judge_refuses_skips_while_earlier_ones_stand() {
        let vault = Vault::of(COMPOSED, &[("a.md", "---\ntype: task\nscratch: x\n---\n")]);

        let planned = vault.plan(&[
            missing(7, "a.md", "z_due"),
            missing(8, "a.md", "kind"),
            missing(9, "a.md", "a_owner"),
        ]);

        assert_eq!(
            planned.operations,
            vec![
                set(1, "a.md", "a_owner", "me"),
                set(2, "a.md", "z_due", "soon")
            ]
        );
        assert_eq!(planned.citations, vec![citing(1, &[9]), citing(2, &[7])]);
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(8, SkipReason::JudgeWouldRefuse)
                    .with_candidates(values(&[("special", "base")]))
            ]
        );
    }

    /// **A selected finding the composed document no longer holds is
    /// dropped**, in neither the operations nor the skipped findings: the
    /// row says `status` is missing, and the document holds one.
    #[test]
    fn a_selected_finding_the_document_no_longer_holds_is_dropped() {
        let vault = Vault::of(TASKS, &[("a.md", "---\ntype: task\nstatus: done\n---\n")]);

        let planned = vault.plan(&[missing(7, "a.md", "status")]);

        assert_eq!(planned, Planned::default());
    }

    /// **A missing heading on a holder whose bytes no longer decode has no
    /// fix**: no link is read from it, as for a link the holder no longer
    /// holds.
    #[test]
    fn a_missing_heading_on_a_holder_that_no_longer_decodes_has_no_fix() {
        let mut vault = Vault::of("version: 1\n", &[]);
        vault
            .documents
            .insert("h.md".to_string(), Arc::from(&b"\xff [[t#Headin]]\n"[..]));
        let mut row = finding(1, FindingKind::MissingHeading, "h.md", "t#Headin");
        row.head = CandidateHead::new([], 1).expect("one candidate");

        let planned = vault.plan(&[row]);

        assert!(planned.operations.is_empty());
        assert_eq!(reasons(&planned), vec![(1, SkipReason::NoDeclaredFix)]);
    }

    /// **A missing heading whose row names no resolved document has no fix**:
    /// a head counting one candidate but holding none reads no holder.
    #[test]
    fn a_missing_heading_whose_head_holds_no_candidate_has_no_fix() {
        let vault = Vault::of("version: 1\n", &[("h.md", "[[t#Headin]]\n")]);
        let mut row = finding(1, FindingKind::MissingHeading, "h.md", "t#Headin");
        row.head = CandidateHead::new([], 1).expect("a head counting one");
        row.span = Some(norn_wire::Span::new(1, 1, 0));

        let planned = vault.plan(&[row]);

        assert!(planned.operations.is_empty());
        assert_eq!(reasons(&planned), vec![(1, SkipReason::NoDeclaredFix)]);
    }

    /// **A document whose bytes cannot be read skips the findings a fix
    /// would answer as unreadable**, each with the value it judged, and the
    /// rest as their rows say.
    #[test]
    fn a_document_that_cannot_be_read_skips_its_fixable_findings_as_unreadable() {
        let vault = Vault::of(TASKS, &[]);

        let planned = vault.plan(&[
            missing(7, "gone.md", "status"),
            offending(8, FindingKind::NotOneOf, "gone.md", "status", "stalled"),
            offending(9, FindingKind::Forbidden, "gone.md", "scratch", "x"),
            finding(10, FindingKind::Broken, "gone.md", "nowhere"),
            misplaced(11, "gone.md"),
        ]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(7, SkipReason::Unreadable),
                SkippedFinding::new(8, SkipReason::Unreadable)
                    .with_value(norn_store::value_head("stalled")),
                SkippedFinding::new(9, SkipReason::Unreadable)
                    .with_value(norn_store::value_head("x")),
                SkippedFinding::new(10, SkipReason::NoDeclaredFix),
                SkippedFinding::new(11, SkipReason::NoDeclaredFix),
            ]
        );
    }

    /// **A unique follow on an unreadable holder skips as unreadable.**
    #[test]
    fn a_broken_finding_with_a_unique_follow_on_an_unreadable_holder_skips_as_unreadable() {
        let vault = Vault::of("version: 1\n", &[]);
        let clock = || panic!("the follow reads no clock");
        let clock = OneReading::of(&clock);
        let repairing = Repairing {
            work: std::cell::Cell::new(crate::evidence::RepairSuggestionsCost::default()),
            declared: &vault.declared,
            case: norn_wire::CaseFold::Exact,
            clock: &clock,
            rule_sets: &vault.rule_sets,
            threshold: Confidence::Derived,
        };
        let index = (EmptyStore::new(), std::marker::PhantomData);
        let reading = Read {
            vault: &vault,
            over: Over {
                view: &vault.files,
                index: &index,
            },
            reads: RefCell::new(Vec::new()),
        };
        let rows = [finding(1, FindingKind::Broken, "gone.md", "old")];
        let destination = DocumentPath::new("new.md").expect("a document path");
        let follows = super::super::broken_links::Answers::from([(
            1,
            Ok(super::super::broken_links::Answer {
                link: LinkKey::new(rows[0].path.clone(), LinkFamily::Wikilink, "old"),
                field: None,
                before: destination.clone(),
                to: destination,
                evidence: super::super::broken_links::Evidence::Moved(
                    crate::planner::compose::content_hash(b"# Followed\n"),
                ),
            }),
        )]);

        let drafted = draft(&rows, &repairing, &reading, &follows).expect("a draft");
        let mut planned = Planned::default();
        drafted
            .decide(None)
            .emit(
                &mut planned,
                &Namings::new(),
                None,
                &follows,
                &super::super::broken_links::Asked::new(),
                &BTreeMap::new(),
                &reading,
                &BTreeSet::new(),
            )
            .expect("an infallible read");

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![SkippedFinding::new(1, SkipReason::Unreadable)]
        );
        assert_eq!(*reading.reads.borrow(), vec!["gone.md"]);
    }

    /// **A similarity suggestion on an unreadable holder skips as unreadable.**
    #[test]
    fn a_broken_finding_with_a_similar_target_on_an_unreadable_holder_skips_as_unreadable() {
        let vault = Vault::of("version: 1\n", &[]);
        let clock = || panic!("the suggestion reads no clock");
        let clock = OneReading::of(&clock);
        let repairing = Repairing {
            work: std::cell::Cell::new(crate::evidence::RepairSuggestionsCost::default()),
            declared: &vault.declared,
            case: norn_wire::CaseFold::Exact,
            clock: &clock,
            rule_sets: &vault.rule_sets,
            threshold: Confidence::Suggested,
        };
        let index = (EmptyStore::new(), std::marker::PhantomData);
        let reading = Read {
            vault: &vault,
            over: Over {
                view: &vault.files,
                index: &index,
            },
            reads: RefCell::new(Vec::new()),
        };
        let rows = [finding(1, FindingKind::Broken, "gone.md", "old")];
        let destination = DocumentPath::new("new.md").expect("a document path");
        let follows = super::super::broken_links::Answers::from([(
            1,
            Ok(super::super::broken_links::Answer {
                link: LinkKey::new(rows[0].path.clone(), LinkFamily::Wikilink, "old"),
                field: None,
                before: destination.clone(),
                to: destination,
                evidence: super::super::broken_links::Evidence::Similar {
                    note: "similarity 0.69 (trigram, cutoff 0.50)".to_string(),
                },
            }),
        )]);

        let drafted = draft(&rows, &repairing, &reading, &follows).expect("a draft");
        let mut planned = Planned::default();
        drafted
            .decide(None)
            .emit(
                &mut planned,
                &Namings::new(),
                None,
                &follows,
                &super::super::broken_links::Asked::new(),
                &BTreeMap::new(),
                &reading,
                &BTreeSet::new(),
            )
            .expect("an infallible read");

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![SkippedFinding::new(1, SkipReason::Unreadable)]
        );
        assert_eq!(*reading.reads.borrow(), vec!["gone.md"]);
    }

    /// **Only a document a fix may be made to is read, and once**, however
    /// many of its findings the batch holds; a document holding a misplaced
    /// finding and nothing a fix may answer is not read, its skip's note being
    /// decided from the batch's rule sets.
    #[test]
    fn only_a_document_a_fix_may_be_made_to_is_read_and_once() {
        let vault = Vault::of(
            TASKS,
            &[
                ("a.md", "---\ntype: task\n---\n"),
                ("b.md", "---\ntype: task\nstatus: x\n---\n"),
                ("c.md", "---\ntype: task\n---\n"),
            ],
        )
        .citing(&["tasks"]);

        let (_, reads) = vault.planned(
            &[
                missing(1, "a.md", "status"),
                finding(2, FindingKind::Broken, "a.md", "nowhere"),
                finding(3, FindingKind::TooLong, "b.md", "status"),
                misplaced(4, "c.md"),
            ],
            &Cell::new(0),
        );

        assert_eq!(reads, ["a.md"]);
    }

    const STAMPED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      created: {default: '{{now}}'}\n      day: {default: '{{date}}'}\n";

    /// **Every default a plan fills comes from one clock reading**, across
    /// fields and documents, each operation noting the value is the repair's
    /// time; **a plan filling no default that reads the clock reads none.**
    #[test]
    fn every_default_a_plan_fills_comes_from_one_clock_reading_and_none_reads_none() {
        let vault = Vault::of(
            STAMPED,
            &[
                ("a.md", "---\ntype: task\n---\n"),
                ("b.md", "---\ntype: task\n---\n"),
            ],
        );
        let reads = Cell::new(0);

        let (planned, _) = vault.planned(
            &[
                missing(1, "a.md", "created"),
                missing(2, "a.md", "day"),
                missing(3, "b.md", "created"),
            ],
            &reads,
        );

        assert_eq!(reads.get(), 1);
        assert_eq!(
            planned.operations,
            vec![
                set(1, "a.md", "created", "2026-10-01T09:30:15+02:00"),
                set(2, "a.md", "day", "2026-10-01"),
                set(3, "b.md", "created", "2026-10-01T09:30:15+02:00"),
            ]
        );
        for citation in &planned.citations {
            let [cited] = citation.findings.as_slice() else {
                panic!("one finding per fix: {citation:?}");
            };
            assert!(
                cited
                    .notes
                    .iter()
                    .any(|note| note.contains("the repair's time")),
                "{cited:?}"
            );
        }

        let unstamped = Vault::of(TASKS, &[("a.md", "---\ntype: task\n---\n")]);
        let reads = Cell::new(0);
        let (planned, _) = unstamped.planned(&[missing(1, "a.md", "status")], &reads);
        assert_eq!(planned.operations.len(), 1);
        assert_eq!(reads.get(), 0);
        assert!(planned.citations[0].findings[0].notes.is_empty());
    }

    /// **A document's before-state is judged once, however many fixes are made
    /// to it**: the rule work a plan pays is the judgment of the before-state
    /// and of each composed after-state, and no more.
    #[test]
    fn a_documents_before_state_is_judged_once_however_many_fixes_are_made() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      priority: {default: normal}\n      status: {default: todo}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]);
        let judged = |bytes: &[u8]| {
            let hash = norn_fs::ContentHash::of(bytes).to_string();
            crate::derivation::plan_document(
                std::path::Path::new("a.md"),
                "a.md",
                bytes,
                hash,
                None,
                &vault.declared,
                norn_wire::CaseFold::Exact,
            )
            .rule_work
        };
        let path = DocumentPath::new("a.md").expect("a path");
        let mut states = vec![Arc::<[u8]>::from("---\ntype: task\n---\n".as_bytes())];
        for (field, value) in [("priority", "normal"), ("status", "todo")] {
            let set = OperationKind::set_frontmatter(
                WriteTarget::path(path.clone()),
                field,
                AuthoredValue::string(value),
            );
            let next = edited(&set, states.last().expect("a state")).expect("an edit");
            states.push(next);
        }
        let expected = states
            .iter()
            .fold(norn_config::schema::RuleWork::NONE, |work, bytes| {
                work.plus(judged(bytes))
            });

        let (planned, paid) = crate::evidence::rule_work_of(|| {
            vault.plan(&[missing(1, "a.md", "priority"), missing(2, "a.md", "status")])
        });

        assert_eq!(planned.operations.len(), 2);
        assert_eq!(paid, expected);
    }

    /// **A clock that gives no reading leaves each default that reads it
    /// unresolved, as `new` leaves a creation, and skips none**: the operation
    /// is the default as the schema writes it, numbered as it would be, the
    /// reason names the clock, and a default reading no clock still plans.
    #[test]
    fn a_clock_that_gives_no_reading_leaves_each_clock_default_unresolved() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      created: {default: '{{now}}'}\n      status: {default: todo}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]);

        let planned =
            vault.planned_unread(&[missing(1, "a.md", "created"), missing(2, "a.md", "status")]);

        assert_eq!(planned.operations, vec![set(2, "a.md", "status", "todo")]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        let [left] = planned.unresolved.as_slice() else {
            panic!("one unresolved: {:?}", planned.unresolved);
        };
        assert_eq!(
            left.operation,
            set(1, "a.md", "created", "{{now}}"),
            "the default as the schema writes it"
        );
        let UnresolvedReason::NoLongerResolves { detail, .. } = &left.reason else {
            panic!("left out for {:?}", left.reason);
        };
        assert_eq!(
            detail,
            &crate::clock::cannot_fill("the rule default for `created`")
        );
    }

    /// **Operations are numbered `repair-1`, `repair-2` and on in plan order
    /// across documents, each cited at the declared level.**
    #[test]
    fn operations_are_numbered_repair_n_and_cited_at_declared_confidence() {
        let vault = Vault::of(
            TASKS,
            &[
                ("a.md", "---\ntype: task\n---\n"),
                ("b.md", "---\ntype: task\n---\n"),
            ],
        );

        let planned = vault.plan(&[missing(4, "a.md", "status"), missing(6, "b.md", "status")]);

        assert_eq!(
            planned.operations,
            vec![
                set(1, "a.md", "status", "todo"),
                set(2, "b.md", "status", "todo")
            ]
        );
        assert_eq!(planned.citations, vec![citing(1, &[4]), citing(2, &[6])]);
    }

    /// The finding `id` of `kind` on `field` of the document at `at`,
    /// offending with `value`.
    fn offending(id: u64, kind: FindingKind, at: &str, field: &str, value: &str) -> FindingRow {
        finding(id, kind, at, field).with_value(norn_store::value_head(value))
    }

    /// The list of strings `items`.
    fn list(items: &[&str]) -> AuthoredValue {
        AuthoredValue::List(
            items
                .iter()
                .map(|item| AuthoredValue::string(*item))
                .collect(),
        )
    }

    /// The operation `repair-<n>`, setting `field` of `at` to `value`.
    fn set_to(n: usize, at: &str, field: &str, value: AuthoredValue) -> Operation {
        Operation::new(OperationKind::set_frontmatter(
            WriteTarget::path(DocumentPath::new(at).expect("a document path")),
            field,
            value,
        ))
        .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
    }

    /// The operation `repair-<n>`, removing `field` of `at`.
    fn removal(n: usize, at: &str, field: &str) -> Operation {
        Operation::new(OperationKind::remove_frontmatter(
            WriteTarget::path(DocumentPath::new(at).expect("a document path")),
            field,
        ))
        .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
    }

    /// The citation of `repair-<n>` fixing the findings `fixed`, each about
    /// its value, at the declared level.
    fn citing_values(n: usize, fixed: &[(u64, &str)]) -> Citation {
        Citation::new(
            OperationId::new(format!("repair-{n}")).expect("an id"),
            fixed
                .iter()
                .map(|(id, value)| {
                    CitedFinding::new(*id, Confidence::Declared)
                        .with_value(norn_store::value_head(value))
                })
                .collect(),
        )
    }

    /// One rule closing `status` over `todo` and `done`, mapping `complete`
    /// to `done`; `status` is a list.
    const LISTED: &str = "version: 1\nfields:\n  status: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n";

    const NOT_ONE_OF: FindingKind = FindingKind::NotOneOf;

    /// **A list's elements are fixed one by one into one change to the
    /// field**: `complete` becomes `done`, `bogus` has no synonym and stands,
    /// skipped with its value; the one operation writes the whole list in its
    /// order and cites the finding it fixes.
    #[test]
    fn a_list_field_fixes_its_elements_into_one_set_and_an_element_without_a_synonym_stands() {
        let vault = Vault::of(
            LISTED,
            &[("a.md", "---\ntype: task\nstatus: [complete, bogus]\n---\n")],
        );

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "status", "complete"),
            offending(2, NOT_ONE_OF, "a.md", "status", "bogus"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(1, "a.md", "status", list(&["done", "bogus"]))]
        );
        assert_eq!(
            planned.citations,
            vec![citing_values(1, &[(1, "complete")])]
        );
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(2, SkipReason::NoDeclaredFix)
                    .with_value(norn_store::value_head("bogus"))
            ]
        );
    }

    /// **A fix whose written list would nest deeper than a plan can hold is
    /// skipped, saying so.** The operation writes the whole list, so an
    /// element beside the fixed one decides: at 50 levels the plan holds it,
    /// and at 51 no caller could send the plan back.
    #[test]
    fn a_fix_that_would_write_a_value_deeper_than_a_plan_holds_is_skipped() {
        let planned = |beside: usize| {
            let deep = format!("{}1{}", "[".repeat(beside), "]".repeat(beside));
            let note = format!("---\ntype: task\nstatus: [complete, {deep}]\n---\n");
            Vault::of(LISTED, &[("a.md", &note)])
                .plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "complete")])
        };

        let held = planned(49);
        assert_eq!(held.operations.len(), 1);
        assert!(held.skipped.is_empty(), "{:?}", held.skipped);

        let deeper = planned(50);
        assert!(deeper.operations.is_empty(), "{:?}", deeper.operations);
        assert_eq!(reasons(&deeper), [(1, SkipReason::JudgeWouldRefuse)]);
        let note = deeper.skipped[0].note.as_deref().expect("a note");
        assert!(note.contains("nests at most 50 lists and maps"), "{note}");
    }

    /// **Every fixed element of a list rides one operation citing every
    /// finding it fixes, and a skipped element leaves its neighbours' fixes
    /// standing**, whatever order the batch read the rows in.
    #[test]
    fn one_operation_cites_every_element_it_fixes_and_a_skipped_element_leaves_the_rest() {
        let schema = "version: 1\nfields:\n  status: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done, doing], synonyms: {complete: done, wip: doing}}\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ntype: task\nstatus: [wip, bogus, complete]\n---\n",
            )],
        );

        let planned = vault.plan(&[
            offending(3, NOT_ONE_OF, "a.md", "status", "wip"),
            offending(2, NOT_ONE_OF, "a.md", "status", "bogus"),
            offending(1, NOT_ONE_OF, "a.md", "status", "complete"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(
                1,
                "a.md",
                "status",
                list(&["doing", "bogus", "done"])
            )]
        );
        assert_eq!(
            planned.citations,
            vec![citing_values(1, &[(1, "complete"), (3, "wip")])]
        );
        assert_eq!(planned.skipped.len(), 1);
        assert_eq!(planned.skipped[0].finding, 2);
    }

    /// **A list's elements compose in offending value order, whatever the
    /// batch's ids say, and an element's fix never brings back a value an
    /// earlier element's fix replaced.** Two rules narrow `color` to `b`:
    /// `a` maps to `b`, and `x` maps to `a`. Taken in value order, `a`
    /// becomes `b` first, so `x`'s fix would write the `a` just fixed and
    /// skips; taken by id, `x` would go first and both would be fixed.
    #[test]
    fn elements_compose_in_value_order_and_never_bring_back_a_replaced_value() {
        let schema = "version: 1\nfields:\n  color: {type: text, shape: list}\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      color: {values: [a, b], synonyms: {x: a}}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      color: {values: [b, c], synonyms: {a: b}}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\ncolor: [a, x]\n---\n")]);

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "color", "x"),
            offending(2, NOT_ONE_OF, "a.md", "color", "a"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(1, "a.md", "color", list(&["b", "x"]))]
        );
        assert_eq!(planned.citations, vec![citing_values(1, &[(2, "a")])]);
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::JudgeWouldRefuse)
                    .with_value(norn_store::value_head("x"))
                    .with_candidates(values(&[("a", "a-rule")]))
            ]
        );
    }

    /// **Elements whose heads agree compose in the order of their whole
    /// values**: the case above with every value 300 bytes of `v` before its
    /// letter, so the heads the rows carry are cut short alike and only the
    /// whole values tell `a` from `x`; by head and then id, `x` would go
    /// first and both would be fixed.
    #[test]
    fn elements_whose_heads_agree_compose_in_whole_value_order() {
        let prefix = "v".repeat(300);
        let [a, b, c, x] = ["a", "b", "c", "x"].map(|letter| format!("{prefix}{letter}"));
        let schema = format!(
            "version: 1\nfields:\n  color: {{type: text, shape: list}}\nrules:\n  a-rule:\n    match: {{frontmatter: {{type: task}}}}\n    one_of:\n      color: {{values: ['{a}', '{b}'], synonyms: {{'{x}': '{a}'}}}}\n  b-rule:\n    match: {{frontmatter: {{type: task}}}}\n    one_of:\n      color: {{values: ['{b}', '{c}'], synonyms: {{'{a}': '{b}'}}}}\n"
        );
        let document = format!("---\ntype: task\ncolor: ['{a}', '{x}']\n---\n");
        let vault = Vault::of(&schema, &[("a.md", &document)]);

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "color", &x),
            offending(2, NOT_ONE_OF, "a.md", "color", &a),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(1, "a.md", "color", list(&[&b, &x]))]
        );
        assert_eq!(planned.citations, vec![citing_values(1, &[(2, &a)])]);
        assert_eq!(planned.skipped.len(), 1);
        assert_eq!(planned.skipped[0].finding, 1);
    }

    /// **A repeated offending element is one finding whose fix rewrites
    /// every occurrence.**
    #[test]
    fn a_repeated_offending_element_is_one_finding_whose_fix_rewrites_every_occurrence() {
        let vault = Vault::of(
            LISTED,
            &[(
                "a.md",
                "---\ntype: task\nstatus: [complete, todo, complete]\n---\n",
            )],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "complete")]);

        assert_eq!(
            planned.operations,
            vec![set_to(1, "a.md", "status", list(&["done", "todo", "done"]))]
        );
        assert!(planned.skipped.is_empty());
    }

    /// **Elements are told apart by the field's typed equality, not by their
    /// spelling**: `4` and `4.0` are one number, one finding, and a synonym
    /// written `4.0` names it; the member is written as the number it is.
    #[test]
    fn elements_are_compared_by_the_fields_typed_equality() {
        let schema = "version: 1\nfields:\n  rank: {type: number, shape: list}\nrules:\n  ranked:\n    match: {frontmatter: {type: task}}\n    one_of:\n      rank: {values: [1, 2, 3], synonyms: {'4.0': 3}}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\nrank: [4, 2, 4.0]\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "rank", "4")]);

        assert_eq!(
            planned.operations,
            vec![set_to(
                1,
                "a.md",
                "rank",
                AuthoredValue::List(vec![
                    AuthoredValue::Integer(3),
                    AuthoredValue::Integer(2),
                    AuthoredValue::Integer(3)
                ])
            )]
        );
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **A scalar field is one set of the member.**
    #[test]
    fn a_scalar_field_sets_the_member() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\nstatus: complete\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "complete")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "status", "done")]);
        assert_eq!(
            planned.citations,
            vec![citing_values(1, &[(1, "complete")])]
        );
    }

    /// **A synonym's member is written as the schema wrote it**, not as the
    /// field's type would re-spell it: `"1.50"`, a string the owner quoted
    /// under a `number` field, is not rewritten as the float `1.5`; and a
    /// member written as a number stays that number.
    #[test]
    fn a_synonyms_member_is_written_as_the_schema_wrote_it() {
        let schema = "version: 1\nfields:\n  score: {type: number}\nrules:\n  scored:\n    match: {frontmatter: {type: task}}\n    one_of:\n      score: {values: ['1.50', 3], synonyms: {'7': '1.50', '8': 3}}\n";
        let vault = Vault::of(
            schema,
            &[
                ("a.md", "---\ntype: task\nscore: 7\n---\n"),
                ("b.md", "---\ntype: task\nscore: 8\n---\n"),
            ],
        );

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "score", "7"),
            offending(2, NOT_ONE_OF, "b.md", "score", "8"),
        ]);

        assert_eq!(
            planned.operations,
            vec![
                set_to(1, "a.md", "score", AuthoredValue::string("1.50")),
                set_to(2, "b.md", "score", AuthoredValue::Integer(3)),
            ]
        );
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **Co-selecting rules mapping one value to different members skip as a
    /// tie with both candidates and their rules**; a rule declaring no
    /// synonym for the value proposes nothing, and so does not tie.
    #[test]
    fn rules_mapping_one_value_to_different_members_skip_as_a_tie() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: todo}}\n  c-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {finished: done}}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\nstatus: complete\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "complete")]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::Tie)
                    .with_value(norn_store::value_head("complete"))
                    .with_candidates(values(&[("done", "a-rule"), ("todo", "b-rule")]))
            ]
        );
    }

    /// **Rules mapping one value to the same member agree**, whichever of
    /// them declares it.
    #[test]
    fn rules_mapping_one_value_to_one_member_agree() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\nstatus: complete\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "complete")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "status", "done")]);
    }

    /// **A synonym the judge refuses skips as one it would refuse, with its
    /// candidates, while an earlier fix on the document stands**: `done` is
    /// outside the combined closed set `strict` narrows `status` to.
    #[test]
    fn a_synonym_the_judge_refuses_skips_while_an_earlier_fix_stands() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      a_priority: {values: [low, high], synonyms: {hi: high}}\n      status: {values: [todo, done], synonyms: {complete: done}}\n  strict:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo]}\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ntype: task\na_priority: hi\nstatus: complete\n---\n",
            )],
        );

        let planned = vault.plan(&[
            offending(2, NOT_ONE_OF, "a.md", "status", "complete"),
            offending(1, NOT_ONE_OF, "a.md", "a_priority", "hi"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set(1, "a.md", "a_priority", "high")]
        );
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(2, SkipReason::JudgeWouldRefuse)
                    .with_value(norn_store::value_head("complete"))
                    .with_candidates(values(&[("done", "tasks")]))
            ]
        );
    }

    /// **An element the judge refuses never stops a later element's fix**:
    /// rule `a` maps `aaa` to `zed` and `bbb` to `red`, but rule `b` narrows
    /// `labels` to `red` and `blue`, so `zed` is outside the combined set.
    /// `aaa` skips as one the judge would refuse, and `bbb` is still fixed.
    #[test]
    fn an_element_the_judge_refuses_leaves_the_next_elements_fix_standing() {
        let schema = "version: 1\nfields:\n  labels: {type: text, shape: list}\nrules:\n  a:\n    match: {frontmatter: {type: task}}\n    one_of:\n      labels: {values: [red, blue, zed], synonyms: {aaa: zed, bbb: red}}\n  b:\n    match: {frontmatter: {type: task}}\n    one_of:\n      labels: {values: [red, blue]}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\nlabels: [aaa, bbb]\n---\n")],
        );

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "labels", "aaa"),
            offending(2, NOT_ONE_OF, "a.md", "labels", "bbb"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(1, "a.md", "labels", list(&["aaa", "red"]))]
        );
        assert_eq!(planned.citations, vec![citing_values(1, &[(2, "bbb")])]);
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::JudgeWouldRefuse)
                    .with_value(norn_store::value_head("aaa"))
                    .with_candidates(values(&[("zed", "a")]))
            ]
        );
    }

    /// **A synonym that brings the document under a rule requiring `status`
    /// skips as bringing in required fields, naming `status` and its
    /// default**: `kind: task` selects the rule.
    #[test]
    fn a_synonym_that_brings_in_a_rule_requiring_status_skips_as_brings_in_required_fields() {
        let schema = "version: 1\nrules:\n  kinds:\n    match: {frontmatter: {type: work}}\n    one_of:\n      kind: {values: [task, note], synonyms: {todo: task}}\n  tasks:\n    match: {frontmatter: {kind: task}}\n    required:\n      status: {default: todo}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: work\nkind: todo\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "kind", "todo")]);

        assert!(planned.operations.is_empty());
        let fields = RequiredFieldHead::new(
            [RequiredField::new("status").with_default(norn_store::value_head("todo"))],
            1,
        )
        .expect("a head");
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::BringsInRequiredFields)
                    .with_value(norn_store::value_head("todo"))
                    .with_required_fields(fields)
            ]
        );
    }

    /// **A finding of a value no rule has a synonym for is skipped as having
    /// no declared fix, with its value.**
    #[test]
    fn a_value_no_rule_has_a_synonym_for_has_no_declared_fix() {
        let vault = Vault::of(
            LISTED,
            &[("a.md", "---\ntype: task\nstatus: [bogus]\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "bogus")]);

        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::NoDeclaredFix)
                    .with_value(norn_store::value_head("bogus"))
            ]
        );
    }

    const BANNED: &str = "version: 1\nrules:\n  bans:\n    match: {frontmatter: {type: task}}\n    forbidden:\n      scratch: remove\n      due_date: {rename_to: due}\n      legacy:\n";

    /// **A forbidden field a rule removes is removed.**
    #[test]
    fn a_forbidden_field_a_rule_removes_is_removed() {
        let vault = Vault::of(BANNED, &[("a.md", "---\ntype: task\nscratch: x\n---\n")]);

        let planned = vault.plan(&[offending(1, FindingKind::Forbidden, "a.md", "scratch", "x")]);

        assert_eq!(planned.operations, vec![removal(1, "a.md", "scratch")]);
        assert_eq!(planned.citations, vec![citing_values(1, &[(1, "x")])]);
        assert!(planned.skipped.is_empty());
    }

    /// **A forbidden field a rule renames is one rename, cited for the
    /// finding.**
    #[test]
    fn a_forbidden_field_a_rule_renames_is_renamed() {
        let vault = Vault::of(
            BANNED,
            &[("a.md", "---\ntype: task\ndue_date: [soon, later]\n---\n")],
        );

        let whole = stored_spelling(&list(&["soon", "later"])).expect("a spelling");
        let planned = vault.plan(&[offending(
            1,
            FindingKind::Forbidden,
            "a.md",
            "due_date",
            &whole,
        )]);

        assert_eq!(
            planned.operations,
            vec![
                Operation::new(OperationKind::rename_frontmatter(
                    WriteTarget::path(DocumentPath::new("a.md").expect("a document path")),
                    "due_date",
                    "due"
                ))
                .with_id(OperationId::new("repair-1").expect("an id")),
            ]
        );
        assert_eq!(planned.citations.len(), 1);
        for citation in &planned.citations {
            assert_eq!(citation.findings.len(), 1);
            assert_eq!(citation.findings[0].finding, 1);
            assert_eq!(citation.findings[0].confidence, Confidence::Declared);
        }
        assert!(planned.skipped.is_empty());
    }

    /// **A rename onto a field the document already holds is skipped as one
    /// onto an occupied field**, and writes nothing.
    #[test]
    fn a_rename_onto_an_occupied_field_is_skipped() {
        let vault = Vault::of(
            BANNED,
            &[("a.md", "---\ntype: task\ndue_date: soon\ndue: later\n---\n")],
        );

        let planned = vault.plan(&[offending(
            1,
            FindingKind::Forbidden,
            "a.md",
            "due_date",
            "soon",
        )]);

        assert!(planned.operations.is_empty());
        let [skipped] = planned.skipped.as_slice() else {
            panic!("one skip: {:?}", planned.skipped);
        };
        assert_eq!(skipped.reason, SkipReason::RenameOntoOccupiedField);
        assert_eq!(skipped.value, Some(norn_store::value_head("soon")));
        assert!(
            skipped
                .note
                .as_deref()
                .is_some_and(|note| note.contains("`due`"))
        );
    }

    /// **A forbidden field no rule declares a fix for is skipped with its
    /// value.**
    #[test]
    fn a_forbidden_field_with_no_declared_fix_is_skipped_with_its_value() {
        let vault = Vault::of(BANNED, &[("a.md", "---\ntype: task\nlegacy: old\n---\n")]);

        let planned = vault.plan(&[offending(
            1,
            FindingKind::Forbidden,
            "a.md",
            "legacy",
            "old",
        )]);

        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::NoDeclaredFix)
                    .with_value(norn_store::value_head("old"))
            ]
        );
    }

    /// **Rules that remove and rename one forbidden field, or rename it two
    /// ways, skip as a tie with each candidate and its rule**; a rule
    /// declaring no fix proposes nothing, and a rule that removes agrees with
    /// another that removes.
    #[test]
    fn disagreeing_forbidden_fixes_skip_as_a_tie() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    forbidden:\n      scratch: remove\n      old: {rename_to: new}\n      gone: remove\n  b-rule:\n    match: {frontmatter: {type: task}}\n    forbidden:\n      scratch: {rename_to: notes}\n      old: {rename_to: other}\n      gone: remove\n  c-rule:\n    match: {frontmatter: {type: task}}\n    forbidden:\n      scratch:\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ntype: task\nscratch: x\nold: y\ngone: z\n---\n",
            )],
        );

        let planned = vault.plan(&[
            offending(1, FindingKind::Forbidden, "a.md", "scratch", "x"),
            offending(2, FindingKind::Forbidden, "a.md", "old", "y"),
            offending(3, FindingKind::Forbidden, "a.md", "gone", "z"),
        ]);

        assert_eq!(planned.operations, vec![removal(1, "a.md", "gone")]);
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::Tie)
                    .with_value(norn_store::value_head("x"))
                    .with_candidates(values(&[
                        ("remove", "a-rule"),
                        ("rename_to: notes", "b-rule")
                    ])),
                SkippedFinding::new(2, SkipReason::Tie)
                    .with_value(norn_store::value_head("y"))
                    .with_candidates(values(&[
                        ("rename_to: new", "a-rule"),
                        ("rename_to: other", "b-rule")
                    ])),
            ]
        );
    }

    /// **A rename the judge refuses skips through the judge's path**: the new
    /// field would breach its own closed set.
    #[test]
    fn a_rename_the_judge_refuses_is_skipped_as_one_the_judge_would_refuse() {
        let schema = "version: 1\nrules:\n  bans:\n    match: {frontmatter: {type: task}}\n    forbidden:\n      due_date: {rename_to: due}\n    one_of:\n      due: {values: [soon, later]}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\ndue_date: never\n---\n")],
        );

        let planned = vault.plan(&[offending(
            1,
            FindingKind::Forbidden,
            "a.md",
            "due_date",
            "never",
        )]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::JudgeWouldRefuse)
                    .with_value(norn_store::value_head("never"))
                    .with_candidates(values(&[("rename_to: due", "bans")]))
            ]
        );
    }

    /// The identity the batch cites its one rule set by.
    const RULE_SET: u64 = 1;

    /// The finding `id`: the document at `at` standing where its rules do
    /// not allow, citing [`RULE_SET`].
    fn misplaced(id: u64, at: &str) -> FindingRow {
        FindingRow::new(
            id,
            FindingKind::Misplaced,
            Severity::Warning,
            DocumentPath::new(at).expect("a document path"),
            None,
            None,
            CandidateHead::new([], 0).expect("an empty head"),
            None,
            "a finding",
            1,
        )
        .citing(RULE_SET)
    }

    /// One rule placing a task in `tasks/` and routing it there.
    const TASKED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['tasks/**'], route: 'tasks/'}\n";

    /// The operation `repair-<n>`, moving the document at `from` to `to`.
    fn moving(n: usize, from: &str, to: &str) -> Operation {
        Operation::new(OperationKind::move_document(
            DocumentPath::new(from).expect("a document path"),
            DocumentPath::new(to).expect("a document path"),
        ))
        .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
    }

    /// The reason each skip of `planned` gives, by its finding.
    fn reasons(planned: &Planned) -> Vec<(u64, SkipReason)> {
        planned
            .skipped
            .iter()
            .map(|skipped| (skipped.finding, skipped.reason))
            .collect()
    }

    /// The note the skip of `finding` in `planned` carries.
    fn note_of(planned: &Planned, finding: u64) -> String {
        planned
            .skipped
            .iter()
            .find(|skipped| skipped.finding == finding)
            .and_then(|skipped| skipped.note.clone())
            .unwrap_or_else(|| panic!("the skip of {finding} carries a note: {planned:?}"))
    }

    /// One rule placing a task in its area's `tasks/` folder, the area the
    /// first segment it stands in, and routing it there.
    const AREAS: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}, path: '<area>/**'}\n    allowed_paths: {paths: ['*/tasks/**'], route: '{{path.area}}/tasks/'}\n";

    /// **A route moves a misplaced document into its rule's route folder,
    /// keeping its file name, a capture filled from where it stands**: one
    /// `move_document`, cited at the declared level, and the document is
    /// read once.
    #[test]
    fn a_route_moves_a_misplaced_document_into_its_route_folder_with_its_capture_filled() {
        let vault =
            Vault::of(AREAS, &[("work/a.md", "---\ntype: task\n---\n# A\n")]).citing(&["tasks"]);

        let (planned, read) = vault.planned(&[misplaced(1, "work/a.md")], &Cell::new(0));

        assert_eq!(
            planned.operations,
            vec![moving(1, "work/a.md", "work/tasks/a.md")]
        );
        assert_eq!(planned.citations, vec![citing(1, &[1])]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        assert!(planned.unresolved.is_empty());
        assert_eq!(read, ["work/a.md"]);
    }

    /// **A route reading a capture its rule's `match.path` binds several ways
    /// skips as an ambiguous capture**, noting two of the bindings, and moves
    /// nothing.
    #[test]
    fn a_route_reading_a_capture_bound_several_ways_skips_as_ambiguous_capture() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}, path: '**/<area>/**'}\n    allowed_paths: {paths: ['**/tasks/**'], route: '{{path.area}}/tasks/'}\n";
        let vault =
            Vault::of(schema, &[("red/blue/a.md", "---\ntype: task\n---\n")]).citing(&["tasks"]);

        let planned = vault.plan(&[misplaced(1, "red/blue/a.md")]);

        assert!(planned.operations.is_empty());
        assert_eq!(reasons(&planned), [(1, SkipReason::AmbiguousCapture)]);
        let note = note_of(&planned, 1);
        assert!(
            note.contains("{area=red}") && note.contains("{area=blue}"),
            "{note}"
        );
    }

    /// Two rules routing a task to different folders, both of which they
    /// allow.
    const TIED: &str = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['a/**', 'b/**'], route: 'a/'}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['a/**', 'b/**'], route: 'b/'}\n";

    /// **Co-selecting rules routing a document to different places skip it
    /// as a tie**, with every destination and the rule proposing it.
    #[test]
    fn disagreeing_routes_skip_as_a_tie_with_every_candidate() {
        let vault =
            Vault::of(TIED, &[("c/x.md", "---\ntype: task\n---\n")]).citing(&["a-rule", "b-rule"]);

        let planned = vault.plan(&[misplaced(1, "c/x.md")]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::Tie)
                    .with_candidates(values(&[("a/x.md", "a-rule"), ("b/x.md", "b-rule")]))
            ]
        );
    }

    /// **Routes naming one place agree, compared as the root reads case**: on
    /// a root folding case `Tasks/` and `tasks/` are one folder, and the
    /// document moves there, spelled as the first rule in name order spells
    /// it; on a root that does not fold, they tie.
    #[test]
    fn routes_naming_one_place_as_the_root_reads_case_agree() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['tasks/**', 'Tasks/**'], route: 'Tasks/'}\n  b-rule:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['tasks/**', 'Tasks/**'], route: 'tasks/'}\n";
        let documents = [("c/x.md", "---\ntype: task\n---\n")];
        let rows = [misplaced(1, "c/x.md")];

        let folding = Vault::of(schema, &documents)
            .citing(&["a-rule", "b-rule"])
            .folding_case();
        assert_eq!(
            folding.plan(&rows).operations,
            vec![moving(1, "c/x.md", "Tasks/x.md")]
        );

        let exact = Vault::of(schema, &documents).citing(&["a-rule", "b-rule"]);
        assert_eq!(reasons(&exact.plan(&rows)), [(1, SkipReason::Tie)]);
    }

    /// **A route whose destination is taken skips as destination taken, and
    /// of two routes of one batch to one destination the first in batch
    /// order moves and the later skips as destination taken**: `loose/b.md`
    /// would land on the `tasks/b.md` that stands, and `x/a.md` and `y/a.md`
    /// both route to `tasks/a.md`.
    #[test]
    fn a_taken_destination_and_the_later_of_two_routes_to_one_skip_as_destination_taken() {
        let vault = Vault::of(
            TASKED,
            &[
                ("loose/b.md", "---\ntype: task\n---\n"),
                ("tasks/b.md", "---\ntype: task\n---\n"),
                ("x/a.md", "---\ntype: task\n---\n"),
                ("y/a.md", "---\ntype: task\n---\n"),
            ],
        )
        .citing(&["tasks"]);

        let planned = vault.plan(&[
            misplaced(1, "loose/b.md"),
            misplaced(2, "x/a.md"),
            misplaced(3, "y/a.md"),
        ]);

        assert_eq!(planned.operations, vec![moving(1, "x/a.md", "tasks/a.md")]);
        assert_eq!(
            reasons(&planned),
            [
                (1, SkipReason::DestinationTaken),
                (3, SkipReason::DestinationTaken)
            ]
        );
        let [loose, y] = planned.skipped.as_slice() else {
            panic!("two skips: {:?}", planned.skipped);
        };
        assert_eq!(
            loose.candidates,
            Some(values(&[("tasks/b.md", "tasks")])),
            "the skip names its destination"
        );
        assert!(
            y.note
                .as_deref()
                .is_some_and(|note| note.contains("earlier route")),
            "{y:?}"
        );
    }

    /// A rule routing a `p` into `tasks/`, and one routing a `q` standing in
    /// `q/<area>/` into `tasks/<area>/`, so one route's destination can be a
    /// folder another names as a document.
    const NESTED: &str = "version: 1\nrules:\n  ps:\n    match: {frontmatter: {type: p}}\n    allowed_paths: {paths: ['tasks/**'], route: 'tasks/'}\n  qs:\n    match: {frontmatter: {type: q}, path: 'q/<area>/**'}\n    allowed_paths: {paths: ['tasks/**'], route: 'tasks/{{path.area}}/'}\n";

    /// A case of [`NESTED`]: its documents, the move the plan makes (none
    /// where it makes none), and the document whose route skips.
    type Nested<'a> = (
        &'a [(&'a str, &'a str)],
        Option<(&'a str, &'a str)>,
        &'a str,
    );

    /// **A route whose destination lies above or beneath an earlier route's,
    /// or beneath a document that stands, skips as destination taken**, in
    /// either batch order, and the earlier route moves: `tasks/a.md` and
    /// `tasks/a.md/x.md` cannot both be documents.
    #[test]
    fn a_destination_above_or_beneath_another_or_beneath_a_standing_document_is_taken() {
        // Each case: its documents, the one the plan moves (none where it
        // moves none), and the one whose route skips.
        let cases: [Nested<'_>; 3] = [
            (
                &[
                    ("q/a.md/x.md", "---\ntype: q\n---\n"),
                    ("r/a.md", "---\ntype: p\n---\n"),
                ],
                Some(("q/a.md/x.md", "tasks/a.md/x.md")),
                "r/a.md",
            ),
            (
                &[
                    ("b/a.md", "---\ntype: p\n---\n"),
                    ("q/a.md/x.md", "---\ntype: q\n---\n"),
                ],
                Some(("b/a.md", "tasks/a.md")),
                "q/a.md/x.md",
            ),
            (
                &[
                    ("q/a.md/x.md", "---\ntype: q\n---\n"),
                    ("tasks/a.md", "---\ntype: p\n---\n"),
                ],
                None,
                "q/a.md/x.md",
            ),
        ];
        for (documents, moves, taken) in cases {
            let vault = Vault::of(NESTED, documents).citing(&["ps", "qs"]);
            let rows: Vec<FindingRow> = documents
                .iter()
                .enumerate()
                .filter(|(_, (at, _))| !at.starts_with("tasks/"))
                .map(|(id, (at, _))| misplaced(id as u64 + 1, at))
                .collect();

            let planned = vault.plan(&rows);

            let expected: Vec<Operation> = moves
                .into_iter()
                .map(|(from, to)| moving(1, from, to))
                .collect();
            assert_eq!(planned.operations, expected, "{documents:?}");
            let skipped_at = rows
                .iter()
                .find(|row| row.path.as_str() == taken)
                .expect("a row of the skipped route")
                .id;
            assert_eq!(
                reasons(&planned),
                [(skipped_at, SkipReason::DestinationTaken)],
                "{documents:?}"
            );
        }
    }

    /// **A destination another route of the batch vacates is taken**:
    /// `b/a/x.md`'s route lands on `a/x.md`, whose own route moves it away,
    /// yet a document stands there when the plan is made.
    #[test]
    fn a_destination_another_route_vacates_is_taken() {
        let schema = "version: 1\nrules:\n  ps:\n    match: {frontmatter: {type: p}}\n    allowed_paths: {paths: ['tasks/**'], route: 'tasks/'}\n  qs:\n    match: {frontmatter: {type: q}, path: 'b/<area>/**'}\n    allowed_paths: {paths: ['a/**'], route: '{{path.area}}/'}\n";
        let vault = Vault::of(
            schema,
            &[
                ("a/x.md", "---\ntype: p\n---\n"),
                ("b/a/x.md", "---\ntype: q\n---\n"),
            ],
        )
        .citing(&["ps", "qs"]);
        let rows = [misplaced(1, "a/x.md"), misplaced(2, "b/a/x.md")];

        let planned = vault.plan(&rows);

        assert_eq!(planned.operations, vec![moving(1, "a/x.md", "tasks/x.md")]);
        assert_eq!(reasons(&planned), [(2, SkipReason::DestinationTaken)]);
    }

    /// **A route that fills to no folder a document can be moved into skips
    /// as one the judge would refuse, noting the route and why**: a capture
    /// holding `:`, which no route writes, and one slugging to nothing.
    #[test]
    fn a_route_filling_to_no_folder_skips_as_judge_would_refuse() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}, path: '<area>/**'}\n    allowed_paths: {paths: ['*/tasks/**'], route: '{{path.area}}/tasks/'}\n  notes:\n    match: {frontmatter: {type: note}, path: '<area>/**'}\n    allowed_paths: {paths: ['*/tasks/**'], route: '{{path.area|slug}}/tasks/'}\n";
        let vault = Vault::of(
            schema,
            &[
                ("a:b/a.md", "---\ntype: task\n---\n"),
                ("!!!/n.md", "---\ntype: note\n---\n"),
            ],
        )
        .citing(&["notes", "tasks"]);

        let planned = vault.plan(&[misplaced(1, "!!!/n.md"), misplaced(2, "a:b/a.md")]);

        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(
            reasons(&planned),
            [
                (1, SkipReason::JudgeWouldRefuse),
                (2, SkipReason::JudgeWouldRefuse)
            ]
        );
        assert!(note_of(&planned, 1).contains("{{path.area|slug}}"));
        let colon = note_of(&planned, 2);
        assert!(
            colon.contains("{{path.area}}/tasks/") && colon.contains(':'),
            "{colon}"
        );
    }

    /// **A route the judge refuses at its destination skips as one the judge
    /// would refuse**, with its destination: the rule on `tasks/` forbids the
    /// `scratch` the document holds.
    #[test]
    fn a_route_the_judge_refuses_at_its_destination_skips_as_judge_would_refuse() {
        let schema = format!(
            "{TASKED}  shelved:\n    match: {{path: 'tasks/**'}}\n    forbidden:\n      scratch:\n"
        );
        let vault = Vault::of(
            &schema,
            &[("loose/a.md", "---\ntype: task\nscratch: x\n---\n")],
        )
        .citing(&["tasks"]);

        let planned = vault.plan(&[misplaced(1, "loose/a.md")]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::JudgeWouldRefuse)
                    .with_candidates(values(&[("tasks/a.md", "tasks")]))
            ]
        );
    }

    /// **A route bringing the document under a rule requiring fields it
    /// lacks skips as bringing in required fields, naming each field and its
    /// declared default**, with its destination.
    #[test]
    fn a_route_bringing_in_required_fields_skips_naming_each_field_and_its_default() {
        let schema = format!(
            "{TASKED}  shelved:\n    match: {{path: 'tasks/**'}}\n    required:\n      status: {{default: todo}}\n      owner:\n"
        );
        let vault =
            Vault::of(&schema, &[("loose/a.md", "---\ntype: task\n---\n")]).citing(&["tasks"]);

        let planned = vault.plan(&[misplaced(1, "loose/a.md")]);

        assert!(planned.operations.is_empty());
        let fields = RequiredFieldHead::new(
            [
                RequiredField::new("owner"),
                RequiredField::new("status").with_default(norn_store::value_head("todo")),
            ],
            2,
        )
        .expect("a head");
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::BringsInRequiredFields)
                    .with_required_fields(fields)
                    .with_candidates(values(&[("tasks/a.md", "tasks")]))
            ]
        );
    }

    /// **A route out of a rule's area drops that rule's selected
    /// `required-missing` finding**: the inbox rule would fill `triage`, but
    /// it does not select the document where the route takes it, so the
    /// finding is in neither the operations nor the skipped findings.
    #[test]
    fn a_route_out_of_a_rules_area_drops_its_selected_required_missing_finding() {
        let schema = "version: 1\nrules:\n  inbox:\n    match: {path: 'inbox/**'}\n    required:\n      triage: {default: later}\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['tasks/**'], route: 'tasks/'}\n";
        let vault = Vault::of(schema, &[("inbox/a.md", "---\ntype: task\n---\n")])
            .citing(&["inbox", "tasks"]);

        let planned = vault.plan(&[
            missing(1, "inbox/a.md", "triage"),
            misplaced(2, "inbox/a.md"),
        ]);

        assert_eq!(
            planned.operations,
            vec![moving(1, "inbox/a.md", "tasks/a.md")]
        );
        assert_eq!(planned.citations, vec![citing(1, &[2])]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// One rule requiring a task's `status` and routing it into `tasks/`, and
    /// one closing `status` over `todo` alone in `tasks/`.
    const ROUTED_AND_DEFAULTED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n      owner: {default: me}\n    allowed_paths: {paths: ['tasks/**'], route: 'tasks/'}\n";

    /// **The moved document's fixes compose where it lands**: the route
    /// first, then each fix in finding order, addressed at its destination.
    #[test]
    fn the_moved_documents_fixes_compose_at_its_destination() {
        let vault = Vault::of(
            ROUTED_AND_DEFAULTED,
            &[("loose/a.md", "---\ntype: task\n---\n")],
        )
        .citing(&["tasks"]);

        let planned = vault.plan(&[
            missing(1, "loose/a.md", "owner"),
            missing(2, "loose/a.md", "status"),
            misplaced(3, "loose/a.md"),
        ]);

        assert_eq!(
            planned.operations,
            vec![
                moving(1, "loose/a.md", "tasks/a.md"),
                set(2, "tasks/a.md", "owner", "me"),
                set(3, "tasks/a.md", "status", "todo"),
            ]
        );
        assert_eq!(
            planned.citations,
            vec![citing(1, &[3]), citing(2, &[1]), citing(3, &[2])]
        );
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **A skipped route's document keeps its fixes where it stands**: the
    /// route's destination is taken, so `status` fills at the origin and the
    /// misplaced finding skips.
    #[test]
    fn a_skipped_routes_document_keeps_its_fixes_where_it_stands() {
        let vault = Vault::of(
            ROUTED_AND_DEFAULTED,
            &[
                ("loose/a.md", "---\ntype: task\nowner: me\n---\n"),
                (
                    "tasks/a.md",
                    "---\ntype: task\nowner: me\nstatus: todo\n---\n",
                ),
            ],
        )
        .citing(&["tasks"]);

        let planned = vault.plan(&[
            missing(1, "loose/a.md", "status"),
            misplaced(2, "loose/a.md"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set(1, "loose/a.md", "status", "todo")]
        );
        assert_eq!(planned.citations, vec![citing(1, &[1])]);
        assert_eq!(reasons(&planned), [(2, SkipReason::DestinationTaken)]);
    }

    /// A route by the day of the plan's clock reading, and a default
    /// stamping the day too.
    const DATED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      day: {default: '{{date}}'}\n    allowed_paths: {paths: ['days/**'], route: 'days/{{date}}/'}\n";

    /// **Every route and default a plan fills comes from one clock reading**,
    /// across documents, each route noting its destination is the repair's
    /// time; **a plan routing by no clock token reads no clock.**
    #[test]
    fn every_route_and_default_comes_from_one_clock_reading_and_no_clock_route_reads_none() {
        let vault = Vault::of(
            DATED,
            &[
                ("a.md", "---\ntype: task\n---\n"),
                ("b.md", "---\ntype: task\n---\n"),
            ],
        )
        .citing(&["tasks"]);
        let reads = Cell::new(0);

        let (planned, _) = vault.planned(
            &[
                missing(1, "a.md", "day"),
                misplaced(2, "a.md"),
                misplaced(3, "b.md"),
            ],
            &reads,
        );

        assert_eq!(reads.get(), 1);
        assert_eq!(
            planned.operations,
            vec![
                moving(1, "a.md", "days/2026-10-01/a.md"),
                set(2, "days/2026-10-01/a.md", "day", "2026-10-01"),
                moving(3, "b.md", "days/2026-10-01/b.md"),
            ]
        );
        for n in [1, 3] {
            let citation = &planned.citations[n - 1];
            assert!(
                citation.findings[0]
                    .notes
                    .iter()
                    .any(|note| note.contains("the repair's time")),
                "{citation:?}"
            );
        }

        let unstamped =
            Vault::of(TASKED, &[("loose/a.md", "---\ntype: task\n---\n")]).citing(&["tasks"]);
        let reads = Cell::new(0);
        let (planned, _) = unstamped.planned(&[misplaced(1, "loose/a.md")], &reads);
        assert_eq!(planned.operations.len(), 1);
        assert_eq!(reads.get(), 0);
        assert!(planned.citations[0].findings[0].notes.is_empty());
    }

    /// **A route reading a clock that gives no reading leaves its move
    /// unresolved, as a default reading it is**, the route as the schema
    /// writes it, and skips nothing.
    #[test]
    fn a_route_reading_a_clock_that_gives_no_reading_leaves_its_move_unresolved() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['days/**'], route: 'days/{{date}}/'}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]).citing(&["tasks"]);

        let planned = vault.planned_unread(&[misplaced(1, "a.md")]);

        assert!(planned.operations.is_empty());
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
        let [left] = planned.unresolved.as_slice() else {
            panic!("one unresolved: {:?}", planned.unresolved);
        };
        assert_eq!(left.operation, moving(1, "a.md", "days/{{date}}/a.md"));
        let UnresolvedReason::NoLongerResolves { detail, .. } = &left.reason else {
            panic!("left out for {:?}", left.reason);
        };
        assert_eq!(detail, &crate::clock::cannot_fill("the route for `a.md`"));
    }

    /// **A route whose format's own text is no path is left unresolved the same
    /// way**: what stands for its destination names each token alone.
    #[test]
    fn a_clockless_route_whose_format_holds_an_empty_segment_is_left_unresolved() {
        let schema = "version: 1\nlocale: en\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['days/**'], route: 'days/{{date:YYYY//MM | slug}}/'}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\n---\n")]).citing(&["tasks"]);

        let planned = vault.planned_unread(&[misplaced(1, "a.md")]);

        let [left] = planned.unresolved.as_slice() else {
            panic!("one unresolved: {:?}", planned.unresolved);
        };
        assert_eq!(left.operation, moving(1, "a.md", "days/{{date}}/a.md"));
    }

    /// A rule routing a task by its fields: the folder from `project`, the file
    /// from `title`.
    const FIELDED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['p/**'], route: 'p/{{frontmatter.project}}/{{frontmatter.title | slug}}.md'}\n";

    /// **A route reading a field moves the document by it, reading the document
    /// once, and one whose field gives no name skips naming the rule and the
    /// field**, whatever the field holds; a value unsafe for the whole path
    /// skips as one the judge would refuse.
    #[test]
    fn a_route_by_fields_moves_or_names_the_field_it_cannot_use() {
        let task = |rest: &str| format!("---\ntype: task\n{rest}---\n");
        let sound = task("project: Rail\ntitle: Spring Launch\n");
        let vault = Vault::of(FIELDED, &[("in/Untitled.md", &sound)]).citing(&["tasks"]);
        let (planned, read) = vault.planned(&[misplaced(1, "in/Untitled.md")], &Cell::new(0));
        assert_eq!(
            planned.operations,
            vec![moving(1, "in/Untitled.md", "p/Rail/spring-launch.md")]
        );
        assert_eq!(read, ["in/Untitled.md"]);

        for (rest, field) in [
            ("title: a\n", "project"),
            ("project:\ntitle: a\n", "project"),
            ("project: [Rail]\ntitle: a\n", "project"),
            ("project: {a: b}\ntitle: a\n", "project"),
            ("project: \"[[Rail]]\"\ntitle: a\n", "project"),
            ("project: a/b\ntitle: a\n", "project"),
            ("project: ..\ntitle: a\n", "project"),
            ("project: |\n  Rail\ntitle: a\n", "project"),
            ("project: Rail\ntitle: '!!!'\n", "title"),
        ] {
            let note = task(rest);
            let vault = Vault::of(FIELDED, &[("in/a.md", &note)]).citing(&["tasks"]);
            let rows = [misplaced(1, "in/a.md")];
            let planned = vault.plan(&rows);
            assert!(planned.operations.is_empty(), "{rest}: {planned:?}");
            assert_eq!(
                reasons(&planned),
                [(1, SkipReason::RouteFieldUnusable)],
                "{rest}"
            );
            assert_identified(&rows, &planned.skipped);
            let said = note_of(&planned, 1);
            assert!(
                said.contains("the rule `tasks`") && said.contains(field),
                "{rest}: {said}"
            );
        }
    }

    /// **Routes by fields that fill to two places tie, and a place outside the
    /// rule's own allowed paths is refused** though the rule selects by path
    /// and says nothing of the document where it lands.
    #[test]
    fn routes_by_fields_tie_and_stay_in_their_allowed_paths() {
        let schema = "version: 1\nrules:\n  a-rule:\n    match: {path: 'in/**'}\n    allowed_paths: {paths: ['p/**', 'q/**'], route: '{{frontmatter.area}}/'}\n  b-rule:\n    match: {path: 'in/**'}\n    allowed_paths: {paths: ['p/**', 'q/**'], route: 'q/{{stem}}.md'}\n";
        let planned = |area: &str| {
            let note = format!("---\narea: {area}\n---\n");
            Vault::of(schema, &[("in/a.md", &note)])
                .citing(&["a-rule", "b-rule"])
                .plan(&[misplaced(1, "in/a.md")])
        };
        assert_eq!(
            planned("q").operations,
            vec![moving(1, "in/a.md", "q/a.md")]
        );
        assert_eq!(
            unidentified(&planned("p").skipped),
            vec![
                SkippedFinding::new(1, SkipReason::Tie)
                    .with_candidates(values(&[("p/a.md", "a-rule"), ("q/a.md", "b-rule")]))
            ]
        );
        let outside = planned("templates");
        assert!(outside.operations.is_empty(), "{outside:?}");
        assert_eq!(reasons(&outside), [(1, SkipReason::JudgeWouldRefuse)]);
        assert!(note_of(&outside, 1).contains("`templates/a.md`"));
    }

    /// **A field another fix of the plan changes moves nothing by its old
    /// value**: the fix is made in place and the route waits for the next
    /// repair, unless it fills to the same place either way.
    #[test]
    fn a_route_waits_where_another_fix_changes_the_field_it_reads() {
        let schema = |filter: &str| {
            format!(
                "version: 1\nrules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    one_of:\n      project: {{values: [Rail, Sea], synonyms: {{train: Rail, rail: Rail}}}}\n    allowed_paths: {{paths: ['p/**'], route: 'p/{{{{frontmatter.project{filter}}}}}/'}}\n"
            )
        };
        let planned = |filter: &str, project: &str| {
            let note = format!("---\ntype: task\nproject: {project}\n---\n");
            Vault::of(&schema(filter), &[("in/a.md", &note)])
                .citing(&["tasks"])
                .plan(&[
                    offending(1, FindingKind::NotOneOf, "in/a.md", "project", project),
                    misplaced(2, "in/a.md"),
                ])
        };
        let waits = planned("", "train");
        assert_eq!(waits.operations, vec![set(1, "in/a.md", "project", "Rail")]);
        assert_eq!(reasons(&waits), [(2, SkipReason::RouteFieldUnusable)]);
        assert!(note_of(&waits, 2).contains("`project`"));

        assert_eq!(
            planned(" | slug", "rail").operations,
            vec![
                moving(1, "in/a.md", "p/rail/a.md"),
                set(2, "p/rail/a.md", "project", "Rail")
            ]
        );
    }

    /// **A route waits where any agreeing rule would now send the document
    /// elsewhere**, whatever the rules are called, and says to repair again only
    /// where this plan changes the field in place.
    #[test]
    fn a_route_waits_for_any_agreeing_rule_and_says_whether_repairing_again_helps() {
        let synonym = "one_of: {project: {values: [Rail, Sea], synonyms: {train: Rail}}}";
        let two = |fixed: &str, by_field: &str| {
            format!(
                "version: 1\nrules:\n  {fixed}:\n    match: {{frontmatter: {{type: task}}}}\n    {synonym}\n    allowed_paths: {{paths: ['p/**'], route: 'p/train/'}}\n  {by_field}:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['p/**'], route: 'p/{{{{frontmatter.project}}}}/'}}\n"
            )
        };
        let inbox = |inbox: &str, rest: &str| {
            format!(
                "version: 1\nrules:\n  inbox:\n    match: {{path: 'in/**'}}\n    allowed_paths: {{paths: ['p/**'], route: 'p/{{{{frontmatter.project}}}}/'}}\n{inbox}{rest}"
            )
        };
        let owner = format!(
            "  owner:\n    match: {{path: 'in/**', frontmatter: {{project: Rail}}}}\n    required: {{owner: }}\n  all:\n    match: {{path: '**'}}\n    {synonym}\n"
        );
        let tie = "  all:\n    match: {path: '**'}\n    one_of: {project: {values: [Rail, Sea], synonyms: {train: Sea}}}\n";
        let (again, correct) = ("repair the note again", "correct the field");
        for (case, schema, rules, other, note) in [
            (
                "the fixed route first",
                two("a-fixed", "b-field"),
                &["a-fixed", "b-field"][..],
                None,
                again,
            ),
            (
                "the field's route first",
                two("z-fixed", "a-field"),
                &["a-field", "z-fixed"],
                None,
                again,
            ),
            (
                "a fix requiring another field in place alone",
                inbox("", &owner),
                &["inbox"],
                Some(SkipReason::BringsInRequiredFields),
                correct,
            ),
            (
                "synonyms tying in place alone",
                inbox(&format!("    {synonym}\n"), tie),
                &["inbox"],
                Some(SkipReason::Tie),
                correct,
            ),
        ] {
            let vault = Vault::of(
                &schema,
                &[("in/a.md", "---\ntype: task\nproject: train\n---\n")],
            )
            .citing(rules);
            let rows = [
                offending(1, FindingKind::NotOneOf, "in/a.md", "project", "train"),
                misplaced(2, "in/a.md"),
            ];
            let planned = vault.plan(&rows);
            let expected = match other {
                None => vec![set(1, "in/a.md", "project", "Rail")],
                Some(_) => Vec::new(),
            };
            assert_eq!(planned.operations, expected, "{case}");
            let skipped: Vec<_> = other
                .map(|reason| (1, reason))
                .into_iter()
                .chain([(2, SkipReason::RouteFieldUnusable)])
                .collect();
            assert_eq!(reasons(&planned), skipped, "{case}");
            assert_identified(&rows, &planned.skipped);
            let said = note_of(&planned, 2);
            assert!(
                said.contains("`project`") && said.contains(note),
                "{case}: {said}"
            );
        }

        // Rules spelling one place in two letter cases each keep their own.
        let folded = "version: 1\nrules:\n  a:\n    match: {frontmatter: {type: task}}\n    one_of: {project: {values: [Rail], synonyms: {rail: Rail}}}\n    allowed_paths: {paths: ['p/**'], route: 'p/{{frontmatter.project | lower}}/'}\n  b:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['p/**', 'P/**'], route: 'P/{{frontmatter.project | lower}}/'}\n";
        let planned = Vault::of(
            folded,
            &[("in/a.md", "---\ntype: task\nproject: rail\n---\n")],
        )
        .folding_case()
        .citing(&["a", "b"])
        .plan(&[
            offending(1, FindingKind::NotOneOf, "in/a.md", "project", "rail"),
            misplaced(2, "in/a.md"),
        ]);
        assert_eq!(
            planned.operations,
            vec![
                moving(1, "in/a.md", "p/rail/a.md"),
                set(2, "p/rail/a.md", "project", "Rail")
            ]
        );
    }

    /// **A route skipped for a field this plan gives a usable value says to
    /// repair again**, whichever fix gives it, beside why it could not be used
    /// now; one still unusable afterwards does not.
    #[test]
    fn a_route_whose_field_this_plan_mends_says_to_repair_again() {
        let schema = "version: 1\nfields:\n  project: {type: text, shape: single}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['p/**'], route: 'p/{{frontmatter.project}}/'}\n  z-fix:\n    match: {frontmatter: {type: task}}\n    MENDS\n";
        let missing = || missing(1, "in/a.md", "project");
        let forbidden = || offending(1, FindingKind::Forbidden, "in/a.md", "proj", "Rail");
        let renames = "forbidden: {proj: {rename_to: project}}";
        let synonym = "one_of: {project: {values: [Rail], synonyms: {r/l: Rail}}}";
        let listed = AuthoredValue::List(vec![AuthoredValue::string("Rail")]);
        for (case, mends, held, row, why, again) in [
            (
                "a rename",
                renames,
                "proj: Rail",
                forbidden(),
                "does not hold",
                true,
            ),
            (
                "a default",
                "required: {project: {default: Rail}}",
                "title: a",
                missing(),
                "does not hold",
                true,
            ),
            (
                "an unwrapped list",
                "required: {title: }",
                "title: a\nproject: [Rail]",
                judging(1, SHAPE_MISMATCH, "in/a.md", "project", &listed),
                "is a list",
                true,
            ),
            (
                "a synonym",
                synonym,
                "project: r/l",
                offending(1, FindingKind::NotOneOf, "in/a.md", "project", "r/l"),
                "another folder",
                true,
            ),
            (
                "a rename to a value no better",
                renames,
                "proj: r/l",
                forbidden(),
                "does not hold",
                false,
            ),
            (
                "a fix the plan does not make",
                "required: {project: }",
                "title: a",
                missing(),
                "does not hold",
                false,
            ),
        ] {
            let note = format!("---\ntype: task\n{held}\n---\n");
            let vault = Vault::of(&schema.replace("MENDS", mends), &[("in/a.md", &note)])
                .citing(&["tasks", "z-fix"]);
            let planned = vault.plan(&[row, misplaced(2, "in/a.md")]);
            assert_eq!(
                reasons(&planned).last(),
                Some(&(2, SkipReason::RouteFieldUnusable)),
                "{case}: {planned:?}"
            );
            let said = note_of(&planned, 2);
            assert!(
                said.contains("`project`") || said.contains("frontmatter.project"),
                "{case}: {said}"
            );
            assert!(said.contains(why), "{case}: {said}");
            assert_eq!(
                said.contains("repair the note again"),
                again,
                "{case}: {said}"
            );
        }
    }

    /// **Another field failing afterwards mends nothing**: a route says to
    /// repair again only where the field it names was itself changed.
    #[test]
    fn a_route_says_to_repair_again_only_for_the_field_it_names() {
        let schema = |supplies: &str| {
            format!(
                "version: 1\nrules:\n  a:\n    match: {{path: 'in/**'}}\n    allowed_paths: {{paths: ['p/**'], route: 'p/{{{{frontmatter.title}}}}/'}}\n  b:\n    match: {{path: 'in/**'}}\n    allowed_paths: {{paths: ['p/**'], route: 'p/{{{{frontmatter.project}}}}/'}}\n  z:\n    match: {{path: '**'}}\n    one_of: {{title: {{values: ['a/b'], synonyms: {{Rail: 'a/b'}}}}}}\n{supplies}"
            )
        };
        for (supplies, again) in [
            ("", false),
            ("    required: {project: {default: Rail}}\n", true),
        ] {
            let vault = Vault::of(&schema(supplies), &[("in/a.md", "---\ntitle: Rail\n---\n")])
                .citing(&["a", "b", "z"]);
            let mut rows = vec![
                offending(1, FindingKind::NotOneOf, "in/a.md", "title", "Rail"),
                misplaced(2, "in/a.md"),
            ];
            if again {
                rows.push(missing(3, "in/a.md", "project"));
            }
            let said = note_of(&vault.plan(&rows), 2);
            assert!(said.contains("reads the field `project`"), "{said}");
            assert_eq!(said.contains("repair the note again"), again, "{said}");
        }
    }

    /// **A placement rule declaring no route has no fix for a misplaced
    /// document**: the skip says no more, and the document is not read.
    #[test]
    fn a_misplaced_document_no_rule_routes_skips_as_no_declared_fix_unread() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['tasks/**']}\n";
        let vault =
            Vault::of(schema, &[("loose/a.md", "---\ntype: task\n---\n")]).citing(&["tasks"]);

        let (planned, read) = vault.planned(&[misplaced(1, "loose/a.md")], &Cell::new(0));

        assert_eq!(
            unidentified(&planned.skipped),
            vec![SkippedFinding::new(1, SkipReason::NoDeclaredFix)]
        );
        assert!(
            read.is_empty(),
            "a misplaced finding no rule routes read {read:?}"
        );
    }

    /// The citation of `repair-<n>` fixing the findings `fixed`, each about
    /// its value, at the derived level.
    fn citing_derived(n: usize, fixed: &[(u64, &str)]) -> Citation {
        Citation::new(
            OperationId::new(format!("repair-{n}")).expect("an id"),
            fixed
                .iter()
                .map(|(id, value)| {
                    CitedFinding::new(*id, Confidence::Derived)
                        .with_value(norn_store::value_head(value))
                })
                .collect(),
        )
    }

    /// The operation setting `field` of `at` to `value`, as a below-threshold
    /// skip carries it: the operation the plan would have held, with no id.
    fn proposing(at: &str, field: &str, value: AuthoredValue) -> Operation {
        Operation::new(OperationKind::set_frontmatter(
            WriteTarget::path(DocumentPath::new(at).expect("a document path")),
            field,
            value,
        ))
    }

    /// The finding `id` of `kind` on `field` of `at`, judging the whole
    /// value `value`.
    fn judging(
        id: u64,
        kind: FindingKind,
        at: &str,
        field: &str,
        value: &AuthoredValue,
    ) -> FindingRow {
        finding(id, kind, at, field).with_value(head(value))
    }

    const SHAPE_MISMATCH: FindingKind = FindingKind::ShapeMismatch;

    const PRIORITIES: &str = "version: 1\nfields:\n  priority: {type: number, shape: list}\n  owner: {type: text, shape: single}\n";

    /// **A field declared a list holding a scalar is set to the one-item list
    /// of that scalar, its YAML type kept**: the number `3` becomes `[3]`, not
    /// `["3"]`. The fix is derived: the citation says so.
    #[test]
    fn a_scalar_in_a_list_field_is_wrapped_as_a_one_item_list_keeping_its_type() {
        let vault = Vault::of(PRIORITIES, &[("a.md", "---\npriority: 3\n---\n")]);

        let planned = vault.plan(&[judging(
            1,
            SHAPE_MISMATCH,
            "a.md",
            "priority",
            &AuthoredValue::Integer(3),
        )]);

        assert_eq!(
            planned.operations,
            vec![set_to(
                1,
                "a.md",
                "priority",
                AuthoredValue::List(vec![AuthoredValue::Integer(3)])
            )]
        );
        assert_eq!(planned.citations, vec![citing_derived(1, &[(1, "3")])]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// A wrap and its exposed closest-member fix share one write at the weaker level.
    #[test]
    fn a_wrap_composes_with_its_closest_member_at_suggested_and_proposes_it_below_threshold() {
        let schema = "version: 1\nfields:\n  status: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [done]}\n";
        for threshold in [Confidence::Suggested, Confidence::DEFAULT_THRESHOLD] {
            let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: dnoe\n---\n")])
                .at(threshold);
            let planned = vault.plan(&[judging(
                1,
                SHAPE_MISMATCH,
                "a.md",
                "status",
                &AuthoredValue::string("dnoe"),
            )]);

            if threshold == Confidence::Suggested {
                assert_eq!(
                    planned.operations,
                    vec![set_to(1, "a.md", "status", list(&["done"]))]
                );
                assert_eq!(
                    planned.citations,
                    vec![Citation::new(
                        OperationId::new("repair-1").unwrap(),
                        vec![CitedFinding::new(1, Confidence::Suggested)
                            .with_value(norn_store::value_head("dnoe"))
                            .with_notes(vec!["closest member `done` is 1 edit away by optimal string alignment, at most 1 for its 4 characters".to_string()])],
                    )]
                );
                assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
            } else {
                assert!(planned.operations.is_empty());
                assert_eq!(reasons(&planned), vec![(1, SkipReason::BelowThreshold)]);
                assert_eq!(
                    planned.skipped[0].proposed,
                    Some(proposing("a.md", "status", list(&["done"])))
                );
                assert_eq!(
                    planned.skipped[0].note.as_deref(),
                    Some(
                        "closest member `done` is 1 edit away by optimal string alignment, at most 1 for its 4 characters"
                    )
                );
            }
        }
    }

    /// **A field declared single holding a one-item list is set to that
    /// item.**
    #[test]
    fn a_one_item_list_in_a_single_field_is_unwrapped_to_its_item() {
        let vault = Vault::of(PRIORITIES, &[("a.md", "---\nowner: [drew]\n---\n")]);

        let planned = vault.plan(&[judging(
            1,
            SHAPE_MISMATCH,
            "a.md",
            "owner",
            &list(&["drew"]),
        )]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "owner", "drew")]);
        assert_eq!(
            planned.citations[0].findings[0].confidence,
            Confidence::Derived
        );
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **A list of any other length under single has no derived fix**: an
    /// empty list and a two-item list are skipped as having none, with their
    /// value.
    #[test]
    fn an_empty_and_a_two_item_list_in_a_single_field_have_no_fix() {
        let schema = "version: 1\nfields:\n  a: {type: text, shape: single}\n  b: {type: text, shape: single}\n";
        let vault = Vault::of(schema, &[("a.md", "---\na: []\nb: [x, y]\n---\n")]);

        let planned = vault.plan(&[
            judging(
                1,
                SHAPE_MISMATCH,
                "a.md",
                "a",
                &AuthoredValue::List(Vec::new()),
            ),
            judging(2, SHAPE_MISMATCH, "a.md", "b", &list(&["x", "y"])),
        ]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::NoDeclaredFix)
                    .with_value(head(&AuthoredValue::List(Vec::new()))),
                SkippedFinding::new(2, SkipReason::NoDeclaredFix)
                    .with_value(head(&list(&["x", "y"]))),
            ]
        );
    }

    /// **A derived fix below the request's threshold is skipped as such,
    /// carrying the finding's value and the operation the plan would have
    /// held**; the same fix at the default threshold is made.
    #[test]
    fn a_derived_fix_below_the_threshold_skips_carrying_its_value_and_proposed_operation() {
        let documents = [("a.md", "---\npriority: 3\n---\n")];
        let row = judging(
            1,
            SHAPE_MISMATCH,
            "a.md",
            "priority",
            &AuthoredValue::Integer(3),
        );

        let strict = Vault::of(PRIORITIES, &documents).at(Confidence::Declared);
        let planned = strict.plan(std::slice::from_ref(&row));

        assert!(planned.operations.is_empty());
        assert!(planned.citations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::BelowThreshold)
                    .with_value(head(&AuthoredValue::Integer(3)))
                    .with_proposed(proposing(
                        "a.md",
                        "priority",
                        AuthoredValue::List(vec![AuthoredValue::Integer(3)])
                    ))
            ]
        );
        for threshold in [Confidence::Derived, Confidence::Suggested] {
            let planned = Vault::of(PRIORITIES, &documents)
                .at(threshold)
                .plan(std::slice::from_ref(&row));
            assert_eq!(planned.operations.len(), 1, "{threshold:?}");
            assert!(planned.skipped.is_empty(), "{threshold:?}");
        }
    }

    /// **Each below-threshold element of a list carries the one write of the
    /// field lowering the threshold makes**: `BLUE` and `RED` fold to `blue`
    /// and `red`, and each skip proposes the whole list with both folded, as
    /// the plan at the derived threshold writes it.
    #[test]
    fn below_threshold_elements_of_a_list_each_propose_the_write_lowering_makes() {
        let schema = "version: 1\nfields:\n  labels: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      labels: {values: [red, blue]}\n";
        let documents = [("a.md", "---\ntype: task\nlabels: [BLUE, RED]\n---\n")];
        let rows = [
            offending(1, NOT_ONE_OF, "a.md", "labels", "BLUE"),
            offending(2, NOT_ONE_OF, "a.md", "labels", "RED"),
        ];

        let strict = Vault::of(schema, &documents)
            .at(Confidence::Declared)
            .plan(&rows);
        let lowered = Vault::of(schema, &documents).plan(&rows);

        let written = proposing("a.md", "labels", list(&["blue", "red"]));
        assert_eq!(lowered.operations[0].kind, written.kind);
        let proposed: Vec<(u64, SkipReason, Option<Operation>)> = strict
            .skipped
            .iter()
            .map(|skipped| (skipped.finding, skipped.reason, skipped.proposed.clone()))
            .collect();
        assert_eq!(
            proposed,
            vec![
                (1, SkipReason::BelowThreshold, Some(written.clone())),
                (2, SkipReason::BelowThreshold, Some(written)),
            ]
        );
    }

    /// **A wrap exposing a number type violation carries the excluded class
    /// and its note**: `abc` is no number, so fixing it would coerce a number.
    #[test]
    fn a_wrap_bringing_out_a_number_type_violation_skips_as_an_excluded_class() {
        let vault = Vault::of(PRIORITIES, &[("a.md", "---\npriority: abc\n---\n")]);

        let planned = vault.plan(&[judging(
            1,
            SHAPE_MISMATCH,
            "a.md",
            "priority",
            &AuthoredValue::string("abc"),
        )]);

        assert!(planned.operations.is_empty());
        let [skipped] = planned.skipped.as_slice() else {
            panic!("one skip: {:?}", planned.skipped);
        };
        assert_eq!(skipped.reason, SkipReason::ExcludedClass);
        assert!(
            skipped
                .note
                .as_deref()
                .expect("an excluded-class note")
                .contains("number coercion")
        );
        assert_eq!(skipped.value, Some(head(&AuthoredValue::string("abc"))));
    }

    /// **A wrap and an unwrap exposing a value outside a closed set carry
    /// its no-declared-fix skip**: `bogus` has no synonym or fold in either set.
    #[test]
    fn a_wrap_and_an_unwrap_bringing_out_a_one_of_violation_skip_as_no_declared_fix() {
        let schema = "version: 1\nfields:\n  tags_of: {type: text, shape: list}\n  status: {type: text, shape: single}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      tags_of: {values: [red, blue]}\n      status: {values: [todo, done]}\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ntype: task\ntags_of: bogus\nstatus: [bogus]\n---\n",
            )],
        );

        let planned = vault.plan(&[
            judging(1, SHAPE_MISMATCH, "a.md", "status", &list(&["bogus"])),
            judging(
                2,
                SHAPE_MISMATCH,
                "a.md",
                "tags_of",
                &AuthoredValue::string("bogus"),
            ),
        ]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::NoDeclaredFix)
                    .with_value(head(&list(&["bogus"]))),
                SkippedFinding::new(2, SkipReason::NoDeclaredFix)
                    .with_value(head(&AuthoredValue::string("bogus"))),
            ]
        );
    }

    /// **A wrap that brings the document under a rule requiring fields it
    /// lacks skips as bringing in required fields**: `kind: [task]` selects
    /// the rule requiring `status`, which `kind: task` under a list shape did
    /// not.
    #[test]
    fn a_wrap_bringing_in_required_fields_skips_as_such() {
        let schema = "version: 1\nfields:\n  kind: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {kind: task}}\n    required:\n      status: {default: todo}\n";
        let vault = Vault::of(schema, &[("a.md", "---\nkind: task\n---\n")]);

        let planned = vault.plan(&[judging(
            1,
            SHAPE_MISMATCH,
            "a.md",
            "kind",
            &AuthoredValue::string("task"),
        )]);

        assert!(planned.operations.is_empty());
        let fields = RequiredFieldHead::new(
            [RequiredField::new("status").with_default(norn_store::value_head("todo"))],
            1,
        )
        .expect("a head");
        let [skipped] = planned.skipped.as_slice() else {
            panic!("one skip: {:?}", planned.skipped);
        };
        assert_eq!(skipped.reason, SkipReason::BringsInRequiredFields);
        assert_eq!(skipped.required_fields, Some(fields));
    }

    const TYPE_MISMATCH: FindingKind = FindingKind::TypeMismatch;

    const FLAGS: &str =
        "version: 1\nfields:\n  done: {type: boolean}\n  flags: {type: boolean, shape: list}\n";

    /// **A string that is a boolean but for its case or padding is written as
    /// the YAML boolean**: `"True"` becomes `true`, a boolean and no string,
    /// cited at the derived level.
    #[test]
    fn a_boolean_field_holding_a_string_cased_otherwise_is_written_as_the_boolean() {
        let vault = Vault::of(FLAGS, &[("a.md", "---\ndone: \"True\"\n---\n")]);

        let planned = vault.plan(&[offending(1, TYPE_MISMATCH, "a.md", "done", "True")]);

        assert_eq!(
            planned.operations,
            vec![set_to(1, "a.md", "done", AuthoredValue::Bool(true))]
        );
        assert_eq!(planned.citations, vec![citing_derived(1, &[(1, "True")])]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **A list's boolean elements are fixed one by one into one write of the
    /// field, and an element no case fix answers stands, reported**: `maybe`
    /// is a yes/no spelling no fix answers, skipped as an excluded class.
    #[test]
    fn a_boolean_list_fixes_its_elements_into_one_set_and_a_neighbour_without_a_fix_stands() {
        let vault = Vault::of(
            FLAGS,
            &[("a.md", "---\nflags: [\"TRUE\", \" False \", maybe]\n---\n")],
        );

        let planned = vault.plan(&[
            offending(1, TYPE_MISMATCH, "a.md", "flags", "TRUE"),
            offending(2, TYPE_MISMATCH, "a.md", "flags", " False "),
            offending(3, TYPE_MISMATCH, "a.md", "flags", "maybe"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(
                1,
                "a.md",
                "flags",
                AuthoredValue::List(vec![
                    AuthoredValue::Bool(true),
                    AuthoredValue::Bool(false),
                    AuthoredValue::string("maybe")
                ])
            )]
        );
        assert_eq!(
            planned.citations,
            vec![citing_derived(1, &[(2, " False "), (1, "TRUE")])]
        );
        assert_eq!(reasons(&planned), vec![(3, SkipReason::ExcludedClass)]);
    }

    /// **A type mismatch no derived fix answers on a date, number or boolean
    /// field is skipped as an excluded class, its note naming the class and
    /// its value kept**; any other is left with no declared fix, a link field
    /// included.
    #[test]
    fn an_unfixable_type_mismatch_on_a_date_number_or_boolean_field_skips_as_an_excluded_class() {
        let schema = "version: 1\nfields:\n  due: {type: date}\n  points: {type: number}\n  done: {type: boolean}\n  up: {type: link}\n  title: {type: text}\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ndue: 1/2/26\npoints: three\ndone: yes\nup: bare\ntitle: {a: 1}\n---\n",
            )],
        );

        let (planned, read) = vault.planned(
            &[
                offending(1, TYPE_MISMATCH, "a.md", "done", "yes"),
                offending(2, TYPE_MISMATCH, "a.md", "due", "1/2/26"),
                offending(3, TYPE_MISMATCH, "a.md", "points", "three"),
                judging(
                    4,
                    TYPE_MISMATCH,
                    "a.md",
                    "title",
                    &AuthoredValue::map([("a".to_string(), AuthoredValue::Integer(1))])
                        .expect("a map"),
                ),
                offending(5, TYPE_MISMATCH, "a.md", "up", "bare"),
            ],
            &Cell::new(0),
        );

        assert!(planned.operations.is_empty());
        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::ExcludedClass),
                (2, SkipReason::ExcludedClass),
                (3, SkipReason::ExcludedClass),
                (4, SkipReason::NoDeclaredFix),
                (5, SkipReason::NoDeclaredFix),
            ]
        );
        for (finding, class) in [
            (1, "yes/no coercion"),
            (2, "date reformatting"),
            (3, "number coercion"),
        ] {
            let note = note_of(&planned, finding);
            assert!(note.contains(class), "{note}");
            let skipped = planned
                .skipped
                .iter()
                .find(|skipped| skipped.finding == finding)
                .expect("the skip");
            assert!(skipped.value.is_some(), "{skipped:?}");
        }
        // The boolean mismatch's document is read for the case fix, once.
        assert_eq!(read, vec!["a.md".to_string()]);
    }

    /// **A date or number type mismatch has no fix to make, so its document
    /// is not read.**
    #[test]
    fn a_document_holding_only_date_and_number_type_mismatches_is_not_read() {
        let schema = "version: 1\nfields:\n  due: {type: date}\n  points: {type: number}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ndue: 1/2/26\npoints: three\n---\n")],
        );

        let (planned, read) = vault.planned(
            &[
                offending(1, TYPE_MISMATCH, "a.md", "due", "1/2/26"),
                offending(2, TYPE_MISMATCH, "a.md", "points", "three"),
            ],
            &Cell::new(0),
        );

        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::ExcludedClass),
                (2, SkipReason::ExcludedClass)
            ]
        );
        assert!(read.is_empty(), "read {read:?}");
    }

    /// **Only a type mismatch is an excluded class**: a value too long, or a
    /// rules conflict, on a date, number or boolean field is skipped for its
    /// own reason, its document unread.
    #[test]
    fn only_a_type_mismatch_is_an_excluded_class() {
        let schema = "version: 1\nfields:\n  due: {type: date}\n  points: {type: number}\n  done: {type: boolean}\n";
        let vault = Vault::of(schema, &[]);

        let (planned, read) = vault.planned(
            &[
                offending(1, FindingKind::TooLong, "a.md", "due", "2026-10-11"),
                offending(2, FindingKind::FieldRulesConflict, "a.md", "points", "3"),
                offending(3, FindingKind::TooLong, "a.md", "done", "true"),
            ],
            &Cell::new(0),
        );

        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::NoDeclaredFix),
                (2, SkipReason::RulesConflict),
                (3, SkipReason::NoDeclaredFix),
            ]
        );
        assert!(read.is_empty(), "read {read:?}");
    }

    const MEMBERS: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done, 'in progress']}\n";

    /// **A value differing from exactly one member only by case is written as
    /// that member**, cited at the derived level.
    #[test]
    fn a_value_differing_from_one_member_by_case_is_written_as_that_member() {
        let vault = Vault::of(MEMBERS, &[("a.md", "---\ntype: task\nstatus: Done\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "status", "done")]);
        assert_eq!(planned.citations, vec![citing_derived(1, &[(1, "Done")])]);
        assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
    }

    /// **A list's element is folded into the one write of the field, and a
    /// neighbour with no fix stays reported.**
    #[test]
    fn a_list_element_is_folded_into_one_write_and_a_neighbour_without_a_fix_stays_reported() {
        let schema = "version: 1\nfields:\n  status: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done]}\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ntype: task\nstatus: [Done, bogus, TODO]\n---\n",
            )],
        );

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "status", "Done"),
            offending(2, NOT_ONE_OF, "a.md", "status", "bogus"),
            offending(3, NOT_ONE_OF, "a.md", "status", "TODO"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set_to(
                1,
                "a.md",
                "status",
                list(&["done", "bogus", "todo"])
            )]
        );
        assert_eq!(
            planned.citations,
            vec![citing_derived(1, &[(1, "Done"), (3, "TODO")])]
        );
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(2, SkipReason::NoDeclaredFix)
                    .with_value(norn_store::value_head("bogus"))
            ]
        );
    }

    /// **Padding and runs of white space fold away**: ` In   Progress ` is
    /// the member `in progress`.
    #[test]
    fn a_value_differing_from_a_member_by_whitespace_and_case_is_written_as_the_member() {
        let vault = Vault::of(
            MEMBERS,
            &[(
                "a.md",
                "---\ntype: task\nstatus: \" In   Progress \"\n---\n",
            )],
        );

        let planned = vault.plan(&[offending(
            1,
            NOT_ONE_OF,
            "a.md",
            "status",
            " In   Progress ",
        )]);

        assert_eq!(
            planned.operations,
            vec![set(1, "a.md", "status", "in progress")]
        );
    }

    /// **Members that fold together tie**, with those members as the
    /// candidates, in the closed set's order, and no rule proposing them.
    #[test]
    fn members_folding_together_skip_as_a_tie_with_those_candidates() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [Todo, TODO, done]}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: todo\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "todo")]);

        assert!(planned.operations.is_empty());
        let candidates = SkippedCandidates::values(
            ValueCandidateHead::new(
                ["TODO", "Todo"]
                    .into_iter()
                    .map(|member| ValueCandidate::new(norn_store::value_head(member))),
                2,
            )
            .expect("a head"),
        );
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::Tie)
                    .with_value(norn_store::value_head("todo"))
                    .with_candidates(candidates)
            ]
        );
    }

    /// **Case folds by Unicode, not by ASCII alone.**
    #[test]
    fn a_unicode_case_difference_folds_to_the_member() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      place: {values: [école, zoo]}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nplace: ÉCOLE\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "place", "ÉCOLE")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "place", "école")]);
    }

    /// **A word join or split is not a fold**: `inprogress` is no `in
    /// progress`.
    #[test]
    fn a_word_join_is_not_derived() {
        let vault = Vault::of(
            MEMBERS,
            &[("a.md", "---\ntype: task\nstatus: inprogress\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "inprogress")]);

        assert!(planned.operations.is_empty());
        assert_eq!(reasons(&planned), vec![(1, SkipReason::BelowThreshold)]);
    }

    /// **Only a field whose values compare as text folds**: `4.0` is the
    /// number `4` under a number field, and a tag key compares under its own
    /// fold.
    #[test]
    fn a_field_whose_values_do_not_compare_as_text_derives_no_fold() {
        let schema = "version: 1\nfields:\n  level: {type: number}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      level: {values: [1, 2]}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nlevel: 3\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "level", "3")]);

        assert_eq!(reasons(&planned), vec![(1, SkipReason::NoDeclaredFix)]);
    }

    /// **A fold below the threshold is skipped as such**, carrying the value
    /// and the operation the plan would have held.
    #[test]
    fn a_fold_below_the_threshold_skips_carrying_its_proposed_operation() {
        let vault = Vault::of(MEMBERS, &[("a.md", "---\ntype: task\nstatus: Done\n---\n")])
            .at(Confidence::Declared);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert!(planned.operations.is_empty());
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::BelowThreshold)
                    .with_value(norn_store::value_head("Done"))
                    .with_proposed(proposing("a.md", "status", AuthoredValue::string("done")))
            ]
        );
    }

    /// **Only a string is folded**: a YAML boolean is no spelling of the
    /// member `True`, alone or beside a string of its text, which the
    /// finding names with it.
    #[test]
    fn only_a_string_is_folded() {
        let schema = "version: 1\nfields:\n  labels: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: ['True']}\n      labels: {values: ['True']}\n";
        let vault = Vault::of(
            schema,
            &[(
                "a.md",
                "---\ntype: task\nstatus: true\nlabels: [true, 'true']\n---\n",
            )],
        );

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "labels", "true"),
            offending(2, NOT_ONE_OF, "a.md", "status", "true"),
        ]);

        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::NoDeclaredFix),
                (2, SkipReason::NoDeclaredFix)
            ]
        );
    }

    /// **The tag carrier is never folded, declared or not**: `A  B` folds
    /// to the member `a b` as text, but the tags compare under the tag fold.
    #[test]
    fn the_tag_carrier_is_never_folded() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      tags: {values: ['a b']}\n";
        let vault = Vault::of(
            schema,
            &[("a.md", "---\ntype: task\ntags: ['A  B']\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "tags", "A  B")]);

        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(reasons(&planned), vec![(1, SkipReason::NoDeclaredFix)]);
    }

    /// **White space folds by Unicode, not by ASCII alone**: a no-break
    /// space, a tab and an ideographic space each pad and separate as a
    /// space does, in a closed set's value and a boolean's alike.
    #[test]
    fn unicode_white_space_folds_as_a_space_does() {
        for space in ["\u{a0}", "\t", "\u{3000}"] {
            let text =
                format!("---\ntype: task\nstatus: '{space}In{space}{space}Progress{space}'\n---\n");
            let vault = Vault::of(MEMBERS, &[("a.md", text.as_str())]);
            let value = format!("{space}In{space}{space}Progress{space}");
            let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", &value)]);
            assert_eq!(
                planned.operations,
                vec![set(1, "a.md", "status", "in progress")],
                "{space:?}"
            );

            let text = format!("---\ndone: '{space}TrUe{space}'\n---\n");
            let vault = Vault::of(FLAGS, &[("a.md", text.as_str())]);
            let value = format!("{space}TrUe{space}");
            let planned = vault.plan(&[offending(1, TYPE_MISMATCH, "a.md", "done", &value)]);
            assert_eq!(
                planned.operations,
                vec![set_to(1, "a.md", "done", AuthoredValue::Bool(true))],
                "{space:?}"
            );
        }
    }

    /// **A lower case that changes a value's length still folds**: `İ`
    /// lower-cases to `i` and a combining dot, the member `i̇`; `STRASSE` is
    /// no `straße`, which lower case alone never makes it.
    #[test]
    fn a_lower_case_changing_length_folds_and_no_other_mapping_does() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: ['i\u{307}', 'straße']}\n";
        let vault = Vault::of(
            schema,
            &[
                ("a.md", "---\ntype: task\nstatus: İ\n---\n"),
                ("b.md", "---\ntype: task\nstatus: STRASSE\n---\n"),
            ],
        );

        let planned = vault.plan(&[
            offending(1, NOT_ONE_OF, "a.md", "status", "İ"),
            offending(2, NOT_ONE_OF, "b.md", "status", "STRASSE"),
        ]);

        assert_eq!(
            planned.operations,
            vec![set(1, "a.md", "status", "i\u{307}")]
        );
        assert_eq!(reasons(&planned), vec![(2, SkipReason::NoDeclaredFix)]);
    }

    /// **Members folding together under a threshold not admitting the
    /// derived level are no tie**: the derived level decides nothing, so the
    /// finding has no declared fix.
    #[test]
    fn a_derived_tie_under_a_declared_threshold_has_no_declared_fix() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [Todo, TODO]}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: todo\n---\n")])
            .at(Confidence::Declared);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "todo")]);

        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::NoDeclaredFix)
                    .with_value(norn_store::value_head("todo"))
            ]
        );
    }

    const DECLARED_AND_FOLDED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done, finished], synonyms: {Done: finished}}\n";

    /// **A declared synonym decides over the fold, and the cited fix notes the
    /// differing derived answer**: `Done` folds to `done`, the schema's
    /// synonym says `finished`.
    #[test]
    fn a_declared_synonym_blocks_the_fold_and_notes_the_differing_derived_answer() {
        let vault = Vault::of(
            DECLARED_AND_FOLDED,
            &[("a.md", "---\ntype: task\nstatus: Done\n---\n")],
        );

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert_eq!(
            planned.operations,
            vec![set(1, "a.md", "status", "finished")]
        );
        let [cited] = planned.citations[0].findings.as_slice() else {
            panic!("one citation: {:?}", planned.citations);
        };
        assert_eq!(cited.confidence, Confidence::Declared);
        assert_eq!(cited.notes.len(), 1, "{:?}", cited.notes);
        assert!(cited.notes[0].contains("`done`"), "{:?}", cited.notes);
    }

    /// **Under a threshold not admitting the derived level, the derived
    /// answer leaks into no declared fix**: the synonym's `finished` is
    /// written with no note, and where the judge refuses it the finding skips
    /// with the declared candidate alone.
    #[test]
    fn under_a_declared_threshold_no_derived_note_or_candidate_reaches_a_declared_fix() {
        let vault = Vault::of(
            DECLARED_AND_FOLDED,
            &[("a.md", "---\ntype: task\nstatus: Done\n---\n")],
        )
        .at(Confidence::Declared);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert_eq!(
            planned.operations,
            vec![set(1, "a.md", "status", "finished")]
        );
        assert!(planned.citations[0].findings[0].notes.is_empty());

        let strict = format!(
            "{DECLARED_AND_FOLDED}  strict:\n    match: {{frontmatter: {{type: task}}}}\n    one_of:\n      status: {{values: [todo, done]}}\n"
        );
        let vault = Vault::of(&strict, &[("a.md", "---\ntype: task\nstatus: Done\n---\n")])
            .at(Confidence::Declared);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::JudgeWouldRefuse)
                    .with_value(norn_store::value_head("Done"))
                    .with_candidates(values(&[("finished", "tasks")]))
            ]
        );
    }

    /// **Declared synonyms that tie note the differing derived answer**:
    /// `Done` maps to `finished` and to `complete`, and folds to `done`.
    #[test]
    fn a_declared_tie_notes_the_differing_derived_answer() {
        let schema = "version: 1\nrules:\n  a:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [done, finished, complete], synonyms: {Done: finished}}\n  b:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [done, finished, complete], synonyms: {Done: complete}}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: Done\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert_eq!(reasons(&planned), vec![(1, SkipReason::Tie)]);
        let note = note_of(&planned, 1);
        assert!(note.contains("`done`"), "{note}");
    }

    /// **A below-threshold wrap exposing a number type violation carries
    /// the excluded-class skip**, including its number-coercion note.
    #[test]
    fn a_below_threshold_wrap_exposing_a_number_type_violation_skips_as_an_excluded_class() {
        let vault = Vault::of(PRIORITIES, &[("a.md", "---\npriority: abc\n---\n")])
            .at(Confidence::Declared);

        let planned = vault.plan(&[judging(
            1,
            SHAPE_MISMATCH,
            "a.md",
            "priority",
            &AuthoredValue::string("abc"),
        )]);

        assert_eq!(reasons(&planned), vec![(1, SkipReason::ExcludedClass)]);
        assert!(note_of(&planned, 1).contains("number coercion"));
    }

    /// **A below-threshold fix the lowered composition refuses skips with
    /// that composition's reason**, though it passes the judge where the
    /// document stands: at a `declared` threshold neither derived fix is
    /// made, and `flag`'s boolean case is judged on the document with `kind`
    /// folded to `task` first, where the `tasks` rule selects it and closes
    /// `flag` over `false`. `kind` stays below the threshold with the write
    /// lowering makes.
    #[test]
    fn a_below_threshold_fix_the_lowered_composition_refuses_skips_with_its_reason() {
        let schema = "version: 1\nfields:\n  flag: {type: boolean}\nrules:\n  kinds:\n    match: {path: '**'}\n    one_of:\n      kind: {values: [task]}\n  tasks:\n    match: {frontmatter: {kind: task}}\n    one_of:\n      flag: {values: [false]}\n";
        let docs = [("a.md", "---\nkind: Task\nflag: 'TRUE'\n---\n")];
        let rows = [
            offending(1, NOT_ONE_OF, "a.md", "kind", "Task"),
            offending(2, TYPE_MISMATCH, "a.md", "flag", "TRUE"),
        ];

        let planned = Vault::of(schema, &docs)
            .at(Confidence::Declared)
            .plan(&rows);

        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::BelowThreshold),
                (2, SkipReason::JudgeWouldRefuse)
            ]
        );
        assert_eq!(
            planned.skipped[0].proposed,
            Some(proposing("a.md", "kind", AuthoredValue::string("task")))
        );
    }

    /// **A below-threshold fix the judge refuses where the document stands
    /// skips with the judge's reason**, even where lowering the threshold
    /// would drop its finding: at a `declared` threshold `status: DONE`
    /// folded to `done` brings in the `finished` rule forbidding the `draft`
    /// the document holds, so it is refused where it stands, though the
    /// lowered composition, folding `kind` to `task` first, leaves `others`
    /// unselected and drops the finding.
    #[test]
    fn a_below_threshold_fix_the_judge_refuses_where_it_stands_skips_with_its_reason() {
        let schema = "version: 1\nrules:\n  kinds:\n    match: {path: '**'}\n    one_of:\n      kind: {values: [task]}\n  others:\n    match: {frontmatter: {kind: Task}}\n    one_of:\n      status: {values: [todo, done]}\n  finished:\n    match: {frontmatter: {status: done}}\n    forbidden:\n      draft:\n";
        let docs = [("a.md", "---\nkind: Task\nstatus: DONE\ndraft: x\n---\n")];
        let rows = [
            offending(1, NOT_ONE_OF, "a.md", "kind", "Task"),
            offending(2, NOT_ONE_OF, "a.md", "status", "DONE"),
        ];

        let planned = Vault::of(schema, &docs)
            .at(Confidence::Declared)
            .plan(&rows);

        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::BelowThreshold),
                (2, SkipReason::JudgeWouldRefuse)
            ]
        );
    }

    /// **A below-threshold reshape exposing a closed-set value with no fix
    /// keeps that element's skip**, even where lowering the threshold drops
    /// its finding: `priority: [3]` is outside the `others` rule's set, while
    /// folding `kind` to `task` leaves that rule unselected.
    #[test]
    fn a_below_threshold_reshape_with_no_element_fix_keeps_the_elements_skip() {
        let schema = "version: 1\nfields:\n  priority: {type: number, shape: list}\nrules:\n  kinds:\n    match: {path: '**'}\n    one_of:\n      kind: {values: [task]}\n  others:\n    match: {frontmatter: {kind: Task}}\n    one_of:\n      priority: {values: [9]}\n";
        let docs = [("a.md", "---\nkind: Task\npriority: 3\n---\n")];
        let rows = [
            offending(1, NOT_ONE_OF, "a.md", "kind", "Task"),
            judging(
                2,
                SHAPE_MISMATCH,
                "a.md",
                "priority",
                &AuthoredValue::Integer(3),
            ),
        ];

        let planned = Vault::of(schema, &docs)
            .at(Confidence::Declared)
            .plan(&rows);

        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(
            reasons(&planned),
            vec![
                (1, SkipReason::BelowThreshold),
                (2, SkipReason::NoDeclaredFix)
            ]
        );
    }

    /// **A declared synonym agreeing with the fold needs no note.**
    #[test]
    fn a_declared_synonym_the_fold_agrees_with_carries_no_note() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {Done: done}}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: Done\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert_eq!(planned.operations, vec![set(1, "a.md", "status", "done")]);
        assert!(planned.citations[0].findings[0].notes.is_empty());
    }

    /// **A declared fix the judge refuses still blocks the derived answer**:
    /// the synonym's `finished` is outside the set `strict` narrows `status`
    /// to, yet `Done` is not folded to `done`; the finding skips with both
    /// candidates, the derived answer among them.
    #[test]
    fn a_declared_fix_the_judge_refuses_blocks_the_derived_answer_and_skips_with_both() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done, finished], synonyms: {Done: finished}}\n  strict:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done]}\n";
        let vault = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: Done\n---\n")]);

        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "Done")]);

        assert!(planned.operations.is_empty());
        let candidates = SkippedCandidates::values(
            ValueCandidateHead::new(
                [
                    ValueCandidate::new(norn_store::value_head("finished")).by_rule("tasks"),
                    ValueCandidate::new(norn_store::value_head("done")),
                ],
                2,
            )
            .expect("a head"),
        );
        assert_eq!(
            unidentified(&planned.skipped),
            vec![
                SkippedFinding::new(1, SkipReason::JudgeWouldRefuse)
                    .with_value(norn_store::value_head("Done"))
                    .with_candidates(candidates)
            ]
        );
    }
    /// A unique adjacent transposition answer enters the field's one write.
    #[test]
    fn a_closest_member_is_written_and_cited_at_suggested() {
        let vault = Vault::of(
            MEMBERS,
            &[("a.md", "---\ntype: task\nstatus: [dnoe, todo]\n---\n")],
        )
        .at(Confidence::Suggested);
        let planned = vault.plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "dnoe")]);
        assert_eq!(
            planned.operations[0].kind,
            OperationKind::set_frontmatter(
                WriteTarget::path(DocumentPath::new("a.md").unwrap()),
                "status",
                list(&["done", "todo"])
            )
        );
        assert_eq!(
            planned.citations[0].findings[0].confidence,
            Confidence::Suggested
        );
        assert!(planned.skipped.is_empty());
    }

    /// Equal best OSA distances keep every candidate and choose none.
    #[test]
    fn equally_close_members_skip_as_a_suggested_tie() {
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [cat, cut]}\n";
        let planned = Vault::of(schema, &[("a.md", "---\ntype: task\nstatus: cot\n---\n")])
            .at(Confidence::Suggested)
            .plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "cot")]);
        assert!(planned.operations.is_empty());
        assert_eq!(planned.skipped[0].reason, SkipReason::Tie);
        assert_eq!(
            planned.skipped[0].note.as_deref(),
            Some(
                "closest member `cat` is 1 edit away by optimal string alignment, at most 1 for its 3 characters; closest member `cut` is 1 edit away by optimal string alignment, at most 1 for its 3 characters"
            ),
        );
        let Some(SkippedCandidates::Values { head, .. }) = &planned.skipped[0].candidates else {
            panic!("value candidates");
        };
        assert_eq!(head.total(), 2);
    }

    /// The member suggestion's score has one fixed human-readable spelling.
    #[test]
    fn a_closest_member_citation_carries_its_fixed_score_note() {
        let planned = Vault::of(MEMBERS, &[("a.md", "---\ntype: task\nstatus: dnoe\n---\n")])
            .at(Confidence::Suggested)
            .plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "dnoe")]);
        assert_eq!(
            planned.citations[0].findings[0].notes,
            [
                "closest member `done` is 1 edit away by optimal string alignment, at most 1 for its 4 characters"
            ]
        );
    }

    /// The default threshold carries the suggested field write without admitting it.
    #[test]
    fn a_closest_member_below_the_default_threshold_carries_its_operation() {
        let planned = Vault::of(MEMBERS, &[("a.md", "---\ntype: task\nstatus: dnoe\n---\n")])
            .plan(&[offending(1, NOT_ONE_OF, "a.md", "status", "dnoe")]);
        assert!(planned.operations.is_empty());
        assert_eq!(planned.skipped[0].reason, SkipReason::BelowThreshold);
        assert_eq!(
            planned.skipped[0].proposed.as_ref().unwrap().kind,
            set(1, "a.md", "status", "done").kind
        );
        assert_eq!(
            planned.skipped[0].note.as_deref(),
            Some(
                "closest member `done` is 1 edit away by optimal string alignment, at most 1 for its 4 characters"
            )
        );
    }

    /// One declared whole tag at distance one respells all of the document's occurrences.
    #[test]
    fn a_near_declared_tag_is_written_and_cited_at_suggested() {
        let schema = "version: 1\ntags:\n  declared: [draft]\n  undeclared: report\n";
        let planned = Vault::of(schema, &[("a.md", "#darft\n")])
            .at(Confidence::Suggested)
            .plan(&[finding(1, FindingKind::UndeclaredTag, "a.md", "darft")]);
        assert_eq!(
            planned.operations[0].kind,
            OperationKind::rewrite_tag(DocumentPath::new("a.md").unwrap(), "darft", "draft")
        );
        assert_eq!(
            planned.citations[0].findings[0].confidence,
            Confidence::Suggested
        );
        assert!(planned.skipped.is_empty());
    }

    /// A near declared tag in a flow list and body shares one suggested write.
    #[test]
    fn a_near_declared_tag_in_a_flow_list_is_written_and_cited_at_suggested() {
        let schema = "version: 1\ntags:\n  declared: [draft]\n  undeclared: report\n";
        let planned = Vault::of(schema, &[("a.md", "---\ntags: [darft]\n---\n#darft\n")])
            .at(Confidence::Suggested)
            .plan(&[finding(1, FindingKind::UndeclaredTag, "a.md", "darft")]);
        assert_eq!(planned.operations.len(), 1, "{:?}", planned.skipped);
        assert_eq!(
            planned.operations[0].kind,
            OperationKind::rewrite_tag(DocumentPath::new("a.md").unwrap(), "darft", "draft")
        );
        assert_eq!(
            planned.citations[0].findings[0].confidence,
            Confidence::Suggested
        );
        assert!(planned.skipped.is_empty());
    }

    /// Both the undeclared and declared names must have at least three folded characters.
    #[test]
    fn tags_below_three_folded_characters_take_no_part_in_suggestions() {
        for (from, to) in [("ct", "cat"), ("cat", "ct")] {
            let schema = format!("version: 1\ntags:\n  declared: [{to}]\n  undeclared: report\n");
            let text = format!("#{from}\n");
            let planned = Vault::of(&schema, &[("a.md", &text)])
                .at(Confidence::Suggested)
                .plan(&[finding(1, FindingKind::UndeclaredTag, "a.md", from)]);
            assert!(planned.operations.is_empty());
            assert_eq!(planned.skipped[0].reason, SkipReason::NoDeclaredFix);
        }
    }

    /// Two declared tags one edit away remain a tie with both spellings.
    #[test]
    fn equally_close_declared_tags_skip_as_a_suggested_tie() {
        let schema = "version: 1\ntags:\n  declared: [draft, graft]\n  undeclared: report\n";
        let planned = Vault::of(schema, &[("a.md", "#craft\n")])
            .at(Confidence::Suggested)
            .plan(&[finding(1, FindingKind::UndeclaredTag, "a.md", "craft")]);
        assert!(planned.operations.is_empty());
        assert_eq!(planned.skipped[0].reason, SkipReason::Tie);
        assert_eq!(
            planned.skipped[0].note.as_deref(),
            Some(
                "declared tag `draft` is one edit away by optimal string alignment under the tag fold; declared tag `graft` is one edit away by optimal string alignment under the tag fold"
            ),
        );
        let Some(SkippedCandidates::Values { head, .. }) = &planned.skipped[0].candidates else {
            panic!("value candidates");
        };
        assert_eq!(head.total(), 2);
    }

    /// The tag suggestion's score has one fixed human-readable spelling.
    #[test]
    fn a_declared_tag_citation_carries_its_fixed_score_note() {
        let schema = "version: 1\ntags:\n  declared: [draft]\n  undeclared: report\n";
        let planned = Vault::of(schema, &[("a.md", "#darft\n")])
            .at(Confidence::Suggested)
            .plan(&[finding(1, FindingKind::UndeclaredTag, "a.md", "darft")]);
        assert_eq!(
            planned.citations[0].findings[0].notes,
            [
                "declared tag `draft` is one edit away by optimal string alignment under the tag fold"
            ]
        );
    }

    /// The default threshold carries the suggested tag write without admitting it.
    #[test]
    fn a_declared_tag_below_the_default_threshold_carries_its_operation() {
        let schema = "version: 1\ntags:\n  declared: [draft]\n  undeclared: report\n";
        let planned = Vault::of(schema, &[("a.md", "#darft\n")]).plan(&[finding(
            1,
            FindingKind::UndeclaredTag,
            "a.md",
            "darft",
        )]);
        assert!(planned.operations.is_empty());
        assert_eq!(planned.skipped[0].reason, SkipReason::BelowThreshold);
        assert_eq!(
            planned.skipped[0].proposed.as_ref().unwrap().kind,
            OperationKind::rewrite_tag(DocumentPath::new("a.md").unwrap(), "darft", "draft")
        );
        assert_eq!(
            planned.skipped[0].note.as_deref(),
            Some(
                "declared tag `draft` is one edit away by optimal string alignment under the tag fold"
            )
        );
    }
}
