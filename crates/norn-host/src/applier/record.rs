//! What the vault's audit history is told of an apply (`docs/audit.md`): the
//! change as planned, how it ended, and the text of each target where the
//! history stores text.
//!
//! **A transition is not yet a target of a record.** A plan names what each
//! path holds before and after, so a move is two transitions there. A record
//! has one entry for each file, and a moved file's entry carries both paths
//! and the hash of each end. [`PlannedChange`] keeps which transitions each
//! entry came from, so what publication reports by transition is read back by
//! entry.
//!
//! **Every ending is mapped here and nowhere else**: [`unpublished`] for an
//! apply that wrote nothing and [`published`] for one that began to publish.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use norn_fs::{ExclusionSpec, Opened, PathNormalizer, ShadowHome};
use norn_store::audit::{
    Cause, CauseKind, ChangeKind, DurableRefusal, Observed, Outcome, PendingRecord, Target,
    TargetResult, TargetText, Unwritten,
};
use norn_wire::{
    AuditDetail, ContentHash, ControlFile, DocumentPath, FolderPath, OperationKind, PlanCondition,
    RefusedCheck, ResolvedPlan, RootIdentity, SkipReason, TargetResult as Landed,
};

use super::observe::{Unit, recorded_lineage, transition_index, units};
use super::place::Ground;
use super::publish::{Progress, Stopped};
use super::stage::{Held, Seen, StagedTarget, staged_path};
use super::{ApplyOutcome, folder_paths};
use crate::planner::control::{SchemaPlace, role_at};
use crate::planner::lineage::Lineage;
use crate::planner::view::{Barrier, Entry, TreeView, VaultView, identity_of, wire_hash};
use crate::production::is_markdown;

/// The text of an entry, asked by its place in [`PlannedChange::targets`].
pub(crate) type TextOf<'a> = &'a mut dyn FnMut(usize) -> TargetText;

/// Where an apply is recorded: the vault's audit history, as the applier is
/// handed its own-write ledger.
///
/// **No record, no write.** The applier publishes nothing until
/// [`ChangeRecorder::begin`] has answered that the change is on the disk, and
/// no flag of a plan reaches this.
pub(crate) trait ChangeRecorder {
    /// How much this change's record stores.
    fn detail(&self) -> AuditDetail;

    /// Save `change` as pending, on the disk when this answers. `text` is
    /// given where [`ChangeRecorder::detail`] asks for it.
    fn begin(&self, change: &PlannedChange, text: Option<TextOf<'_>>)
    -> Result<(), DurableRefusal>;

    /// Save how the change begun last ended. A history that cannot take it is
    /// the recorder's to remember: the files are as `ending` says either way.
    fn finish(&self, ending: ChangeEnding);

    /// Save a change that stopped before it was begun, where that can be
    /// saved.
    fn stopped(&self, change: &PlannedChange, why: Unwritten, cause: &Cause);
}

/// One plan, as its record says it.
#[derive(Debug)]
pub(crate) struct PlannedChange {
    pub(crate) forced: bool,
    /// The root it was applied under.
    pub(crate) root: RootIdentity,
    /// How many findings a repair skipped, by reason.
    pub(crate) skipped: Vec<(SkipReason, u64)>,
    pub(crate) targets: Vec<Target>,
    /// Where each of `targets` came from in the plan, in the same order.
    from: Vec<Origin>,
    schema: SchemaFile,
}

/// The file a schema write lands at, which a plan names by its role.
#[derive(Debug)]
enum SchemaFile {
    /// At this vault path.
    Within(DocumentPath),
    /// Outside the vault, at this absolute path.
    Outside(PathBuf),
    /// Nowhere a write can land, so no record of one that did names it.
    Nowhere,
}

impl SchemaFile {
    fn at(place: &SchemaPlace) -> Self {
        match place {
            SchemaPlace::InVault(relative) => {
                let names: Vec<_> = relative
                    .components()
                    .filter(|part| *part != Component::CurDir)
                    .filter_map(|part| part.as_os_str().to_str())
                    .collect();
                DocumentPath::new(names.join("/")).map_or(SchemaFile::Nowhere, SchemaFile::Within)
            }
            SchemaPlace::Outside { folder, name, .. } => SchemaFile::Outside(folder.join(name)),
            SchemaPlace::NoFile(_) => SchemaFile::Nowhere,
        }
    }

    /// The vault path of the file that `path` names, and where that file is
    /// if it is outside the vault.
    fn named(&self, path: &DocumentPath) -> (DocumentPath, Option<PathBuf>) {
        let schema = role_at(path.as_str()) == Some(ControlFile::Schema);
        match self {
            SchemaFile::Within(file) if schema => (file.clone(), None),
            SchemaFile::Outside(file) if schema => (path.clone(), Some(file.clone())),
            _ => (path.clone(), None),
        }
    }
}

/// The transitions one entry of a record came from, by index.
#[derive(Clone, Copy, Debug, Default)]
struct Origin {
    /// The one that puts the entry's content at its path.
    puts: Option<usize>,
    /// The one that takes a file away: a delete's, or a moved file's from its
    /// earlier path.
    takes: Option<usize>,
}

/// How a change that was begun ended.
#[derive(Clone, Debug)]
pub(crate) struct ChangeEnding {
    pub(crate) outcome: Outcome,
    pub(crate) cause: Option<Cause>,
    pub(crate) results: Vec<TargetResult>,
    pub(crate) folders_made: Vec<FolderPath>,
    pub(crate) folders_removed: Vec<FolderPath>,
}

impl PlannedChange {
    /// `plan` as its record says it, applied under `root`.
    ///
    /// Without the vault's `normalizer`, which only a vault that cannot be
    /// opened leaves out, a move is told as the two changes the plan names.
    ///
    /// `schema` is where a schema write lands: the record names the file that
    /// was written, where the plan names its role.
    pub(super) fn of(
        plan: &ResolvedPlan,
        normalizer: Option<&PathNormalizer>,
        root: RootIdentity,
        schema: &SchemaPlace,
    ) -> Self {
        let mut change = PlannedChange {
            forced: plan.force,
            root,
            skipped: skipped(plan),
            targets: Vec::new(),
            from: Vec::new(),
            schema: SchemaFile::at(schema),
        };
        let moves = normalizer.map(|normalizer| Moves::of(plan, normalizer));
        for index in 0..plan.transitions.len() {
            change.take_in(plan, index, moves.as_ref());
        }
        let named = named_fields(plan);
        for target in &mut change.targets {
            let at = [target.earlier_path.as_ref(), Some(&target.path)];
            for path in at.into_iter().flatten() {
                for field in named.get(path).into_iter().flatten() {
                    if !target.fields.contains(field) {
                        target.fields.push(field.clone());
                    }
                }
            }
            (target.path, target.outside) = change.schema.named(&target.path);
        }
        change
    }

    /// Add the entry the transition at `index` makes, if it makes one.
    fn take_in(&mut self, plan: &ResolvedPlan, index: usize, moves: Option<&Moves<'_>>) {
        let transition = &plan.transitions[index];
        let (before, after) = (transition.before.hash(), transition.after.hash());
        if let Some(source) = moves.and_then(|moves| moves.source_of(plan, index)) {
            let earlier = &plan.transitions[source];
            self.targets.push(Target {
                path: transition.path.clone(),
                outside: None,
                earlier_path: Some(earlier.path.clone()),
                change: ChangeKind::Move,
                fields: Vec::new(),
                before: earlier.before.hash().cloned(),
                after: after.cloned(),
            });
            self.from.push(Origin {
                puts: Some(index),
                takes: Some(source),
            });
        }
        let departed = moves.is_some_and(|moves| moves.departs(plan, index));
        let arrived = self
            .from
            .last()
            .is_some_and(|from| from.puts == Some(index));
        let (change, from) = match (before, after) {
            // A name the plan only passes through, which nothing changes.
            (None, None) => return,
            // The file a move takes from here is its destination's entry.
            (Some(_), None) if departed => return,
            // What stood here and no move took is gone under what arrived.
            (Some(_), _) if arrived && !departed => (ChangeKind::Delete, (None, Some(index))),
            _ if arrived => return,
            (Some(_), None) => (ChangeKind::Delete, (None, Some(index))),
            (None, Some(_)) => (ChangeKind::Create, (Some(index), None)),
            // What stood here is the moved file's, and stands in its entry.
            (Some(_), Some(_)) if departed => (ChangeKind::Create, (Some(index), None)),
            (Some(_), Some(_)) => (ChangeKind::Edit, (Some(index), None)),
        };
        self.targets.push(Target {
            path: transition.path.clone(),
            outside: None,
            earlier_path: None,
            change,
            fields: Vec::new(),
            before: before.filter(|_| change != ChangeKind::Create).cloned(),
            after: after.filter(|_| change != ChangeKind::Delete).cloned(),
        });
        self.from.push(Origin {
            puts: from.0,
            takes: from.1,
        });
    }

    /// Say the fields each written document's own bytes changed, where they
    /// were seen, in place of the ones the plan's operations name.
    pub(super) fn changing(&mut self, fields: &BTreeMap<usize, Vec<String>>) {
        for (target, from) in self.targets.iter_mut().zip(&self.from) {
            if let Some(changed) = from.puts.and_then(|index| fields.get(&index)) {
                target.fields.clone_from(changed);
            }
        }
    }

    /// The ending of a change that wrote nothing, for `why`.
    pub(super) fn unwritten(&self, why: Unwritten, cause: Cause) -> ChangeEnding {
        ChangeEnding {
            outcome: match why {
                Unwritten::Refused => Outcome::Refused,
                Unwritten::Failed => Outcome::Failed,
            },
            cause: Some(self.naming_files(cause)),
            results: vec![TargetResult::NotWritten; self.targets.len()],
            folders_made: Vec::new(),
            folders_removed: Vec::new(),
        }
    }

    /// `cause` naming the file it was met at, as the entries do.
    pub(super) fn naming_files(&self, mut cause: Cause) -> Cause {
        cause.path = cause.path.map(|path| self.schema.named(&path).0);
        cause
    }

    /// What each entry came to, given what each transition that landed did,
    /// and every earlier path of a moved file that still stands.
    fn results(&self, progress: &Progress) -> (Vec<TargetResult>, Vec<DocumentPath>) {
        let mut landed: BTreeMap<usize, Landed> = BTreeMap::new();
        for &(index, result) in &progress.results {
            landed.entry(index).or_insert(result);
        }
        let came_to = |index: Option<usize>| index.and_then(|index| landed.get(&index).copied());
        let mut left = Vec::new();
        let results = self
            .targets
            .iter()
            .zip(&self.from)
            .map(|(target, from)| {
                let (put, taken) = (came_to(from.puts), came_to(from.takes));
                // A case-only rename cut short between its two steps wrote
                // the new content under the old spelling.
                let halfway = progress.halfway.is_some() && progress.halfway == from.takes;
                if target.change == ChangeKind::Move
                    && taken.is_none()
                    && (put.is_some() || halfway)
                {
                    left.extend(target.earlier_path.clone());
                }
                match if from.puts.is_some() { put } else { taken } {
                    _ if halfway => TargetResult::Wrote,
                    None => TargetResult::NotWritten,
                    Some(_) if put == Some(Landed::Wrote) || taken == Some(Landed::Wrote) => {
                        TargetResult::Wrote
                    }
                    Some(_) => TargetResult::Already,
                }
            })
            .collect();
        (results, left)
    }
}

/// How an apply that wrote nothing ended, or `None` where it published or was
/// never recorded: its ending is [`published`]'s, or there is no record.
pub(super) fn unpublished(outcome: &ApplyOutcome) -> Option<(Unwritten, Cause)> {
    Some(match outcome {
        ApplyOutcome::Applied(_)
        | ApplyOutcome::Interrupted(_)
        | ApplyOutcome::Unapproved(_)
        | ApplyOutcome::Unrecorded { .. } => return None,
        ApplyOutcome::Refused(refused) => (Unwritten::Refused, refused_by(&refused.checks)),
        ApplyOutcome::Invalid(_) => (Unwritten::Refused, Cause::of(CauseKind::PlanInvalid)),
        ApplyOutcome::RootChanged { .. } => (Unwritten::Refused, Cause::of(CauseKind::RootChanged)),
        ApplyOutcome::StoodDown => (Unwritten::Failed, Cause::of(CauseKind::Stopped)),
        ApplyOutcome::WriteFailed { .. } | ApplyOutcome::Unread { .. } => {
            (Unwritten::Failed, Cause::of(CauseKind::Io))
        }
    })
}

/// How a publication that ran as far as `progress` ended.
///
/// | It stopped | It had written | Outcome |
/// |---|---|---|
/// | no | a target | `complete` |
/// | no | no target | `unchanged` |
/// | yes | a target | `interrupted` |
/// | at another writer's change or a new root | no target | `refused` |
/// | on the machine | no target | `failed` |
pub(super) fn published(
    change: &PlannedChange,
    progress: &Progress,
    stopped: Option<&Stopped>,
) -> ChangeEnding {
    let (results, left) = change.results(progress);
    let ended = stopped.map(|stopped| match stopped {
        Stopped::ForeignEdit { path, .. } => (
            Outcome::Refused,
            Cause::of(CauseKind::ForeignEdit).at(path.clone()),
        ),
        Stopped::NameTaken { path } => (
            Outcome::Refused,
            Cause::of(CauseKind::NameTaken).at(path.clone()),
        ),
        Stopped::RootReplaced => (Outcome::Refused, Cause::of(CauseKind::RootChanged)),
        Stopped::Io(_) => (Outcome::Failed, Cause::of(CauseKind::Io)),
    });
    let (outcome, cause) = match (ended, progress.published) {
        (None, true) => (Outcome::Complete, None),
        (None, false) => (Outcome::Unchanged, None),
        (Some((_, cause)), true) => (Outcome::Interrupted, Some(cause.leaving(left))),
        (Some((outcome, cause)), false) => (outcome, Some(cause.leaving(left))),
    };
    ChangeEnding {
        outcome,
        cause: cause.map(|cause| change.naming_files(cause)),
        results,
        folders_made: folder_paths(&progress.folders_made),
        folders_removed: folder_paths(&progress.folders_removed),
    }
}

/// The cause of a refusal by `checks`, which is the first of them: its kind
/// and where it was met, and nothing it found there.
fn refused_by(checks: &[RefusedCheck]) -> Cause {
    let at = |kind, path: &DocumentPath| Cause::of(kind).at(path.clone());
    match checks.first() {
        Some(RefusedCheck::Drifted { path, .. }) => at(CauseKind::Drifted, path),
        Some(
            RefusedCheck::ConditionFailed { condition, .. }
            | RefusedCheck::ConditionUnrecorded { condition, .. },
        ) => match condition {
            PlanCondition::ContentHash { path, .. } => at(CauseKind::ConditionFailed, path),
            PlanCondition::LinkResolution { link, .. }
            | PlanCondition::AddressResolution { link, .. } => {
                at(CauseKind::ConditionFailed, &link.holder)
            }
            _ => Cause::of(CauseKind::ConditionFailed),
        },
        Some(RefusedCheck::SchemaViolation { violation, .. }) => {
            at(CauseKind::SchemaViolation, &violation.path)
        }
        Some(RefusedCheck::NameTaken { path, .. }) => at(CauseKind::NameTaken, path),
        Some(RefusedCheck::MatchSetDiffers { .. } | RefusedCheck::MatchSetUnknown { .. }) => {
            Cause::of(CauseKind::MatchSet)
        }
        // The checks are `norn-wire`'s and grow there. A plan is also refused
        // for an operation that no longer resolves, with no check to name.
        _ => Cause::of(CauseKind::ConditionFailed),
    }
}

/// How many findings `plan`'s repair skipped, by reason.
fn skipped(plan: &ResolvedPlan) -> Vec<(SkipReason, u64)> {
    let mut counts: Vec<(SkipReason, u64)> = Vec::new();
    for finding in plan.provenance.iter().flat_map(|from| &from.skipped) {
        match counts
            .iter_mut()
            .find(|(reason, _)| *reason == finding.reason)
        {
            Some((_, count)) => *count += 1,
            None => counts.push((finding.reason, 1)),
        }
    }
    counts
}

/// The fields `plan`'s operations name, by the path each names them at.
fn named_fields(plan: &ResolvedPlan) -> BTreeMap<&DocumentPath, Vec<String>> {
    let mut named: BTreeMap<&DocumentPath, Vec<String>> = BTreeMap::new();
    for operation in &plan.operations {
        let (target, fields) = match &operation.kind {
            OperationKind::SetFrontmatter { target, field, .. }
            | OperationKind::RemoveFrontmatter { target, field, .. }
            | OperationKind::PushFrontmatter { target, field, .. }
            | OperationKind::PopFrontmatter { target, field, .. } => (target, vec![field]),
            OperationKind::RenameFrontmatter {
                target, field, to, ..
            } => (target, vec![field, to]),
            _ => continue,
        };
        if let Some(path) = target.as_path() {
            named
                .entry(path)
                .or_default()
                .extend(fields.into_iter().cloned());
        }
    }
    named
}

/// Which file each transition of a plan draws its content from.
struct Moves<'a> {
    normalizer: &'a PathNormalizer,
    lineage: Lineage,
    index_of: BTreeMap<norn_fs::NormalizedPath, usize>,
    /// Each case-only rename's old spelling, by its new one's.
    respelled_from: BTreeMap<usize, usize>,
    /// The old spelling of each case-only rename.
    respelled: BTreeSet<usize>,
}

impl<'a> Moves<'a> {
    fn of(plan: &ResolvedPlan, normalizer: &'a PathNormalizer) -> Self {
        let respelled_from: BTreeMap<usize, usize> = units(plan, normalizer)
            .into_iter()
            .filter_map(|unit| match unit {
                Unit::Respell { old, new } => Some((new, old)),
                Unit::One(_) => None,
            })
            .collect();
        Moves {
            normalizer,
            lineage: recorded_lineage(plan, normalizer),
            index_of: transition_index(plan, normalizer),
            respelled: respelled_from.values().copied().collect(),
            respelled_from,
        }
    }

    /// The transition the content arriving at `index` leaves, where a move
    /// brings it from another name.
    fn source_of(&self, plan: &ResolvedPlan, index: usize) -> Option<usize> {
        if let Some(&old) = self.respelled_from.get(&index) {
            return Some(old);
        }
        let transition = &plan.transitions[index];
        transition.after.hash()?;
        let file = identity_of(self.normalizer, &transition.path);
        let from = self.lineage.source(&file)?.from;
        let source = *self.index_of.get(&from)?;
        (from != file && plan.transitions[source].before.hash().is_some()).then_some(source)
    }

    /// Whether a move takes what stands at `index` to another name.
    fn departs(&self, plan: &ResolvedPlan, index: usize) -> bool {
        self.respelled.contains(&index)
            || self
                .lineage
                .carried_to(&identity_of(self.normalizer, &plan.transitions[index].path))
                .is_some()
    }
}

/// Where the whole text of each target is found, for a history that stores
/// it.
///
/// Text the check held is shared, not copied, until the history takes it. A
/// document a move carries was never held, so it is read from its shadow, one
/// at a time as the history asks. What is left, such as a deleted file the
/// check only streamed, is read where it stands. Every text is found by its
/// hash, so what is stored is what the record's hashes name.
pub(super) struct Texts<'a> {
    ground: Ground<'a>,
    shadows: &'a ShadowHome,
    plan: &'a ResolvedPlan,
    change: &'a PlannedChange,
    seen: &'a Seen,
    /// Each staged target by the hash it publishes.
    staged: BTreeMap<&'a ContentHash, (&'a norn_fs::Staged, Unit)>,
    unread: Cell<Option<&'a DocumentPath>>,
}

impl<'a> Texts<'a> {
    pub(super) fn new(
        (ground, shadows): (Ground<'a>, &'a ShadowHome),
        plan: &'a ResolvedPlan,
        change: &'a PlannedChange,
        seen: &'a Seen,
        staged: &'a [StagedTarget],
    ) -> Self {
        let publishes = |target: &'a StagedTarget| match &target.held {
            Held::Staged(held) => target
                .unit
                .transitions()
                .find_map(|index| plan.transitions[index].after.hash())
                .map(|hash| (hash, (held, target.unit))),
            Held::Landed(_) => None,
        };
        Texts {
            ground,
            shadows,
            plan,
            change,
            seen,
            staged: staged.iter().filter_map(publishes).collect(),
            unread: Cell::new(None),
        }
    }

    /// The first target whose text could not be read as the plan has it.
    pub(super) fn unread(&self) -> Option<&'a DocumentPath> {
        self.unread.get()
    }

    /// The text of the entry `entry`, before and after.
    pub(super) fn of(&self, entry: usize) -> TargetText {
        let (target, from) = (&self.change.targets[entry], self.change.from[entry]);
        let leaving = from.takes.or(from.puts);
        let gone = leaving.is_some_and(|index| self.seen.unseen.contains(&index));
        let after = target
            .after
            .as_ref()
            .and_then(|hash| self.text(hash, from.puts));
        let before = match &target.before {
            Some(_) if target.before == target.after => after.clone(),
            // What stood there was gone before this change was checked.
            Some(hash) if gone => self.held(hash).or_else(|| self.staged_as(hash)),
            Some(hash) => self.text(hash, leaving),
            None => None,
        };
        TargetText { before, after }
    }

    /// The text `hash` names, which the transition at `index` has at one of
    /// its ends, or a note that it could not be read.
    fn text(&self, hash: &ContentHash, index: Option<usize>) -> Option<Vec<u8>> {
        let path = &self.plan.transitions[index?].path;
        let read = self
            .held(hash)
            .or_else(|| self.staged_as(hash))
            .or_else(|| self.standing(path, hash));
        if read.is_none() && self.unread.get().is_none() {
            self.unread.set(Some(path));
        }
        read
    }

    fn held(&self, hash: &ContentHash) -> Option<Vec<u8>> {
        self.seen.texts.get(hash).map(|bytes| bytes.to_vec())
    }

    /// The content of the shadow staged to publish `hash`, where it still is
    /// that content.
    fn staged_as(&self, hash: &ContentHash) -> Option<Vec<u8>> {
        let &(staged, unit) = self.staged.get(hash)?;
        let landing = self.ground.landing(staged_path(self.plan, unit)).ok()?;
        norn_fs::staged_content(landing.anchor, staged, self.shadows)
            .ok()?
            .filter(|bytes| wire_hash(norn_fs::ContentHash::of(bytes)) == *hash)
    }

    /// What the file at `path` holds, where that is `hash`.
    fn standing(&self, path: &DocumentPath, hash: &ContentHash) -> Option<Vec<u8>> {
        let landing = self.ground.landing(path).ok()?;
        let (bytes, found) = norn_fs::read_and_hash(landing.anchor, landing.relative)
            .ok()?
            .into_parts();
        (wire_hash(found) == *hash).then_some(bytes)
    }
}

/// What each entry of `record`, left pending by a host that stopped, holds
/// now, under the vault root `vault`.
///
/// Nothing is read under another root than the one the change was made
/// against, and every entry is then one that cannot be read. The record says
/// which files to read, so what the vault leaves out by now is read too.
pub(crate) fn observed(record: &PendingRecord, vault: &Path) -> Vec<Observed> {
    let unread = || vec![Observed::Unreadable; record.targets.len()];
    let stands = || {
        norn_fs::path_identity(vault)
            .ok()
            .flatten()
            .is_some_and(|now| RootIdentity::from_device_and_inode(now.dev, now.ino) == record.root)
    };
    if !stands() {
        return unread();
    }
    let everything = ExclusionSpec::new(Vec::new(), None);
    let Ok(view) = TreeView::open(vault, &everything, &SchemaPlace::default()) else {
        return unread();
    };
    let ends = ends_by_path(&record.targets);
    let seen = record
        .targets
        .iter()
        .map(|target| observe_one(target, &ends, (vault, &view)).unwrap_or(Observed::Unreadable))
        .collect();
    // A root replaced meanwhile was not the one read.
    if stands() { seen } else { unread() }
}

/// What a whole change has at one path, before it and after it.
#[derive(Clone, Copy, Default)]
struct Ends<'a> {
    before: Option<&'a ContentHash>,
    after: Option<&'a ContentHash>,
}

/// What the change of `targets` has at each path. A path can be one entry's
/// earlier path and another's path, so no entry says it alone.
fn ends_by_path(targets: &[Target]) -> BTreeMap<&DocumentPath, Ends<'_>> {
    let mut ends: BTreeMap<&DocumentPath, Ends<'_>> = BTreeMap::new();
    for target in targets {
        let stood_at = match (&target.earlier_path, target.change) {
            (Some(earlier), _) => Some(earlier),
            (None, ChangeKind::Move) => None,
            (None, _) => Some(&target.path),
        };
        if let Some(path) = stood_at {
            let end = ends.entry(path).or_default();
            end.before = end.before.or(target.before.as_ref());
        }
        let end = ends.entry(&target.path).or_default();
        end.after = end.after.or(target.after.as_ref());
    }
    ends
}

/// What `target` holds now, judged at its path and its earlier path together.
fn observe_one(
    target: &Target,
    ends: &BTreeMap<&DocumentPath, Ends<'_>>,
    (vault, view): (&Path, &TreeView),
) -> Option<Observed> {
    let mut stand = Vec::with_capacity(2);
    if let Some(earlier) = &target.earlier_path {
        stand.push((standing_at(earlier, (vault, view))?, ends[earlier]));
    }
    let here = match &target.outside {
        Some(file) => file_standing_at(file.parent()?, Path::new(file.file_name()?))?,
        None => standing_at(&target.path, (vault, view))?,
    };
    stand.push((here, ends[&target.path]));
    Some(if stand.iter().all(|(found, ends)| found.is(ends.after)) {
        Observed::Planned
    } else if stand.iter().all(|(found, ends)| found.is(ends.before)) {
        Observed::Earlier
    } else if stand
        .iter()
        .all(|(found, _)| matches!(found, Standing::Nothing))
    {
        Observed::Absent
    } else {
        Observed::Other
    })
}

/// What stands at one path.
enum Standing {
    Nothing,
    File(ContentHash),
    /// Something that is no file.
    Else,
}

impl Standing {
    fn is(&self, hash: Option<&ContentHash>) -> bool {
        match self {
            Standing::Nothing => hash.is_none(),
            Standing::File(found) => hash == Some(found),
            Standing::Else => false,
        }
    }
}

/// What stands at `path`, or `None` where that cannot be read.
///
/// The record alone says which file that is: the registration can have come to
/// read its schema from another one since.
fn standing_at(path: &DocumentPath, (vault, view): (&Path, &TreeView)) -> Option<Standing> {
    if !is_markdown(Path::new(path.as_str())) {
        return file_standing_at(vault, Path::new(path.as_str()));
    }
    let entry = view.streamed_entry(&identity_of(view.normalizer(), path));
    Some(match entry.ok()? {
        Entry::Document { at, hash, .. } if at == *path => Standing::File(hash),
        Entry::Document { .. } | Entry::Absent { .. } => Standing::Nothing,
        Entry::Folder
        | Entry::Blocked {
            barrier: Barrier::Occupied,
            ..
        } => Standing::Else,
        // The vault holds no document at such a place, a folder led by a dot
        // for one, so what a record names there is a control file.
        Entry::Blocked {
            barrier: Barrier::Closed,
            ..
        } => return file_standing_at(vault, Path::new(path.as_str())),
    })
}

/// What stands at `relative` below `anchor`, which names no document: a
/// control file.
fn file_standing_at(anchor: &Path, relative: &Path) -> Option<Standing> {
    match norn_fs::stream_optional_and_hash(anchor, relative).ok()? {
        Opened::Read(read) => Some(Standing::File(wire_hash(read.content_hash()))),
        Opened::Nothing if norn_fs::file_stands(&anchor.join(relative)) => Some(Standing::Else),
        Opened::Nothing => Some(Standing::Nothing),
        Opened::UnreadableFolder { .. } | Opened::Unreadable { .. } => None,
    }
}
