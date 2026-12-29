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
//! keeps naming the document while every stem's documents stay counted as they
//! were. Two ways a route changes that are read here ([`recounted_stems`]):
//! naming the file, it takes a document out of its old stem and into a new
//! one, where a bare link to another routed document of that stem would name
//! both; or it carries a document of the stem across the schema's
//! ambiguity-ignore set — as the store's own rule reads the set, so a document
//! a bare link names on one side of its route and not the other. Such a stem's
//! bare links may be respelled too. A
//! `vault://` or path-qualified wikilink may be respelled. A link the text
//! layer cannot place — a flow list's item, an escaped scalar — has no bytes
//! a rewrite can write over, so every cascade leaves it as written, advised
//! on as a Layer 4 move advises on it, and it is never respelled. A placed
//! link no spelling of the destination reads back for is still counted as
//! one that may be respelled: which spelling reads back is the resolution's
//! to find, and counting it keeps the check local.
//!
//! **A route off the root is judged by the text its bare links take.** A
//! document at the vault root is named by its bare stem ahead of any other of
//! that name, so moving it out from beside one leaves the bare link naming
//! several, and its cascade respells the link though no stem is recounted.
//! What it is respelled to is known here ([`Leaving`]), so each holder is
//! judged with that text at every state it may end in, and the route skips
//! only where a holder is then judged differently: a note whose links break
//! nothing still moves. Which spelling names the document alone can turn on
//! where the batch's other routes land, so **every spelling they leave
//! possible is judged**. These routes are settled one at a time in batch
//! order, once every other route is, each on its holders as the ones before it
//! leave them ([`settle_leaving`]): two links within a rule apart and past it
//! together move one note and leave the other for the next repair.
//!
//! **A route respells its own document's links too.** A relative link the
//! document holds is respelled toward the file it named, whether that file
//! moves or stays, broken links included, where its spelling from the
//! destination names another path (`crate::planner::cascade`). The new
//! spelling is known here ([`own_links`]): a link in a field read by value
//! names a file that stays, since a route moving that file is one this check
//! skips. So the document composed where it lands is judged as those links
//! leave it ([`respelled_own`]), and its route skips only where that brings in
//! a violation or changes whether a selected finding holds.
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
//! composed where it lands, where its route passes its own judgment, before
//! and after its own relative links are respelled there. Judging
//! the union makes each route's answer independent of whether its holder's own
//! route is made, so routes need no order here.
//!
//! **A holder's link and heading fixes are judged against the routes, not
//! the other way about.** They compose after the routes are settled
//! (`super::bare_link`), so no candidate state holds them; a link fix can bring
//! its holder under a rule — one selecting by the link it writes — that reads
//! by value a field holding a link a settled route may respell, or that the
//! holder's own respelled links break. Each such fix is judged on the state it
//! composes to ([`vetoed`]), over the links of the holder the routes the check
//! let stand may respell ([`Respelled::respellable`]), and skipped as one the
//! judge would refuse: the route stands, as it was judged.
//!
//! **The cost is linear in the links under the routed documents' keys**: one
//! batched read of the index, the routed documents' frontmatter links probed
//! once per candidate state, each holder outside the batch with a link that
//! may be respelled read once at its before-state, through the view the plan
//! resolves on — which reads it again from memory where its cascade composes
//! it — and judged once only where a frontmatter field of it holds such a
//! link. The holder is read because its cascade composes the rewrite from
//! those bytes, which also tell whether a frontmatter field holds such a
//! link; one whose links stand in its body alone is never judged. The routes
//! off the root add one resolution of their links' candidate spellings and one
//! judgment of each holder's state per such link and spelling, and none where
//! those links still name their documents.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_config::schema::{FieldType, RuleWork, VaultSchema};
use norn_fs::NormalizedPath;
use norn_store::{AmbiguityIgnore, LinkFact, LinkFamily, PathOverlay, ProbedLink};
use norn_wire::{
    DocumentPath, FindingKind, LinkKey, LinkRewrite, Resolves, SchemaViolation, SkipReason,
    SkippedFinding,
};

use super::{Document, Draft, Reckoned, State};
use crate::applier::{Held, standing, verdict};
use crate::derivation::{frontmatter_field_links, written_fields};
use crate::evidence::count_rule_work;
use crate::planner::link_spelling::candidate_spellings;
use crate::planner::links::{address, entry_key, spelled};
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

/// A bare link naming a document its route takes off the vault root from
/// beside another of its name, which the cascade respells.
#[derive(Clone)]
struct Leaving {
    /// The route, by its draft's position.
    route: usize,
    /// Each target the link may be respelled to, shortest first.
    spellings: Vec<String>,
}

/// The rewrites respelling each link of `leaving` the frontmatter of `state`
/// holds where the text layer can place it, each to its spelling at `round`,
/// or its last where it has fewer.
fn leaving_rewrites(
    state: &State,
    leaving: &BTreeMap<Address, Leaving>,
    round: usize,
) -> Vec<LinkRewrite> {
    let rewrites: BTreeMap<String, LinkRewrite> = frontmatter_field_links(&state.bytes)
        .into_iter()
        .filter(|(_, link)| link.span.is_some())
        .filter_map(|(_, link)| {
            let written = (link.target.clone(), link.protocol.clone());
            let spellings = &leaving.get(&written)?.spellings;
            let to = spellings.get(round).or(spellings.last())?;
            let rewrite = LinkRewrite::new(
                state.at.clone(),
                norn_wire::LinkFamily::Wikilink,
                address(&link),
                address(&spelled(&link, to)),
            );
            Some((address(&link), rewrite))
        })
        .collect();
    rewrites.into_values().collect()
}

/// How many rounds judge every spelling of `leaving`.
fn rounds(leaving: &BTreeMap<Address, Leaving>) -> usize {
    leaving
        .values()
        .map(|leaving| leaving.spellings.len())
        .max()
        .unwrap_or(0)
}

/// What the respell check found: the routes it skips, and, for each batch
/// document holding a frontmatter wikilink a route may respell, each such
/// link's address with the routes that may respell it, by the draft's
/// position; and the rewrites each route makes of its own document's links.
#[derive(Default)]
pub(in crate::planner::repair) struct Respelled {
    pub(in crate::planner::repair) refused: BTreeMap<usize, SkippedFinding>,
    named: BTreeMap<usize, BTreeMap<Address, BTreeSet<usize>>>,
    own: BTreeMap<usize, Vec<LinkRewrite>>,
    /// The bare links each batch document holds that a route off the root
    /// respells, by the draft's position.
    leaving: BTreeMap<usize, BTreeMap<Address, Leaving>>,
}

/// The links of one batch document the settled routes may respell.
#[derive(Default)]
pub(in crate::planner::repair) struct Respellable {
    /// Each address its frontmatter writes naming a document they move, with
    /// one such move: where the document stands, and where it lands.
    moved: BTreeMap<Address, (DocumentPath, DocumentPath)>,
    /// The rewrites its own route makes of its relative links ([`own_links`]).
    own: Vec<LinkRewrite>,
    /// The bare links it holds that a settled route off the root respells.
    leaving: BTreeMap<Address, Leaving>,
}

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
        let mut settled: BTreeMap<usize, Respellable> = BTreeMap::new();
        for (at, addresses) in &self.named {
            for (address, routes) in addresses {
                if let Some(to) = routes.iter().find_map(moved) {
                    let links = settled.entry(*at).or_default();
                    links.moved.insert(address.clone(), to);
                }
            }
        }
        for (at, own) in &self.own {
            if !refused.contains_key(at) {
                settled.entry(*at).or_default().own = own.clone();
            }
        }
        for (at, leaving) in &self.leaving {
            for (address, leaving) in leaving {
                if moved(&leaving.route).is_some() {
                    let links = settled.entry(*at).or_default();
                    links.leaving.insert(address.clone(), leaving.clone());
                }
            }
        }
        settled
    }
}

/// Why a fix composing the document `reckoned` holds to `state`, as
/// `document` judges it, is one the plan would be refused for: with a link of
/// `respellable` respelled, `state` is judged differently, or reads by value a
/// field holding a link to a document a settled route moves. `None` where it
/// is not. **A state no candidate state of its document is — one its link and
/// heading fixes, composed after the routes are settled, reach — is judged
/// here**, so the fix is refused rather than the route.
pub(super) fn vetoed(
    reckoned: &Reckoned<'_>,
    document: &Document<'_>,
    state: &State,
    respellable: Option<&Respellable>,
) -> Option<String> {
    let links = respellable?;
    let left = match respelled_own(reckoned, document, state, &links.own) {
        Ok(left) => left,
        Err(field) => {
            return Some(format!(
                "with the fix, moving `{}` to `{}` would respell its link in `{field}` so that \
                 a rule judges it differently",
                reckoned.start.at, state.at
            ));
        }
    };
    let mut states: Vec<State> = std::iter::once(state.clone()).chain(left).collect();
    let landed = states.last().expect("the state itself").clone();
    for round in 0..rounds(&links.leaving) {
        let rewrites = leaving_rewrites(&landed, &links.leaving, round);
        match respelled_own(reckoned, document, &landed, &rewrites) {
            Ok(respelled) => states.extend(respelled),
            Err(field) => {
                return Some(format!(
                    "with the fix, moving a note its link in `{field}` names would respell that \
                     link so that a rule judges `{}` differently",
                    state.at
                ));
            }
        }
    }
    let fields: Vec<(String, &(DocumentPath, DocumentPath))> =
        frontmatter_field_links(&state.bytes)
            .into_iter()
            .filter(|(_, link)| link.span.is_some())
            .filter_map(|(field, link)| {
                Some((field, links.moved.get(&(link.target, link.protocol))?))
            })
            .collect();
    if fields.is_empty() {
        return None;
    }
    let schema = document.schema();
    let selector_keys = selector_keys(schema);
    let judged = ValueRead::of(&states, schema, &selector_keys, document.repairing);
    let (field, (from, to)) = fields.into_iter().find(|(field, _)| judged.reads(field))?;
    Some(format!(
        "the link brings `{}` under a rule reading `{field}` by value, whose link the move of \
         `{from}` to `{to}` would respell",
        state.at
    ))
}

/// `state` of the document `reckoned` holds as the rewrites `own` of its own
/// relative links leave it, where `document` judges that alike; `None` where
/// they change nothing. Where it is judged differently — it holds a violation
/// `state` does not, or a selected finding holds in one alone — the frontmatter
/// field whose link is the cause.
fn respelled_own(
    reckoned: &Reckoned<'_>,
    document: &Document<'_>,
    state: &State,
    own: &[LinkRewrite],
) -> Result<Option<State>, String> {
    respelled_as(state, own, document.schema(), &reckoned.found, |bytes| {
        document.assessed(state, &state.at, bytes)
    })
}

/// `state` as `rewrites` of its frontmatter links leave it, where `judge`, its
/// document's judgment of the bytes they compose, finds it judged alike: no
/// violation introduced, and each finding of `found` holding in both or in
/// neither. `None` where they change nothing; else the field whose link is
/// the cause.
fn respelled_as(
    state: &State,
    rewrites: &[LinkRewrite],
    schema: &VaultSchema,
    found: &[Option<Held>],
    judge: impl FnOnce(Arc<[u8]>) -> (State, Vec<SchemaViolation>),
) -> Result<Option<State>, String> {
    if rewrites.is_empty() {
        return Ok(None);
    }
    // A batch the text layer cannot prove is the resolution's to refuse, as
    // any move's is.
    let Ok(rewritten) = crate::planner::edit::rewritten(&state.bytes, rewrites) else {
        return Ok(None);
    };
    let (left, introduced) = judge(rewritten.bytes);
    let changed: Vec<Option<&str>> = introduced
        .iter()
        .map(|violation| violation.target.as_deref())
        .chain(
            found
                .iter()
                .flatten()
                .filter(|finding| {
                    state.holding(finding).is_some() != left.holding(finding).is_some()
                })
                .map(|finding| finding.field.as_deref()),
        )
        .collect();
    if changed.is_empty() {
        return Ok(Some(left));
    }
    // The field changed, or else one a rule selects by: a finding on another
    // field came or went with that rule.
    let selecting = selector_keys(schema);
    let cause = frontmatter_field_links(&state.bytes)
        .into_iter()
        .filter(|(_, link)| {
            link.span.is_some() && rewrites.iter().any(|to| to.from == address(link))
        })
        .map(|(field, _)| field)
        .min_by_key(|field| {
            (
                !changed.contains(&Some(field)),
                !selecting.contains(field.as_str()),
            )
        });
    Err(cause.unwrap_or_default())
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
    let recounted = recounted_stems(&routes, schema);
    // How many routes land at each place.
    let mut landings: BTreeMap<NormalizedPath, usize> = BTreeMap::new();
    for (_, passed) in &routes {
        *landings.entry(place(&passed.to)).or_default() += 1;
    }

    let mut overlay = PathOverlay::new();
    for (_, passed) in &routes {
        overlay =
            overlay
                .with(stored(&passed.from), true, false)
                .with(stored(&passed.to), false, true);
    }
    let probed = probes(drafts);

    // The stored path of each document a relative link names, by its
    // comparison key: a link may write its letters otherwise.
    let mut stood: BTreeMap<String, String> = BTreeMap::new();
    // The links several documents answer, by the holder each is judged from
    // and the address it writes: a cascade leaves each as written.
    let mut ambiguous: BTreeSet<(String, Address)> = BTreeSet::new();
    // The routes each holder's links name, by the address the link writes.
    let mut named: BTreeMap<Holder, BTreeMap<Address, BTreeSet<usize>>> = BTreeMap::new();
    // The bare links a route off the root leaves naming several documents, by
    // the address each writes, and the addresses each holder writes them by.
    let mut left_naming: BTreeMap<Address, (usize, LinkFact)> = BTreeMap::new();
    let mut leaving_holders: BTreeMap<Holder, BTreeSet<Address>> = BTreeMap::new();
    vault.links(&overlay, &probed, &mut |change| {
        if change.link.family != LinkFamily::Wikilink {
            return;
        }
        if matches!(change.before, Resolves::Several {}) {
            let written = (change.link.target.clone(), change.link.protocol.clone());
            ambiguous.insert((change.holder.as_str().to_string(), written));
        }
        let Resolves::One { path } = &change.before else {
            return;
        };
        if change.link.target.starts_with('.') {
            stood.insert(
                norn_store::comparison_key(path.as_str()),
                path.as_str().to_string(),
            );
        }
        let Some(route) = origins.get(&place(path)) else {
            return;
        };
        let respells = may_respell(&change.link, &recounted);
        // No route changes how many documents a stem not recounted names, so
        // whether such a link still names its document is the same whichever
        // of the batch's other routes are made: but where another lands at the
        // same place, one of the two documents stays where it stands.
        let still = |path: &DocumentPath| {
            let lands = place(path);
            landings.get(&lands) == Some(&1)
                && drafts[*route]
                    .passed()
                    .is_some_and(|(passed, _)| place(&passed.to) == lands)
        };
        if !respells && matches!(&change.after, Resolves::One { path } if still(path)) {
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
        let written = (change.link.target.clone(), change.link.protocol.clone());
        if !respells {
            for holder in holders {
                let addresses = leaving_holders.entry(holder).or_default();
                addresses.insert(written.clone());
            }
            left_naming
                .entry(written)
                .or_insert_with(|| (*route, change.link.clone()));
            return;
        }
        for holder in holders {
            named
                .entry(holder)
                .or_default()
                .entry(written.clone())
                .or_default()
                .insert(*route);
        }
    })?;

    let selector_keys = selector_keys(schema);
    let mut refused = BTreeMap::new();
    // Each route's rewrites of its own document's links, and the state they
    // leave it in where it lands.
    let mut own = BTreeMap::new();
    let mut landed: BTreeMap<usize, State> = BTreeMap::new();
    for (at, passed) in &routes {
        let (_, compositions) = drafts[*at]
            .passed()
            .expect("the route passed its own judgment");
        let Some(destination) = &compositions.destination else {
            continue;
        };
        let (reckoned, lands) = (&compositions.reckoned, &destination.state);
        let links = own_links(passed, lands, &stood, &ambiguous);
        match respelled_own(reckoned, &reckoned.document, lands, &links) {
            Ok(None) => {}
            Ok(Some(left)) => {
                landed.insert(*at, left);
                own.insert(*at, links);
            }
            Err(field) => {
                refused.insert(*at, respelling_skip(passed, &field, &passed.from));
            }
        }
    }
    for (holder, addresses) in &named {
        // The fields each state the holder may end in holds a link the
        // routes may respell in; a holder holding none — its links in its
        // body, or written where the text layer cannot respell them — is
        // never judged.
        let (at, mut states) = match holder {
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
        if let Holder::Batch(at) = holder {
            states.extend(landed.get(at).cloned());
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
                    respelling_skip(passed, &field, &at)
                });
            }
        }
    }
    let leaving = leaving(left_naming, &routes, vault)?;
    let mut leaving_links: BTreeMap<usize, BTreeMap<Holder, BTreeMap<Address, Leaving>>> =
        BTreeMap::new();
    for (holder, addresses) in leaving_holders {
        for address in addresses {
            let link = leaving[&address].clone();
            leaving_links
                .entry(link.route)
                .or_default()
                .entry(holder.clone())
                .or_default()
                .insert(address, link);
        }
    }
    settle_leaving(
        drafts,
        repairing,
        vault,
        &leaving_links,
        &named,
        &landed,
        &mut refused,
    )?;
    let mut held: BTreeMap<usize, BTreeMap<Address, Leaving>> = BTreeMap::new();
    for (holder, links) in leaving_links.into_values().flatten() {
        if let Holder::Batch(at) = holder {
            held.entry(at).or_default().extend(links);
        }
    }
    let named = named
        .into_iter()
        .filter_map(|(holder, addresses)| match holder {
            Holder::Batch(at) => Some((at, addresses)),
            Holder::Outside(_) => None,
        })
        .collect();
    Ok(Respelled {
        refused,
        named,
        own,
        leaving: held,
    })
}

/// Refuse each route of `leaving`, off the root, whose bare links respelled
/// leave a holder judged differently, or bring it under a rule reading by
/// value a field holding a link of `named` a route still standing may respell.
/// `leaving` holds each such route's links by their holder, and `landed` the
/// state each routed document's own links leave it in.
///
/// **One route at a time, in batch order**, each on its holders as the routes
/// already let stand leave them, so links of several routes in one holder are
/// judged together. Where a link may take several spellings, each is judged,
/// and the holder is carried to the next route with the longest. A plan a
/// shorter one would break there is the whole plan's judgment to refuse
/// (`crate::apply`).
fn settle_leaving<R: Reading>(
    drafts: &[Draft<'_>],
    repairing: &Repairing<'_>,
    vault: &R,
    leaving: &BTreeMap<usize, BTreeMap<Holder, BTreeMap<Address, Leaving>>>,
    named: &BTreeMap<Holder, BTreeMap<Address, BTreeSet<usize>>>,
    landed: &BTreeMap<usize, State>,
    refused: &mut BTreeMap<usize, SkippedFinding>,
) -> Result<(), R::Error> {
    let schema = repairing.declared.schema();
    let selector_keys = selector_keys(schema);
    let mut stands: BTreeMap<&Holder, Vec<State>> = BTreeMap::new();
    for (route, holders) in leaving {
        if refused.contains_key(route) {
            continue;
        }
        let mut left: Vec<(&Holder, Vec<State>)> = Vec::new();
        let mut broken = None;
        'holders: for (holder, links) in holders {
            if !stands.contains_key(holder) {
                let states = match holder {
                    Holder::Batch(at) => candidate_states(&drafts[*at])
                        .into_iter()
                        .chain(landed.get(at).cloned())
                        .collect(),
                    Holder::Outside(path) => match vault.before(path)? {
                        Before::Held(bytes) if holds_placed(&bytes, links) => {
                            let standing =
                                standing(path, &bytes, repairing.declared, repairing.case);
                            vec![State::of(path.clone(), bytes, standing)]
                        }
                        Before::Held(_) | Before::Unread => continue,
                    },
                };
                stands.insert(holder, states);
            }
            let mut respelled_states = Vec::new();
            for state in &stands[holder] {
                let mut last = state.clone();
                for round in 0..rounds(links) {
                    let rewrites = leaving_rewrites(state, links, round);
                    let judged = match holder {
                        Holder::Batch(at) => {
                            let reckoned = &drafts[*at]
                                .compositions()
                                .expect("a batch holder composes")
                                .reckoned;
                            respelled_own(reckoned, &reckoned.document, state, &rewrites)
                        }
                        Holder::Outside(path) => {
                            respelled_as(state, &rewrites, schema, &[], |bytes| {
                                let judged = verdict(
                                    &state.standing,
                                    &state.standing,
                                    path,
                                    &bytes,
                                    repairing.declared,
                                    repairing.case,
                                );
                                let left = State::of(path.clone(), bytes, judged.standing);
                                (left, judged.introduced)
                            })
                        }
                    };
                    match judged {
                        Ok(None) => {}
                        Ok(Some(respelled)) => {
                            if let Some(field) = brought_under(
                                &respelled,
                                named.get(holder),
                                refused,
                                &rewrites,
                                |states| ValueRead::of(states, schema, &selector_keys, repairing),
                            ) {
                                broken = Some((field, state.at.clone()));
                                break 'holders;
                            }
                            last = respelled;
                        }
                        Err(field) => {
                            broken = Some((field, state.at.clone()));
                            break 'holders;
                        }
                    }
                }
                respelled_states.push(last);
            }
            left.push((holder, respelled_states));
        }
        match broken {
            Some((field, holder)) => {
                let (passed, _) = drafts[*route]
                    .passed()
                    .expect("a route the index names passed its own judgment");
                refused.insert(*route, breaking_skip(passed, &field, &holder));
            }
            None => stands.extend(left),
        }
    }
    Ok(())
}

/// Whether the frontmatter `bytes` spell holds a link of `links` the text
/// layer can respell.
fn holds_placed(bytes: &[u8], links: &BTreeMap<Address, Leaving>) -> bool {
    frontmatter_field_links(bytes)
        .into_iter()
        .any(|(_, link)| link.span.is_some() && links.contains_key(&(link.target, link.protocol)))
}

/// The field holding a link of `rewrites` where `state`, which they left,
/// reads by value a field holding a link of `named` that a route not
/// `refused` may respell; `None` where it reads none.
fn brought_under<'s>(
    state: &State,
    named: Option<&BTreeMap<Address, BTreeSet<usize>>>,
    refused: &BTreeMap<usize, SkippedFinding>,
    rewrites: &[LinkRewrite],
    read: impl FnOnce(&[State]) -> ValueRead<'s>,
) -> Option<String> {
    let fields: Vec<String> = respelled(&state.bytes, named?)
        .filter(|(_, routes)| routes.iter().any(|route| !refused.contains_key(route)))
        .map(|(field, _)| field)
        .collect();
    if fields.is_empty() {
        return None;
    }
    let read = read(std::slice::from_ref(state));
    fields.iter().any(|field| read.reads(field)).then(|| {
        frontmatter_field_links(&state.bytes)
            .into_iter()
            .find(|(_, link)| rewrites.iter().any(|to| to.to == address(link)))
            .map(|(field, _)| field)
            .unwrap_or_default()
    })
}

/// The targets each link of `naming`, a bare link its route leaves naming
/// several documents, may be respelled to, read through `vault`: the cascade
/// writes the first candidate naming the document alone
/// ([`candidate_spellings`]). The candidates are read with a document standing
/// at every place the other `routes` leave and at every place they land, so
/// one naming the document alone there does so whichever of them are made, and
/// none after it is ever written; one before it may be.
fn leaving<R: Reading>(
    naming: BTreeMap<Address, (usize, LinkFact)>,
    routes: &[(usize, &super::routes::Passed)],
    vault: &R,
) -> Result<BTreeMap<Address, Leaving>, R::Error> {
    if naming.is_empty() {
        return Ok(BTreeMap::new());
    }
    let passed: BTreeMap<usize, &super::routes::Passed> = routes.iter().copied().collect();
    // Each place holds its document on both sides, so no link the index holds
    // is judged again: only the candidates are.
    let overlay = routes
        .iter()
        .fold(PathOverlay::new(), |overlay, (_, passed)| {
            overlay
                .with(stored(&passed.from), true, true)
                .with(stored(&passed.to), true, true)
        });
    let key = |route: usize, link: &LinkFact, spelling: &str| {
        LinkKey::new(
            passed[&route].to.clone(),
            norn_wire::LinkFamily::Wikilink,
            address(&spelled(link, spelling)),
        )
    };
    let candidates: Vec<(Address, usize, LinkFact, Vec<String>)> = naming
        .into_iter()
        .map(|(written, (route, link))| {
            let to = stored(&passed[&route].to);
            // The bare stem is the spelling that no longer names it alone.
            let spellings = candidate_spellings(&to, &link, &to)
                .into_iter()
                .filter(|spelling| spelling.contains('/'))
                .collect();
            (written, route, link, spellings)
        })
        .collect();
    let keys: Vec<LinkKey> = candidates
        .iter()
        .flat_map(|(_, route, link, spellings)| spellings.iter().map(|to| key(*route, link, to)))
        .collect();
    let resolved = vault.resolutions(&overlay, &keys)?;
    Ok(candidates
        .into_iter()
        .map(|(written, route, link, mut spellings)| {
            let lands = vault.place(&passed[&route].to);
            let alone = spellings.iter().position(|spelling| {
                matches!(
                    resolved.get(&entry_key(&key(route, &link, spelling))),
                    Some(Resolves::One { path }) if vault.place(path) == lands
                )
            });
            if let Some(alone) = alone {
                spellings.truncate(alone + 1);
            }
            (written, Leaving { route, spellings })
        })
        .collect())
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

/// The skip of the route `passed`, whose cascade may respell a link in the
/// field `field` of the document at `holder`, which the rules read by value.
fn respelling_skip(
    passed: &super::routes::Passed,
    field: &str,
    holder: &DocumentPath,
) -> SkippedFinding {
    passed.skipped(
        SkipReason::RespellsAJudgedLink,
        format!(
            "moving the document to `{}` would respell its link in `{field}` of `{holder}`, a \
             field the rules read by value",
            passed.to
        ),
    )
}

/// The skip of the route `passed`, off the root, which would respell the bare
/// link naming its document in the field `field` of the document at `holder`
/// so that a rule judges that document differently.
fn breaking_skip(
    passed: &super::routes::Passed,
    field: &str,
    holder: &DocumentPath,
) -> SkippedFinding {
    passed.skipped(
        SkipReason::RespellsAJudgedLink,
        format!(
            "moving the document to `{}` would respell its link in `{field}` of `{holder}` so \
             that a rule judges `{holder}` differently",
            passed.to
        ),
    )
}

/// The rewrites the move of the routed document `passed` makes of its own
/// frontmatter wikilinks, composed where it lands as `lands`: each placed link
/// whose path reads as another from the destination than from where the
/// document stood, spelled toward the file it named as the cascade spells it.
/// Only a relative link reads from its holder's folder, so no other link is
/// one. `stood` holds each document they name as its path spells it; a
/// link naming none is followed by the path it spells.
///
/// A link of `ambiguous` is left as written, as the cascade leaves it. One link
/// the cascade spells otherwise is spelled so here, and lets no refused plan
/// through: one naming a document another route moves, which no rule reads by
/// value or that route is skipped.
fn own_links(
    passed: &super::routes::Passed,
    lands: &State,
    stood: &BTreeMap<String, String>,
    ambiguous: &BTreeSet<(String, Address)>,
) -> Vec<LinkRewrite> {
    let (from, to) = (stored(&passed.from), stored(&passed.to));
    let own: BTreeMap<String, LinkRewrite> = frontmatter_field_links(&lands.bytes)
        .into_iter()
        .filter(|(_, link)| link.span.is_some())
        .filter(|(_, link)| {
            let written = (link.target.clone(), link.protocol.clone());
            !ambiguous.contains(&(to.as_str().to_string(), written))
        })
        .filter_map(|(_, link)| {
            let spelled = norn_store::spelled_path(&link, &from)?;
            let key = norn_store::comparison_key(&spelled);
            if norn_store::spelled_path(&link, &to)
                .is_some_and(|path| norn_store::comparison_key(&path) == key)
            {
                return None;
            }
            let named = norn_store::named_paths(&link, &from)
                .iter()
                .find_map(|path| stood.get(&norn_store::comparison_key(path)))
                .unwrap_or(&spelled);
            let respelled = norn_store::relative_wikilink_spelling(&to, named, &link.target);
            let written = address(&link);
            let rewrite = LinkRewrite::new(
                passed.to.clone(),
                norn_wire::LinkFamily::Wikilink,
                written.clone(),
                respelled,
            );
            Some((written, rewrite))
        })
        .collect();
    own.into_values().collect()
}

/// The stems a bare wikilink may stop naming one document by once `routes`
/// land, folded as the store's normalized suffix key spells one: the stem a
/// route naming the file takes its document from and the one it brings it to,
/// and the stem of each routed document a bare link names at its origin and
/// not at its destination, or the other way about, as the store's own
/// ambiguity-ignore rule reads the schema's set ([`AmbiguityIgnore::admits`]
/// for a one-segment target).
fn recounted_stems(
    routes: &[(usize, &super::routes::Passed)],
    schema: &VaultSchema,
) -> BTreeSet<String> {
    let ignore = AmbiguityIgnore::new(schema.ambiguity_ignore().iter().cloned());
    let named_bare = |path: &DocumentPath| ignore.admits(path.as_str(), 1);
    let stem = |path: &DocumentPath| {
        stored(path)
            .suffix_key()
            .split('/')
            .next()
            .expect("a document has a stem key")
            .to_string()
    };
    routes
        .iter()
        .flat_map(|(_, passed)| {
            let (from, to) = (stem(&passed.from), stem(&passed.to));
            let recounted = from != to || named_bare(&passed.from) != named_bare(&passed.to);
            [from, to].into_iter().filter(move |_| recounted)
        })
        .collect()
}

/// Whether a cascade may respell `link`, a wikilink resolving before the
/// plan to exactly a routed document: any but a bare single-segment one,
/// and a bare one whose stem the routes recount, `recounted`.
fn may_respell(link: &norn_store::LinkFact, recounted: &BTreeSet<String>) -> bool {
    link.protocol.is_some()
        || link.target.contains('/')
        || norn_store::suffix_probe(&link.target).is_ok_and(|probe| {
            probe
                .ranges()
                .any(|(key, _)| recounted.contains(key.trim_end_matches('/')))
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
        tallied_rows(schema, documents, &misplaced(routed))
    }

    /// [`tallied`], over the findings `rows`.
    fn tallied_rows(
        schema: &str,
        documents: &[(&str, &str)],
        rows: &[FindingRow],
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
        let (planned, paid) = crate::evidence::rule_work_of(|| {
            plan(
                rows,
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

    /// **A route naming the file respells bare links too**: one to the moved
    /// document by its old stem, and one to another routed document whose stem
    /// the new name takes; each in a judged field skips the route it names, and
    /// a route keeping the stem as the store folds it skips none.
    #[test]
    fn a_route_naming_the_file_is_judged_by_the_bare_links_it_respells() {
        let schema = format!(
            "version: 1\nrules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['tasks/**'], route: 'tasks/{{{{frontmatter.to}}}}.md'}}\n  kept:\n    match: {{frontmatter: {{type: kept}}}}\n    allowed_paths: {{paths: ['kept/**'], route: 'kept/'}}\n{LIMITED_UP}"
        );
        let named = |to: &str, holder: &str| {
            planned(
                &schema,
                &[
                    ("loose/a.md", &format!("---\ntype: task\nto: {to}\n---\n")),
                    ("loose/rail.md", "---\ntype: kept\n---\n"),
                    (
                        "h.md",
                        &format!("---\ntype: hub\nup: \"[[{holder}]]\"\n---\n"),
                    ),
                ],
                &["loose/a.md", "loose/rail.md"],
            )
        };
        for (to, holder, skipped, still) in [
            ("b", "a", 1, "loose/rail.md"),
            ("rail", "rail", 2, "loose/a.md"),
        ] {
            let planned = named(to, holder);
            assert_eq!(moved(&planned), [still], "{to}");
            let [(finding, reason, note)] = skips(&planned)
                .try_into()
                .unwrap_or_else(|skips| panic!("{to}: one skip: {skips:?}"));
            assert_eq!(
                (finding, reason),
                (skipped, SkipReason::RespellsAJudgedLink),
                "{to}"
            );
            assert!(note.contains("`h.md`") && note.contains("`up`"), "{note}");
        }
        for (to, holder) in [("A", "a"), ("b", "rail")] {
            let planned = named(to, holder);
            assert_eq!(moved(&planned), ["loose/a.md", "loose/rail.md"], "{to}");
        }
    }

    /// **A routed document's own relative link skips its route only where the
    /// respelled document is judged differently**: a limit the new spelling
    /// passes, a rule it newly selects, or a finding it changes. A field merely
    /// read by value, whatever its link names, moves.
    #[test]
    fn a_routes_own_relative_link_skips_it_only_where_respelling_changes_a_judgment() {
        const SELECTED: &str = "  linked:\n    match: {frontmatter: {up: '[[../loose/n]]'}}\n    required:\n      owner:\n";
        let limit = |limit: usize| {
            format!(
                "  ups:\n    match: {{frontmatter: {{type: task}}}}\n    max_length:\n      up: {limit}\n"
            )
        };
        let hub = |rule: &str| format!("  ups:\n    match: {{path: '**'}}\n    {rule}\n");
        for (case, extra, link, moves) in [
            ("within its limit", limit(40), "./n", true),
            ("naming no document", limit(40), "./gone", true),
            ("reaching the same file from both", limit(40), "../n", true),
            ("bare", limit(9), "n", true),
            ("rooted", limit(12), "/loose/n", true),
            (
                "a selector it never meets",
                "  sel:\n    match: {frontmatter: {up: zzz}}\n    required:\n      x:\n"
                    .to_string(),
                "./n",
                true,
            ),
            ("past its limit", limit(8), "./n", false),
            (
                "naming no document, past its limit",
                limit(12),
                "./gone",
                false,
            ),
            (
                "a selector it comes to meet",
                SELECTED.to_string(),
                "./n",
                false,
            ),
            (
                "a selector the document's own spelling meets",
                SELECTED.to_string(),
                "./N",
                false,
            ),
            (
                "a closed set",
                hub("one_of: {up: {values: [todo]}}"),
                "./n",
                false,
            ),
            ("a forbiddance", hub("forbidden: {up: }"), "./n", false),
        ] {
            let planned = planned(
                &routing(&extra),
                &[
                    (
                        "loose/a.md",
                        &format!(
                            "---\ntype: task\nup: \"[[{link}]]\"\nsee: \"[[./n]]\"\n---\n[[./n]]\n"
                        ),
                    ),
                    ("loose/n.md", "x\n"),
                ],
                &["loose/a.md"],
            );
            assert_eq!(moved(&planned).len(), usize::from(moves), "{case}");
            if moves {
                assert!(planned.skipped.is_empty(), "{case}: {planned:?}");
                continue;
            }
            let [(_, reason, note)] = skips(&planned)
                .try_into()
                .unwrap_or_else(|skips| panic!("{case}: one skip: {skips:?}"));
            assert_eq!(reason, SkipReason::RespellsAJudgedLink, "{case}");
            assert!(
                note.contains("`up`") && note.contains("`loose/a.md`"),
                "{case}: {note}"
            );
        }
    }

    /// **A rule the respelled link brings the document under is read for its
    /// other links too**: one naming another routed document, in a field that
    /// rule limits, skips that document's route.
    #[test]
    fn a_rule_a_respelled_link_selects_is_read_for_links_to_other_routes() {
        let planned = planned(
            &routing(
                "  linked:\n    match: {frontmatter: {up: '[[../loose/n]]'}}\n    max_length:\n      see: 40\n",
            ),
            &[
                (
                    "loose/a.md",
                    "---\ntype: task\nup: \"[[./n]]\"\nsee: \"[[loose/b]]\"\n---\n",
                ),
                ("loose/b.md", "---\ntype: task\n---\n"),
                ("loose/n.md", "x\n"),
            ],
            &["loose/a.md", "loose/b.md"],
        );
        assert_eq!(moved(&planned), ["loose/a.md"]);
        assert_eq!(
            planned
                .skipped
                .iter()
                .map(|skip| (skip.finding, skip.reason))
                .collect::<Vec<_>>(),
            [(2, SkipReason::RespellsAJudgedLink)]
        );
    }

    /// **A link fix composed after the route is refused only where the
    /// document's own respelled links are then judged differently**: a field a
    /// rule merely reads by value vetoes none, and a fix selecting a rule the
    /// new spelling breaks is skipped while the route stands.
    #[test]
    fn a_link_fix_is_refused_only_where_the_documents_own_respelled_links_break_a_rule() {
        let schema = |limit: usize| {
            format!(
                "{}fields:\n  see: {{type: link}}\n",
                routing(&format!(
                    "  linked:\n    match: {{frontmatter: {{see: '[[k]]'}}}}\n    max_length:\n      up: {limit}\n"
                ))
            )
        };
        for (limit, made) in [(40, true), (8, false)] {
            let rows = [
                misplaced(&["loose/a.md"]).remove(0),
                FindingRow::new(
                    2,
                    FindingKind::TypeMismatch,
                    Severity::Warning,
                    DocumentPath::new("loose/a.md").expect("a document path"),
                    Some("see".to_string()),
                    None,
                    CandidateHead::new([], 0).expect("an empty head"),
                    None,
                    "a finding",
                    1,
                )
                .with_value(norn_store::value_head("k")),
            ];
            let (planned, _) = tallied_rows(
                &schema(limit),
                &[
                    (
                        "loose/a.md",
                        "---\ntype: task\nup: \"[[./n]]\"\nsee: k\n---\n",
                    ),
                    ("loose/n.md", "x\n"),
                    ("k.md", "k\n"),
                ],
                &rows,
            );
            assert_eq!(moved(&planned), ["loose/a.md"], "{limit}");
            assert_eq!(planned.operations.len(), 1 + usize::from(made), "{limit}");
            if !made {
                let [(finding, reason, note)] = skips(&planned)
                    .try_into()
                    .unwrap_or_else(|skips| panic!("one skip: {skips:?}"));
                assert_eq!((finding, reason), (2, SkipReason::JudgeWouldRefuse));
                assert!(note.contains("`up`"), "{note}");
            }
        }
    }

    /// **A link fix composed after a route off the root is refused only where
    /// the bare link that route respells is then judged differently**: the
    /// route stands, and only the fix bringing the note under the limit it
    /// would pass is skipped.
    #[test]
    fn a_link_fix_is_judged_with_the_bare_link_a_route_off_the_root_respells() {
        for (limit, made) in [(11, true), (10, false)] {
            let schema = format!(
                "{}fields:\n  see: {{type: link}}\n",
                routing(&format!(
                    "  linked:\n    match: {{frontmatter: {{see: '[[k]]'}}}}\n    max_length:\n      up: {limit}\n"
                ))
            );
            let rows = [
                misplaced(&["a.md"]).remove(0),
                FindingRow::new(
                    2,
                    FindingKind::TypeMismatch,
                    Severity::Warning,
                    DocumentPath::new("h.md").expect("a document path"),
                    Some("see".to_string()),
                    None,
                    CandidateHead::new([], 0).expect("an empty head"),
                    None,
                    "a finding",
                    1,
                )
                .with_value(norn_store::value_head("k")),
            ];
            let (planned, _) = tallied_rows(
                &schema,
                &[
                    ROOT_TASK,
                    NAMESAKE,
                    ("h.md", "---\nup: \"[[a]]\"\nsee: k\n---\n"),
                    ("k.md", "k\n"),
                ],
                &rows,
            );
            assert_eq!(moved(&planned), ["a.md"], "{limit}");
            assert_eq!(planned.operations.len(), 1 + usize::from(made), "{limit}");
            let refused: Vec<_> = skips(&planned)
                .into_iter()
                .map(|(finding, reason, _)| (finding, reason))
                .collect();
            let expected = (!made).then_some((2, SkipReason::JudgeWouldRefuse));
            assert_eq!(refused, Vec::from_iter(expected), "{limit}");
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

    /// A task at the root, which its route takes to `tasks/`, and the vault's
    /// other document of its name.
    const ROOT_TASK: (&str, &str) = ("a.md", "---\ntype: task\n---\n# A\n");
    const NAMESAKE: (&str, &str) = ("other/a.md", "o\n");

    /// A hub linking `up` to the root task by its bare name.
    const BARE_HUB: &str = "---\ntype: hub\nup: \"[[a]]\"\n---\n";

    /// The rule limiting a hub's `up` to `limit` characters.
    fn limited(limit: usize) -> String {
        format!(
            "  hubs:\n    match: {{frontmatter: {{type: hub}}}}\n    max_length:\n      up: {limit}\n"
        )
    }

    /// **A route taking a root document from beside its namesake skips only
    /// where the bare link it respells is then judged differently**: `[[a]]`
    /// becomes `[[tasks/a]]`, eleven characters. Every other route is made,
    /// and with no namesake the link is never respelled.
    #[test]
    fn a_route_off_the_root_is_judged_by_the_bare_link_it_respells() {
        const SELECTS: &str = "  linked:\n    match: {frontmatter: {up: '[[tasks/a]]'}}\n    required:\n      owner:\n";
        const CLOSED: &str = "  hubs:\n    match: {frontmatter: {type: hub}}\n    one_of:\n      up: {values: [todo]}\n";
        let within = limited(11);
        let past = limited(10);
        let twin = [NAMESAKE];
        let extension = "---\ntype: hub\nup: \"[[a.md]]\"\n---\n";
        let unplaced = "---\ntype: hub\nup: [\"[[a]]\"]\n---\n";
        let body = "---\ntype: hub\n---\n[[a]]\n";
        for (case, extra, hub, beside, moves) in [
            (
                "within its limit",
                within.as_str(),
                BARE_HUB,
                &twin[..],
                true,
            ),
            ("past its limit", &past, BARE_HUB, &twin, false),
            ("no namesake", &past, BARE_HUB, &[], true),
            ("a closed set", CLOSED, BARE_HUB, &twin, false),
            (
                "a selector it comes to meet",
                SELECTS,
                BARE_HUB,
                &twin,
                false,
            ),
            (
                "its extension kept, past",
                &limited(13),
                extension,
                &twin,
                false,
            ),
            (
                "its extension kept, within",
                &limited(14),
                extension,
                &twin,
                true,
            ),
            ("a link no rewrite can place", &past, unplaced, &twin, true),
            ("a link in the body", &past, body, &twin, true),
        ] {
            let mut documents = vec![ROOT_TASK, ("b.md", ROOT_TASK.1), ("h.md", hub)];
            documents.extend(beside);
            let planned = planned(&routing(extra), &documents, &["a.md", "b.md"]);
            if moves {
                assert_eq!(moved(&planned), ["a.md", "b.md"], "{case}");
                assert!(planned.skipped.is_empty(), "{case}: {planned:?}");
                continue;
            }
            assert_eq!(moved(&planned), ["b.md"], "{case}");
            let [(finding, reason, note)] = skips(&planned)
                .try_into()
                .unwrap_or_else(|skips| panic!("{case}: one skip: {skips:?}"));
            assert_eq!(
                (finding, reason),
                (1, SkipReason::RespellsAJudgedLink),
                "{case}"
            );
            assert!(
                note.contains("`h.md`") && note.contains("`up`"),
                "{case}: {note}"
            );
        }
    }

    /// **Two such links in one field are judged together**, where each alone
    /// stays within the limit: one route is made, and the other waits.
    #[test]
    fn bare_links_two_routes_respell_in_one_field_are_judged_together() {
        for (limit, made) in [(23, &["a.md", "b.md"][..]), (22, &["a.md"]), (16, &[])] {
            let planned = planned(
                &routing(&limited(limit)),
                &[
                    ROOT_TASK,
                    ("b.md", ROOT_TASK.1),
                    NAMESAKE,
                    ("other/b.md", "o\n"),
                    ("h.md", "---\ntype: hub\nup: \"[[a]] [[b]]\"\n---\n"),
                ],
                &["a.md", "b.md"],
            );
            assert_eq!(moved(&planned), made, "{limit}");
            assert_eq!(planned.skipped.len(), 2 - made.len(), "{limit}");
        }
    }

    /// **A route skipped for one holder holds no other back**: the second task
    /// would pass the first hub's limit only beside the first, which the second
    /// hub's limit skips.
    #[test]
    fn a_route_one_holder_skips_is_not_counted_in_another() {
        let schema = routing(
            "  hubs:\n    match: {frontmatter: {type: hub}}\n    max_length:\n      up: 22\n  tight:\n    match: {frontmatter: {type: tight}}\n    max_length:\n      up: 10\n",
        );
        let planned = planned(
            &schema,
            &[
                ROOT_TASK,
                ("b.md", ROOT_TASK.1),
                NAMESAKE,
                ("other/b.md", "o\n"),
                ("h.md", "---\ntype: hub\nup: \"[[a]] [[b]]\"\n---\n"),
                ("t.md", "---\ntype: tight\nup: \"[[a]]\"\n---\n"),
            ],
            &["a.md", "b.md"],
        );
        assert_eq!(moved(&planned), ["b.md"]);
        assert_eq!(planned.skipped.len(), 1);
    }

    /// **A namesake routed to the same place is counted as staying**: the one
    /// that does not land there leaves the bare link naming two.
    #[test]
    fn a_namesake_colliding_with_the_route_is_judged_as_staying() {
        for (limit, made) in [(11, "a.md"), (10, "other/a.md")] {
            let planned = planned(
                &routing(&limited(limit)),
                &[ROOT_TASK, ("other/a.md", ROOT_TASK.1), ("h.md", BARE_HUB)],
                &["a.md", "other/a.md"],
            );
            assert_eq!(moved(&planned), [made], "{limit}");
            assert_eq!(planned.skipped.len(), 1, "{limit}");
        }
    }

    /// **Where another route decides which spelling names the document, each
    /// spelling it could take is judged**: `[[p/a]]` names it alone unless the
    /// other route lands at `q/p/a.md`, and then `[[x/p/a]]` does.
    #[test]
    fn each_spelling_another_route_leaves_possible_is_judged() {
        let schema = |limit: usize, to: &str| {
            format!(
                "version: 1\nrules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['x/p/**'], route: 'x/p/'}}\n  kept:\n    match: {{frontmatter: {{type: kept}}}}\n    allowed_paths: {{paths: ['{to}**'], route: '{to}'}}\n{}",
                limited(limit)
            )
        };
        for (limit, to, moves) in [(7, "q/r/", true), (8, "q/p/", false), (9, "q/p/", true)] {
            let planned = planned(
                &schema(limit, to),
                &[
                    ROOT_TASK,
                    ("other/a.md", "---\ntype: kept\n---\n"),
                    ("h.md", BARE_HUB),
                ],
                &["a.md", "other/a.md"],
            );
            let expected = if moves {
                &["a.md", "other/a.md"][..]
            } else {
                &["other/a.md"]
            };
            assert_eq!(moved(&planned), expected, "{limit} {to}");
        }
    }

    /// **A holder of the batch is judged at every state it may end in**, and
    /// a route whose link brings it under a rule reading by value a field
    /// another route respells is the one that waits.
    #[test]
    fn a_batch_holder_is_judged_with_the_bare_link_respelled_where_it_lands() {
        let shelved = routing(
            "  hubs:\n    match: {frontmatter: {type: hub}}\n    allowed_paths: {paths: ['shelf/**'], route: 'shelf/'}\n  shelved:\n    match: {path: 'shelf/**'}\n    max_length:\n      up: 10\n",
        );
        let landed = planned(
            &shelved,
            &[ROOT_TASK, NAMESAKE, ("h/h.md", BARE_HUB)],
            &["a.md", "h/h.md"],
        );
        assert_eq!(moved(&landed), ["h/h.md"]);

        let selected = planned(
            &routing(
                "  linked:\n    match: {frontmatter: {up: '[[tasks/a]]'}}\n    max_length:\n      see: 40\n",
            ),
            &[
                ROOT_TASK,
                NAMESAKE,
                ("h.md", "---\nup: \"[[a]]\"\nsee: \"[[loose/b]]\"\n---\n"),
                ("loose/b.md", ROOT_TASK.1),
            ],
            &["a.md", "loose/b.md"],
        );
        assert_eq!(moved(&selected), ["loose/b.md"]);
        assert_eq!(skips(&selected)[0].1, SkipReason::RespellsAJudgedLink);
    }

    /// **The judgment grows with the holders and no faster**: each more hub
    /// linking the root task costs the same rule work, and hubs whose link the
    /// route leaves as written cost none.
    #[test]
    fn judging_a_respelled_bare_link_costs_the_same_for_each_holder() {
        let schema = routing(&limited(40));
        let paid = |hubs: usize, namesake: bool| {
            let paths: Vec<String> = (0..hubs).map(|at| format!("hubs/h{at}.md")).collect();
            let mut documents: Vec<(&str, &str)> = vec![ROOT_TASK];
            documents.extend(namesake.then_some(NAMESAKE));
            documents.extend(paths.iter().map(|path| (path.as_str(), BARE_HUB)));
            let (planned, work) = tallied(&schema, &documents, &["a.md"]);
            assert_eq!(moved(&planned), ["a.md"], "{hubs}");
            work.counts().iter().map(|(_, value)| *value).sum::<u64>()
        };
        let [none, small, large] = [0, 20, 40].map(|hubs| paid(hubs, true));
        assert!(small > none, "the holders are judged: {none} {small}");
        assert_eq!(large - small, small - none);
        assert_eq!(paid(40, false), paid(0, false));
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
