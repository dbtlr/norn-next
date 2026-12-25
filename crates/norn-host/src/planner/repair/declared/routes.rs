//! Routes: where a placement rule's `allowed_paths` sends a misplaced
//! document.
//!
//! **The candidates** for a selected `document/misplaced` finding are the
//! destinations the placement rules it cites — read where the document stands
//! — declare a route to: each rule's route filled
//! ([`Rule::fill_route`](norn_config::schema::Rule::fill_route), the one way a
//! route is bound to its path and filled) — a `{{path.<name>}}` from what the
//! rule's own `match.path` binds where the document stands, a clock token from
//! the plan's one reading, `{{frontmatter.<name>}}` and `{{stem}}` from the
//! document as it stands — with the document's own file name after it where the
//! route names a folder. A rule declaring no route proposes nothing. The candidates agree as one place,
//! compared as the root reads case, so on a root folding case `Tasks/a.md` and
//! `tasks/a.md` agree, written as the first rule in name order spells it. No
//! candidate is [`SkipReason::NoDeclaredFix`]; candidates naming different
//! places are [`SkipReason::Tie`], with each destination and the rule
//! proposing it; a route reading a capture its rule's `match.path` binds
//! several ways is [`SkipReason::AmbiguousCapture`], noting two of the
//! bindings; a route reading a field that is missing or gives no one plain
//! value a path can hold is [`SkipReason::RouteFieldUnusable`], naming the
//! field; a route filling to no place for another cause — a capture holding
//! `:` or filtered to nothing, no document path, or a place outside its rule's
//! own allowed paths — is [`SkipReason::JudgeWouldRefuse`], noting why; and a
//! route reading a clock that gives no reading is no skip:
//! its move is left unresolved, naming the clock, as a default's set is.
//!
//! **A route reads the document before any fix of the plan.** It is the first
//! change made, so its destination is filled from the fields the document was
//! found with, and the fixes that compose where it lands may still change one.
//! Where one does so that any agreeing rule would fill to another place
//! ([`Passed::outdated`]) the route is skipped as
//! [`SkipReason::RouteFieldUnusable`] and the fix is made in place: a move
//! would file the document under the value the plan itself replaces. A fix the
//! document admits only where it lands is not made, and the note says that the
//! field is the author's to correct. A field a
//! fix removes, or only wraps in a list, still said where the document
//! belongs, so its route stands. The move records the document's bytes, so an
//! edit of a field after the preview refuses the plan rather than redirecting
//! it.
//!
//! **The destination is the document path a document made there takes**:
//! each folder above it that stands spelled as its parent lists it, as the
//! move's own planning spells it. A destination something stands at — a
//! document, a folder, or anything else — or beneath a document that stands is
//! [`SkipReason::DestinationTaken`]; a document that stands includes one a
//! route of the batch moves away, so a destination another route vacates is
//! taken too. A place the vault reads no document at is
//! [`SkipReason::JudgeWouldRefuse`]. A destination whose reach descends a
//! folder the host cannot list is [`SkipReason::UnlistableFolder`], noting
//! the folder: what stands there is unknown, so only this route skips and
//! the rest of the repair proceeds.
//!
//! **The move is judged where it lands**, first, before any other fix of the
//! document: its bytes at the destination against its before-state, by the
//! applier's one judge, since `match.path`, `exclude.path` and
//! `allowed_paths` each judge the same bytes differently in another place. A
//! destination that brings in required fields is
//! [`SkipReason::BringsInRequiredFields`], naming each and its declared
//! default; one introducing any other violation, or where the document is
//! still misplaced, is [`SkipReason::JudgeWouldRefuse`]. A route passing its
//! own judgment is one `move_document`, cited at the declared level, a route
//! filled from the clock noting the destination is the repair's time.
//!
//! **Its link cascade is the one planner's**: every link the text layer can
//! respell is rewritten, and every other is advised on in the forecast with
//! the reason a Layer 4 move gives it, as any move's is; an unrespellable
//! link never holds a route back. The cascade rewrites other documents, which
//! the batch judges together ([`super::respells`]), and a destination is
//! claimed among the batch's routes ([`colliding`]).

use std::collections::{BTreeMap, BTreeSet};

use norn_config::schema::Route;
use norn_fs::NormalizedPath;
use norn_wire::{
    AuthoredValue, CitedFinding, Confidence, DocumentPath, FindingRow, OperationKind, SkipReason,
    SkippedCandidates, SkippedFinding, UnresolvedReason, ValueMap,
};

use super::{Draft, Fixing, Made, Proposal, Reckoned, State, skip, spelled, spelled_candidates};
use crate::derivation::written_fields;
use crate::planner::repair::{Destination, Reading};

/// What became of a document's route, judged alone.
pub(super) enum Routed {
    /// It passed its own judgment.
    Passed(Box<Passed>),
    /// It is skipped, for the reason and with the data it names.
    Skipped(Box<SkippedFinding>),
    /// It reads a clock that gives no reading: its move, as the route writes
    /// it, left unresolved.
    Unresolved(Box<Made>),
}

/// A route its document's own judgment admits.
pub(super) struct Passed {
    /// Where the document stands.
    pub(super) from: DocumentPath,
    /// Where it lands, spelled as a document made there is.
    pub(super) to: DocumentPath,
    /// The place it lands at, and each folder above it, by the root's
    /// identity rule.
    pub(super) place: NormalizedPath,
    pub(super) folders: Vec<NormalizedPath>,
    /// The move, cited for the misplaced finding.
    pub(super) moved: Made,
    /// The document where it lands, judged there.
    pub(super) state: State,
    /// The misplaced finding the route answers, and the destination
    /// candidates a skip of it carries.
    pub(super) row: FindingRow,
    pub(super) candidates: SkippedCandidates,
    /// The rules proposing the destination, the destination as each of them
    /// fills it, in name order, and the fields of the document their routes
    /// read.
    rules: BTreeSet<String>,
    filled: Vec<DocumentPath>,
    reads: BTreeSet<String>,
}

impl Passed {
    /// The skip of the route where the fixes composed after it, leaving the
    /// document `reckoned` holds at `lands`, change a field the route reads so
    /// that any of its rules would fill to another place; `None` where none
    /// would, and where such a field is gone. The note says to repair again
    /// only where the fixes composed in place, leaving it at `stays`, change
    /// the field too.
    pub(super) fn outdated(
        &self,
        reckoned: &Reckoned<'_>,
        lands: &State,
        stays: &State,
    ) -> Option<SkippedFinding> {
        let stood = &reckoned.start.bytes;
        if self.reads.is_empty() || std::sync::Arc::ptr_eq(stood, &lands.bytes) {
            return None;
        }
        let stood = written_fields(stood)?;
        let changed_at = |state: &State| -> Vec<&String> {
            let left = written_fields(&state.bytes).unwrap_or_default();
            let changed = |field: &&String| match (value_in(&stood, field), value_in(&left, field))
            {
                (Some(read), Some(left)) => plain(read) != plain(left),
                _ => false,
            };
            self.reads.iter().filter(changed).collect()
        };
        let changed = changed_at(lands);
        let first = changed.first()?;
        let refilled = proposed(reckoned, &self.row, &self.rules, &lands.bytes);
        if refilled.is_ok_and(|refilled| {
            let refilled = refilled.iter().map(|proposal| &proposal.value);
            refilled.eq(&self.filled)
        }) {
            return None;
        }
        let in_place = changed_at(stays);
        let note = match changed.iter().find(|field| in_place.contains(field)) {
            Some(field) => format!(
                "the route to `{}` reads the field `{field}`, which another fix of this plan \
                 changes; repair the note again to move it by the new value",
                self.to
            ),
            None => format!(
                "the route to `{}` reads the field `{first}`, which another fix would change only \
                 once the note is there, so this plan leaves it as it is; correct the field \
                 before you repair the note again",
                self.to
            ),
        };
        Some(self.skipped(SkipReason::RouteFieldUnusable, note))
    }

    /// The skip of the misplaced finding the route answers, for `reason`,
    /// with its destination and `note`.
    pub(super) fn skipped(&self, reason: SkipReason, note: String) -> SkippedFinding {
        skip(&self.row, reason)
            .with_candidates(self.candidates.clone())
            .with_note(note)
    }
}

/// The value `fields` hold under `name`.
fn value_in<'v>(fields: &'v ValueMap, name: &str) -> Option<&'v AuthoredValue> {
    fields
        .entries()
        .iter()
        .find(|(held, _)| held == name)
        .map(|(_, value)| value)
}

/// The one text `value` holds: a scalar's, or that of a list of one.
fn plain(value: &AuthoredValue) -> Option<String> {
    match value {
        AuthoredValue::List(items) => match items.as_slice() {
            [item] => item.scalar_text(),
            _ => None,
        },
        value => value.scalar_text(),
    }
}

/// The route of the misplaced finding at `at` among `reckoned`'s rows, which
/// its document holds where it stands, judged alone against what `vault`
/// holds at its destination. A route skipped for a field says to repair again
/// where the fixes composed in place, leaving the document at `stays`, change
/// that field and it no longer stands in the way.
pub(super) fn route<R: Reading>(
    reckoned: &Reckoned<'_>,
    at: usize,
    stays: &State,
    vault: &R,
) -> Result<Routed, R::Error> {
    let row = &reckoned.rows[at];
    let state = &reckoned.start;
    let finding = reckoned.found[at]
        .as_ref()
        .expect("a route answers a finding the document holds");
    let rules = state
        .holding(finding)
        .expect("a route answers a finding the document holds")
        .rules
        .clone();
    let skipped = |finding| Ok(Routed::Skipped(Box::new(finding)));
    let proposals = match proposed(reckoned, row, &rules, &state.bytes) {
        Ok(proposals) => proposals,
        Err(Unproposed::Skipped(finding)) => return Ok(Routed::Skipped(finding)),
        Err(Unproposed::Field { mut finding, field }) => {
            let changed = |field: &str| {
                let held = |state: &State| {
                    let fields = written_fields(&state.bytes)?;
                    value_in(&fields, field).cloned()
                };
                held(state) != held(stays)
            };
            let mended = changed(&field)
                && !matches!(
                    proposed(reckoned, row, &rules, &stays.bytes),
                    Err(Unproposed::Field { field: still, .. }) if still == field
                );
            if mended && let Some(note) = &mut finding.note {
                note.push_str(
                    "; another fix of this plan changes that field, so repair the note again",
                );
            }
            return Ok(Routed::Skipped(finding));
        }
        Err(Unproposed::NoClockReading { written }) => {
            return Ok(Routed::Unresolved(Box::new(Made::Unresolved {
                operation: OperationKind::move_document(state.at.clone(), written),
                reason: UnresolvedReason::no_longer_resolves(crate::clock::cannot_fill(&format!(
                    "the route for `{}`",
                    state.at
                ))),
            })));
        }
    };
    let candidates = spelled_candidates(proposals.iter().map(|proposal| {
        (
            norn_store::value_head(proposal.value.as_str()),
            proposal.rule.as_str(),
        )
    }));
    let Some((first, rest)) = proposals.split_first() else {
        return skipped(skip(row, SkipReason::NoDeclaredFix));
    };
    let place = |to: &DocumentPath| vault.place(to);
    if rest
        .iter()
        .any(|proposal| place(&proposal.value) != place(&first.value))
    {
        return skipped(skip(row, SkipReason::Tie).with_candidates(candidates));
    }
    let refused = |note: String| {
        skip(row, SkipReason::JudgeWouldRefuse)
            .with_candidates(candidates.clone())
            .with_note(note)
    };
    let (to, place, folders) = match vault.destination(&first.value)? {
        Destination::Free { at, place, folders } => (at, place, folders),
        Destination::Taken => {
            return skipped(
                skip(row, SkipReason::DestinationTaken)
                    .with_candidates(candidates.clone())
                    .with_note(format!(
                        "something stands at `{}`, or a document above it",
                        first.value
                    )),
            );
        }
        Destination::Closed(detail) => {
            return skipped(refused(format!(
                "no document can be moved to `{}`: {detail}",
                first.value
            )));
        }
        Destination::Unlistable(folder) => {
            return skipped(
                skip(row, SkipReason::UnlistableFolder)
                    .with_candidates(candidates.clone())
                    .with_note(format!(
                        "the folder `{}` cannot be listed, so what stands at `{}` is unknown",
                        folder.as_path().display(),
                        first.value
                    )),
            );
        }
    };
    let landed = match reckoned.document.judged(
        state,
        &to,
        std::sync::Arc::clone(&state.bytes),
        Fixing {
            row,
            finding,
            candidates: &candidates,
        },
        &format!("at `{to}` the document still stands where its rules do not allow"),
    ) {
        Ok(landed) => landed,
        // A destination that brings in required fields is named as the
        // route's other refusals are: by the one candidate it was.
        Err(skipped) if skipped.reason == SkipReason::BringsInRequiredFields => {
            return Ok(Routed::Skipped(Box::new(
                skipped.with_candidates(candidates),
            )));
        }
        Err(skipped) => return Ok(Routed::Skipped(skipped)),
    };
    let clocked = proposals.iter().any(|proposal| proposal.clocked);
    let reads = proposals
        .iter()
        .filter_map(|proposal| declared_route(reckoned, &proposal.rule))
        .flat_map(|route| route.template().note_fields())
        .map(str::to_string)
        .collect();
    Ok(Routed::Passed(Box::new(Passed {
        from: state.at.clone(),
        moved: Made::Fixed {
            conditions: Vec::new(),
            removed_field: None,
            operations: vec![OperationKind::move_document(state.at.clone(), to.clone())],
            cited: vec![cited(row, &to, clocked)],
        },
        to,
        place,
        folders,
        state: landed,
        row: row.clone(),
        candidates,
        filled: proposals
            .iter()
            .map(|proposal| proposal.value.clone())
            .collect(),
        rules,
        reads,
    })))
}

/// Why no destination is proposed.
enum Unproposed {
    /// The finding is left alone, for the reason and with the data it names.
    Skipped(Box<SkippedFinding>),
    /// The finding is left alone because `field` of the document gives the
    /// route no name.
    Field {
        finding: Box<SkippedFinding>,
        field: String,
    },
    /// A route reading the clock, which gives no reading a route can fill:
    /// the destination as the route writes it.
    NoClockReading { written: DocumentPath },
}

/// The route the rule called `rule` declares.
fn declared_route<'r>(reckoned: &'r Reckoned<'_>, rule: &str) -> Option<&'r Route> {
    reckoned
        .document
        .schema()
        .rule(rule)?
        .allowed_paths()?
        .route()
}

/// The destination each of `rules` routes the document `reckoned` holds to,
/// standing where it stands, in rule name order, proposed as every declared
/// fix is ([`super::proposed`]): each rule's route filled for the document
/// holding `bytes`, whose fields it reads.
fn proposed(
    reckoned: &Reckoned<'_>,
    row: &FindingRow,
    rules: &BTreeSet<String>,
    bytes: &[u8],
) -> Result<Vec<Proposal<DocumentPath>>, Unproposed> {
    let repairing = reckoned.document.repairing;
    let at = &reckoned.start.at;
    let written = |rule: &str| {
        declared_route(reckoned, rule)
            .expect("a rule routing the document declares a route")
            .as_str()
    };
    super::proposed(
        reckoned.document.schema(),
        rules,
        repairing,
        |rule, clock, locale, bindings, work| {
            rule.fill_route(
                at.as_str(),
                &mut || written_fields(bytes),
                repairing.case,
                clock,
                locale,
                bindings,
                work,
            )
        },
    )
    .map_err(|unproposed| match unproposed {
        super::Unproposed::AmbiguousCapture { rule, bindings } => Unproposed::Skipped(Box::new(
            skip(row, SkipReason::AmbiguousCapture).with_note(format!(
                "the rule `{rule}` routes to `{}` from a capture its `match.path` binds \
                     several ways in `{at}`: {} and {}",
                written(&rule),
                spelled(&bindings[0]),
                spelled(&bindings[1]),
            )),
        )),
        super::Unproposed::NoClockReading { rule } => Unproposed::NoClockReading {
            written: declared_route(reckoned, rule.name())
                .expect("a route reading the clock is declared")
                .unfilled(at.as_str()),
        },
        super::Unproposed::Unfillable { rule, why, field } => {
            let skipped = |reason| {
                Box::new(skip(row, reason).with_note(format!(
                    "the rule `{rule}` routes `{at}` by `{}` to no place a document can be moved \
                     to: {why}",
                    written(&rule),
                )))
            };
            match field {
                Some(field) => Unproposed::Field {
                    finding: skipped(SkipReason::RouteFieldUnusable),
                    field,
                },
                None => Unproposed::Skipped(skipped(SkipReason::JudgeWouldRefuse)),
            }
        }
    })
}

/// The citation of the misplaced finding `row` fixed by moving it to `to`,
/// noting where the destination is the repair's own time.
fn cited(row: &FindingRow, to: &DocumentPath, clocked: bool) -> CitedFinding {
    let notes = if clocked {
        vec![format!(
            "`{to}` is filled from a route reading the clock, so the destination is the \
             repair's time"
        )]
    } else {
        Vec::new()
    };
    super::cited(row, Confidence::Declared, notes)
}

/// The routes of `drafts` whose destination collides with an earlier route
/// of the batch the plan makes, each with its skip, by the draft's
/// position; `refused` names the routes skipped already, which claim no
/// place.
///
/// **A destination is claimed by the first route of the batch to it that the
/// plan makes, and so is every place above and beneath it**, in batch order:
/// a route to a place an earlier route moves a document to, to a folder
/// above one, or to a place beneath one, is [`SkipReason::DestinationTaken`],
/// since no two documents of a vault stand one inside the other. Places are
/// compared as the root reads case.
pub(in crate::planner::repair) fn colliding(
    drafts: &[Draft<'_>],
    refused: &BTreeMap<usize, SkippedFinding>,
) -> BTreeMap<usize, SkippedFinding> {
    let mut claimed = Claimed::default();
    let mut taken = BTreeMap::new();
    for (at, draft) in drafts.iter().enumerate() {
        let Some((passed, _)) = draft.passed() else {
            continue;
        };
        if refused.contains_key(&at) {
            continue;
        }
        match claimed.collides(&passed.place, &passed.folders) {
            Some(collision) => {
                taken.insert(
                    at,
                    passed.skipped(
                        SkipReason::DestinationTaken,
                        format!("{collision} `{}`", passed.to),
                    ),
                );
            }
            None => claimed.claim(passed.place.clone(), &passed.folders),
        }
    }
    taken
}

/// The destinations the batch's routes claimed so far: each document's
/// place, and every folder above one, by the identity the root's case rule
/// gives them.
#[derive(Default)]
struct Claimed {
    documents: BTreeSet<NormalizedPath>,
    folders: BTreeSet<NormalizedPath>,
}

impl Claimed {
    /// Why a document cannot be moved to `at`, beneath `folders`, beside the
    /// routes claimed so far; `None` where it can.
    fn collides(&self, at: &NormalizedPath, folders: &[NormalizedPath]) -> Option<&'static str> {
        if self.documents.contains(at) {
            Some("an earlier route of the batch moves a document to")
        } else if self.folders.contains(at) {
            Some("an earlier route of the batch moves a document beneath")
        } else if folders.iter().any(|folder| self.documents.contains(folder)) {
            Some("an earlier route of the batch moves a document above")
        } else {
            None
        }
    }

    /// Claim `at`, beneath `folders`, for a route of the batch.
    fn claim(&mut self, at: NormalizedPath, folders: &[NormalizedPath]) {
        self.documents.insert(at);
        self.folders.extend(folders.iter().cloned());
    }
}
