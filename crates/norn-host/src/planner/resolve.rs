//! Planning: operations resolved against the vault into a resolved plan, or
//! refused for a fault in their shape.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use norn_wire::{
    AuthorCondition, AuthorMatch, AuthoredPlan, ContentHash, DocumentPath, ExpectedField,
    FileState, Forecast, IdentifiedOperations, Operation, OperationId, OperationsTag,
    PlanCondition, PlanFault, ResolvedPlan, RootIdentity, Transition, UnresolvedOperation,
    UnresolvedReason,
};

use super::cascade::generate;
use super::compose::{Composition, compose, touched, touches};
use super::edit;
use super::forecast::forecast;
use super::lineage::Lineage;
use super::links::{CarriedLinks, LinkIndex, Target, change_set, vouch_for_carried};
use super::match_set;
use super::order::dependencies;
use super::view::{self, Remembered, VaultView, identity_of};

/// What planning a plan came to.
#[derive(Debug)]
pub(crate) struct Resolution {
    /// The operations that resolved, their transitions and the conditions
    /// their planning read.
    pub(crate) plan: ResolvedPlan,
    /// What the plan does beyond its transitions.
    pub(crate) forecast: Forecast,
    /// Each operation left out of the plan, and why, in plan order.
    pub(crate) unresolved: Vec<UnresolvedOperation>,
    /// What templates and defaults filled in the documents it creates.
    pub(crate) filled: super::rule::Filled,
}

/// Why a plan was not planned at all.
///
/// A failure that reads no link index — the plan's order, its recomposition
/// — names none, so `L` is the type no value has there.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PlanningFailure<E, L = std::convert::Infallible> {
    /// The plan's own shape is wrong: `request/plan-invalid`.
    Fault(PlanFault),
    /// The vault could not be read.
    View(E),
    /// The link index the plan's resolution change set is judged through
    /// could not be read.
    Links(L),
}

impl<E> PlanningFailure<E> {
    /// The same failure, where a link index of error `L` was read beside it.
    pub(crate) fn widen<L>(self) -> PlanningFailure<E, L> {
        match self {
            PlanningFailure::Fault(fault) => PlanningFailure::Fault(fault),
            PlanningFailure::View(error) => PlanningFailure::View(error),
        }
    }
}

/// Plan `authored` against what `view` holds, under the root `root`.
///
/// **`met` is what a refresh already landed.** A refused apply's fresh plan
/// drops every operation whose targets all hold their after-states and
/// re-resolves the rest, so an operation that remains may require
/// one that was dropped. `met` names those: a requirement on one is
/// satisfied, orders nothing, and is left off the operation the resolved plan
/// carries, so the fresh plan is a whole plan that can be sent back as it is.
/// An authored plan and a write verb's operations plan with nothing met.
///
/// **`links` is where the plan's resolution change set is judged** (see
/// [`super::links`]): the links the store holds, read on the snapshot the
/// request plans against.
pub(crate) fn resolve<V: VaultView, I: LinkIndex + ?Sized>(
    authored: AuthoredPlan,
    root: RootIdentity,
    met: &BTreeSet<OperationId>,
    view: &V,
    links: &I,
) -> Result<Resolution, PlanningFailure<V::Error, I::Error>> {
    resolve_leaving_out(authored, root, met, view, links, BTreeMap::new())
}

/// Plan `authored` as [`resolve`] does, with the operations `left_out` names
/// already left out for the reason beside each.
///
/// **What `where` expansion could not expand is left out here**
/// ([`super::expand`]): such an operation is never composed, falls with what
/// it would take down with it, and is reported in plan order among the rest.
pub(crate) fn resolve_leaving_out<V: VaultView, I: LinkIndex + ?Sized>(
    authored: AuthoredPlan,
    root: RootIdentity,
    met: &BTreeSet<OperationId>,
    view: &V,
    links: &I,
    mut left_out: BTreeMap<usize, UnresolvedReason>,
) -> Result<Resolution, PlanningFailure<V::Error, I::Error>> {
    // Planning writes every cascade from the links the vault holds now, so
    // an operation arriving with one is no operation its caller authored: a
    // refusal's refresh hands planning its operations without the cascades
    // they carried, and nothing else may hand planning one. A plan that
    // writes a control file changes nothing else, so one beside a
    // document operation is refused before anything is read.
    if let Some(fault) = authored
        .misplaced_cascades()
        .or_else(|| authored.control_files_beside_documents())
        .or_else(|| authored.uncreated_stem())
    {
        return Err(PlanningFailure::Fault(fault));
    }
    let AuthoredPlan {
        plan: OperationsTag,
        vault,
        mut operations,
        force,
        footnote,
    } = authored;
    let view = &Remembered::over(view);
    let dependencies = dependencies(&operations, met, view).map_err(PlanningFailure::widen)?;
    leave_out_what_falls_with(&operations, &mut left_out, view);
    // The links of each document a move carries unread — the index's where it
    // vouched for them, the file's read whole where it did not — kept across
    // passes: the view fixes each before-state at its first read, streamed or
    // whole, so a pass composes the same documents from the same
    // before-states.
    let mut carried = CarriedLinks::default();
    let (order, lineage, composition) = loop {
        let order = dependencies.order(|position| !left_out.contains_key(&position));
        let composition = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_store::profiling::span("write.plan.compose");
            compose(&operations, &order, view).map_err(PlanningFailure::View)?
        };
        let failed =
            failures(&operations, &order, &composition, view).map_err(PlanningFailure::View)?;
        if !failed.is_empty() {
            left_out.extend(failed);
            leave_out_what_falls_with(&operations, &mut left_out, view);
            continue;
        }
        let lineage = Lineage::of(&operations, &order, view.normalizer());
        if let Some(cycle) = lineage.content_cycle() {
            return Err(PlanningFailure::Fault(PlanFault::content_cycle(cycle)));
        }
        if read_carried_links(
            &operations,
            &order,
            &composition,
            &mut carried,
            &mut left_out,
            view,
            links,
        )? {
            continue;
        }
        // Each move that resolves generates its cascade from the plan as it
        // composes without any, and a holder a left-out operation touches
        // takes the move down with it, as any file two operations share
        // does; a delete its link choice does not keep falls once the plan
        // composes with its cascades. What is left composes again, until
        // nothing more falls.
        let generated = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_store::profiling::span("write.plan.cascade");
            generate(
                &composition,
                &carried,
                &lineage,
                order.iter().map(|&position| &operations[position]),
                view.normalizer(),
                links,
            )
            .map_err(PlanningFailure::Links)?
        };
        let deletes = generated.deletes;
        let had_cascades = !generated.cascades.is_empty();
        for (position, cascade) in generated.cascades {
            operations[position].cascade = cascade;
        }
        let standing = left_out.len();
        left_out.extend(generated.unresolved);
        leave_out_what_falls_with(&operations, &mut left_out, view);
        if left_out.len() == standing {
            // A cascade names only holders that stand, so it composes
            // wherever its operation did, but for a holder whose batch the
            // text layer cannot prove within its reads
            // (`norn_text::REWRITE_PROOF_READS`). Where no cascade was
            // generated, operations and order are unchanged from pass 1, so
            // reuse the first composition directly.
            let composition = if had_cascades {
                #[cfg(feature = "induced-failure")]
                let _timing = norn_store::profiling::span("write.plan.compose");
                compose(&operations, &order, view).map_err(PlanningFailure::View)?
            } else {
                composition
            };
            if read_carried_links(
                &operations,
                &order,
                &composition,
                &mut carried,
                &mut left_out,
                view,
                links,
            )? {
                for operation in &mut operations {
                    operation.cascade.clear();
                }
                continue;
            }
            // Each delete is decided here, by the one rule its link choice
            // is held to, from the backlinks the composed plan leaves: one a
            // wikilink rewrite's cascade was to respell, and composition left
            // as written, still names the removed document.
            let unkept = deletes.unkept(&composition.skipped, &lineage, view.normalizer());
            if composition.unresolvable.is_empty() && unkept.is_empty() {
                break (order, lineage, composition);
            }
            for (position, reason) in unkept {
                left_out.entry(position).or_insert(reason);
            }
            for unresolvable in &composition.unresolvable {
                left_out.entry(unresolvable.position).or_insert_with(|| {
                    UnresolvedReason::no_longer_resolves(unresolvable.detail.clone())
                });
            }
            leave_out_what_falls_with(&operations, &mut left_out, view);
        }
        for operation in &mut operations {
            operation.cascade.clear();
        }
    };
    let mut conditions =
        plan_conditions(&operations, &order, &composition, view).map_err(PlanningFailure::View)?;
    // The resolution change set is recorded as the vault stands with every
    // target at its after-state, judged from the bytes composition wrote and
    // from whether the plan's file states say a document stands.
    let changed = {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_store::profiling::span("write.plan.links");
        let targets = Target::of(&composition, &carried);
        let changed = change_set(
            &targets,
            &lineage,
            view.normalizer(),
            order.iter().map(|&position| &operations[position]),
            &composition.skipped,
            &composition.kept,
            links,
        )
        .map_err(PlanningFailure::Links)?;
        drop(targets);
        changed
    };
    conditions.extend(changed.entries);
    let transitions = composition
        .targets
        .into_iter()
        .map(|(path, target)| {
            let after = target.after.state();
            Transition::new(path, target.before, after)
        })
        .collect::<Vec<_>>();
    let carried: BTreeSet<&OperationId> = operations
        .iter()
        .filter_map(|operation| operation.id.as_ref())
        .collect();
    let mut plan = ResolvedPlan::new(
        vault,
        root,
        order
            .iter()
            .map(|&position| {
                let mut operation = operations[position].clone();
                operation
                    .requires
                    .retain(|id| carried.contains(id) || !met.contains(id));
                operation
            })
            .collect(),
        transitions,
        conditions,
    );
    plan.footnote = footnote;
    // The applier reads the force from the plan, so a forced preview sent
    // back applies the way it previewed.
    plan.force = force;
    let unresolved = left_out
        .into_iter()
        .map(|(position, reason)| UnresolvedOperation::new(operations[position].clone(), reason))
        .collect();
    Ok(Resolution {
        forecast: forecast(&plan.transitions, view)
            .map_err(PlanningFailure::View)?
            .with_links(changed.advisories),
        plan,
        unresolved,
        filled: super::rule::Filled::default(),
    })
}

/// Take into `carried` the links of each document a move carries unread
/// that it does not yet hold, and answer whether any move was left out.
///
/// **The index's links where it vouches for them, the file's otherwise.**
/// Where the index holds the document at the hash planning read
/// ([`vouch_for_carried`]), its links are those, and no byte of the document
/// is read. Where it does not — the file changed since the vault's index saw
/// it, or the index has not taken it in yet — the file is read whole once,
/// at that hash, and its links read from its bytes: the one copy planning
/// held of every moved document before it carried any, so such a move plans
/// exactly as it always did. The no-copy guarantee holds once the vault has
/// indexed the file. A file no longer at the hash planning first read
/// changed while the plan was read ([`Remembered`]), and the move that reads
/// it first is left out, with what falls with it, as an edit whose text no
/// longer occurs is.
///
/// Answers whether any operation was left out, so planning composes again
/// only where this pass's plan changed.
fn read_carried_links<V: VaultView, I: LinkIndex + ?Sized>(
    operations: &[Operation],
    order: &[usize],
    composition: &Composition,
    carried: &mut CarriedLinks,
    left_out: &mut BTreeMap<usize, UnresolvedReason>,
    view: &V,
    links: &I,
) -> Result<bool, PlanningFailure<V::Error, I::Error>> {
    let unvouched =
        vouch_for_carried(composition, carried, links).map_err(PlanningFailure::Links)?;
    let identity = |path: &DocumentPath| identity_of(view.normalizer(), path);
    let standing = left_out.len();
    for (source, state) in unvouched {
        if let view::Entry::Document {
            hash,
            body: view::Body::Held(bytes),
            ..
        } = view
            .entry(&identity(&source))
            .map_err(PlanningFailure::View)?
            && state.hash() == Some(&hash)
        {
            carried.insert(source, crate::derivation::document_links(&bytes));
            continue;
        }
        let first = order.iter().copied().find(|&position| {
            matches!(
                &operations[position].kind,
                norn_wire::OperationKind::MoveDocument { from, .. }
                    if identity(from) == identity(&source)
            )
        });
        if let Some(position) = first {
            left_out.entry(position).or_insert_with(|| {
                UnresolvedReason::no_longer_resolves(format!(
                    "`{source}` changed while the plan was read"
                ))
            });
        }
    }
    if left_out.len() == standing {
        return Ok(false);
    }
    leave_out_what_falls_with(operations, left_out, view);
    // Only a move's source is carried, so each source read changed names a
    // move that is left out here and the next pass composes without it.
    Ok(true)
}

/// The operations of this pass that did not resolve: each that met a state it
/// cannot act on, or, where every operation acted, each whose author observed
/// a file holding what it no longer holds.
///
/// **What fails because what it requires did not act names that
/// requirement.** An operation composed after one it requires that failed met
/// the state that one left, so its own failure says nothing its requirement's
/// does not: it is unresolved for requiring an unresolved operation.
///
/// **Author conditions wait for a pass where everything acted.** Until then
/// the pass's files include some only an operation that is about to be left
/// out touches, and a condition on one of those is judged against the file as
/// it stands rather than as a before-state.
///
/// **A condition is judged as the vault stands at the plan's after-state**:
/// on a file the plan writes, against the before-state the plan
/// reads there, which it checks; on a file it does not write, against the file
/// as it stands now, which the plan does not change.
fn failures<V: VaultView>(
    operations: &[Operation],
    order: &[usize],
    composition: &Composition,
    view: &V,
) -> Result<BTreeMap<usize, UnresolvedReason>, V::Error> {
    if !composition.unresolvable.is_empty() {
        let failed: BTreeSet<usize> = composition
            .unresolvable
            .iter()
            .map(|unresolvable| unresolvable.position)
            .collect();
        let falling = requiring_closure(operations, &failed);
        let carriers = carriers(operations);
        return Ok(composition
            .unresolvable
            .iter()
            .map(|unresolvable| {
                let operation = &operations[unresolvable.position];
                let unmet = operation.requires.iter().find(|required| {
                    carriers
                        .get(required)
                        .is_some_and(|carrier| falling.contains(carrier))
                });
                let reason = match unmet {
                    Some(required) => UnresolvedReason::requires_unresolved(required.clone()),
                    None => UnresolvedReason::no_longer_resolves(unresolvable.detail.clone()),
                };
                (unresolvable.position, reason)
            })
            .collect());
    }
    let mut failed = BTreeMap::new();
    for &position in order {
        for condition in &operations[position].conditions {
            let unmet = match condition {
                AuthorCondition::ContentHash { path, hash } => {
                    unmet_condition(path, hash, composition, view)?
                }
                AuthorCondition::ExpectedValue {
                    path,
                    field,
                    expect,
                } => unmet_expectation(path, field, expect, composition, view)?,
                // Judged by the applier's check, which every preview and
                // apply ends in, never by planning.
                AuthorCondition::MatchSet { .. } => None,
            };
            if let Some(detail) = unmet {
                failed
                    .entry(position)
                    .or_insert_with(|| UnresolvedReason::no_longer_resolves(detail));
            }
        }
    }
    Ok(failed)
}

/// Why the vault does not meet an author's condition that `path` holds
/// `hash`, or `None` where it does: on a document the plan writes, against
/// the before-state `composition` records there, and on any other file
/// against the file as it stands. [`unmet_expectation`] judges an expected
/// value by the same rule.
fn unmet_condition<V: VaultView>(
    path: &DocumentPath,
    hash: &ContentHash,
    composition: &Composition,
    view: &V,
) -> Result<Option<String>, V::Error> {
    let identity = identity_of(view.normalizer(), path);
    let holds = match composition.before(&identity) {
        Some(before) => before.hash() == Some(hash),
        None => match view.entry(&identity)? {
            view::Entry::Document { hash: held, .. } => held == *hash,
            _ => false,
        },
    };
    Ok((!holds).then(|| format!("`{path}` no longer holds the content its author observed")))
}

/// Why the vault does not meet an author's condition that the document at
/// `path` holds `expect` under `field`, or `None` where it does.
///
/// **Judged where a content hash is, as [`unmet_condition`] judges one**: on a
/// document the plan writes, against the before-state `composition` records
/// there, and on any other file against the file as it stands. A condition on
/// a written document then says no more than its before-state does; one on
/// another document travels as a condition on its content
/// ([`plan_conditions`]). The before-state is a hash, and the field is read
/// from the bytes behind it: the view remembers each file as planning first
/// read it ([`Remembered`]), and composition read the before-state through
/// that same view, so the bytes read here are the ones the before-state
/// hashes.
fn unmet_expectation<V: VaultView>(
    path: &DocumentPath,
    field: &str,
    expect: &ExpectedField,
    composition: &Composition,
    view: &V,
) -> Result<Option<String>, V::Error> {
    let identity = identity_of(view.normalizer(), path);
    let absent = || {
        Some(format!(
            "no document stands at `{path}`, so its field `{field}` cannot be observed"
        ))
    };
    let before = composition.before(&identity);
    if matches!(before, Some(FileState::Absent {})) {
        return Ok(absent());
    }
    Ok(match view.entry(&identity)? {
        view::Entry::Document {
            hash,
            body: view::Body::Held(bytes),
            ..
        } => {
            debug_assert!(
                before.is_none_or(|before| before.hash() == Some(&hash)),
                "the view remembers the bytes a written document's before-state hashes"
            );
            edit::expectation_unmet(path, &bytes, field, expect)
        }
        _ => absent(),
    })
}

/// Where each identifier is carried.
fn carriers(operations: &[Operation]) -> BTreeMap<&OperationId, usize> {
    operations
        .iter()
        .enumerate()
        .filter_map(|(position, operation)| Some((operation.id.as_ref()?, position)))
        .collect()
}

/// `failed`, with every operation that requires one of them, directly or
/// through others.
fn requiring_closure(operations: &[Operation], failed: &BTreeSet<usize>) -> BTreeSet<usize> {
    let carriers = carriers(operations);
    let mut falling = failed.clone();
    loop {
        let more: Vec<usize> = operations
            .iter()
            .enumerate()
            .filter(|(position, operation)| {
                !falling.contains(position)
                    && operation.requires.iter().any(|required| {
                        carriers
                            .get(required)
                            .is_some_and(|carrier| falling.contains(carrier))
                    })
            })
            .map(|(position, _)| position)
            .collect();
        if more.is_empty() {
            return falling;
        }
        falling.extend(more);
    }
}

/// Leave out, with the operations already left out, every operation that
/// falls with one of them: one requiring a left-out operation, and one
/// touching a file a left-out operation touches, since operations on one file
/// stand or fall together — each directly or through others. A file is its
/// identity, so two spellings of one file are one file here too.
///
/// **A standing operation touches its cascade's holders; a left-out one does
/// not.** An operation that stands touches every file its kind names and
/// every holder its cascade rewrites ([`touched`]), so a holder a left-out
/// operation touches takes down the move whose cascade rewrites it. A
/// left-out operation's cascade is discarded with it — planning generates
/// cascades again for what stands — so what it takes down is only what
/// shares a file its kind names ([`touches`]): a holder only its cascade
/// rewrote drags no other move down.
fn leave_out_what_falls_with<V: VaultView>(
    operations: &[Operation],
    left_out: &mut BTreeMap<usize, UnresolvedReason>,
    view: &V,
) {
    let identity = |path: &DocumentPath| identity_of(view.normalizer(), path);
    let mut touching: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    let mut requiring: BTreeMap<&OperationId, Vec<usize>> = BTreeMap::new();
    for (position, operation) in operations.iter().enumerate() {
        for path in touched(operation) {
            touching.entry(identity(path)).or_default().push(position);
        }
        for required in &operation.requires {
            requiring.entry(required).or_default().push(position);
        }
        // A match set taking a creation's stem has none to take where the
        // creation does not resolve.
        for condition in &operation.conditions {
            if let AuthorCondition::MatchSet {
                matching:
                    AuthorMatch::CreatedStem {
                        operation: Some(creation),
                    },
                ..
            } = condition
            {
                requiring.entry(creation).or_default().push(position);
            }
        }
    }
    let mut fallen: Vec<usize> = left_out.keys().copied().collect();
    while let Some(position) = fallen.pop() {
        let operation = &operations[position];
        let by_requirement = operation
            .id
            .iter()
            .flat_map(|id| requiring.get(id).into_iter().flatten())
            .map(|&requirer| {
                let id = operation
                    .id
                    .clone()
                    .expect("a requirement names an identifier");
                (requirer, UnresolvedReason::requires_unresolved(id))
            });
        let by_file = touches(&operation.kind).flat_map(|path| {
            let sharers = touching.get(&identity(path));
            sharers.into_iter().flatten().map(move |&sharer| {
                (
                    sharer,
                    UnresolvedReason::no_longer_resolves(format!(
                        "it touches `{path}`, as the unresolved operation at position {position} does, and operations on one file stand or fall together"
                    )),
                )
            })
        });
        for (falling, reason) in by_requirement.chain(by_file).collect::<Vec<_>>() {
            if let Entry::Vacant(entry) = left_out.entry(falling) {
                entry.insert(reason);
                fallen.push(falling);
            }
        }
    }
}

/// The author conditions of the operations that resolved on files the plan
/// does not write, each once, at the spelling the tree lists, in the order
/// the operations compose. Each holds: [`failures`] left out every operation
/// whose condition does not.
///
/// **An expected value travels as the content it was judged on**: a
/// condition that the document holds the bytes planning read there, which
/// the applier checks as it checks a content hash, so a document changed
/// since planning refuses the apply rather than being judged again.
///
/// **A match set is the whole plan's**, so one on an operation left out is
/// recorded too: the plan the rest resolved to requires what the caller
/// required of the plan they sent. One taking the stem of a creation that was
/// given no path is not, since there is no name to guard.
fn plan_conditions<V: VaultView>(
    operations: &[Operation],
    order: &[usize],
    composition: &Composition,
    view: &V,
) -> Result<Vec<PlanCondition>, V::Error> {
    let mut conditions: Vec<PlanCondition> = Vec::new();
    for &position in order {
        for condition in &operations[position].conditions {
            let (path, observed) = match condition {
                AuthorCondition::ContentHash { path, hash } => (path, Some(hash)),
                AuthorCondition::ExpectedValue { path, .. } => (path, None),
                AuthorCondition::MatchSet { .. } => continue,
            };
            let identity = identity_of(view.normalizer(), path);
            if composition.before(&identity).is_some() {
                continue;
            }
            let (at, held) = match view.entry(&identity)? {
                view::Entry::Document { at, hash, .. } => (at, Some(hash)),
                _ => (path.clone(), None),
            };
            // An expected value held, so a document stands and is read.
            let Some(hash) = observed.cloned().or(held) else {
                continue;
            };
            let condition = PlanCondition::content_hash(at, hash);
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
    }
    let identified = IdentifiedOperations::of(operations);
    let mut sets = BTreeSet::new();
    for operation in operations {
        for condition in &operation.conditions {
            if let Some(condition) = match_set::recorded(condition, operation, &identified)
                && sets.insert(match_set::key(&condition))
            {
                conditions.push(condition);
            }
        }
    }
    Ok(conditions)
}

#[cfg(test)]
mod tests {
    use norn_wire::{
        AuthorCondition, DocumentPath, FileState, Operation, OperationId, OperationKind,
        PlanCondition, Transition, UnresolvedReason, VaultAddress, VaultName,
    };

    use super::super::compose::content_hash;
    use super::super::links::testing::resolve_over_files as resolve;
    use super::super::view::memory::MemoryVault;
    use super::*;

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).expect("a legal document path")
    }

    fn id(text: &str) -> OperationId {
        OperationId::new(text).expect("a legal identifier")
    }

    fn present(text: &str) -> FileState {
        FileState::present(content_hash(text.as_bytes()))
    }

    fn root() -> RootIdentity {
        RootIdentity::from_device_and_inode(1, 2)
    }

    fn authored(operations: Vec<Operation>) -> AuthoredPlan {
        let name = VaultName::new("notes").expect("a legal vault name");
        AuthoredPlan::new(VaultAddress::name(name), operations)
    }

    /// **A chain of moves holds no moved body while it plans.** `b.md`
    /// moves on to `c.md` and `a.md` into the name it vacates: neither
    /// document needs a byte changed, so planning — the look that orders the
    /// moves by whether a document stands at `b.md`, every pass of
    /// composition, and the links the index vouches for — reads each
    /// streamed and neither whole.
    #[test]
    fn a_chain_of_moves_plans_without_reading_a_moved_document_whole() {
        let files = [("a.md", "# A\n"), ("b.md", "# B [[x]]\n")];
        let vault = MemoryVault::with(&files).streaming();
        let index = super::super::links::testing::IndexedFiles::of(&files);
        let resolution = super::resolve(
            authored(vec![
                Operation::new(OperationKind::move_document(path("b.md"), path("c.md"))),
                Operation::new(OperationKind::move_document(path("a.md"), path("b.md"))),
            ]),
            root(),
            &BTreeSet::new(),
            &vault,
            &index,
        )
        .unwrap_or_else(|failure| panic!("the plan is planned: {failure:?}"));
        assert_eq!(resolution.unresolved, Vec::new());
        assert_eq!(
            resolution.plan.transitions,
            vec![
                Transition::new(path("a.md"), present("# A\n"), FileState::absent()),
                Transition::new(path("b.md"), present("# B [[x]]\n"), present("# A\n")),
                Transition::new(path("c.md"), FileState::absent(), present("# B [[x]]\n")),
            ]
        );
        for at in ["a.md", "b.md"] {
            let reads = vault.reads.borrow().get(at).copied().unwrap_or_default();
            let streamed = vault.streamed.borrow().get(at).copied().unwrap_or_default();
            assert_eq!(reads - streamed, 0, "{at} is read whole");
        }
    }

    /// A vault whose streamed reads answer `streamed` and whose whole reads
    /// answer `whole`: one file read twice, changed between the two reads.
    struct ChangedBetweenReads {
        streamed: MemoryVault,
        whole: MemoryVault,
    }

    impl VaultView for ChangedBetweenReads {
        type Error = std::convert::Infallible;

        fn normalizer(&self) -> &norn_fs::PathNormalizer {
            self.streamed.normalizer()
        }

        fn entry(&self, path: &norn_fs::NormalizedPath) -> Result<view::Entry, Self::Error> {
            self.whole.entry(path)
        }

        fn streamed_entry(
            &self,
            path: &norn_fs::NormalizedPath,
        ) -> Result<view::Entry, Self::Error> {
            self.streamed.streamed_entry(path)
        }

        fn control_entry(
            &self,
            path: &norn_fs::NormalizedPath,
        ) -> Result<view::Entry, Self::Error> {
            self.streamed.control_entry(path)
        }

        fn folder_stands(&self, folder: &norn_fs::NormalizedPath) -> Result<bool, Self::Error> {
            self.streamed.folder_stands(folder)
        }

        fn visit_folder_names(
            &self,
            folder: &norn_fs::NormalizedPath,
            visit: &mut dyn FnMut(&std::ffi::OsStr) -> std::ops::ControlFlow<()>,
        ) -> Result<bool, Self::Error> {
            self.streamed.visit_folder_names(folder, visit)
        }

        fn visit_root_names(
            &self,
            visit: &mut dyn FnMut(&std::ffi::OsStr) -> std::ops::ControlFlow<()>,
        ) -> Result<(), Self::Error> {
            self.streamed.visit_root_names(visit)
        }

        fn folder_contents(
            &self,
            folder: &norn_fs::NormalizedPath,
        ) -> Result<Option<view::FolderContents>, Self::Error> {
            self.streamed.folder_contents(folder)
        }
    }

    /// **A document (indexed or unindexed) changed between its streamed read
    /// and its whole read leaves its move unresolved.**
    #[test]
    fn documents_changed_between_streamed_and_whole_reads_leave_their_moves_unresolved() {
        let first = [("me.md", "[[me]] first\n")];
        let indexed_view = ChangedBetweenReads {
            streamed: MemoryVault::with(&first).streaming(),
            whole: MemoryVault::with(&[("me.md", "[[me]] second\n")]),
        };
        let indexed_res = super::resolve(
            authored(vec![Operation::new(OperationKind::move_document(
                path("me.md"),
                path("archive/me2.md"),
            ))]),
            root(),
            &BTreeSet::new(),
            &indexed_view,
            &super::super::links::testing::IndexedFiles::of(&first),
        )
        .unwrap_or_else(|failure| panic!("the plan is planned: {failure:?}"));
        assert_eq!(indexed_res.plan.transitions, Vec::new());
        assert_eq!(
            indexed_res.unresolved[0].reason,
            UnresolvedReason::no_longer_resolves("`me.md` changed while the plan was read")
        );

        let unindexed_view = ChangedBetweenReads {
            streamed: MemoryVault::with(&[("a.md", "first [[b]]\n")]).streaming(),
            whole: MemoryVault::with(&[("a.md", "second [[c]]\n")]),
        };
        let unindexed_res = super::resolve(
            authored(vec![Operation::new(OperationKind::move_document(
                path("a.md"),
                path("archive/a.md"),
            ))]),
            root(),
            &BTreeSet::new(),
            &unindexed_view,
            &super::super::links::testing::IndexedFiles::of(&[]),
        )
        .unwrap_or_else(|failure| panic!("the plan is planned: {failure:?}"));
        assert_eq!(unindexed_res.plan.transitions, Vec::new());
        assert_eq!(
            unindexed_res.unresolved[0].reason,
            UnresolvedReason::no_longer_resolves("`a.md` changed while the plan was read")
        );
    }

    fn planned(vault: &MemoryVault, operations: Vec<Operation>) -> Resolution {
        match resolve(authored(operations), root(), &BTreeSet::new(), vault) {
            Ok(resolution) => resolution,
            Err(failure) => panic!("the plan resolves: {failure:?}"),
        }
    }

    fn transition(at: &str, before: FileState, after: FileState) -> Transition {
        Transition::new(path(at), before, after)
    }

    fn unresolved_positions(resolution: &Resolution, operations: &[Operation]) -> Vec<usize> {
        resolution
            .unresolved
            .iter()
            .map(|unresolved| {
                operations
                    .iter()
                    .position(|operation| *operation == unresolved.operation)
                    .expect("an unresolved operation is one of the plan's")
            })
            .collect()
    }

    /// **A document-local kind resolves to one transition on its document,
    /// and a forced plan carries its force**, while an unexpanded `where` fails alone.
    #[test]
    fn a_document_local_write_resolves_and_an_unexpanded_where_does_not() {
        let vault = MemoryVault::with(&[("a.md", "---\nstatus: draft\n---\n")]);
        let operations = vec![
            Operation::new(OperationKind::set_frontmatter(
                norn_wire::WriteTarget::path(path("a.md")),
                "status",
                norn_wire::AuthoredValue::string("done"),
            )),
            Operation::new(OperationKind::set_frontmatter(
                norn_wire::WriteTarget::matching(Vec::new()),
                "status",
                norn_wire::AuthoredValue::Bool(true),
            )),
        ];
        let resolution = match resolve(
            authored(operations.clone()).with_force(true),
            root(),
            &BTreeSet::new(),
            &vault,
        ) {
            Ok(resolution) => resolution,
            Err(failure) => panic!("the plan resolves: {failure:?}"),
        };
        assert_eq!(unresolved_positions(&resolution, &operations), vec![1]);
        assert_eq!(
            resolution.plan.transitions,
            vec![transition(
                "a.md",
                present("---\nstatus: draft\n---\n"),
                present("---\nstatus: done\n---\n")
            )]
        );
        assert!(resolution.plan.force);
    }

    /// Create, edit, delete, move, and move-into-vacated transitions.
    #[test]
    fn basic_create_edit_delete_move_and_vacated_move_transitions() {
        let created = planned(&MemoryVault::default(), vec![creating("a.md", "new")]);
        assert_eq!(
            created.plan.transitions,
            vec![transition("a.md", FileState::absent(), present("new"))]
        );
        assert!(created.unresolved.is_empty());
        assert_eq!(created.plan.root, root());

        let edited = planned(
            &MemoryVault::with(&[("a.md", "draft")]),
            vec![Operation::new(OperationKind::str_replace(
                path("a.md"),
                "draft",
                "final",
            ))],
        );
        assert_eq!(
            edited.plan.transitions,
            vec![transition("a.md", present("draft"), present("final"))]
        );

        let deleted = planned(
            &MemoryVault::with(&[("a.md", "gone")]),
            vec![deleting("a.md")],
        );
        assert_eq!(
            deleted.plan.transitions,
            vec![transition("a.md", present("gone"), FileState::absent())]
        );

        let moved = planned(
            &MemoryVault::with(&[("a.md", "moved")]),
            vec![moving("a.md", "b.md")],
        );
        assert_eq!(
            moved.plan.transitions,
            vec![
                transition("a.md", present("moved"), FileState::absent()),
                transition("b.md", FileState::absent(), present("moved")),
            ]
        );

        let vacated_ops = vec![moving("a.md", "b.md"), moving("b.md", "c.md")];
        let vacated = planned(
            &MemoryVault::with(&[("a.md", "A"), ("b.md", "B")]),
            vacated_ops.clone(),
        );
        assert!(vacated.unresolved.is_empty());
        assert_eq!(
            vacated.plan.operations,
            vec![vacated_ops[1].clone(), vacated_ops[0].clone()]
        );
        assert_eq!(
            vacated.plan.transitions,
            vec![
                transition("a.md", present("A"), FileState::absent()),
                transition("b.md", present("B"), present("A")),
                transition("c.md", FileState::absent(), present("B")),
            ]
        );
    }

    /// Operations sharing a file (including move endpoints) stand or fall together,
    /// while a missing anchor leaves only its operation unresolved.
    #[test]
    fn operations_sharing_files_or_missing_anchors_fail_together_or_individually() {
        let same_file_ops = vec![
            Operation::new(OperationKind::str_replace(path("a.md"), "one", "1")),
            Operation::new(OperationKind::str_replace(path("a.md"), "gone", "x")),
            Operation::new(OperationKind::str_replace(path("b.md"), "other", "b")),
        ];
        let same_file = planned(
            &MemoryVault::with(&[("a.md", "one two"), ("b.md", "other")]),
            same_file_ops.clone(),
        );
        assert_eq!(unresolved_positions(&same_file, &same_file_ops), vec![0, 1]);
        assert_eq!(same_file.plan.operations, vec![same_file_ops[2].clone()]);
        assert_eq!(
            same_file.plan.transitions,
            vec![transition("b.md", present("other"), present("b"))]
        );

        let move_ops = vec![
            moving("a.md", "b.md"),
            Operation::new(OperationKind::str_replace(path("b.md"), "missing", "x")),
            Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")),
        ];
        let move_fail = planned(&MemoryVault::with(&[("a.md", "A")]), move_ops.clone());
        assert_eq!(unresolved_positions(&move_fail, &move_ops), vec![0, 1, 2]);
        assert!(move_fail.plan.transitions.is_empty());

        let missing = planned(
            &MemoryVault::with(&[("a.md", "text")]),
            vec![Operation::new(OperationKind::str_replace(
                path("a.md"),
                "anchor",
                "x",
            ))],
        );
        assert_eq!(missing.unresolved.len(), 1);
        assert!(matches!(
            missing.unresolved[0].reason,
            UnresolvedReason::NoLongerResolves { .. }
        ));
        assert!(missing.plan.operations.is_empty());
    }

    /// Requirements propagate unresolved reasons across files and on the same file,
    /// and previously met requirements are stripped into a self-contained plan.
    #[test]
    fn requirements_propagate_unresolved_status_and_met_requirements_are_stripped() {
        let cross_file = planned(
            &MemoryVault::with(&[("a.md", "text"), ("b.md", "b")]),
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "anchor", "x"))
                    .with_id(id("edit")),
                deleting("b.md").with_requires(vec![id("edit")]),
            ],
        );
        assert_eq!(
            cross_file.unresolved[1].reason,
            UnresolvedReason::requires_unresolved(id("edit"))
        );
        assert!(cross_file.plan.transitions.is_empty());

        let same_file = planned(
            &MemoryVault::with(&[("a.md", "A")]),
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "missing", "x"))
                    .with_id(id("edit")),
                Operation::new(OperationKind::str_replace(path("a.md"), "x", "y"))
                    .with_requires(vec![id("edit")]),
            ],
        );
        assert_eq!(
            same_file.unresolved[1].reason,
            UnresolvedReason::requires_unresolved(id("edit"))
        );

        let vault = MemoryVault::with(&[("b.md", "B")]);
        let ops = vec![
            Operation::new(OperationKind::str_replace(path("b.md"), "B", "b"))
                .with_requires(vec![id("landed")]),
        ];
        assert_eq!(
            resolve(authored(ops.clone()), root(), &BTreeSet::new(), &vault).map(|_| ()),
            Err(PlanningFailure::Fault(PlanFault::unknown_requirement(
                0,
                id("landed")
            )))
        );
        let met = BTreeSet::from([id("landed")]);
        let fresh =
            resolve(authored(ops), root(), &met, &vault).expect("a met requirement resolves");
        assert!(fresh.unresolved.is_empty());
        assert!(fresh.plan.operations[0].requires.is_empty());
        assert_eq!(
            planned(&vault, fresh.plan.operations.clone()).plan,
            fresh.plan
        );
    }

    fn writing_control_file(file: norn_wire::ControlFile, content: &str) -> Operation {
        Operation::new(OperationKind::write_control_file(file, content))
    }

    /// Control-file writes resolve at their role paths, validate schema/config
    /// syntax, and refuse plans that mix them with document operations.
    #[test]
    fn control_file_writes_resolve_validate_content_and_forbid_mixing_with_documents() {
        let vault = MemoryVault::with(&[(".norn/config.toml", "[engine.old]\n")]);
        let ok = planned(
            &vault,
            vec![
                writing_control_file(norn_wire::ControlFile::Schema, "version: 1\n"),
                writing_control_file(norn_wire::ControlFile::Config, "[engine.new]\n"),
            ],
        );
        assert!(ok.unresolved.is_empty(), "{:?}", ok.unresolved);
        assert_eq!(
            ok.plan.transitions,
            vec![
                transition(
                    ".norn/config.toml",
                    present("[engine.old]\n"),
                    present("[engine.new]\n")
                ),
                transition(
                    ".norn/schema.yaml",
                    FileState::absent(),
                    present("version: 1\n")
                ),
            ]
        );

        for (file, content, role) in [
            (
                norn_wire::ControlFile::Schema,
                "version: 99\n",
                "vault schema",
            ),
            (
                norn_wire::ControlFile::Schema,
                "version: [\n",
                "vault schema",
            ),
            (norn_wire::ControlFile::Config, "[engine\n", "vault config"),
        ] {
            let ops = vec![writing_control_file(file, content)];
            let bad = planned(&MemoryVault::default(), ops.clone());
            assert_eq!(unresolved_positions(&bad, &ops), vec![0]);
            assert!(detail_of(&bad, 0).contains(role), "{content:?}");
            assert!(bad.plan.transitions.is_empty());
        }

        let mixed = vec![
            deleting("a.md"),
            writing_control_file(norn_wire::ControlFile::Schema, "version: 1\n"),
        ];
        assert_eq!(
            resolve(
                authored(mixed),
                root(),
                &BTreeSet::new(),
                &MemoryVault::with(&[("a.md", "A")]),
            )
            .map(|_| ()),
            Err(PlanningFailure::Fault(
                PlanFault::control_file_beside_documents(vec![1])
            ))
        );
    }

    /// Content-hash author conditions on written files fold into transition
    /// before-states when satisfied and leave the operation unresolved when stale.
    #[test]
    fn content_hash_conditions_on_written_files_become_before_states_or_fail() {
        let ok = planned(
            &MemoryVault::with(&[("a.md", "draft")]),
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "draft", "final"))
                    .with_conditions(vec![AuthorCondition::content_hash(
                        path("a.md"),
                        content_hash(b"draft"),
                    )]),
            ],
        );
        assert!(ok.unresolved.is_empty());
        assert!(ok.plan.conditions.is_empty());
        assert_eq!(ok.plan.transitions[0].before, present("draft"));

        let stale = planned(
            &MemoryVault::with(&[("a.md", "draft, edited since")]),
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "draft", "final"))
                    .with_conditions(vec![AuthorCondition::content_hash(
                        path("a.md"),
                        content_hash(b"draft"),
                    )]),
            ],
        );
        assert_eq!(stale.unresolved.len(), 1);
        assert!(stale.plan.transitions.is_empty());
    }

    /// Content-hash conditions on unwritten files (including files whose write
    /// failed) become deduplicated plan conditions, rejecting mismatched operations.
    #[test]
    fn content_hash_conditions_on_unwritten_files_deduplicate_and_filter_failures() {
        let vault = MemoryVault::with(&[("a.md", "A"), ("b.md", "B"), ("c.md", "C")]);
        let hash_c = content_hash(b"C");

        let single = planned(
            &vault,
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")).with_conditions(
                    vec![AuthorCondition::content_hash(path("c.md"), hash_c.clone())],
                ),
            ],
        );
        assert_eq!(
            single.plan.conditions,
            vec![PlanCondition::content_hash(path("c.md"), hash_c.clone())]
        );
        assert_eq!(single.plan.transitions.len(), 1);

        let dedup = planned(
            &vault,
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")).with_conditions(
                    vec![AuthorCondition::content_hash(path("c.md"), hash_c.clone())],
                ),
                Operation::new(OperationKind::str_replace(path("b.md"), "B", "b")).with_conditions(
                    vec![AuthorCondition::content_hash(path("c.md"), hash_c.clone())],
                ),
            ],
        );
        assert_eq!(
            dedup.plan.conditions,
            vec![PlanCondition::content_hash(path("c.md"), hash_c.clone())]
        );

        // Failed write to `c.md` leaves `c.md` unwritten, so the condition becomes a plan condition.
        let fell_back_ops = vec![
            Operation::new(OperationKind::str_replace(path("c.md"), "missing", "x")),
            Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")).with_conditions(
                vec![AuthorCondition::content_hash(path("c.md"), hash_c.clone())],
            ),
        ];
        let fell_back = planned(&vault, fell_back_ops.clone());
        assert_eq!(unresolved_positions(&fell_back, &fell_back_ops), vec![0]);
        assert_eq!(
            fell_back.plan.conditions,
            vec![PlanCondition::content_hash(path("c.md"), hash_c.clone())]
        );

        // Stale condition alone fails; beside a matching condition, only the matching one resolves.
        let stale_ops = vec![
            Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")).with_conditions(
                vec![AuthorCondition::content_hash(
                    path("c.md"),
                    content_hash(b"old C"),
                )],
            ),
        ];
        let stale = planned(&vault, stale_ops.clone());
        assert_eq!(unresolved_positions(&stale, &stale_ops), vec![0]);
        assert!(stale.plan.conditions.is_empty() && stale.plan.transitions.is_empty());

        let mixed_ops = vec![
            Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")).with_conditions(
                vec![AuthorCondition::content_hash(
                    path("c.md"),
                    content_hash(b"old C"),
                )],
            ),
            Operation::new(OperationKind::str_replace(path("b.md"), "B", "b")).with_conditions(
                vec![AuthorCondition::content_hash(path("c.md"), hash_c.clone())],
            ),
        ];
        let mixed = planned(&vault, mixed_ops.clone());
        assert_eq!(unresolved_positions(&mixed, &mixed_ops), vec![0]);
        assert_eq!(
            mixed.plan.conditions,
            vec![PlanCondition::content_hash(path("c.md"), hash_c)]
        );
    }

    fn expecting(at: &str, field: &str, expect: norn_wire::ExpectedField) -> AuthorCondition {
        AuthorCondition::expected_value(path(at), field, expect)
    }

    fn setting(at: &str, field: &str, value: norn_wire::AuthoredValue) -> Operation {
        Operation::new(OperationKind::set_frontmatter(
            norn_wire::WriteTarget::path(path(at)),
            field,
            value,
        ))
    }

    fn unresolved_detail(resolution: &Resolution) -> String {
        match &resolution.unresolved[..] {
            [unresolved] => match &unresolved.reason {
                UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
                other => panic!("no longer resolves: {other:?}"),
            },
            other => panic!("one operation is unresolved: {other:?}"),
        }
    }

    /// Unexpanded folder moves and rule creations are left unresolved.
    #[test]
    fn unexpanded_folder_moves_and_rule_creations_are_left_unresolved() {
        let vault = MemoryVault::with(&[("notes/a.md", "[[b]]\n"), ("notes/b.md", "b\n")]);
        let folder = |text: &str| norn_wire::FolderPath::new(text).expect("a folder");
        for op in [
            Operation::new(OperationKind::move_folder(
                folder("notes"),
                folder("archive"),
            )),
            Operation::new(OperationKind::create_by_rule(
                Some("meeting".to_string()),
                norn_wire::Variables::default(),
                norn_wire::ValueMap::default(),
                None,
            )),
        ] {
            let res = planned(&vault, vec![op]);
            let detail = unresolved_detail(&res);
            assert!(detail.contains("not expanded"), "{detail}");
            assert!(res.plan.transitions.is_empty());
        }
    }

    /// Expected-value conditions judge pre-plan state, emit content conditions
    /// for unwritten documents, and fail on missing or unreadable documents.
    #[test]
    fn expected_value_conditions_judge_before_state_and_unwritten_documents() {
        use norn_wire::{AuthoredValue as V, ExpectedField as E};

        let vault = MemoryVault::with(&[
            ("a.md", "---\ntitle: A\n---\n"),
            ("b.md", "---\nstatus: draft\n---\n"),
            ("c.md", "---\nstatus: ready\n---\n"),
            ("broken.md", "---\ntitle: [unclosed\n---\n"),
        ]);

        // Expected absence on written doc succeeds when absent and fails when present.
        let add = |at: &str| {
            setting(at, "status", V::string("new")).with_conditions(vec![expecting(
                at,
                "status",
                E::absent(),
            )])
        };
        let added = planned(&vault, vec![add("a.md")]);
        assert!(added.unresolved.is_empty(), "{:?}", added.unresolved);
        assert!(added.plan.conditions.is_empty());
        assert_eq!(
            added.plan.transitions[0].before,
            present("---\ntitle: A\n---\n")
        );

        let refused = planned(&vault, vec![add("b.md")]);
        assert!(refused.plan.transitions.is_empty());
        let detail = unresolved_detail(&refused);
        assert!(
            detail.contains("status") && detail.contains("b.md"),
            "{detail}"
        );

        // Judged against pre-plan state, not earlier writes in the same plan.
        let mid_plan = planned(
            &vault,
            vec![
                setting("b.md", "status", V::string("a")),
                setting("b.md", "status", V::string("b")).with_conditions(vec![expecting(
                    "b.md",
                    "status",
                    E::present(V::string("a")),
                )]),
            ],
        );
        assert_eq!(mid_plan.unresolved.len(), 2, "{:?}", mid_plan.unresolved);
        let mid_detail = detail_of(&mid_plan, 1);
        assert!(
            mid_detail.contains("as it stood before the plan") && !mid_detail.contains("no longer"),
            "{mid_detail}"
        );

        // On an unwritten document, travels as a content-hash plan condition.
        let unwritten = planned(
            &vault,
            vec![
                Operation::new(OperationKind::replace_body(path("a.md"), "x\n")).with_conditions(
                    vec![expecting("c.md", "status", E::present(V::string("ready")))],
                ),
            ],
        );
        assert!(
            unwritten.unresolved.is_empty(),
            "{:?}",
            unwritten.unresolved
        );
        assert_eq!(
            unwritten.plan.conditions,
            vec![PlanCondition::content_hash(
                path("c.md"),
                content_hash(b"---\nstatus: ready\n---\n")
            )]
        );

        // Unobservable (absent document or unreadable frontmatter) fails.
        for (at, named) in [("gone.md", "no document"), ("broken.md", "cannot be read")] {
            let res = planned(
                &vault,
                vec![
                    Operation::new(OperationKind::replace_body(path("a.md"), "x\n"))
                        .with_conditions(vec![expecting(at, "owner", E::absent())]),
                ],
            );
            let detail = unresolved_detail(&res);
            assert!(detail.contains(named), "{at}: {detail}");
        }
    }

    /// Expected-value equality checks exact scalar types, null vs absence, list
    /// ordering, and nested map/list order.
    #[test]
    fn expected_value_equality_distinguishes_types_null_absence_and_nested_order() {
        use norn_wire::{AuthoredValue as V, ExpectedField as E};

        let vault = MemoryVault::with(&[(
            "a.md",
            "---\ncount: 3\nlabel: '3'\nempty:\ntags: [a, b]\nowner:\n  name: ana\n  roles: [a, b]\ngrid:\n  - [a]\n  - k: 1\n---\n",
        )]);
        let judged = |field: &str, expect: E| {
            planned(
                &vault,
                vec![
                    Operation::new(OperationKind::replace_body(path("a.md"), "x\n"))
                        .with_conditions(vec![expecting("a.md", field, expect)]),
                ],
            )
            .unresolved
            .is_empty()
        };
        let list = |items: &[&str]| V::list(items.iter().map(|item| V::string(*item)));
        let map = |entries: Vec<(&str, V)>| {
            V::map(entries.into_iter().map(|(k, v)| (k.to_string(), v))).expect("a map")
        };

        assert!(judged("count", E::present(V::Integer(3))));
        assert!(!judged("count", E::present(V::float(3.0).expect("finite"))));
        assert!(!judged("count", E::present(V::string("3"))));
        assert!(judged("label", E::present(V::string("3"))));
        assert!(judged("empty", E::present(V::Null)));
        assert!(!judged("empty", E::absent()));
        assert!(judged("missing", E::absent()));
        assert!(!judged("missing", E::present(V::Null)));
        assert!(judged("tags", E::present(list(&["a", "b"]))));
        assert!(!judged("tags", E::present(list(&["b", "a"]))));

        assert!(judged(
            "owner",
            E::present(map(vec![
                ("name", V::string("ana")),
                ("roles", list(&["a", "b"]))
            ]))
        ));
        assert!(!judged(
            "owner",
            E::present(map(vec![
                ("roles", list(&["a", "b"])),
                ("name", V::string("ana"))
            ]))
        ));
        assert!(!judged(
            "owner",
            E::present(map(vec![
                ("name", V::string("ana")),
                ("roles", list(&["b", "a"]))
            ]))
        ));
        assert!(judged(
            "grid",
            E::present(V::list([
                V::list([V::string("a")]),
                map(vec![("k", V::Integer(1))]),
            ]))
        ));
    }

    /// Resolved plans carry no unauthored document bytes, forecast folder
    /// creation/removal, and are idempotent when re-planned.
    #[test]
    fn resolved_plans_carry_no_unauthored_bytes_forecast_folders_and_are_idempotent() {
        let unauthored = "UNAUTHORED-BODY-THAT-MUST-NOT-TRAVEL";
        let leak_res = planned(
            &MemoryVault::with(&[
                ("a.md", &format!("{unauthored} anchor {unauthored}")),
                ("b.md", unauthored),
            ]),
            vec![
                Operation::new(OperationKind::str_replace(path("a.md"), "anchor", "edited")),
                moving("b.md", "c.md"),
            ],
        );
        let carried = format!("{:?}", leak_res.plan);
        assert!(!carried.contains(unauthored), "{carried}");
        assert!(carried.contains("edited"));
        assert_eq!(leak_res.plan.transitions.len(), 3);

        let folder_res = planned(
            &MemoryVault::with(&[("inbox/a.md", "A")]),
            vec![moving("inbox/a.md", "archive/a.md")],
        );
        let folder = |text| norn_wire::FolderPath::new(text).expect("a legal folder path");
        assert_eq!(folder_res.forecast.folders_made, vec![folder("archive")]);
        assert_eq!(folder_res.forecast.folders_removed, vec![folder("inbox")]);
        assert!(folder_res.forecast.drifted.is_empty());

        let idem_vault = MemoryVault::with(&[("a.md", "A"), ("b.md", "B"), ("d.md", "D")]);
        let first = planned(
            &idem_vault,
            vec![
                moving("a.md", "b.md"),
                Operation::new(OperationKind::str_replace(path("d.md"), "D", "d")).with_id(id("d")),
                moving("b.md", "c.md").with_requires(vec![id("d")]),
            ],
        );
        assert_eq!(
            planned(&idem_vault, first.plan.operations.clone()).plan,
            first.plan
        );
    }

    fn moving(from: &str, to: &str) -> Operation {
        Operation::new(OperationKind::move_document(path(from), path(to)))
    }

    fn creating(at: &str, content: &str) -> Operation {
        Operation::new(OperationKind::create_document(path(at), content))
    }

    fn deleting(at: &str) -> Operation {
        Operation::new(OperationKind::delete_document(path(at)))
    }

    fn detail_of(resolution: &Resolution, index: usize) -> String {
        match &resolution.unresolved[index].reason {
            UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
            other => panic!("the operation no longer resolves: {other:?}"),
        }
    }

    fn refused(vault: &MemoryVault, operations: Vec<Operation>) -> PlanFault {
        match resolve(authored(operations), root(), &BTreeSet::new(), vault) {
            Err(PlanningFailure::Fault(fault)) => fault,
            other => panic!("the plan is refused for its shape: {other:?}"),
        }
    }

    /// Direct swaps, indirect 2- and 3-way rotations through temp names, and
    /// edited rotations all fail with `PlanFault::content_cycle`.
    #[test]
    fn direct_and_indirect_content_cycles_refuse_the_plan() {
        let two = MemoryVault::with(&[("a.md", "A"), ("b.md", "B")]);
        assert_eq!(
            refused(&two, vec![moving("a.md", "b.md"), moving("b.md", "a.md")]),
            PlanFault::content_cycle(vec![0, 1])
        );
        assert_eq!(
            refused(
                &two,
                vec![
                    moving("a.md", "t.md"),
                    moving("b.md", "a.md"),
                    moving("t.md", "b.md"),
                ]
            ),
            PlanFault::content_cycle(vec![0, 2, 1])
        );
        assert_eq!(
            refused(
                &two,
                vec![
                    moving("a.md", "t.md"),
                    Operation::new(OperationKind::str_replace(path("t.md"), "A", "A2")),
                    moving("b.md", "a.md"),
                    moving("t.md", "b.md"),
                ]
            ),
            PlanFault::content_cycle(vec![0, 3, 2])
        );

        let three = MemoryVault::with(&[("a.md", "A"), ("b.md", "B"), ("c.md", "C")]);
        assert_eq!(
            refused(
                &three,
                vec![
                    moving("a.md", "t.md"),
                    moving("c.md", "a.md"),
                    moving("b.md", "c.md"),
                    moving("t.md", "b.md"),
                ]
            ),
            PlanFault::content_cycle(vec![0, 3, 1, 2])
        );
    }

    /// Among multiple content cycles, the lowest-position cycle is reported,
    /// and a preceding case-only rename is excluded from the cycle.
    #[test]
    fn content_cycle_selection_picks_lowest_position_and_ignores_case_only_renames() {
        let four = MemoryVault::with(&[("a.md", "A"), ("b.md", "B"), ("c.md", "C"), ("d.md", "D")]);
        assert_eq!(
            refused(
                &four,
                vec![
                    moving("a.md", "t.md"),
                    moving("b.md", "a.md"),
                    moving("t.md", "b.md"),
                    moving("c.md", "u.md"),
                    moving("d.md", "c.md"),
                    moving("u.md", "d.md"),
                ]
            ),
            PlanFault::content_cycle(vec![0, 2, 1])
        );

        let folding = MemoryVault::with(&[("a.md", "A"), ("b.md", "B")]).folding_case();
        assert_eq!(
            refused(
                &folding,
                vec![
                    moving("a.md", "A.md"),
                    moving("A.md", "t.md"),
                    moving("b.md", "A.md"),
                    moving("t.md", "b.md"),
                ]
            ),
            PlanFault::content_cycle(vec![1, 3, 2])
        );
    }

    /// Round trips, double swaps, post-exchange removals, create replacements,
    /// and self-moves are not content cycles.
    #[test]
    fn non_cyclic_exchanges_round_trips_and_replacements_resolve() {
        let one = MemoryVault::with(&[("a.md", "A")]);
        let two = MemoryVault::with(&[("a.md", "A"), ("b.md", "B")]);

        let back = planned(&one, vec![moving("a.md", "t.md"), moving("t.md", "a.md")]);
        assert!(back.unresolved.is_empty());
        assert_eq!(
            back.plan.transitions,
            vec![
                transition("a.md", present("A"), present("A")),
                transition("t.md", FileState::absent(), FileState::absent()),
            ]
        );

        let swap = [
            moving("a.md", "t.md"),
            moving("b.md", "a.md"),
            moving("t.md", "b.md"),
        ];
        let double_swap = planned(&two, [swap.clone(), swap].concat());
        assert!(double_swap.unresolved.is_empty());
        assert_eq!(
            double_swap.plan.transitions,
            vec![
                transition("a.md", present("A"), present("A")),
                transition("b.md", present("B"), present("B")),
                transition("t.md", FileState::absent(), FileState::absent()),
            ]
        );

        let back_over_create = planned(
            &one,
            vec![
                moving("a.md", "t.md"),
                creating("a.md", "new"),
                moving("a.md", "u.md"),
                moving("t.md", "a.md"),
            ],
        );
        assert!(back_over_create.unresolved.is_empty());
        assert_eq!(
            back_over_create.plan.transitions,
            vec![
                transition("a.md", present("A"), present("A")),
                transition("t.md", FileState::absent(), FileState::absent()),
                transition("u.md", FileState::absent(), present("new")),
            ]
        );

        let swap_then_delete = planned(
            &two,
            vec![
                moving("a.md", "t.md"),
                moving("b.md", "a.md"),
                moving("t.md", "b.md"),
                deleting("a.md"),
            ],
        );
        assert!(swap_then_delete.unresolved.is_empty());
        assert_eq!(
            swap_then_delete.plan.transitions,
            vec![
                transition("a.md", present("A"), FileState::absent()),
                transition("b.md", present("B"), present("A")),
                transition("t.md", FileState::absent(), FileState::absent()),
            ]
        );

        let move_and_create = planned(
            &two,
            vec![
                deleting("b.md"),
                moving("a.md", "b.md"),
                creating("a.md", "new"),
            ],
        );
        assert!(move_and_create.unresolved.is_empty());
        assert_eq!(
            move_and_create.plan.transitions,
            vec![
                transition("a.md", present("A"), present("new")),
                transition("b.md", present("B"), present("A")),
            ]
        );

        let self_move = planned(&one, vec![moving("a.md", "a.md")]);
        assert_eq!(self_move.unresolved.len(), 1);
        assert!(detail_of(&self_move, 0).contains("onto itself"));
        assert!(self_move.plan.transitions.is_empty());
    }

    /// Vacating and refilling chains order moves, creates, and removals in plan order.
    #[test]
    fn vacating_and_refilling_chains_order_moves_creates_and_removals() {
        let one = MemoryVault::with(&[("a.md", "A")]);
        let two = MemoryVault::with(&[("a.md", "A"), ("b.md", "B")]);

        // Move through an absent name waits for nothing.
        let through_absent = planned(&one, vec![moving("a.md", "b.md"), moving("b.md", "c.md")]);
        assert!(through_absent.unresolved.is_empty());
        assert_eq!(
            through_absent.plan.transitions,
            vec![
                transition("a.md", present("A"), FileState::absent()),
                transition("b.md", FileState::absent(), FileState::absent()),
                transition("c.md", FileState::absent(), present("A")),
            ]
        );
        assert!(
            planned(&one, vec![moving("a.md", "b.md"), deleting("b.md")])
                .unresolved
                .is_empty()
        );

        // Create at a vacated name runs after the move vacating it.
        let create_after_move_ops = vec![creating("a.md", "new"), moving("a.md", "b.md")];
        let create_after_move = planned(&one, create_after_move_ops.clone());
        assert!(create_after_move.unresolved.is_empty());
        assert_eq!(
            create_after_move.plan.operations,
            vec![
                create_after_move_ops[1].clone(),
                create_after_move_ops[0].clone()
            ]
        );
        assert_eq!(
            create_after_move.plan.transitions,
            vec![
                transition("a.md", present("A"), present("new")),
                transition("b.md", FileState::absent(), present("A")),
            ]
        );

        // Move away from a refilled name moves the arrived document.
        let relay_ops = vec![
            moving("b.md", "x.md"),
            moving("a.md", "b.md"),
            moving("b.md", "y.md"),
        ];
        let relay = planned(&two, relay_ops.clone());
        assert!(relay.unresolved.is_empty());
        assert_eq!(relay.plan.operations, relay_ops);
        assert_eq!(
            relay.plan.transitions,
            vec![
                transition("a.md", present("A"), FileState::absent()),
                transition("b.md", present("B"), FileState::absent()),
                transition("x.md", FileState::absent(), present("B")),
                transition("y.md", FileState::absent(), present("A")),
            ]
        );

        // Delete -> create -> delete leaves the file absent.
        let dcd_ops = vec![deleting("a.md"), creating("a.md", "new"), deleting("a.md")];
        let dcd = planned(&one, dcd_ops.clone());
        assert!(dcd.unresolved.is_empty());
        assert_eq!(dcd.plan.operations, dcd_ops);
        assert_eq!(
            dcd.plan.transitions,
            vec![transition("a.md", present("A"), FileState::absent())]
        );

        // Multiple vacaters pair with occupants in plan order.
        let pair_ops = vec![
            creating("a.md", "new"),
            moving("a.md", "b.md"),
            moving("a.md", "c.md"),
        ];
        let paired = planned(&MemoryVault::with(&[("a.md", "old")]), pair_ops.clone());
        assert!(paired.unresolved.is_empty());
        assert_eq!(
            paired.plan.operations,
            vec![
                pair_ops[1].clone(),
                pair_ops[0].clone(),
                pair_ops[2].clone()
            ]
        );
        assert_eq!(
            paired.plan.transitions,
            vec![
                transition("a.md", present("old"), FileState::absent()),
                transition("b.md", FileState::absent(), present("old")),
                transition("c.md", FileState::absent(), present("new")),
            ]
        );
    }

    /// Removing an empty name before its create fails, while removing an
    /// arrived document waits for a create gated by a requirement.
    #[test]
    fn absent_name_removals_reject_before_create_and_wait_for_required_arrivals() {
        let bad_ops = vec![deleting("e.md"), creating("e.md", "new")];
        let bad = planned(&MemoryVault::default(), bad_ops.clone());
        assert_eq!(unresolved_positions(&bad, &bad_ops), vec![0, 1]);
        assert!(bad.plan.transitions.is_empty());

        let wait_ops = vec![
            creating("e.md", "new").with_requires(vec![id("z")]),
            deleting("e.md"),
            creating("z.md", "z").with_id(id("z")),
        ];
        let wait = planned(&MemoryVault::default(), wait_ops.clone());
        assert!(wait.unresolved.is_empty());
        assert_eq!(
            wait.plan.transitions,
            vec![
                transition("e.md", FileState::absent(), FileState::absent()),
                transition("z.md", FileState::absent(), present("z")),
            ]
        );
    }

    /// Creates/moves onto folders or beneath existing, removed, or created documents fail.
    #[test]
    fn path_namespace_collisions_with_folders_and_documents_are_unresolved() {
        let folder_vault = MemoryVault::with(&[("a/x.md", "x"), ("b.md", "B")]);
        for op in [creating("a", "new"), moving("b.md", "a")] {
            let res = planned(&folder_vault, vec![op]);
            assert_eq!(res.unresolved.len(), 1);
            assert!(detail_of(&res, 0).contains("folder"));
        }

        let doc_vault = MemoryVault::with(&[("a.md", "A")]);
        let beneath = planned(&doc_vault, vec![creating("a.md/b.md", "new")]);
        assert_eq!(beneath.unresolved.len(), 1);
        assert!(detail_of(&beneath, 0).contains("beneath"));

        let del_ops = vec![deleting("a.md"), creating("a.md/b.md", "new")];
        let beneath_removed = planned(&doc_vault, del_ops.clone());
        assert_eq!(unresolved_positions(&beneath_removed, &del_ops), vec![1]);
        assert_eq!(
            beneath_removed.plan.transitions,
            vec![transition("a.md", present("A"), FileState::absent())]
        );

        for ops in [
            vec![creating("a.md", "A"), creating("a.md/b.md", "B")],
            vec![creating("a.md/b.md", "B"), creating("a.md", "A")],
        ] {
            let res = planned(&MemoryVault::default(), ops.clone());
            assert_eq!(res.unresolved.len(), 1, "{ops:?}");
        }
    }

    /// Case-only renames on folding roots produce two-spelling transitions and
    /// compose with subsequent edits and deletes.
    #[test]
    fn case_only_renames_compose_with_subsequent_edits_and_deletes() {
        let notes = MemoryVault::with(&[("Notes.md", "N")]).folding_case();
        let renamed = planned(&notes, vec![moving("Notes.md", "notes.md")]);
        assert!(renamed.unresolved.is_empty());
        assert_eq!(
            renamed.plan.transitions,
            vec![
                transition("Notes.md", present("N"), FileState::absent()),
                transition("notes.md", FileState::absent(), present("N")),
            ]
        );

        let edited = planned(
            &MemoryVault::with(&[("A.md", "x")]).folding_case(),
            vec![
                moving("A.md", "a.md"),
                Operation::new(OperationKind::str_replace(path("A.md"), "x", "y")),
            ],
        );
        assert!(edited.unresolved.is_empty());
        assert_eq!(
            edited.plan.transitions,
            vec![
                transition("A.md", present("x"), FileState::absent()),
                transition("a.md", FileState::absent(), present("y")),
            ]
        );

        let removed = planned(
            &notes,
            vec![moving("Notes.md", "notes.md"), deleting("notes.md")],
        );
        assert!(removed.unresolved.is_empty());
        assert_eq!(
            removed.plan.transitions,
            vec![
                transition("Notes.md", present("N"), FileState::absent()),
                transition("notes.md", FileState::absent(), FileState::absent()),
            ]
        );
    }

    /// Case-only renames chain into onward moves and rename-back round trips.
    #[test]
    fn case_only_renames_chain_into_moves_and_round_trips() {
        let notes = MemoryVault::with(&[("Notes.md", "N")]).folding_case();
        let onward = planned(
            &notes,
            vec![moving("Notes.md", "notes.md"), moving("notes.md", "b.md")],
        );
        assert!(onward.unresolved.is_empty());
        assert_eq!(
            onward.plan.transitions,
            vec![
                transition("Notes.md", present("N"), FileState::absent()),
                transition("b.md", FileState::absent(), present("N")),
                transition("notes.md", FileState::absent(), FileState::absent()),
            ]
        );

        let round_trip = planned(
            &notes,
            vec![
                moving("Notes.md", "notes.md"),
                moving("notes.md", "Notes.md"),
            ],
        );
        assert!(round_trip.unresolved.is_empty());
        assert_eq!(
            round_trip.plan.transitions,
            vec![
                transition("Notes.md", present("N"), present("N")),
                transition("notes.md", FileState::absent(), FileState::absent()),
            ]
        );
    }

    /// Case-folding roots equate document spellings into one target and reject
    /// conflicting creates, while case-sensitive roots keep them distinct.
    #[test]
    fn case_folding_vs_case_sensitive_document_identities() {
        let folding = MemoryVault::with(&[("A.md", "one two")]).folding_case();
        let merged = planned(
            &folding,
            vec![
                Operation::new(OperationKind::str_replace(path("A.md"), "one", "1")),
                Operation::new(OperationKind::str_replace(path("a.md"), "two", "2")),
            ],
        );
        assert!(merged.unresolved.is_empty());
        assert_eq!(
            merged.plan.transitions,
            vec![transition("A.md", present("one two"), present("1 2"))]
        );

        let clash = planned(&folding, vec![creating("a.md", "new")]);
        assert!(detail_of(&clash, 0).contains("a document stands"));

        let sensitive = MemoryVault::with(&[("A.md", "A"), ("a.md", "a")]);
        let del = planned(&sensitive, vec![deleting("a.md")]);
        assert_eq!(
            del.plan.transitions,
            vec![transition("a.md", present("a"), FileState::absent())]
        );
        let mv = planned(&sensitive, vec![moving("A.md", "a.md")]);
        assert!(detail_of(&mv, 0).contains("a document stands"));
    }

    /// Folder case changes (against standing or plan-made folders, directly or
    /// beneath a subfolder) are left unresolved on folding roots.
    #[test]
    fn folder_case_changes_on_folding_roots_are_left_unresolved() {
        let existing = MemoryVault::with(&[("Notes/a.md", "A")]).folding_case();
        for op in [
            moving("Notes/a.md", "notes/a.md"),
            creating("notes/b.md", "B"),
        ] {
            let res = planned(&existing, vec![op]);
            assert_eq!(res.unresolved.len(), 1);
            assert!(detail_of(&res, 0).contains("a folder's change of case is not planned"));
        }

        let plan_made = MemoryVault::with(&[("a.md", "A")]).folding_case();
        for second in [creating("dir/y.md", "Y"), moving("a.md", "dir/a.md")] {
            let res = planned(&plan_made, vec![creating("Dir/x.md", "X"), second]);
            assert_eq!(res.unresolved.len(), 1);
            assert!(detail_of(&res, 0).contains("a folder's change of case is not planned"));
            assert_eq!(
                res.plan.transitions,
                vec![transition("Dir/x.md", FileState::absent(), present("X"))]
            );
        }

        let nested = planned(
            &MemoryVault::with(&[]).folding_case(),
            vec![creating("D/x.md", "X"), creating("d/E/y.md", "Y")],
        );
        assert_eq!(nested.unresolved.len(), 1);
        assert!(detail_of(&nested, 0).contains("a folder's change of case is not planned"));
    }

    #[test]
    fn a_plan_over_a_tree_on_disk_reads_it_through_the_vault_s_own_descent() {
        use super::super::control::SchemaPlace;
        use super::super::view::TreeView;
        let scratch = norn_testkit::scratch::Scratch::new("planner-tree");
        #[allow(clippy::disallowed_methods)] // Harness scaffolding: the tree a case plans over.
        let place = |at: &str, content: &str| {
            let full = scratch.join(at);
            std::fs::create_dir_all(full.parent().expect("a parent")).expect("folders");
            std::fs::write(full, content).expect("a file");
        };
        place("inbox/a.md", "A");
        place("b.md", "B");
        place("folder/x.md", "X");
        let view = TreeView::open(scratch.root(), &Default::default(), &SchemaPlace::default())
            .expect("a vault");
        let operations = vec![
            moving("inbox/a.md", "archive/a.md"),
            Operation::new(OperationKind::str_replace(path("b.md"), "B", "b")),
            creating("b.md/c.md", "beneath a document"),
            creating("folder", "onto a folder"),
        ];
        // The move carries its document unread, so the store is derived
        // from the tree: its index vouches for the links it holds.
        let store = super::super::links::testing::TreeStore::over(scratch.root());
        let resolution = match super::resolve(
            authored(operations.clone()),
            root(),
            &BTreeSet::new(),
            &view,
            &store.index(),
        ) {
            Ok(resolution) => resolution,
            Err(failure) => panic!("the plan resolves: {failure:?}"),
        };
        assert_eq!(unresolved_positions(&resolution, &operations), vec![2, 3]);
        assert_eq!(
            resolution.plan.transitions,
            vec![
                transition("archive/a.md", FileState::absent(), present("A")),
                transition("b.md", present("B"), present("b")),
                transition("inbox/a.md", present("A"), FileState::absent()),
            ]
        );
        let folder = |text| norn_wire::FolderPath::new(text).expect("a legal folder path");
        assert_eq!(resolution.forecast.folders_made, vec![folder("archive")]);
        assert_eq!(resolution.forecast.folders_removed, vec![folder("inbox")]);
    }

    #[test]
    fn each_file_is_read_once_however_many_passes_planning_takes() {
        let vault = MemoryVault::with(&[("a.md", "A"), ("x.md", "X")]);
        let operations = vec![
            Operation::new(OperationKind::str_replace(path("x.md"), "missing", "y")),
            Operation::new(OperationKind::str_replace(path("a.md"), "A", "a")),
        ];
        let resolution = planned(&vault, operations);
        assert_eq!(resolution.unresolved.len(), 1);
        let reads = vault.reads.borrow();
        assert!(reads.values().all(|&count| count == 1), "{reads:?}");
    }
}
