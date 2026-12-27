//! `where` expansion: a frontmatter operation's predicate list turned, at
//! planning, into one operation per document it matches, each naming its
//! document by path.
//!
//! **The match is the store's, read through the find builder.** A `where`
//! target is the conjunction a `find` filters by, so it is matched by the one
//! Layer 3 builder that answers a find, in process, on the snapshot the
//! request already holds: a preview's one snapshot, and for an apply the
//! snapshot its job takes inside the entry's claim. A [`Matcher`] is that
//! seam, so this module holds no query of its own.
//!
//! **A target's `today` is one day, the plan's.** Before it is matched, each
//! `today` a target asks for is replaced by the local day the plan's one clock
//! reading names ([`crate::today`]), so every target of a plan selects by the
//! day its templates write, and an operation left unresolved names that day.
//!
//! **The match set is not a condition.** Each expanded operation is an
//! ordinary operation with a path target: the planner reads its document's
//! bytes and guards it by the before-state hash of what it composed from, as
//! it guards every write. A resolved plan carries only those operations, so
//! sending it back writes exactly the documents it was previewed with,
//! whatever the vault would match by then.
//!
//! **A `where` that expands to nothing does not resolve**, in words, never as
//! a silent no-op: a list of no predicates, which would match every
//! document, is left unresolved without being matched; one matching no
//! document names its predicates; and one the builder cannot apply as asked
//! — a part it reports unsatisfied, such as a key the vault's field universe
//! does not hold, or a request it refuses, such as a bound that does not
//! read as its key's declared type — names what it reported. A read answers
//! an unsatisfied part in-band and matches nothing; a write goes no further
//! than that nothing.
//!
//! **The match is the store's and the bytes are the files'.** The snapshot
//! can list a document the files no longer hold — deleted or moved since the
//! store last took in the watcher's facts. Its expanded operation is then an
//! edit of a document that does not stand, which composition leaves
//! unresolved, as it leaves any path target naming no document; the other
//! matched documents resolve. A document the files hold and the snapshot
//! does not list yet is not matched: the snapshot is what a read at the same
//! instant would have answered.
//!
//! **A match resting on facts the store has not taken in is not written.**
//! Each matched document carries the content hash the store indexed it
//! under; where the file's bytes — the before-state its expanded operation
//! is composed from, read once through the same view — hash otherwise, the
//! file changed since the index saw it, perhaps by the very edit that makes
//! it stop matching, and the before-state guard alone cannot tell, since it
//! already carries that edit. That document's expanded operation is left
//! unresolved, saying the plan should be re-sent once the vault has indexed
//! the change; the others resolve. A preview and an apply judge alike.
//!
//! **A folder move expands the same way, from the files.** A `move_folder`
//! is turned into one `move_document` per document beneath its folder, at
//! any depth, in path order, each to the same place beneath its destination
//! and keeping the original's conditions, read through the view's own walk
//! of the folder ([`VaultView::folder_contents`]): a folder's contents are
//! the files', as a move's before-states are. Every other file beneath it,
//! and every place there the walk does not enter, is left behind, and the
//! forecast names each. A folder moved onto itself, to another spelling of
//! itself, or beneath itself, and one naming no folder or a folder holding no
//! document, is left unresolved in words.
//!
//! **Expansion keeps what an operation says beyond its target.** Each
//! expanded operation carries the original's kind and author conditions — a
//! match set, which guards the whole plan, on the first alone — in
//! the order the matcher answers, which is path order, at the original's
//! place in the plan. An authored `where` operation or folder move carrying an
//! identifier or a requirement is a fault in the plan's shape
//! ([`AuthoredPlan::ordered_expanded_targets`]), so no expansion is ever
//! required by, or orders after, another operation. A fault found in the
//! expanded plan names the authored positions of the operations it concerns.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_wire::{
    AuthoredPlan, DocumentPath, FilePath, FolderPath, Operation, OperationKind, PlanFault,
    Predicate, RootIdentity, UnresolvedReason, WriteTarget,
};

use super::links::LinkIndex;
use super::match_set::without_match_sets;
use super::resolve::{PlanningFailure, Resolution, resolve_leaving_out};
use super::rule::{self, Rules};
use super::view::{Entry, Remembered, VaultView, identity_of};

/// What a `where` target's predicates match: the documents, in path order,
/// or why the builder could not apply them as asked, in words.
pub(crate) type Matched = Result<Vec<MatchedDocument>, String>;

/// One document a `where` target matched, with the content hash the index
/// holds it under: the bytes the facts it matched on were derived from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MatchedDocument {
    pub(crate) path: DocumentPath,
    /// The 64 lowercase hexadecimal digits of the indexed content hash.
    pub(crate) indexed: Option<String>,
}

/// The documents a predicate list matches, on the one snapshot a request
/// plans against.
pub(crate) trait Matcher {
    /// Why the snapshot could not be read at all.
    type Error;

    /// The documents every one of `predicates` matches, or why they match
    /// none as asked.
    fn matching(&self, predicates: &[Predicate]) -> Result<Matched, Self::Error>;
}

/// Why a plan was not planned: a failure of planning itself, or a snapshot
/// the matcher or the link index could not read.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum ExpandingFailure<V, M> {
    /// The plan's own shape, or the vault's files.
    Planning(PlanningFailure<V>),
    /// The one snapshot the `where` targets are matched on and the plan's
    /// resolution change set is judged on.
    Snapshot(M),
}

/// Plan `authored` against what `view` holds, its `where` targets expanded
/// through `matcher` first and its creations by rule made by `rules`, its
/// resolution change set judged through `links`.
///
/// **The matcher and the link index read one snapshot**, so a link index
/// that cannot be read refuses as the matcher's snapshot does.
pub(crate) fn resolve_expanding<V, M, I>(
    authored: AuthoredPlan,
    root: RootIdentity,
    view: &V,
    matcher: &M,
    links: &I,
    rules: &Rules<'_>,
) -> Result<Resolution, ExpandingFailure<V::Error, M::Error>>
where
    V: VaultView,
    M: Matcher,
    I: LinkIndex<Error = M::Error> + ?Sized,
{
    #[cfg(feature = "induced-failure")]
    let _timing = norn_store::profiling::span("write.plan.expand");
    if let Some(fault) = authored
        .ordered_expanded_targets()
        .or_else(|| authored.misplaced_cascades())
        .or_else(|| authored.control_files_beside_documents())
        .or_else(|| authored.uncreated_stem())
    {
        return Err(ExpandingFailure::Planning(PlanningFailure::Fault(fault)));
    }
    // One observation of each file: the bytes a match is judged against
    // here are the bytes the planner composes each expanded operation from.
    let view = &Remembered::over(view);
    let AuthoredPlan {
        plan,
        vault,
        operations,
        force,
        footnote,
    } = authored;
    let mut expanded = Vec::with_capacity(operations.len());
    let mut origin = Vec::with_capacity(operations.len());
    let mut left_out = BTreeMap::new();
    let mut left_behind = Vec::new();
    for (position, operation) in operations.into_iter().enumerate() {
        if let OperationKind::MoveFolder { from, to } = &operation.kind {
            let moved = folder_moves(&operation, from, to, view)
                .map_err(|error| ExpandingFailure::Planning(PlanningFailure::View(error)))?;
            match moved {
                Ok((moves, left)) => {
                    origin.extend(std::iter::repeat_n(position, moves.len()));
                    expanded.extend(moves);
                    left_behind.extend(left);
                }
                Err(detail) => {
                    left_out.insert(expanded.len(), UnresolvedReason::no_longer_resolves(detail));
                    expanded.push(operation);
                    origin.push(position);
                }
            }
            continue;
        }
        let mut operation = operation;
        let mut unreadable_clock = false;
        if let Some(WriteTarget::Where(predicates)) = operation.kind.target()
            && let Some(read) = crate::today::read_through(predicates, rules.clock)
        {
            match read {
                Ok(dated) => operation = at_target(&operation, WriteTarget::Where(dated)),
                Err(_) => unreadable_clock = true,
            }
        }
        let Some(WriteTarget::Where(predicates)) = operation.kind.target() else {
            expanded.push(operation);
            origin.push(position);
            continue;
        };
        let matched = if unreadable_clock {
            Err(crate::clock::cannot_fill("a `where` target's `today`"))
        } else if predicates.is_empty() {
            Err("a `where` target names at least one predicate, since a conjunction of none matches every document".to_string())
        } else {
            match matcher
                .matching(predicates)
                .map_err(ExpandingFailure::Snapshot)?
            {
                Ok(documents) if documents.is_empty() => Err(format!(
                    "no document matches the `where` target {}",
                    told(predicates)
                )),
                Ok(documents) => Ok(documents),
                Err(words) => Err(format!(
                    "the `where` target {} matches no document as asked: {words}",
                    told(predicates)
                )),
            }
        };
        match matched {
            Ok(documents) => {
                for (nth, document) in documents.into_iter().enumerate() {
                    if nth == 1 {
                        without_match_sets(&mut operation.conditions);
                    }
                    if let Some(changed) = changed_since_indexed(&document, view)
                        .map_err(|error| ExpandingFailure::Planning(PlanningFailure::View(error)))?
                    {
                        left_out.insert(expanded.len(), changed);
                    }
                    expanded.push(at_target(&operation, WriteTarget::path(document.path)));
                    origin.push(position);
                }
            }
            Err(detail) => {
                left_out.insert(expanded.len(), UnresolvedReason::no_longer_resolves(detail));
                expanded.push(operation);
                origin.push(position);
            }
        }
    }
    let filled = rule::expand(&mut expanded, &mut left_out, rules, view)
        .map_err(|error| ExpandingFailure::Planning(PlanningFailure::View(error)))?;
    let mut authored = AuthoredPlan::new(vault, expanded).with_force(force);
    authored.plan = plan;
    authored.footnote = footnote;
    #[cfg(feature = "induced-failure")]
    drop(_timing);
    let mut resolution =
        resolve_leaving_out(authored, root, &BTreeSet::new(), view, links, left_out).map_err(
            |failure| match failure {
                PlanningFailure::Fault(fault) => ExpandingFailure::Planning(
                    PlanningFailure::Fault(at_authored_positions(fault, &origin)),
                ),
                PlanningFailure::View(error) => {
                    ExpandingFailure::Planning(PlanningFailure::View(error))
                }
                PlanningFailure::Links(refused) => ExpandingFailure::Snapshot(refused),
            },
        )?;
    resolution.forecast = resolution.forecast.with_left_behind(left_behind);
    resolution.filled = filled;
    Ok(resolution)
}

/// What a folder move expanded into: its document moves, and every file it
/// leaves behind.
type FolderMoved = (Vec<Operation>, Vec<FilePath>);

/// The document moves the folder move `operation`, from `from` to `to`,
/// expands into — one per document `view` lists beneath `from`, in path
/// order, each to the same place beneath `to` and carrying what `operation`
/// carries beyond its kind — and every file it leaves behind; or why it
/// expands into none, in words.
///
/// **What a folder move does not plan.** A folder moved onto itself names no
/// change; one moved to another spelling of itself is a folder's change of
/// case, which is not planned; one moved beneath itself — beneath any
/// spelling the root takes for the same folder — would move each document
/// under a name inside the folder being emptied; and one naming no
/// folder, or a folder holding no document, moves nothing. Each leaves the
/// operation unresolved. A destination beneath which documents already stand
/// is merged into: each document's own destination must still be vacant, or
/// vacated by the plan, as any move's is.
fn folder_moves<V: VaultView>(
    operation: &Operation,
    from: &FolderPath,
    to: &FolderPath,
    view: &V,
) -> Result<Result<FolderMoved, String>, V::Error> {
    let normalizer = view.normalizer();
    let (from_folder, to_folder) = match (
        normalizer.normalize(Path::new(from.as_str())),
        normalizer.normalize(Path::new(to.as_str())),
    ) {
        (Ok(from_folder), Ok(to_folder)) => (from_folder, to_folder),
        (Err(error), _) => {
            return Ok(Err(format!(
                "`{from}` names no folder in the vault: {error}"
            )));
        }
        (_, Err(error)) => return Ok(Err(format!("`{to}` names no folder in the vault: {error}"))),
    };
    if from_folder == to_folder {
        let spelled = |path: &FolderPath| {
            normalizer
                .normalize(Path::new(path.as_str()))
                .map(|folder| folder.as_path().to_owned())
                .ok()
        };
        return Ok(Err(if spelled(from) == spelled(to) {
            format!("the folder `{from}` would be moved onto itself")
        } else {
            format!(
                "`{to}` differs from `{from}` only in case, and a folder's change of case is not planned"
            )
        }));
    }
    // Inside is a matter of identity, as onto is: a folder above `to` that
    // is `from` under the root's case rule, whole components only.
    let inside = to_folder
        .as_path()
        .ancestors()
        .skip(1)
        .filter(|above| !above.as_os_str().is_empty())
        .filter_map(|above| normalizer.normalize(above).ok())
        .any(|above| above == from_folder);
    if inside {
        return Ok(Err(format!(
            "`{to}` lies inside `{from}`, and a folder cannot be moved into itself"
        )));
    }
    let Some(contents) = view.folder_contents(&from_folder)? else {
        return Ok(Err(format!("no folder stands at `{from}`")));
    };
    if contents.documents.is_empty() {
        return Ok(Err(format!("the folder `{from}` holds no document")));
    }
    let depth = from_folder.as_path().components().count();
    // What every move but the first carries, with its match sets taken out
    // once rather than out of each copy: one can name every document moved.
    let mut unguarded = operation.clone();
    without_match_sets(&mut unguarded.conditions);
    let mut moves = Vec::with_capacity(contents.documents.len());
    for document in contents.documents {
        let rest: PathBuf = Path::new(document.as_str())
            .components()
            .skip(depth)
            .collect();
        let Some(destination) = to_folder.as_path().join(rest).to_str().map(str::to_string) else {
            return Ok(Err(format!(
                "`{to}` names no folder a document can be moved to"
            )));
        };
        let destination = match DocumentPath::new(destination) {
            Ok(destination) => destination,
            Err(refusal) => {
                return Ok(Err(format!(
                    "`{to}` names no folder a document can be moved to: {refusal}"
                )));
            }
        };
        let carrying = if moves.is_empty() {
            operation
        } else {
            &unguarded
        };
        let mut moved = carrying.clone();
        moved.kind = OperationKind::move_document(document, destination);
        moves.push(moved);
    }
    Ok(Ok((moves, contents.left)))
}

/// Why `document`'s expanded operation is left unresolved where the file
/// holds other bytes than the index derived its facts from, and `None` where
/// it holds the same ones, or no document at all — which composition leaves
/// unresolved as it leaves any path naming no document.
///
/// **A match resting on facts the index has not taken in is not written.**
/// The store may not have taken in a foreign edit the watcher has not yet
/// delivered, and that edit may be the one that makes the document stop
/// matching; the file's before-state carries the edit, so the write guard
/// alone would not see it.
fn changed_since_indexed<V: VaultView>(
    document: &MatchedDocument,
    view: &V,
) -> Result<Option<UnresolvedReason>, V::Error> {
    let identity = identity_of(view.normalizer(), &document.path);
    Ok(match view.entry(&identity)? {
        Entry::Document { hash, .. } if document.indexed.as_deref() != Some(hash.hex()) => {
            Some(UnresolvedReason::no_longer_resolves(format!(
                "`{}` changed since the vault's index saw it, so the `where` target's match \
                 of it rests on facts the index has not taken in; re-send the plan once the \
                 vault has indexed the change",
                document.path
            )))
        }
        _ => None,
    })
}

/// `predicates` named for a person reading why an operation did not
/// resolve, in the wire's own names; the operation itself carries them as
/// the wire spells them.
fn told(predicates: &[Predicate]) -> String {
    listed(predicates)
}

/// `parts` as a bracketed list of their human spellings, `[a, b]`: how a
/// `where` target's predicates, and the parts a find could not apply, are
/// named in a reason a person reads.
pub(crate) fn listed<T: std::fmt::Display>(parts: &[T]) -> String {
    let spelled: Vec<String> = parts.iter().map(ToString::to_string).collect();
    format!("[{}]", spelled.join(", "))
}

/// `operation`, its `where` target replaced by `target`.
fn at_target(operation: &Operation, target: WriteTarget) -> Operation {
    let mut expanded = operation.clone();
    match &mut expanded.kind {
        OperationKind::SetFrontmatter { target: at, .. }
        | OperationKind::RemoveFrontmatter { target: at, .. }
        | OperationKind::RenameFrontmatter { target: at, .. }
        | OperationKind::PushFrontmatter { target: at, .. }
        | OperationKind::PopFrontmatter { target: at, .. } => *at = target,
        _ => unreachable!("only a frontmatter kind carries a `where` target"),
    }
    expanded
}

/// `fault`, found in the expanded plan, naming the authored positions of the
/// operations it concerns, each once.
fn at_authored_positions(fault: PlanFault, origin: &[usize]) -> PlanFault {
    let authored = |positions: Vec<usize>| {
        let mut named: Vec<usize> = Vec::with_capacity(positions.len());
        for position in positions {
            let at = origin[position];
            if !named.contains(&at) {
                named.push(at);
            }
        }
        named
    };
    match fault {
        PlanFault::DuplicateId { id, positions, .. } => {
            PlanFault::duplicate_id(id, authored(positions))
        }
        PlanFault::UnknownRequirement {
            position, requires, ..
        } => PlanFault::unknown_requirement(origin[position], requires),
        PlanFault::RequiresCycle { positions, .. } => {
            PlanFault::requires_cycle(authored(positions))
        }
        PlanFault::ContentCycle { positions, .. } => PlanFault::content_cycle(authored(positions)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use norn_wire::{
        AuthorCondition, AuthorMatch, AuthoredValue, ExpectedField, FileState, OperationId,
        Transition, VaultAddress, VaultName,
    };

    use super::super::compose::content_hash;
    use super::super::links::testing::{EmptyStore, Untouched};
    use super::super::match_set::is_match_set;
    use super::super::rule::testing::no_rules;
    use super::super::view::memory::MemoryVault;
    use super::*;

    fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).expect("a legal document path")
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

    fn drafts() -> Vec<Predicate> {
        vec![Predicate::equal_to("status", "draft")]
    }

    fn set_done(target: WriteTarget) -> Operation {
        Operation::new(OperationKind::set_frontmatter(
            target,
            "status",
            AuthoredValue::string("done"),
        ))
    }

    /// A matcher answering every predicate list with `answer`, counting how
    /// often it is asked.
    struct Answering {
        answer: Matched,
        asked: Cell<usize>,
    }

    impl Answering {
        fn with(answer: Matched) -> Self {
            Answering {
                answer,
                asked: Cell::new(0),
            }
        }

        /// `paths`, each indexed under the bytes of a draft, which is what
        /// every document the cases match holds.
        fn paths(paths: &[&str]) -> Self {
            Answering::indexed(&paths.iter().map(|at| (*at, draft())).collect::<Vec<_>>())
        }

        /// Each path, indexed under the hash of the text beside it.
        fn indexed(documents: &[(&str, &str)]) -> Self {
            Answering::with(Ok(documents
                .iter()
                .map(|(at, text)| MatchedDocument {
                    path: path(at),
                    indexed: Some(content_hash(text.as_bytes()).hex().to_string()),
                })
                .collect()))
        }
    }

    impl Matcher for Answering {
        type Error = String;

        fn matching(&self, _: &[Predicate]) -> Result<Matched, String> {
            self.asked.set(self.asked.get() + 1);
            Ok(self.answer.clone())
        }
    }

    /// A matcher whose snapshot cannot be read.
    struct Unreadable;

    impl Matcher for Unreadable {
        type Error = String;

        fn matching(&self, _: &[Predicate]) -> Result<Matched, String> {
            Err("the store refused".to_string())
        }
    }

    fn planned(
        vault: &MemoryVault,
        operations: Vec<Operation>,
        matcher: &impl Matcher<Error = String>,
    ) -> Resolution {
        let links = (EmptyStore::new(), std::marker::PhantomData);
        match resolve_expanding(
            authored(operations),
            root(),
            vault,
            matcher,
            &links,
            &no_rules(),
        ) {
            Ok(resolution) => resolution,
            Err(failure) => panic!("the plan resolves: {failure:?}"),
        }
    }

    fn draft() -> &'static str {
        "---\nstatus: draft\n---\n"
    }

    fn done() -> &'static str {
        "---\nstatus: done\n---\n"
    }

    /// **A `where` target expands in matched order and leaves gone or stale
    /// matched documents unresolved individually.**
    #[test]
    fn where_targets_expand_in_matched_order_and_guard_against_missing_or_stale_files() {
        let vault = MemoryVault::with(&[("a.md", draft()), ("b.md", draft()), ("c.md", draft())]);
        let guard = AuthorCondition::expected_value(
            path("c.md"),
            "status",
            ExpectedField::present(AuthoredValue::string("draft")),
        );
        let before = Operation::new(OperationKind::create_document(path("z.md"), "z"));
        let bulk = set_done(WriteTarget::matching(drafts())).with_conditions(vec![guard.clone()]);
        let resolution = planned(
            &vault,
            vec![before.clone(), bulk],
            &Answering::paths(&["a.md", "b.md"]),
        );
        assert!(resolution.unresolved.is_empty());
        assert_eq!(
            resolution.plan.operations,
            vec![
                before,
                set_done(WriteTarget::path(path("a.md"))).with_conditions(vec![guard.clone()]),
                set_done(WriteTarget::path(path("b.md"))).with_conditions(vec![guard]),
            ]
        );
        assert_eq!(
            resolution.plan.transitions,
            vec![
                Transition::new(path("a.md"), present(draft()), present(done())),
                Transition::new(path("b.md"), present(draft()), present(done())),
                Transition::new(path("z.md"), FileState::absent(), present("z")),
            ]
        );

        // Matched document no longer in files leaves only that expanded op unresolved.
        let gone = planned(
            &MemoryVault::with(&[("a.md", draft())]),
            vec![set_done(WriteTarget::matching(drafts()))],
            &Answering::paths(&["a.md", "gone.md"]),
        );
        assert_eq!(
            gone.plan.transitions,
            vec![Transition::new(
                path("a.md"),
                present(draft()),
                present(done())
            )]
        );
        let [left] = gone.unresolved.as_slice() else {
            panic!("one operation is left out: {:?}", gone.unresolved);
        };
        assert_eq!(left.operation, set_done(WriteTarget::path(path("gone.md"))));

        // Matched document changed since index saw it leaves only it unresolved and reads `a.md` once.
        let published = "---\nstatus: published\n---\n";
        let stale_vault = MemoryVault::with(&[("a.md", draft()), ("b.md", published)]);
        let stale = planned(
            &stale_vault,
            vec![set_done(WriteTarget::matching(drafts()))],
            &Answering::indexed(&[("a.md", draft()), ("b.md", draft())]),
        );
        assert_eq!(
            stale.plan.transitions,
            vec![Transition::new(
                path("a.md"),
                present(draft()),
                present(done())
            )]
        );
        let [left] = stale.unresolved.as_slice() else {
            panic!("one operation is left out: {:?}", stale.unresolved);
        };
        assert_eq!(left.operation, set_done(WriteTarget::path(path("b.md"))));
        let UnresolvedReason::NoLongerResolves { detail, .. } = &left.reason else {
            panic!("left out for {:?}", left.reason);
        };
        assert!(
            detail.contains("changed since the vault's index saw it") && detail.contains("re-send"),
            "{detail}"
        );
        assert_eq!(stale_vault.reads.borrow().get("a.md"), Some(&1));
    }

    /// **Empty, unmatched, and builder-rejected `where` targets are left unresolved.**
    #[test]
    fn empty_unmatched_and_rejected_where_targets_are_unresolved() {
        let vault = MemoryVault::with(&[("a.md", draft())]);
        let bulk = set_done(WriteTarget::matching(drafts()));
        let single = set_done(WriteTarget::path(path("a.md")));
        let unmatched = planned(
            &vault,
            vec![bulk.clone(), single.clone()],
            &Answering::paths(&[]),
        );
        assert_eq!(unmatched.plan.operations, vec![single]);
        let [left] = unmatched.unresolved.as_slice() else {
            panic!("one operation is left out: {:?}", unmatched.unresolved);
        };
        assert_eq!(left.operation, bulk);
        assert_eq!(
            left.reason,
            UnresolvedReason::no_longer_resolves(
                r#"no document matches the `where` target [{op: eq, key: "status", value: "draft"}]"#
            )
        );

        let rejected = planned(
            &MemoryVault::default(),
            vec![set_done(WriteTarget::matching(drafts()))],
            &Answering::with(Err("no document carries the key `status`".to_string())),
        );
        let [left] = rejected.unresolved.as_slice() else {
            panic!("one operation is left out: {:?}", rejected.unresolved);
        };
        assert_eq!(
            left.reason,
            UnresolvedReason::no_longer_resolves(
                r#"the `where` target [{op: eq, key: "status", value: "draft"}] matches no document as asked: no document carries the key `status`"#
            )
        );

        let matcher = Answering::paths(&["a.md"]);
        let empty = planned(
            &MemoryVault::with(&[("a.md", draft())]),
            vec![set_done(WriteTarget::matching(Vec::new()))],
            &matcher,
        );
        assert_eq!(matcher.asked.get(), 0);
        assert!(empty.plan.transitions.is_empty());
        assert_eq!(empty.unresolved.len(), 1);
    }

    /// **Plan faults and snapshot errors refuse expansion and report authored positions.**
    #[test]
    fn plan_faults_and_snapshot_errors_refuse_expansion_with_authored_positions() {
        // Ordered `where` fails before matching.
        let matcher = Answering::paths(&["a.md"]);
        let ordered_where = resolve_expanding(
            authored(vec![
                set_done(WriteTarget::matching(drafts()))
                    .with_id(OperationId::new("bulk").unwrap()),
            ]),
            root(),
            &MemoryVault::with(&[("a.md", draft())]),
            &matcher,
            &Untouched::new(),
            &no_rules(),
        )
        .expect_err("an identified where is planned");
        assert_eq!(
            ordered_where,
            ExpandingFailure::Planning(PlanningFailure::Fault(PlanFault::expanded_target_ordered(
                vec![0]
            )))
        );
        assert_eq!(matcher.asked.get(), 0);

        // Ordered folder move fails before matching.
        let ordered_folder = resolve_expanding(
            authored(vec![
                moving_folder("notes", "archive").with_id(OperationId::new("all").unwrap()),
            ]),
            root(),
            &MemoryVault::with(&[("notes/a.md", "a\n")]),
            &Answering::paths(&[]),
            &Untouched::new(),
            &no_rules(),
        )
        .expect_err("an identified folder move is planned");
        assert_eq!(
            ordered_folder,
            ExpandingFailure::Planning(PlanningFailure::Fault(PlanFault::expanded_target_ordered(
                vec![0]
            )))
        );

        // Authored cascade fails before matching.
        let cascade_matcher = Answering::paths(&["a.md"]);
        let cascade = vec![norn_wire::LinkRewrite::new(
            path("b.md"),
            norn_wire::LinkFamily::Wikilink,
            "a",
            "c",
        )];
        let misplaced = resolve_expanding(
            authored(vec![
                set_done(WriteTarget::matching(drafts())),
                Operation::new(OperationKind::move_document(path("a.md"), path("c.md")))
                    .with_cascade(cascade),
            ]),
            root(),
            &MemoryVault::with(&[("a.md", draft())]),
            &cascade_matcher,
            &Untouched::new(),
            &no_rules(),
        )
        .expect_err("an authored cascade is planned");
        assert_eq!(
            misplaced,
            ExpandingFailure::Planning(PlanningFailure::Fault(PlanFault::misplaced_cascade(vec![
                1
            ])))
        );
        assert_eq!(cascade_matcher.asked.get(), 0);

        // Fault after expansion maps back to authored positions.
        let id = OperationId::new("twice").unwrap();
        let create = |at: &str| {
            Operation::new(OperationKind::create_document(path(at), "x")).with_id(id.clone())
        };
        let dup = resolve_expanding(
            authored(vec![
                set_done(WriteTarget::matching(drafts())),
                create("y.md"),
                create("z.md"),
            ]),
            root(),
            &MemoryVault::with(&[("a.md", draft()), ("b.md", draft())]),
            &Answering::paths(&["a.md", "b.md"]),
            &Untouched::new(),
            &no_rules(),
        )
        .expect_err("a duplicate identifier is planned");
        assert_eq!(
            dup,
            ExpandingFailure::Planning(PlanningFailure::Fault(PlanFault::duplicate_id(
                id,
                vec![1, 2]
            )))
        );

        // Unreadable snapshot fails planning.
        let snapshot = resolve_expanding(
            authored(vec![set_done(WriteTarget::matching(drafts()))]),
            root(),
            &MemoryVault::default(),
            &Unreadable,
            &Untouched::new(),
            &no_rules(),
        )
        .expect_err("an unreadable snapshot planned");
        assert_eq!(
            snapshot,
            ExpandingFailure::Snapshot("the store refused".to_string())
        );
    }

    /// **A control file is no document, so writing one reads no link.**
    #[test]
    fn a_control_file_write_reads_no_link() {
        let matcher = Answering::paths(&[]);
        let resolution = resolve_expanding(
            authored(vec![Operation::new(OperationKind::write_control_file(
                norn_wire::ControlFile::Schema,
                "version: 1\n# see [[notes]]\n",
            ))]),
            root(),
            &MemoryVault::with(&[("notes.md", draft())]),
            &matcher,
            &Untouched::new(),
            &no_rules(),
        )
        .expect("a control-file write plans");
        assert!(
            resolution.unresolved.is_empty(),
            "{:?}",
            resolution.unresolved
        );
        assert_eq!(
            resolution
                .plan
                .transitions
                .iter()
                .map(|transition| transition.path.as_str())
                .collect::<Vec<_>>(),
            vec![".norn/schema.yaml"]
        );
        assert!(resolution.plan.conditions.is_empty());
        assert_eq!(matcher.asked.get(), 0);
    }

    fn folder(text: &str) -> FolderPath {
        FolderPath::new(text).expect("a legal folder path")
    }

    fn moving_folder(from: &str, to: &str) -> Operation {
        Operation::new(OperationKind::move_folder(folder(from), folder(to)))
    }

    fn moving(from: &str, to: &str) -> Operation {
        Operation::new(OperationKind::move_document(path(from), path(to)))
    }

    /// The one operation of `resolution` left unresolved, and its words.
    fn left_in_words(resolution: &Resolution) -> String {
        match &resolution.unresolved[..] {
            [unresolved] => match &unresolved.reason {
                UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
                other => panic!("no longer resolves: {other:?}"),
            },
            other => panic!("one operation is unresolved: {other:?}"),
        }
    }

    /// **A folder move expands in path order, reports non-markdown files left
    /// behind, and admits destinations beside the source folder.** Its match
    /// set stays on the first move alone, and its other conditions on each.
    #[test]
    fn a_folder_move_expands_in_path_order_and_admits_sibling_destinations() {
        let vault = MemoryVault::with(&[
            ("notes/b.md", "b\n"),
            ("notes/a.md", "a\n"),
            ("notes/deep/c.MD", "c\n"),
            ("notes/img.png", "png"),
            ("other.md", "o\n"),
        ]);
        let guard = AuthorCondition::content_hash(path("other.md"), content_hash(b"o\n"));
        let before = Operation::new(OperationKind::create_document(path("z.md"), "z"));
        let set = AuthorCondition::match_set(AuthorMatch::stem("a"), vec![path("notes/a.md")]);
        let bulk = moving_folder("notes", "archive/notes")
            .with_conditions(vec![set.clone(), guard.clone()])
            .with_footnote("tidy");
        let resolution = planned(&vault, vec![before.clone(), bulk], &Answering::paths(&[]));
        assert!(
            resolution.unresolved.is_empty(),
            "{:?}",
            resolution.unresolved
        );
        let moved = |from: &str, to: &str, conditions: Vec<AuthorCondition>| {
            moving(from, to)
                .with_conditions(conditions)
                .with_footnote("tidy")
        };
        let rest = || vec![guard.clone()];
        assert_eq!(
            resolution.plan.operations,
            vec![
                before,
                moved(
                    "notes/a.md",
                    "archive/notes/a.md",
                    vec![set.clone(), guard.clone()]
                ),
                moved("notes/b.md", "archive/notes/b.md", rest()),
                moved("notes/deep/c.MD", "archive/notes/deep/c.MD", rest()),
            ]
        );
        let sets = resolution.plan.conditions.iter();
        assert_eq!(sets.filter(|held| is_match_set(held)).count(), 1);
        assert_eq!(
            resolution.forecast.left_behind,
            vec![FilePath::new("notes/img.png").expect("a file path")]
        );

        let sensitive = MemoryVault::with(&[("notes/a.md", "a\n")]);
        let folding = MemoryVault::with(&[("notes/a.md", "a\n")]).folding_case();
        for (vault, to) in [
            (&sensitive, "Notes/sub"),
            (&sensitive, "notesy/x"),
            (&folding, "notesy/x"),
            (&folding, "Notesy/x"),
        ] {
            let resolution = planned(
                vault,
                vec![moving_folder("notes", to)],
                &Answering::paths(&[]),
            );
            assert!(
                resolution.unresolved.is_empty(),
                "{to}: {:?}",
                resolution.unresolved
            );
            assert_eq!(
                resolution.plan.operations,
                vec![moving("notes/a.md", &format!("{to}/a.md"))],
                "{to}"
            );
        }
    }

    /// **Folder moves onto themselves, changing case on a folding root, or
    /// targeting a subfolder of themselves are left unresolved.**
    #[test]
    fn folder_moves_onto_or_into_themselves_and_case_changes_are_unresolved() {
        let sensitive = MemoryVault::with(&[("notes/a.md", "a\n")]);
        let folding = MemoryVault::with(&[("notes/a.md", "a\n")]).folding_case();
        for (vault, to, expected) in [
            (&folding, "Notes", "change of case"),
            (&folding, "notes", "onto itself"),
            (&sensitive, "notes/sub", "into itself"),
            (&folding, "notes/sub", "into itself"),
            (&folding, "Notes/sub", "into itself"),
            (&folding, "NOTES/deep/sub", "into itself"),
        ] {
            let resolution = planned(
                vault,
                vec![moving_folder("notes", to)],
                &Answering::paths(&[]),
            );
            let detail = left_in_words(&resolution);
            assert!(detail.contains(expected), "{to}: {detail}");
            assert!(resolution.plan.transitions.is_empty(), "{to}");
        }
    }

    /// **Folder moves to illegal destinations or with no source documents are unresolved.**
    #[test]
    fn folder_moves_to_illegal_destinations_or_with_nothing_to_move_are_unresolved() {
        let vault = MemoryVault::with(&[("notes/a.md", "a\n")]);
        for (to, words) in [
            ("a\\b", "carries a backslash"),
            ("a\u{1}b", "control character"),
        ] {
            let resolution = planned(
                &vault,
                vec![moving_folder("notes", to)],
                &Answering::paths(&[]),
            );
            let detail = left_in_words(&resolution);
            assert!(
                detail.contains("names no folder a document can be moved to")
                    && detail.contains(words),
                "{to:?}: {detail}"
            );
            assert!(resolution.plan.transitions.is_empty(), "{to:?}");
        }

        let empty_vault = MemoryVault::with(&[("files/img.png", "png"), ("a.md", "a\n")]);
        for (from, words) in [
            ("missing", "no folder stands"),
            ("a.md", "no folder stands"),
            ("files", "holds no document"),
        ] {
            let resolution = planned(
                &empty_vault,
                vec![moving_folder(from, "archive")],
                &Answering::paths(&[]),
            );
            let detail = left_in_words(&resolution);
            assert!(detail.contains(words), "{from}: {detail}");
        }
    }
}
