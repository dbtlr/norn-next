//! A plan's match sets judged: exactly the documents each expects match, as
//! the vault stood before the plan wrote.
//!
//! **The plan's own progress is no difference.** A target that landed no
//! longer holds what it held before the plan, so whether it matched then is
//! read from the condition, which held when the plan was previewed: a landed
//! target that stood before the plan counts as expected says, and one the
//! plan created counts as absent. Every other document counts as the vault
//! holds it, so a claimant another writer added refuses a retry as it refuses
//! a first apply.
//!
//! **The index says which documents match, and the files say it still
//! knows.** Each matching document's file is read, and one whose bytes are
//! not the ones the index read makes the set unknown rather than met, which
//! catches a change the watcher missed. That costs a file read per match,
//! never one per document of the vault. A document that began to match and
//! that the index has not taken in cannot be seen here. So an apply waits, and
//! takes in every change made before it began that the operating system reports;
//! where it could not, no set is known
//! ([`LinkIndex::lacks_changes`](crate::planner::links::LinkIndex::lacks_changes)).
//! A change observed after that refuses the plan before its first publication
//! ([`overtaken`]).
//!
//! **A note whose fields are unknown leaves every match on fields unknown**,
//! since it might hold the values, and a folder that cannot be listed leaves
//! every match unknown, since a note might stand in it ([`unseen`]).

use std::collections::{BTreeMap, BTreeSet};

use norn_fs::NormalizedPath;
use norn_wire::{
    CANDIDATE_HEAD, DocumentPath, FileState, PlanCondition, PlanMatch, RefusedCheck, ResolvedPlan,
};

use super::observe::TargetState;
use super::stage::{Links, Unfit};
use crate::planner::expand::MatchedDocument;
use crate::planner::match_set::Unselected;
use crate::planner::view::{Entry, VaultView, identity_of};

/// The targets whose change landed, by identity, each with whether a file
/// stood there before the plan.
struct Landed(BTreeMap<NormalizedPath, bool>);

impl Landed {
    fn of<V: VaultView>(plan: &ResolvedPlan, states: &[TargetState], view: &V) -> Self {
        let mut landed = BTreeMap::new();
        for (transition, state) in plan.transitions.iter().zip(states) {
            if state.partly_landed() && !transition.before.same_content(&transition.after) {
                *landed
                    .entry(identity_of(view.normalizer(), &transition.path))
                    .or_insert(false) |= transition.before != FileState::absent();
            }
        }
        Landed(landed)
    }
}

/// The checks the match sets of `plan` fail, its targets holding `states`.
///
/// **What differs is said once for each match**, by the first of its guards
/// that fails. That one refuses the plan whatever the others expect, so the
/// others are not judged: each would select every matching document again.
pub(super) fn failed<V: VaultView>(
    plan: &ResolvedPlan,
    states: &[TargetState],
    view: &V,
    links: Links<'_>,
) -> Result<Vec<RefusedCheck>, Unfit>
where
    V::Error: std::fmt::Display,
{
    let mut landed = None;
    // Whether a match on fields, and one on a stem, is known, each asked once.
    let mut unknown: [Option<Option<String>>; 2] = [None, None];
    let mut refused: BTreeSet<String> = BTreeSet::new();
    let mut checks = Vec::new();
    for condition in &plan.conditions {
        let PlanCondition::MatchSet { matching, expected } = condition else {
            continue;
        };
        let landed = landed.get_or_insert_with(|| Landed::of(plan, states, view));
        let unknown = &mut unknown[usize::from(matches!(matching, PlanMatch::Stem { .. }))];
        if unknown.is_none() {
            *unknown = Some(unseen(matching, landed, view, links)?);
        }
        if let Some(Some(detail)) = unknown {
            checks.push(RefusedCheck::match_set_unknown(
                matching.clone(),
                &expected.iter().cloned().collect(),
                detail.as_str(),
            ));
            continue;
        }
        let selector = serde_json::to_string(matching).expect("a match is JSON");
        if refused.contains(&selector) {
            continue;
        }
        if let Some(check) = judge(matching, expected, landed, view, links)? {
            refused.insert(selector);
            checks.push(check);
        }
    }
    Ok(checks)
}

/// Why no match of the kind `matching` is known, in words, where the index may
/// lack a change or a note it selects could stand unseen: `None` where none could, or the plan's own
/// landed targets are the only ones, whose fields before the plan the condition
/// states.
///
/// **This is the whole of one choice**, that a note which might match refuses
/// the plan rather than being passed over. Answering `None` here undoes it.
fn unseen<V: VaultView>(
    matching: &PlanMatch,
    landed: &Landed,
    view: &V,
    links: Links<'_>,
) -> Result<Option<String>, Unfit> {
    if let Some(why) = links.lacks_changes() {
        return Ok(Some(why.to_owned()));
    }
    let mut places = links.unseen(matching).map_err(Unfit::Unread)?;
    places.retain(|path| !landed.0.contains_key(&identity_of(view.normalizer(), path)));
    if places.is_empty() {
        return Ok(None);
    }
    let named: Vec<String> = places
        .iter()
        .take(CANDIDATE_HEAD)
        .map(|path| format!("`{path}`"))
        .collect();
    let more = match places.len() - named.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let why = match matching {
        PlanMatch::Fields { .. } => {
            "some notes hold fields that cannot be read, so any of them might match"
        }
        PlanMatch::Stem { .. } => {
            "some folders cannot be listed, so a note of that name might stand in one"
        }
    };
    Ok(Some(format!(
        "{why}: {}{more} ({} in all); fix what `validate` reports there, then send the plan again",
        named.join(", "),
        places.len(),
    )))
}

/// The check `matching` fails where other documents match than `expected`, or
/// where which match is not known.
fn judge<V: VaultView>(
    matching: &PlanMatch,
    expected: &[DocumentPath],
    landed: &Landed,
    view: &V,
    links: Links<'_>,
) -> Result<Option<RefusedCheck>, Unfit>
where
    V::Error: std::fmt::Display,
{
    let identity = |path: &DocumentPath| identity_of(view.normalizer(), path);
    let wanted: BTreeMap<NormalizedPath, &DocumentPath> =
        expected.iter().map(|path| (identity(path), path)).collect();
    let expected: BTreeSet<DocumentPath> = wanted.values().map(|path| (*path).clone()).collect();
    let unknown = |detail: String| {
        Ok(Some(RefusedCheck::match_set_unknown(
            matching.clone(),
            &expected,
            detail,
        )))
    };
    let matched = match links.matched(matching).map_err(Unfit::Unread)? {
        Ok(matched) => matched,
        // The plan's own landed target can have been the last document
        // holding a field, which the vault then no longer knows: nothing
        // matches on it.
        Err(Unselected::UnknownField(_)) if landed.0.values().any(|stood| *stood) => Vec::new(),
        Err(unselected) => return unknown(unselected.into_words()),
    };
    let standing: Vec<(NormalizedPath, MatchedDocument)> = matched
        .into_iter()
        .map(|document| (identity(&document.path), document))
        .filter(|(at, _)| !landed.0.contains_key(at))
        .collect();
    // A path the caller spelled otherwise on a root that folds case is one
    // document, named as the caller names it.
    let found: BTreeSet<DocumentPath> = standing
        .iter()
        .map(|(at, document)| wanted.get(at).map_or(&document.path, |path| *path).clone())
        .chain(
            wanted
                .iter()
                .filter(|(at, _)| landed.0.get(at) == Some(&true))
                .map(|(_, path)| (*path).clone()),
        )
        .collect();
    if found != expected {
        return Ok(Some(RefusedCheck::match_set_differs(
            matching.clone(),
            &expected,
            &found,
        )));
    }
    for (at, document) in &standing {
        let holds = match view.streamed_entry(at) {
            Ok(Entry::Document { at, hash, .. }) => {
                at == document.path
                    && match matching {
                        PlanMatch::Fields { .. } => document.indexed.as_deref() == Some(hash.hex()),
                        // A name says nothing of what the file holds.
                        PlanMatch::Stem { .. } => true,
                    }
            }
            Ok(Entry::Absent { .. } | Entry::Folder | Entry::Blocked { .. }) => false,
            Err(error) if V::is_unreadable(&error) => matches!(matching, PlanMatch::Stem { .. }),
            Err(error) => return Err(Unfit::Failed(error.to_string())),
        };
        if !holds {
            return unknown(format!(
                "`{}` changed since the vault indexed it, so whether it still matches is not \
                 known; send the plan again once the vault has indexed the change",
                document.path
            ));
        }
    }
    Ok(None)
}

/// The checks a plan refused because the vault changed while it was being
/// checked fails: each of its match sets, no longer known.
pub(super) fn overtaken(plan: &ResolvedPlan) -> Vec<RefusedCheck> {
    plan.conditions
        .iter()
        .filter_map(|condition| match condition {
            PlanCondition::MatchSet { matching, expected } => {
                Some(RefusedCheck::match_set_unknown(
                    matching.clone(),
                    &expected.iter().cloned().collect(),
                    "files in the vault changed while the plan was being checked, so which \
                     documents match is not known; send the plan again",
                ))
            }
            _ => None,
        })
        .collect()
}

/// `plan`'s match sets as a plan of what is left of it expects them: each
/// recorded condition beside the same one over the vault as it stands now.
///
/// **What the plan's landed targets changed is part of the vault a fresh plan
/// starts from**, so a landed target is expected exactly where it matches
/// now. Every other path is expected as the refused plan expected it, so a
/// claimant that refused the plan refuses its fresh plan too, until the
/// caller plans again with the set they mean.
pub(super) fn rebased<V: VaultView>(
    plan: &ResolvedPlan,
    states: &[TargetState],
    view: &V,
    links: Links<'_>,
) -> Result<Vec<(PlanCondition, PlanCondition)>, crate::refusal::PageRefused> {
    let landed = Landed::of(plan, states, view);
    let is_landed =
        |path: &DocumentPath| landed.0.contains_key(&identity_of(view.normalizer(), path));
    let mut rebased = Vec::new();
    for condition in &plan.conditions {
        let PlanCondition::MatchSet { matching, expected } = condition else {
            continue;
        };
        let mut now = expected.clone();
        if !landed.0.is_empty() {
            now.retain(|path| !is_landed(path));
            now.extend(
                links
                    .matched(matching)?
                    .unwrap_or_default()
                    .into_iter()
                    .map(|document| document.path)
                    .filter(is_landed),
            );
        }
        rebased.push((
            condition.clone(),
            PlanCondition::match_set(matching.clone(), now),
        ));
    }
    Ok(rebased)
}
