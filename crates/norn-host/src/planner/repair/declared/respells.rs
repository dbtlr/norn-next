//! The respell check: which routes' link cascades could change how another
//! document is judged.
//!
//! **A cascade changes a judgment only where it respells a frontmatter
//! wikilink in a field a rule reads by value.** The schema judge reads a
//! document's path, its frontmatter and its body's tags. A cascade changes no
//! path but the moved document's, which its route's own judgment reads where
//! it lands ([`super::routes`]); a link rewrite in a body never adds or removes
//! a tag, since the text layer refuses to respell a link where the rewrite
//! would leave a tag around it (`norn_text`'s `RewriteSkip::Unrepresentable`);
//! and a frontmatter Markdown link is no link at all, the derivation reading
//! only a frontmatter's wikilinks (`crate::derivation::frontmatter_links`).
//! What is left is a frontmatter wikilink whose spelling changes, which
//! changes a judgment only where a rule or a field declaration reads the
//! field's value, not merely its presence.
//!
//! **A route skips as [`SkipReason::RespellsAJudgedLink`] where its cascade
//! may respell a frontmatter wikilink in a field its holder's rules read by
//! value**, the note naming the holder and the field. Every other route's
//! effect on other documents is judgment-neutral, so no holder is judged
//! with a cascade and no cascade is generated here: the plan's one resolution
//! writes them all.
//!
//! **"May respell" is decided before the plan, locally.** A link follows a
//! move where it resolves before the plan to exactly the moved document
//! (`crate::planner::cascade`), so a frontmatter wikilink may be respelled by
//! a route where it resolves before the plan to exactly the route's document,
//! read through the store's resolution door in one batched read over every
//! route the batch proposes, the routed documents' own frontmatter links
//! probed beside the links the store holds. A bare single-segment wikilink
//! keeps naming the document, since a route keeps the file name and so every
//! stem's documents stay where they are counted; except where a route of the
//! batch carries a document of that stem across the schema's ambiguity-ignore
//! set — as the store's own rule reads the set, so a document a bare link
//! names on one side of its route and not the other — which changes what the
//! stem counts, so such a stem's bare links may be respelled too. A
//! `vault://` or path-qualified wikilink may be respelled. A link the text
//! layer cannot place — a flow list's item, an escaped scalar — has no bytes
//! a rewrite can write over, so every cascade leaves it as written, advised
//! on as a Layer 4 move advises on it, and it is never respelled. A placed
//! link no spelling of the destination reads back for is still counted as
//! one that may be respelled: which spelling reads back is the resolution's
//! to find, and counting it keeps the check local.
//!
//! **"Read by value" is read on every state the holder may end in**: a
//! field is read by value where it is a `match.frontmatter` key of any rule,
//! the tags field, or a field declared a type other than text or link — a
//! respelled `[[x]]` is a new spelling a type mismatch names — or where, at
//! any of the holder's candidate states, the combined constraint of the rules
//! selecting it holds a length limit or a forbiddance on the field (a rules
//! conflict on a field is one of these), or the state holds a finding on the
//! field — a closed set is read through its finding, since a closed set never
//! holds a wikilink and so a link under one always stands as a finding. A
//! holder's candidate states are its before-state; its fixes composed where it
//! stands, where the batch makes fixes to it; and its route's move and fixes
//! composed where it lands, where its route passes its own judgment. Judging
//! the union makes each route's answer independent of whether its holder's own
//! route is made, so routes need no order here.
//!
//! **A holder's link fixes are judged against the routes, not the other way
//! about.** They compose after the routes are settled (`super::bare_link`),
//! so no candidate state holds them; a link fix can bring its holder under a
//! rule — one selecting by the link it writes — that reads by value a field
//! holding a link a settled route may respell. Each such fix is judged on
//! the state it composes to ([`reads_a_respellable_link`]), over the links
//! of the holder the routes the check let stand may respell
//! ([`Respelled::respellable`]), and skipped as one the judge would refuse:
//! the route stands, as it was judged.
//!
//! **The cost is linear in the links under the routed documents' keys**: one
//! batched read of the index, the routed documents' frontmatter links probed
//! once per candidate state, each holder outside the batch with a link that
//! may be respelled read once at its before-state, through the view the plan
//! resolves on — which reads it again from memory where its cascade composes
//! it — and judged once only where a frontmatter field of it holds such a
//! link. The holder is read because its cascade composes the rewrite from
//! those bytes, which also tell whether a frontmatter field holds such a
//! link; one whose links stand in its body alone is never judged.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_config::schema::{FieldType, RuleWork, VaultSchema};
use norn_fs::NormalizedPath;
use norn_store::{AmbiguityIgnore, LinkFamily, PathOverlay, ProbedLink};
use norn_wire::{DocumentPath, FindingKind, Resolves, SkipReason, SkippedFinding};

use super::{Draft, State};
use crate::applier::standing;
use crate::derivation::{frontmatter_field_links, written_fields};
use crate::evidence::count_rule_work;
use crate::planner::repair::{Before, Reading, Repairing};

/// A wikilink's address as its frontmatter writes it: its target and its
/// protocol. Two links of one holder written alike resolve alike, so the
/// address names every link a respelling of one would respell.
type Address = (String, Option<String>);

/// A document holding a link a route may respell: a batch document, by its
/// draft's position, judged at every state it may end in; or one outside the
/// batch, by its path, judged where it stands.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Holder {
    Batch(usize),
    Outside(DocumentPath),
}

/// What the respell check found: the routes it skips, and, for each batch
/// document holding a frontmatter wikilink a route may respell, each such
/// link's address with the routes that may respell it, by the draft's
/// position.
#[derive(Default)]
pub(in crate::planner::repair) struct Respelled {
    pub(in crate::planner::repair) refused: BTreeMap<usize, SkippedFinding>,
    named: BTreeMap<usize, BTreeMap<Address, BTreeSet<usize>>>,
}

/// The links of one batch document a settled route may respell: each
/// address its frontmatter writes, with the move — where the route's
/// document stands, and where it lands — of each settled route that may
/// respell it.
pub(in crate::planner::repair) type Respellable =
    BTreeMap<Address, Vec<(DocumentPath, DocumentPath)>>;

impl Respelled {
    /// The links of each batch document the routes of `drafts` that stand
    /// once `refused` are skipped may respell, by the draft's position.
    pub(in crate::planner::repair) fn respellable(
        &self,
        drafts: &[Draft<'_>],
        refused: &BTreeMap<usize, SkippedFinding>,
    ) -> BTreeMap<usize, Respellable> {
        let moved = |route: &usize| {
            if refused.contains_key(route) {
                return None;
            }
            drafts[*route]
                .passed()
                .map(|(passed, _)| (passed.from.clone(), passed.to.clone()))
        };
        self.named
            .iter()
            .filter_map(|(at, addresses)| {
                let settled: Respellable = addresses
                    .iter()
                    .filter_map(|(address, routes)| {
                        let moves: Vec<_> = routes.iter().filter_map(moved).collect();
                        (!moves.is_empty()).then(|| (address.clone(), moves))
                    })
                    .collect();
                (!settled.is_empty()).then_some((*at, settled))
            })
            .collect()
    }
}

/// Where `state`, a batch document's composed state, reads by value a field
/// holding a link of `respellable` — one a settled route may respell — under
/// `repairing`'s rules: the field and the move that may respell it; `None`
/// where it reads none. **A state no candidate state of its document is —
/// one its link fixes, composed after the routes are settled, reach — is
/// judged here**, so a link fix bringing its holder under a rule reading such
/// a field by value is refused rather than the route ([`super::bare_link`]).
pub(in crate::planner::repair) fn reads_a_respellable_link<'r>(
    state: &State,
    respellable: &'r Respellable,
    repairing: &Repairing<'_>,
) -> Option<(String, &'r (DocumentPath, DocumentPath))> {
    let fields: Vec<(String, &(DocumentPath, DocumentPath))> =
        frontmatter_field_links(&state.bytes)
            .into_iter()
            .filter(|(_, link)| link.span.is_some())
            .filter_map(|(field, link)| {
                let moves = respellable.get(&(link.target, link.protocol))?;
                Some((field, moves.first()?))
            })
            .collect();
    if fields.is_empty() {
        return None;
    }
    let schema = repairing.declared.schema();
    let selector_keys = selector_keys(schema);
    let judged = ValueRead::of(
        std::slice::from_ref(state),
        schema,
        &selector_keys,
        repairing,
    );
    fields.into_iter().find(|(field, _)| judged.reads(field))
}

/// Every `match.frontmatter` key of a rule of `schema`.
fn selector_keys(schema: &VaultSchema) -> BTreeSet<&str> {
    schema
        .rules()
        .flat_map(|rule| rule.selector().frontmatter().map(|(key, _)| key))
        .collect()
}

/// The routes of `drafts` whose link cascade may respell a frontmatter
/// wikilink in a field a rule reads by value, each with its skip, by the
/// draft's position, and the links of each batch document a route may
/// respell; read through `vault` under `repairing`. The index is not read
/// where no route passes its own judgment.
pub(in crate::planner::repair) fn respelling<R: Reading>(
    drafts: &[Draft<'_>],
    repairing: &Repairing<'_>,
    vault: &R,
) -> Result<Respelled, R::Error> {
    #[cfg(test)]
    if BLIND.with(std::cell::Cell::get) {
        return Ok(Respelled::default());
    }
    let routes: Vec<(usize, &super::routes::Passed)> = drafts
        .iter()
        .enumerate()
        .filter_map(|(at, draft)| draft.passed().map(|(passed, _)| (at, passed)))
        .collect();
    if routes.is_empty() {
        return Ok(Respelled::default());
    }
    let schema = repairing.declared.schema();
    // Each route by the place its document leaves; and each batch document
    // by every place it may stand at, two routes landing at one place each
    // naming it.
    let place = |path: &DocumentPath| vault.place(path);
    let origins: BTreeMap<NormalizedPath, usize> = routes
        .iter()
        .map(|(at, passed)| (place(&passed.from), *at))
        .collect();
    let mut documents: BTreeMap<NormalizedPath, BTreeSet<usize>> = BTreeMap::new();
    for (at, draft) in drafts.iter().enumerate() {
        let Some(compositions) = draft.compositions() else {
            continue;
        };
        let lands = draft.passed().map(|(passed, _)| place(&passed.to));
        for stands in std::iter::once(place(&compositions.reckoned.start.at)).chain(lands) {
            documents.entry(stands).or_default().insert(at);
        }
    }
    let crossing = crossing_stems(&routes, schema, repairing);

    let mut overlay = PathOverlay::new();
    for (_, passed) in &routes {
        overlay =
            overlay
                .with(stored(&passed.from), true, false)
                .with(stored(&passed.to), false, true);
    }
    let probed = probes(drafts);

    // The routes each holder's links name, by the address the link writes.
    let mut named: BTreeMap<Holder, BTreeMap<Address, BTreeSet<usize>>> = BTreeMap::new();
    vault.links(&overlay, &probed, &mut |change| {
        if change.link.family != LinkFamily::Wikilink {
            return;
        }
        let Resolves::One { path } = &change.before else {
            return;
        };
        let Some(route) = origins.get(&place(path)) else {
            return;
        };
        if !may_respell(&change.link, &crossing) {
            return;
        }
        // A batch document is named by its draft, wherever the probe held
        // it; a place two routes land at names each.
        let holder = DocumentPath::new(change.holder.as_str())
            .expect("a stored document path is a wire document path");
        let holders: Vec<Holder> = match documents.get(&place(&holder)) {
            Some(batch) => batch.iter().copied().map(Holder::Batch).collect(),
            None => vec![Holder::Outside(holder)],
        };
        let address = (change.link.target.clone(), change.link.protocol.clone());
        for holder in holders {
            named
                .entry(holder)
                .or_default()
                .entry(address.clone())
                .or_default()
                .insert(*route);
        }
    })?;

    let selector_keys = selector_keys(schema);
    let mut refused = BTreeMap::new();
    for (holder, addresses) in &named {
        // The fields each state the holder may end in holds a link the
        // routes may respell in; a holder holding none — its links in its
        // body, or written where the text layer cannot respell them — is
        // never judged.
        let (at, states) = match holder {
            Holder::Batch(at) => {
                let states = candidate_states(&drafts[*at]);
                (states[0].at.clone(), states)
            }
            Holder::Outside(holder) => match vault.before(holder)? {
                Before::Held(bytes) => {
                    if respelled(&bytes, addresses).next().is_none() {
                        continue;
                    }
                    let standing = standing(holder, &bytes, repairing.declared, repairing.case);
                    (
                        holder.clone(),
                        vec![State::of(holder.clone(), bytes, standing)],
                    )
                }
                // A holder that does not read holds no field the cascade
                // could respell; its cascade cannot compose either.
                Before::Unread => continue,
            },
        };
        let fields: Vec<(String, &BTreeSet<usize>)> = states
            .iter()
            .flat_map(|state| respelled(&state.bytes, addresses).collect::<Vec<_>>())
            .collect();
        if fields.is_empty() {
            continue;
        }
        let judged = ValueRead::of(&states, schema, &selector_keys, repairing);
        for (field, routes) in fields {
            if !judged.reads(&field) {
                continue;
            }
            for &route in routes {
                refused.entry(route).or_insert_with(|| {
                    let (passed, _) = drafts[route]
                        .passed()
                        .expect("a route the index names passed its own judgment");
                    passed.skipped(
                        SkipReason::RespellsAJudgedLink,
                        format!(
                            "moving the document to `{}` would respell its link in `{field}` \
                             of `{at}`, a field the rules read by value",
                            passed.to
                        ),
                    )
                });
            }
        }
    }
    let named = named
        .into_iter()
        .filter_map(|(holder, addresses)| match holder {
            Holder::Batch(at) => Some((at, addresses)),
            Holder::Outside(_) => None,
        })
        .collect();
    Ok(Respelled { refused, named })
}

#[cfg(test)]
thread_local! {
    /// Whether the respell check judges no route, as a fault in its local
    /// judgment would: what the host's backstop is proven against.
    static BLIND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `run`, with the respell check judging no route on this thread: a fault
/// injected into the planning's local judgment, which the host's judgment of
/// the whole plan must catch (`crate::apply`'s guard).
#[cfg(test)]
pub(crate) fn blinded<T>(run: impl FnOnce() -> T) -> T {
    BLIND.with(|blind| blind.set(true));
    let ran = run();
    BLIND.with(|blind| blind.set(false));
    ran
}

/// The stems whose bare wikilinks a route of `routes` may respell: the file
/// stem of each routed document a bare link names at its origin and not at
/// its destination, or the other way about, as the store's own
/// ambiguity-ignore rule reads the schema's set
/// ([`AmbiguityIgnore::admits`] for a one-segment target), folded as
/// the store's normalized suffix key spells one.
fn crossing_stems(
    routes: &[(usize, &super::routes::Passed)],
    schema: &VaultSchema,
    _repairing: &Repairing<'_>,
) -> BTreeSet<String> {
    if schema.ambiguity_ignore().is_empty() {
        return BTreeSet::new();
    }
    let ignore = AmbiguityIgnore::new(schema.ambiguity_ignore().iter().cloned());
    let named_bare = |path: &DocumentPath| ignore.admits(path.as_str(), 1);
    routes
        .iter()
        .filter(|(_, passed)| named_bare(&passed.from) != named_bare(&passed.to))
        .map(|(_, passed)| {
            norn_store::DocumentPath::from(&passed.to)
                .suffix_key()
                .split('/')
                .next()
                .expect("a document has a stem key")
                .to_string()
        })
        .collect()
}

/// Whether a cascade may respell `link`, a wikilink resolving before the
/// plan to exactly a routed document: any but a bare single-segment one,
/// and a bare one whose stem a route carries across the ambiguity-ignore
/// set, `crossing`.
fn may_respell(link: &norn_store::LinkFact, crossing: &BTreeSet<String>) -> bool {
    link.protocol.is_some()
        || link.target.contains('/')
        || norn_store::suffix_probe(&link.target).is_ok_and(|probe| {
            probe
                .ranges()
                .any(|(key, _)| crossing.contains(key.trim_end_matches('/')))
        })
}

/// Every frontmatter wikilink each batch document holds at a state it may
/// end in, probed from where it stands before the plan, and held where its
/// route lands where it has one.
fn probes(drafts: &[Draft<'_>]) -> Vec<ProbedLink> {
    let mut probed = Vec::new();
    for draft in drafts {
        let Some(compositions) = draft.compositions() else {
            continue;
        };
        let before_holder = stored(&compositions.reckoned.start.at);
        let after_holder = match draft.passed() {
            Some((passed, _)) => stored(&passed.to),
            None => before_holder.clone(),
        };
        let mut seen = BTreeSet::new();
        for state in candidate_states(draft) {
            for (_, link) in frontmatter_field_links(&state.bytes) {
                if seen.insert((link.target.clone(), link.protocol.clone(), link.embed)) {
                    probed.push(ProbedLink {
                        before_holder: before_holder.clone(),
                        after_holder: after_holder.clone(),
                        link,
                        written: false,
                    });
                }
            }
        }
    }
    probed
}

/// The states the document `draft` holds may end in: its before-state, its
/// fixes composed where it stands, and its route's move and fixes composed
/// where it lands, where it has one that passed its own judgment; each once.
fn candidate_states(draft: &Draft<'_>) -> Vec<State> {
    let Some(compositions) = draft.compositions() else {
        return Vec::new();
    };
    let mut states = vec![compositions.reckoned.start.clone()];
    for composed in [
        Some(&compositions.origin),
        compositions.destination.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let state = &composed.state;
        if !states
            .iter()
            .any(|seen| seen.at == state.at && Arc::ptr_eq(&seen.bytes, &state.bytes))
        {
            states.push(state.clone());
        }
    }
    states
}

/// Each frontmatter field of the document `bytes` spell holding a wikilink
/// of one of `addresses` the text layer can respell, with the routes that
/// may respell it; a field once per such link. A link the text layer cannot
/// place — no bytes a rewrite can write over — is left as written by every
/// cascade ([`norn_text::RewriteSkip::Unplaced`]), so it is never respelled.
fn respelled<'a>(
    bytes: &[u8],
    addresses: &'a BTreeMap<Address, BTreeSet<usize>>,
) -> impl Iterator<Item = (String, &'a BTreeSet<usize>)> {
    frontmatter_field_links(bytes)
        .into_iter()
        .filter(|(_, link)| link.span.is_some())
        .filter_map(|(field, link)| Some((field, addresses.get(&(link.target, link.protocol))?)))
}

/// The fields a holder's rules and field declarations read by value at any
/// of its candidate states (see the [module](self)).
struct ValueRead<'s> {
    schema: &'s VaultSchema,
    selector_keys: &'s BTreeSet<&'s str>,
    /// The fields a length limit or a forbiddance constrains, or a finding
    /// stands on, at some candidate state.
    judged: BTreeSet<String>,
}

impl<'s> ValueRead<'s> {
    /// What the rules selecting each of `states` read by value, each state's
    /// selection tallied on the rule counters.
    fn of(
        states: &[State],
        schema: &'s VaultSchema,
        selector_keys: &'s BTreeSet<&'s str>,
        repairing: &Repairing<'_>,
    ) -> Self {
        let mut judged = BTreeSet::new();
        for state in states {
            let frontmatter = written_fields(&state.bytes).unwrap_or_default();
            let mut work = RuleWork::default();
            let selecting =
                schema.selecting_rules(state.at.as_str(), &frontmatter, repairing.case, &mut work);
            count_rule_work(work);
            for (field, constraint) in schema.combined(&selecting).fields() {
                if constraint.max_length().is_some() || constraint.is_forbidden() {
                    judged.insert(field.to_string());
                }
            }
            // An undeclared tag's finding names the tag, not a field: the
            // tags field is read by value whatever it holds.
            judged.extend(
                state
                    .holds
                    .iter()
                    .filter(|held| held.kind != FindingKind::UndeclaredTag)
                    .filter_map(|held| held.field.clone()),
            );
        }
        ValueRead {
            schema,
            selector_keys,
            judged,
        }
    }

    /// Whether `field` is read by value.
    fn reads(&self, field: &str) -> bool {
        self.selector_keys.contains(field)
            || field == norn_text::TAGS_FIELD
            || !matches!(
                self.schema.declared_type(field),
                FieldType::Text | FieldType::Link
            )
            || self.judged.contains(field)
    }
}

/// `path` as the store names it.
fn stored(path: &DocumentPath) -> norn_store::DocumentPath {
    norn_store::DocumentPath::from(path)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the tree each case plans over.
mod tests {
    use norn_config::schema::{LocalTimestamp, NotALocalTimestamp};
    use norn_testkit::scratch::Scratch;
    use norn_wire::{CandidateHead, Confidence, FindingRow, RuleSet, Severity};

    use super::*;
    use crate::clock::OneReading;
    use crate::derivation::Declared;
    use crate::planner::control::SchemaPlace;
    use crate::planner::links::testing::TreeStore;
    use crate::planner::repair::{Over, Planned, plan};
    use crate::planner::view::TreeView;

    /// The rule set every misplaced row cites.
    const RULE_SET: u64 = 1;

    /// The rows of a misplaced finding of each of `routed`, in path order,
    /// numbered from 1, citing [`RULE_SET`].
    fn misplaced(routed: &[&str]) -> Vec<FindingRow> {
        let mut paths = routed.to_vec();
        paths.sort_unstable();
        paths
            .into_iter()
            .enumerate()
            .map(|(at, path)| {
                FindingRow::new(
                    at as u64 + 1,
                    FindingKind::Misplaced,
                    Severity::Warning,
                    DocumentPath::new(path).expect("a document path"),
                    None,
                    None,
                    CandidateHead::new([], 0).expect("an empty head"),
                    None,
                    "a finding",
                    1,
                )
                .citing(RULE_SET)
            })
            .collect()
    }

    /// The repair of the misplaced documents `routed` among `documents`,
    /// written to a tree on disk whose links a store derived, under `schema`.
    fn planned(schema: &str, documents: &[(&str, &str)], routed: &[&str]) -> Planned {
        tallied(schema, documents, routed).0
    }

    /// [`planned`], with the rule work the planning alone paid: the tree's
    /// derivation is not counted.
    fn tallied(
        schema: &str,
        documents: &[(&str, &str)],
        routed: &[&str],
    ) -> (Planned, norn_config::schema::RuleWork) {
        let scratch = Scratch::new("repair-respells");
        for (path, text) in documents {
            let at = scratch.join(path);
            std::fs::create_dir_all(at.parent().expect("a parent")).expect("a folder");
            std::fs::write(at, text).expect("a document");
        }
        let declared = Declared::pinned(
            norn_config::schema::VaultSchema::parse(schema.as_bytes()).expect("a schema"),
            "a fingerprint",
        );
        let rule_sets = [RuleSet::new(
            RULE_SET,
            declared
                .schema()
                .rules()
                .map(|rule| rule.name().to_string()),
        )
        .expect("a rule set")];
        let clock = || -> Result<LocalTimestamp, NotALocalTimestamp> {
            panic!("no route here reads the clock")
        };
        let one = OneReading::of(&clock);
        let repairing = Repairing {
            work: std::cell::Cell::new(crate::evidence::RepairSuggestionsCost::default()),
            declared: &declared,
            case: norn_wire::CaseFold::Exact,
            clock: &one,
            rule_sets: &rule_sets,
            threshold: Confidence::DEFAULT_THRESHOLD,
        };
        let view = TreeView::open(scratch.root(), &Default::default(), &SchemaPlace::default())
            .expect("a view");
        let store = TreeStore::over(scratch.root());
        let index = store.index();
        let reading = Over {
            view: &view,
            index: &index,
        };
        let rows = misplaced(routed);
        let (planned, paid) = crate::evidence::rule_work_of(|| {
            plan(
                &rows,
                &std::collections::BTreeMap::new(),
                &repairing,
                &reading,
            )
        });
        match planned {
            Ok(planned) => (planned, paid),
            Err(_) => panic!("the tree reads"),
        }
    }

    /// The reason each skip of `planned` gives, with its note.
    fn skips(planned: &Planned) -> Vec<(u64, SkipReason, String)> {
        planned
            .skipped
            .iter()
            .map(|skipped| {
                (
                    skipped.finding,
                    skipped.reason,
                    skipped.note.clone().unwrap_or_default(),
                )
            })
            .collect()
    }

    /// The paths each move of `planned` moves.
    fn moved(planned: &Planned) -> Vec<String> {
        planned
            .operations
            .iter()
            .filter_map(|operation| match &operation.kind {
                norn_wire::OperationKind::MoveDocument { from, .. } => {
                    Some(from.as_str().to_string())
                }
                _ => None,
            })
            .collect()
    }

    /// A rule routing a task into `tasks/`, and `extra` after it.
    fn routing(extra: &str) -> String {
        format!(
            "version: 1\nrules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['tasks/**'], route: 'tasks/'}}\n{extra}"
        )
    }

    /// The task the cases route.
    const TASK: (&str, &str) = ("loose/a.md", "---\ntype: task\n---\n# A\n");

    /// **A route whose cascade may respell a frontmatter wikilink in a field
    /// a rule reads by value skips as respelling a judged link, naming the
    /// holder and the field** — including declared non-text/non-link types with
    /// no standing finding and `vault://` links to root documents.
    #[test]
    fn routes_respelling_frontmatter_links_in_judged_fields_skip() {
        let cases: [(&str, &str, &str, &str); 8] = [
            (
                "a selector key",
                "  linked:\n    match: {frontmatter: {up: '[[loose/a]]'}}\n    required:\n      up:\n",
                "---\nup: \"[[loose/a]]\"\n---\n",
                "up",
            ),
            (
                "a closed set, which a link is always outside",
                "  hubs:\n    match: {frontmatter: {type: hub}}\n    one_of:\n      up: {values: [todo]}\n",
                "---\ntype: hub\nup: \"[[loose/a]]\"\n---\n",
                "up",
            ),
            (
                "a length limit",
                "  hubs:\n    match: {frontmatter: {type: hub}}\n    max_length:\n      up: 40\n",
                "---\ntype: hub\nup: \"[[loose/a]]\"\n---\n",
                "up",
            ),
            (
                "a forbiddance",
                "  hubs:\n    match: {frontmatter: {type: hub}}\n    forbidden:\n      up:\n",
                "---\ntype: hub\nup: \"[[loose/a]]\"\n---\n",
                "up",
            ),
            (
                "the tags",
                "",
                "---\ntags:\n  - \"[[loose/a]]\"\n---\n",
                "tags",
            ),
            (
                "a declared type",
                "fields:\n  up: {type: number}\n",
                "---\nup: \"[[loose/a]]\"\n---\n",
                "up",
            ),
            (
                "a standing finding",
                "fields:\n  up: {type: text, shape: list}\n",
                "---\nup: \"[[loose/a]]\"\n---\n",
                "up",
            ),
            (
                "a tags-typed field with no standing finding",
                "fields:\n  labels: {type: tags}\n",
                "---\nlabels:\n  - \"[[loose/a]]\"\n---\n",
                "labels",
            ),
        ];
        for (read, extra, holder, field) in cases {
            let schema = if extra.starts_with("fields") {
                format!(
                    "version: 1\n{extra}rules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['tasks/**'], route: 'tasks/'}}\n"
                )
            } else {
                routing(extra)
            };

            let planned = planned(&schema, &[TASK, ("h.md", holder)], &["loose/a.md"]);

            assert!(planned.operations.is_empty(), "{read}: {planned:?}");
            let [(finding, reason, note)] = skips(&planned)
                .try_into()
                .unwrap_or_else(|skips| panic!("{read}: one skip: {skips:?}"));
            assert_eq!(
                (finding, reason),
                (1, SkipReason::RespellsAJudgedLink),
                "{read}"
            );
            assert!(
                note.contains("`h.md`") && note.contains(&format!("`{field}`")),
                "{read}: {note}"
            );
        }

        // A `vault://` wikilink names a root document by path, not stem, so moving it skips.
        let vault_link = planned(
            &routing(LIMITED_UP),
            &[
                ("a.md", "---\ntype: task\n---\n# A\n"),
                ("h.md", "---\ntype: hub\nup: \"[[vault://a]]\"\n---\n"),
            ],
            &["a.md"],
        );
        assert!(vault_link.operations.is_empty(), "{vault_link:?}");
        assert_eq!(
            vault_link
                .skipped
                .iter()
                .map(|skip| skip.reason)
                .collect::<Vec<_>>(),
            [SkipReason::RespellsAJudgedLink]
        );
    }

    /// The rule limiting a hub's `up`, which reads it by value.
    const LIMITED_UP: &str =
        "  hubs:\n    match: {frontmatter: {type: hub}}\n    max_length:\n      up: 40\n";

    /// **A bare-stem backlink skips only when the route carries the stem across
    /// the ambiguity-ignore set**, judged by the store's own glob rules.
    #[test]
    fn bare_stem_links_skip_only_when_crossing_the_ambiguity_ignore_set() {
        let kept = planned(
            &routing(LIMITED_UP),
            &[TASK, ("h.md", "---\ntype: hub\nup: \"[[a]]\"\n---\n")],
            &["loose/a.md"],
        );
        assert_eq!(moved(&kept), ["loose/a.md"]);
        assert!(kept.skipped.is_empty(), "{kept:?}");

        let cases: [(&str, &str, &str, (&str, &str)); 4] = [
            ("a recursive glob", "archive/**", "archive/", TASK),
            ("a folder's own glob", "archive", "archive/", TASK),
            ("a one-level glob", "archive/*", "archive/old/", TASK),
            (
                "a root document",
                "**/a.md",
                "tasks/",
                ("a.md", "---\ntype: task\n---\n# A\n"),
            ),
        ];
        for (case, ignored, route, task) in cases {
            let schema = format!(
                "version: 1\npaths:\n  ambiguity_ignore: ['{ignored}']\nrules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['{route}**'], route: '{route}'}}\n{LIMITED_UP}"
            );

            let planned = planned(
                &schema,
                &[task, ("h.md", "---\ntype: hub\nup: \"[[a]]\"\n---\n")],
                &[task.0],
            );

            assert!(planned.operations.is_empty(), "{case}: {planned:?}");
            assert_eq!(
                planned
                    .skipped
                    .iter()
                    .map(|skip| skip.reason)
                    .collect::<Vec<_>>(),
                [SkipReason::RespellsAJudgedLink],
                "{case}"
            );
        }
    }

    /// **Unplaceable frontmatter links, unjudged fields, and body-only holders
    /// (outside or inside the batch) never skip a route or pay rule work.**
    #[test]
    fn unplaceable_unjudged_and_body_only_backlinks_never_skip_or_pay_rule_work() {
        let unplaceable = planned(
            &routing(LIMITED_UP),
            &[
                TASK,
                ("h.md", "---\ntype: hub\nup: [\"[[loose/a]]\"]\n---\n"),
            ],
            &["loose/a.md"],
        );
        assert_eq!(moved(&unplaceable), ["loose/a.md"]);
        assert!(unplaceable.skipped.is_empty(), "{unplaceable:?}");

        let unjudged_and_body = planned(
            &routing(LIMITED_UP),
            &[
                TASK,
                (
                    "h.md",
                    "---\ntype: hub\nup: \"[[a]]\"\nsee: \"[[loose/a]]\"\n---\nUp: [[loose/a]] and [a](loose/a.md)\n",
                ),
            ],
            &["loose/a.md"],
        );
        assert_eq!(moved(&unjudged_and_body), ["loose/a.md"]);
        assert!(
            unjudged_and_body.skipped.is_empty(),
            "{unjudged_and_body:?}"
        );

        let schema = routing(LIMITED_UP);
        let alone = tallied(&schema, &[TASK], &["loose/a.md"]);
        let held = tallied(
            &schema,
            &[
                TASK,
                (
                    "h.md",
                    "---\ntype: hub\nup: \"[[a]]\"\n---\nSee [[loose/a]].\n",
                ),
            ],
            &["loose/a.md"],
        );
        assert_eq!(moved(&held.0), ["loose/a.md"]);
        assert_eq!(held.1, alone.1);

        let batch_schema = routing(
            "  hubs:\n    match: {frontmatter: {type: hub}}\n    allowed_paths: {paths: ['shelf/**'], route: 'shelf/'}\n  shelved:\n    match: {path: 'shelf/**'}\n    required:\n      owner:\n",
        );
        let routed = ["h.md", "loose/a.md"];
        let tally = |hub: &str| {
            let (planned, paid) = tallied(&batch_schema, &[TASK, ("h.md", hub)], &routed);
            assert_eq!(moved(&planned), ["loose/a.md"]);
            assert_eq!(
                skips(&planned)
                    .into_iter()
                    .map(|(finding, reason, _)| (finding, reason))
                    .collect::<Vec<_>>(),
                [(1, SkipReason::BringsInRequiredFields)]
            );
            paid
        };
        assert_eq!(
            tally("---\ntype: hub\n---\n# Hub\nSee [[loose/a]].\n"),
            tally("---\ntype: hub\n---\n# Hub\n")
        );
    }

    /// **Batch holders and colliding routes are judged across every candidate
    /// state each document may end in.**
    #[test]
    fn batch_holders_and_colliding_routes_are_judged_across_candidate_states() {
        // Two routes landing at one place are each judged on their own document's states.
        let colliding_schema = routing(
            "  ups:\n    match: {frontmatter: {type: task}}\n    max_length:\n      up: 9\n",
        );
        let colliding = planned(
            &colliding_schema,
            &[
                ("x/a.md", "---\ntype: task\nup: \"[[x/a]]\"\n---\n"),
                ("y/a.md", "---\ntype: task\n---\n"),
            ],
            &["x/a.md", "y/a.md"],
        );
        assert_eq!(moved(&colliding), ["y/a.md"]);
        let [(finding, reason, note)] = skips(&colliding)
            .try_into()
            .unwrap_or_else(|skips| panic!("one skip: {skips:?}"));
        assert_eq!((finding, reason), (1, SkipReason::RespellsAJudgedLink));
        assert!(note.contains("`x/a.md`") && note.contains("`up`"), "{note}");

        // A holder moved by its own route is judged at its destination state too.
        let moved_holder_schema = routing(
            "  hubs:\n    match: {frontmatter: {type: hub}}\n    allowed_paths: {paths: ['shelf/**'], route: 'shelf/'}\n  shelved:\n    match: {path: 'shelf/**'}\n    max_length:\n      up: 40\n",
        );
        let moved_holder = planned(
            &moved_holder_schema,
            &[
                TASK,
                ("h/h.md", "---\ntype: hub\nup: \"[[loose/a]]\"\n---\n"),
            ],
            &["loose/a.md", "h/h.md"],
        );
        assert_eq!(moved(&moved_holder), ["h/h.md"]);
        let [(finding, reason, note)] = skips(&moved_holder)
            .try_into()
            .unwrap_or_else(|skips| panic!("one skip: {skips:?}"));
        assert_eq!((finding, reason), (2, SkipReason::RespellsAJudgedLink));
        assert!(note.contains("`h/h.md`") && note.contains("`up`"), "{note}");

        // A routed document's own frontmatter link to another routed document is judged.
        let peer_schema = routing(
            "  ups:\n    match: {frontmatter: {type: task}}\n    max_length:\n      up: 40\n",
        );
        let peer = planned(
            &peer_schema,
            &[
                ("loose/a.md", "---\ntype: task\nup: \"[[loose/a]]\"\n---\n"),
                ("loose/b.md", "---\ntype: task\nup: \"[[loose/a]]\"\n---\n"),
            ],
            &["loose/a.md", "loose/b.md"],
        );
        assert_eq!(moved(&peer), ["loose/b.md"]);
        assert_eq!(
            peer.skipped
                .iter()
                .map(|skip| (skip.finding, skip.reason))
                .collect::<Vec<_>>(),
            [(1, SkipReason::RespellsAJudgedLink)]
        );
    }

    /// **A body link's respelling never changes the body's tags**: the text
    /// layer proves every rewrite by reading it back — the same links,
    /// headings, tags and code, only the rewritten targets changed — and
    /// leaves a link it cannot so respell as written
    /// (`RewriteSkip::Unrepresentable`). The respell check rests on it: a
    /// cascade judged neutral for a document's body is neutral for the
    /// schema, which reads a body for its tags alone. Each case respells a
    /// link beside a tag to targets that would hide one, reveal one or write
    /// one, and the tags read back as they were.
    #[test]
    fn a_body_links_respelling_never_changes_the_bodys_tags() {
        use norn_text::{AddressRewrite, Document, LinkFamily};

        let bodies = [
            "see [[a]] and #tag here -->\n",
            "x <!-- [[a]] #hidden -->\n",
            "[[a]] #tag `code` \">\n",
            "see [x](a) #tag\n",
            "#first [[a]]#second\n",
        ];
        let targets = [
            "<!--", "-->", "<x y=\"", "b #new", "#new", "b`", "tasks/a", "b\\",
        ];
        let tags = |text: &str| -> Vec<String> {
            Document::parse(text)
                .tags()
                .into_iter()
                .map(|tag| tag.name)
                .collect()
        };
        for body in bodies {
            for family in [LinkFamily::Wikilink, LinkFamily::Markdown] {
                for to in targets {
                    let rewritten = Document::parse(body)
                        .rewrite_links(&[AddressRewrite::new(family, "a", to)])
                        .expect("a batch proven within its reads");
                    assert_eq!(
                        tags(&rewritten.text),
                        tags(body),
                        "{body:?} respelled to {to:?} as {:?}",
                        rewritten.text
                    );
                }
            }
        }
    }
}
