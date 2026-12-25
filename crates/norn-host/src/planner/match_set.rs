//! What a plan's match sets select, from the author's words to the resolved
//! plan's.
//!
//! **An author names a stem or the creation that will take it; a resolved
//! plan names the stem.** Planning fixes a created document's path once, so
//! the stem it comes to is fixed with it and a resolved plan sent back
//! depends on the same name it was previewed with.
//!
//! **Planning judges no match set.** It records each one as a condition, and
//! the applier's check, which every preview and every apply ends in, judges
//! it (`crate::applier`'s `match_set`). So one rule decides a preview, an
//! apply and a retry.

use super::expand::MatchedDocument;
use norn_wire::{
    AuthorCondition, AuthorMatch, IdentifiedOperations, Operation, OperationKind, PlanCondition,
    PlanMatch,
};

/// The condition a resolved plan records for the author's `condition` on
/// `carrying`, one of the plan's operations `identified` indexes. `None` for a
/// condition that is no match set, and for one taking the stem of a creation
/// planning gave no path.
pub(crate) fn recorded(
    condition: &AuthorCondition,
    carrying: &Operation,
    identified: &IdentifiedOperations<'_>,
) -> Option<PlanCondition> {
    let AuthorCondition::MatchSet { matching, expected } = condition else {
        return None;
    };
    let matching = match matching {
        AuthorMatch::Fields { eq } => PlanMatch::fields(eq.clone()),
        AuthorMatch::Stem { stem } => PlanMatch::stem(stem.clone()),
        AuthorMatch::CreatedStem { operation } => {
            let creation = carrying.creating(operation.as_ref(), identified)?;
            let OperationKind::CreateDocument { path, .. } = &creation.kind else {
                return None;
            };
            PlanMatch::stem(norn_store::DocumentPath::from(path).stem())
        }
    };
    Some(PlanCondition::match_set(matching, expected.clone()))
}

/// What tells one recorded match set from another: its text on the wire, so a
/// plan's sets are looked up rather than compared each with each.
pub(crate) fn key(condition: &PlanCondition) -> String {
    serde_json::to_string(condition).expect("a plan condition is JSON")
}

/// The documents a match set selects, in path order, or why they are not
/// known.
pub(crate) type Selected = Result<Vec<MatchedDocument>, Unselected>;

/// Why which documents match is not known, in words a person reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Unselected {
    /// The vault knows no field of the name: its schema declares none and no
    /// document holds it.
    UnknownField(String),
    /// The selection could not be read as asked, as where a value does not
    /// read as its field's declared type.
    Amiss(String),
}

impl Unselected {
    /// The words.
    pub(crate) fn into_words(self) -> String {
        match self {
            Unselected::UnknownField(words) | Unselected::Amiss(words) => words,
        }
    }
}

/// `conditions` with no match set: what each expansion of an operation past
/// its first carries. A match set is the whole plan's, so one copy of it
/// guards every document the operation expands into, and a copy on each would
/// grow the plan by its expected paths once per document.
pub(crate) fn without_match_sets(conditions: &mut Vec<AuthorCondition>) {
    conditions.retain(|condition| !matches!(condition, AuthorCondition::MatchSet { .. }));
}

/// Whether `condition` is a match set.
pub(crate) fn is_match_set(condition: &PlanCondition) -> bool {
    matches!(condition, PlanCondition::MatchSet { .. })
}

/// Whether the plan a caller sent requires a match set, which rests on the
/// index having taken in every document the vault holds.
pub(crate) fn required_by(plan: &norn_wire::PlanDocument) -> bool {
    match plan {
        norn_wire::PlanDocument::Operations(plan) => plan
            .operations
            .iter()
            .flat_map(|operation| &operation.conditions)
            .any(|condition| matches!(condition, AuthorCondition::MatchSet { .. })),
        norn_wire::PlanDocument::Resolved(plan) => plan.conditions.iter().any(is_match_set),
    }
}
