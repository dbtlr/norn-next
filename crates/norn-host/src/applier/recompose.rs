//! Recomposition: the plan's operations run again from its before-states,
//! through the planner's own ordering and composition, and held to the
//! transitions the plan carries.
//!
//! **The plan carries no bytes it did not author**, so what the applier
//! publishes is composed again here, through the planner's own
//! [`dependencies`] and [`compose_writing`], the one path from operations to
//! transitions (invariant 4). A plan is sound only where that path, run over a
//! vault holding every target at its recorded before-state, gives back exactly
//! the plan's transitions: one per file, each with the same before- and
//! after-state, none missing and none added, every operation acting and every
//! author condition the operations carry held. Anything else — a transition
//! dropped, added, repeated or changed, an order the operations' requirements
//! do not allow — describes something the operations do not do, and publishing
//! it could write content no operation produced or remove a document no
//! operation removes. Such a plan's own shape is wrong: it is
//! `request/plan-invalid` with [`PlanFault::TransitionsDisagree`], naming every
//! file it disagrees at, never a refusal answered with a fresh plan, since no
//! target drifted and the caller's fix is to preview the operations again.
//!
//! **The order is the plan's recorded one, and it must be one the
//! dependencies allow.** Planning records its operations in the order they
//! compose, which is the dependencies' own order; run again over the recorded
//! operations and the before-states, the dependencies either give that same
//! order back or find the plan's shape wrong — a cycle of content or of
//! requirements, which is `request/plan-invalid` here as at planning.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_fs::{NormalizedPath, PathNormalizer};
use norn_wire::{
    AuthorCondition, DocumentPath, ExpectedField, FileState, IdentifiedOperations, PlanCondition,
    PlanFault, ResolvedPlan,
};

use super::observe::TargetState;
use crate::derivation::decodes;
use crate::planner::compose::{Composition, compose_writing, edits_in_place, touched};
use crate::planner::edit::{self, ListWrites};
use crate::planner::lineage::{Carried, Lineage};
use crate::planner::match_set;
use crate::planner::order::dependencies;
use crate::planner::resolve::PlanningFailure;
use crate::planner::view::identity_of;
use crate::planner::view::{Body, Entry, VaultView};

/// What running a plan's operations again from its before-states found.
pub(super) enum Recomposed {
    /// The operations do what the plan says, and this is what they compose.
    Sound(Composition),
    /// The plan's own shape is wrong: its operations', or its transitions
    /// disagree with them.
    Invalid(PlanFault),
}

/// Why the before-states a recomposition reads answered nothing.
#[derive(Debug)]
pub(super) enum Unread<E> {
    /// The vault could not be read.
    View(E),
    /// Composition asked for the bytes of a file the plan carries unread
    /// ([`Carried`]). The plan's one rule reads such a file streamed in
    /// planning and here alike, so composition never asks; one that did
    /// would read a body the apply promises not to hold, and is refused as
    /// the host's own fault rather than read.
    Carried(NormalizedPath),
}

impl<E: std::fmt::Display> std::fmt::Display for Unread<E> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unread::View(error) => error.fmt(formatter),
            Unread::Carried(file) => write!(
                formatter,
                "the recomposition asked for the bytes of `{}`, which the plan carries unread",
                file.as_path().display()
            ),
        }
    }
}

/// The fault of a plan whose transitions disagree with its operations at
/// `paths`.
pub(super) fn disagreement(paths: impl IntoIterator<Item = DocumentPath>) -> PlanFault {
    PlanFault::transitions_disagree(paths.into_iter().collect())
}

/// Run `plan`'s operations again over the before-state of every target, as
/// `states` observed them, and hold the result to the plan's transitions.
///
/// **A before-state this apply cannot see** — a target already holding its
/// change — is composed from bytes standing in for it. What the plan's moves
/// carry from one reaches only targets that landed, since a target that has
/// not landed and draws on one is drift (see [`super::observe`]), so the
/// stand-in reaches nothing published; such a landed target's after-state is
/// the one the vault already holds, and is not recomposed. An edit the
/// stand-in does not let act is one whose target already holds its change.
///
/// **A target already holding its after-state is landed, whoever wrote it**.
/// So a plan whose after-states were edited by hand
/// to what the vault already holds is not caught here: every target is
/// judged landed, nothing is recomposed against those after-states, and the
/// plan answers applied with every target found, writing nothing. A target
/// whose after-state equals its before-state is the exception: its held bytes
/// are its before-bytes, so it is recomposed from them, and an operation that
/// would change it refuses the plan.
///
/// **A plan resolved by a build that respelled whole lists stands as it was
/// previewed.** Its after-states record lists written so
/// ([`ListWrites::Whole`]). Where composing the lists by their items does not
/// give the plan's transitions, the operations are composed once more that
/// way and held to the same transitions, so such a plan lands exactly the
/// bytes it recorded, and a plan disagreeing with both is refused.
pub(super) fn recompose<V: VaultView>(
    plan: &ResolvedPlan,
    states: &[TargetState],
    lineage: &Lineage,
    view: &V,
) -> Result<Recomposed, Unread<V::Error>> {
    let before = BeforeStates::over(plan, states, lineage, view);
    let count = plan.operations.len();
    let dependencies = match dependencies(&plan.operations, &BTreeSet::new(), &before) {
        Ok(dependencies) => dependencies,
        Err(PlanningFailure::Fault(fault)) => return Ok(Recomposed::Invalid(fault)),
        Err(PlanningFailure::View(error)) => return Err(error),
    };
    let recorded: Vec<usize> = (0..count).collect();
    let allowed = dependencies.order(|_| true);
    if allowed != recorded {
        // Composing in an order the operations cannot run in says nothing
        // about them, so the files the misplaced operations touch are named
        // and nothing is composed.
        let misplaced = recorded
            .iter()
            .zip(&allowed)
            .filter(|(recorded, allowed)| recorded != allowed)
            .flat_map(|(&recorded, &allowed)| [recorded, allowed])
            .flat_map(|position| touched(&plan.operations[position]).cloned());
        return Ok(Recomposed::Invalid(disagreement(misplaced)));
    }
    if let Some(cycle) = lineage.content_cycle() {
        return Ok(Recomposed::Invalid(PlanFault::content_cycle(cycle)));
    }
    let recomposed = recompose_writing(ListWrites::Items, plan, states, lineage, &before)?;
    let writes_lists = || {
        plan.operations
            .iter()
            .any(|operation| edit::writes_a_list(&operation.kind))
    };
    if matches!(recomposed, Recomposed::Invalid(_))
        && writes_lists()
        && let sound @ Recomposed::Sound(_) =
            recompose_writing(ListWrites::Whole, plan, states, lineage, &before)?
    {
        return Ok(sound);
    }
    Ok(recomposed)
}

/// Compose `plan`'s operations in their recorded order over `before`, every
/// list written as `lists` says, and hold the result to the plan's
/// transitions and conditions.
fn recompose_writing<V: VaultView>(
    lists: ListWrites,
    plan: &ResolvedPlan,
    states: &[TargetState],
    lineage: &Lineage,
    before: &BeforeStates<'_, V>,
) -> Result<Recomposed, Unread<V::Error>> {
    let recorded: Vec<usize> = (0..plan.operations.len()).collect();
    let composition = compose_writing(&plan.operations, &recorded, before, lists)?;
    let unseen = |file: &NormalizedPath| before.unseen.contains(file);
    let mut disagreeing: Vec<DocumentPath> = Vec::new();
    // An operation that does not act refuses the plan whatever files it
    // names: one naming none would otherwise add nothing here and be dropped
    // while the rest landed.
    let mut inactive = false;
    for unresolvable in &composition.unresolvable {
        let operation = &plan.operations[unresolvable.position];
        let stood_in = edits_in_place(&operation.kind)
            && lineage.edited(unresolvable.position).is_some_and(unseen);
        if !stood_in {
            inactive = true;
            disagreeing.extend(touched(operation).cloned());
        }
    }
    disagreeing.extend(transitions_differ(
        plan,
        states,
        lineage,
        &composition,
        before,
    ));
    disagreeing.extend(conditions_differ(plan, &composition, before)?);
    if inactive || !disagreeing.is_empty() {
        return Ok(Recomposed::Invalid(disagreement(disagreeing)));
    }
    Ok(Recomposed::Sound(composition))
}

/// Every file whose transition is not the composed one: named by more than
/// one transition, written by the operations with no transition, carried
/// with none of the operations writing it, or at another before- or
/// after-state than the operations give it.
fn transitions_differ<V>(
    plan: &ResolvedPlan,
    states: &[TargetState],
    lineage: &Lineage,
    composition: &Composition,
    before: &BeforeStates<'_, V>,
) -> Vec<DocumentPath> {
    let mut differing = Vec::new();
    let mut carried = BTreeMap::new();
    for (index, transition) in plan.transitions.iter().enumerate() {
        if carried.insert(&transition.path, index).is_some() {
            differing.push(transition.path.clone());
        }
    }
    differing.extend(
        composition
            .targets
            .keys()
            .filter(|path| !carried.contains_key(path))
            .cloned(),
    );
    for (path, &index) in &carried {
        let transition = &plan.transitions[index];
        let Some(composed) = composition.targets.get(*path) else {
            differing.push((*path).clone());
            continue;
        };
        if composed.before != transition.before {
            differing.push((*path).clone());
            continue;
        }
        if composed.after.state() == transition.after {
            continue;
        }
        #[cfg(feature = "induced-failure")]
        if unchecked::recomposition() {
            continue;
        }
        let drawn_from_unseen = lineage
            .source(&before.identities[index])
            .is_some_and(|source| before.unseen.contains(&source.from));
        if !(states[index].partly_landed() && drawn_from_unseen) {
            differing.push((*path).clone());
        }
    }
    differing
}

/// **The adequacy seam over the after-state check**, behind
/// `induced-failure` and absent from a build without it.
///
/// A suite that wants to show a refusal is [`transitions_differ`]'s
/// comparison of a recomposed result with its transition's after-state, and
/// no other check's, applies the same plan once with the comparison on and
/// once with it off: off, the bytes the operations compose land whatever the
/// transition records. A process switches it off by carrying
/// [`unchecked::UNCHECKED_RECOMPOSITION`] in its environment, read once.
#[cfg(feature = "induced-failure")]
pub(super) mod unchecked {
    use std::sync::OnceLock;

    /// The environment variable that switches the comparison off.
    pub(in crate::applier) const UNCHECKED_RECOMPOSITION: &str =
        "NORN_HOST_UNCHECKED_RECOMPOSITION";

    /// Whether this process was started with the comparison switched off.
    pub(super) fn recomposition() -> bool {
        static UNCHECKED: OnceLock<bool> = OnceLock::new();
        *UNCHECKED.get_or_init(|| std::env::var_os(UNCHECKED_RECOMPOSITION).is_some())
    }
}

/// Every file an author condition the operations carry names that the plan
/// does not check it at: a condition on a file the plan writes is that
/// file's before-state, and one on any other file travels as a plan
/// condition.
///
/// **An expected value is judged on the bytes its check stands for.** On a
/// file the plan writes, the recorded before-state must hold the expected
/// value, judged on the bytes the target holds there — unless this apply
/// cannot see them, a target already holding its change, which is landed
/// whatever it held. On any other file a plan condition must name the file,
/// and where the file holds the content that condition names — which every
/// file does here, since a failed condition refused before recomposition —
/// that content must hold the expected value. Either way a plan whose
/// recorded state does not hold its own operation's expectation is not what
/// its operations do.
fn conditions_differ<V: VaultView>(
    plan: &ResolvedPlan,
    composition: &Composition,
    before: &BeforeStates<'_, V>,
) -> Result<Vec<DocumentPath>, Unread<V::Error>> {
    let normalizer = before.normalizer();
    let carried: Vec<(NormalizedPath, &norn_wire::ContentHash)> = plan
        .conditions
        .iter()
        .filter_map(|condition| match condition {
            PlanCondition::ContentHash { path, hash } => {
                Some((identity_of(normalizer, path), hash))
            }
            // A link entry, and an address resolution, say how a link
            // resolves, not what a file holds, so no author condition is
            // carried by either.
            PlanCondition::LinkResolution { .. }
            | PlanCondition::AddressResolution { .. }
            | PlanCondition::MatchSet { .. } => None,
        })
        .collect();
    let carries = |file: &NormalizedPath, hash: Option<&norn_wire::ContentHash>| {
        carried.iter().any(|(condition, carried)| {
            condition == file && hash.is_none_or(|hash| *carried == hash)
        })
    };
    let sets: BTreeSet<String> = plan
        .conditions
        .iter()
        .filter(|condition| match_set::is_match_set(condition))
        .map(match_set::key)
        .collect();
    let identified = IdentifiedOperations::of(&plan.operations);
    let mut differing = Vec::new();
    for operation in &plan.operations {
        for condition in &operation.conditions {
            let held = match condition {
                AuthorCondition::ContentHash { path, hash } => {
                    let file = identity_of(normalizer, path);
                    match composition.before(&file) {
                        Some(before) => before.hash() == Some(hash),
                        None => carries(&file, Some(hash)),
                    }
                }
                AuthorCondition::ExpectedValue {
                    path,
                    field,
                    expect,
                } => {
                    let file = identity_of(normalizer, path);
                    expectation_held(&file, path, field, expect, composition, before, &carries)?
                }
                AuthorCondition::MatchSet { .. } => {
                    match_set::recorded(condition, operation, &identified)
                        .is_some_and(|recorded| sets.contains(&match_set::key(&recorded)))
                }
            };
            if !held {
                match condition_path(condition) {
                    Some(path) => differing.push(path.clone()),
                    // A match set is about no one file, so the files of the
                    // operation carrying it are named.
                    None => differing.extend(touched(operation).cloned()),
                }
            }
        }
    }
    Ok(differing)
}

/// Whether the expected value on `file` holds where the plan checks it: on
/// the recorded before-state of a file the plan writes, and on the content a
/// plan condition names for any other file (see [`conditions_differ`]).
fn expectation_held<V: VaultView>(
    file: &NormalizedPath,
    path: &DocumentPath,
    field: &str,
    expect: &ExpectedField,
    composition: &Composition,
    before: &BeforeStates<'_, V>,
    carries: &impl Fn(&NormalizedPath, Option<&norn_wire::ContentHash>) -> bool,
) -> Result<bool, Unread<V::Error>> {
    let written = composition.before(file).is_some();
    if written && before.unseen.contains(file) {
        return Ok(true);
    }
    if !written && !carries(file, None) {
        return Ok(false);
    }
    Ok(match before.entry(file)? {
        Entry::Document {
            hash,
            body: Body::Held(bytes),
            ..
        } if written || carries(file, Some(&hash)) => {
            edit::expectation_unmet(path, &bytes, field, expect).is_none()
        }
        // A carried condition the file does not meet refused before
        // recomposition, so it is not judged again here.
        _ => !written,
    })
}

/// The file an author condition names, or `None` for a match set, which
/// names what documents are selected by.
fn condition_path(condition: &AuthorCondition) -> Option<&DocumentPath> {
    match condition {
        AuthorCondition::ContentHash { path, .. } | AuthorCondition::ExpectedValue { path, .. } => {
            Some(path)
        }
        AuthorCondition::MatchSet { .. } => None,
    }
}

/// The vault as it stood before the plan, where the plan touches it, and the
/// vault as it stands everywhere else.
///
/// **A target reads as its recorded before-state**: absent where the plan
/// found nothing, and a document with the before-state's hash where it found
/// one — holding the bytes the target still holds where it holds that
/// before-state, and the stand-in where this apply cannot see them, which
/// decodes as a document exactly where the before-state says the bytes did
/// ([`stand_in`]). Read from the bytes a target holds, the before-state
/// composed is compared with the recorded one, flag and all, which is where
/// a before-state's record of whether those bytes decode is judged. A place
/// the vault reads no documents at never reaches here: observing refuses a
/// target named at one, and any other name an operation carries is read from
/// the vault as it stands, which reads it as what it is.
///
/// **A file the plan carries reads only streamed** ([`Carried`]): a document
/// with the before-state's hash and decode verdict, seen or not, which
/// composition carries unread whatever body it is handed. Composition asks
/// for such a file whole nowhere — the plan's one rule reads it streamed in
/// planning and here alike — so a whole read of one is refused
/// ([`Unread::Carried`]), never answered from the vault.
struct BeforeStates<'a, V> {
    view: &'a V,
    plan: &'a ResolvedPlan,
    states: &'a [TargetState],
    by_identity: BTreeMap<NormalizedPath, Vec<usize>>,
    /// Each transition's identity, by index.
    identities: Vec<NormalizedPath>,
    /// Every target whose before-state this apply cannot see.
    unseen: BTreeSet<NormalizedPath>,
    /// The files the plan carries byte for byte.
    carried: Carried,
}

impl<'a, V: VaultView> BeforeStates<'a, V> {
    fn over(
        plan: &'a ResolvedPlan,
        states: &'a [TargetState],
        lineage: &Lineage,
        view: &'a V,
    ) -> Self {
        let identities: Vec<NormalizedPath> = plan
            .transitions
            .iter()
            .map(|transition| identity_of(view.normalizer(), &transition.path))
            .collect();
        let mut by_identity: BTreeMap<NormalizedPath, Vec<usize>> = BTreeMap::new();
        let mut unseen = BTreeSet::new();
        for (index, identity) in identities.iter().enumerate() {
            if states[index].before_unseen(&plan.transitions[index]) {
                unseen.insert(identity.clone());
            }
            by_identity.entry(identity.clone()).or_default().push(index);
        }
        BeforeStates {
            view,
            plan,
            states,
            by_identity,
            identities,
            unseen,
            carried: Carried::of(&plan.operations, lineage, view.normalizer()),
        }
    }
}

impl<V: VaultView> BeforeStates<'_, V> {
    /// What the target at `path` held at its recorded before-state, or
    /// `None` where no transition of the plan is at `path`: held as it was
    /// observed, and for a target this apply cannot see, carried unread
    /// where its content is carried and as the stand-in otherwise.
    fn recorded(&self, path: &NormalizedPath) -> Option<Entry> {
        let indices = self.by_identity.get(path)?;
        // A case-only rename's identity has two transitions: the document
        // stood at the one whose before-state is present.
        let index = indices
            .iter()
            .copied()
            .find(|&index| self.plan.transitions[index].before != FileState::absent())
            .unwrap_or(indices[0]);
        let transition = &self.plan.transitions[index];
        let FileState::Present { hash, quarantined } = &transition.before else {
            return Some(Entry::Absent {
                at: transition.path.clone(),
            });
        };
        let body = match &self.states[index] {
            TargetState::AtBefore(Some(body)) => body.clone(),
            TargetState::Landed(Some(body))
                if transition.after.same_content(&transition.before) =>
            {
                body.clone()
            }
            _ if self.carried.carries(path) => Body::Streamed {
                decodes: !*quarantined,
            },
            _ => Body::Held(stand_in(*quarantined)),
        };
        Some(Entry::Document {
            at: transition.path.clone(),
            hash: hash.clone(),
            body,
        })
    }
}

impl<V: VaultView> VaultView for BeforeStates<'_, V> {
    type Error = Unread<V::Error>;

    fn normalizer(&self) -> &PathNormalizer {
        self.view.normalizer()
    }

    fn entry(&self, path: &NormalizedPath) -> Result<Entry, Unread<V::Error>> {
        let carried = self.carried.carries(path);
        debug_assert!(
            !carried,
            "composition asked for `{}` whole, which the plan carries unread",
            path.as_path().display()
        );
        if carried {
            return Err(Unread::Carried(path.clone()));
        }
        match self.recorded(path) {
            Some(entry) => Ok(entry),
            None => self.view.entry(path).map_err(Unread::View),
        }
    }

    fn streamed_entry(&self, path: &NormalizedPath) -> Result<Entry, Unread<V::Error>> {
        match self.recorded(path) {
            Some(entry) => Ok(entry),
            None => self.view.streamed_entry(path).map_err(Unread::View),
        }
    }

    /// A control target reads as its recorded before-state, as a document
    /// target does; any other control file as the vault holds it.
    fn control_entry(&self, path: &NormalizedPath) -> Result<Entry, Unread<V::Error>> {
        match self.recorded(path) {
            Some(entry) => Ok(entry),
            None => self.view.control_entry(path).map_err(Unread::View),
        }
    }

    fn folder_stands(&self, folder: &NormalizedPath) -> Result<bool, Unread<V::Error>> {
        self.view.folder_stands(folder).map_err(Unread::View)
    }

    fn visit_folder_names(
        &self,
        folder: &NormalizedPath,
        visit: &mut dyn FnMut(&std::ffi::OsStr) -> std::ops::ControlFlow<()>,
    ) -> Result<bool, Unread<V::Error>> {
        self.view
            .visit_folder_names(folder, visit)
            .map_err(Unread::View)
    }

    fn visit_root_names(
        &self,
        visit: &mut dyn FnMut(&std::ffi::OsStr) -> std::ops::ControlFlow<()>,
    ) -> Result<(), Unread<V::Error>> {
        self.view.visit_root_names(visit).map_err(Unread::View)
    }

    fn folder_contents(
        &self,
        folder: &NormalizedPath,
    ) -> Result<Option<crate::planner::view::FolderContents>, Unread<V::Error>> {
        self.view.folder_contents(folder).map_err(Unread::View)
    }
}

/// The bytes standing in for a before-state this apply cannot see, which
/// decode as a vault document by the derivation's one rule ([`decodes`])
/// exactly where the plan records that the bytes they stand in for do
/// (`quarantined`): the before-state composed from them is then the
/// recorded one, flag and all, which is all an apply can know of bytes that
/// are gone. Nothing else composed from them is published or compared; the
/// one other thing read from them is a landed holder's skip advisories,
/// which they leave empty, decoding or not.
fn stand_in(quarantined: bool) -> Arc<[u8]> {
    let bytes: Arc<[u8]> = if quarantined {
        Arc::from(&b"\xff"[..])
    } else {
        Arc::from(&b""[..])
    };
    debug_assert_eq!(decodes(&bytes), !quarantined);
    bytes
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use norn_wire::{
        AuthoredPlan, DocumentPath, FileState, Operation, OperationKind, ResolvedPlan,
        RootIdentity, Transition, VaultAddress, VaultName,
    };

    use norn_wire::PlanFault;

    use super::super::observe::{observe, recorded_lineage, units};
    use super::{Recomposed, recompose};
    use crate::planner::compose::content_hash;
    use crate::planner::links::testing::resolve_over_files as resolve;
    use crate::planner::view::VaultView;
    use crate::planner::view::memory::MemoryVault;

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).expect("a legal document path")
    }

    fn vault_name() -> VaultAddress {
        VaultAddress::name(VaultName::new("notes").expect("a legal vault name"))
    }

    fn root() -> RootIdentity {
        RootIdentity::from_device_and_inode(1, 2)
    }

    fn recomposed(plan: &ResolvedPlan, vault: &MemoryVault) -> Recomposed {
        let units = units(plan, VaultView::normalizer(vault));
        let (states, _) = observe(plan, &units, vault).expect("an infallible view");
        let lineage = recorded_lineage(plan, VaultView::normalizer(vault));
        recompose(plan, &states, &lineage, vault).expect("an infallible view")
    }

    /// On a root that folds case, two transitions sharing one identity are
    /// sound only when the operations make that case-only rename; a pair
    /// beside a removal is refused.
    #[test]
    fn case_only_rename_recomposition_accepts_resolved_rename_and_refuses_pair_beside_removal() {
        let vault = MemoryVault::with(&[("Note.md", "note")]).folding_case();
        let hash = FileState::present(content_hash(b"note"));
        let bad = ResolvedPlan::new(
            vault_name(),
            root(),
            vec![Operation::new(OperationKind::delete_document(path(
                "Note.md",
            )))],
            vec![
                Transition::new(path("Note.md"), hash.clone(), FileState::absent()),
                Transition::new(path("note.md"), FileState::absent(), hash),
            ],
            Vec::new(),
        );
        match recomposed(&bad, &vault) {
            Recomposed::Invalid(PlanFault::TransitionsDisagree { paths, .. }) => {
                assert_eq!(paths, vec![path("note.md")]);
            }
            _ => panic!("the plan's transitions disagree with its operations"),
        }

        let vault = MemoryVault::with(&[("Note.md", "note draft")]).folding_case();
        let authored = AuthoredPlan::new(
            vault_name(),
            vec![
                Operation::new(OperationKind::str_replace(
                    path("Note.md"),
                    "draft",
                    "final",
                )),
                Operation::new(OperationKind::move_document(
                    path("Note.md"),
                    path("note.md"),
                )),
            ],
        );
        let plan = resolve(authored, root(), &BTreeSet::new(), &vault)
            .expect("the plan resolves")
            .plan;
        assert_eq!(plan.transitions.len(), 2);
        assert!(matches!(recomposed(&plan, &vault), Recomposed::Sound(_)));
    }
}
