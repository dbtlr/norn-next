//! Which routes off the vault root wait, once the plan making them breaks a
//! rule.
//!
//! **A repair is planned with every such route made, and only a holder that
//! plan breaks is settled** ([`crate::planner::repair::plan`]). A plan that
//! breaks nothing is never read here, so it skips no route and refuses no fix
//! for these links.
//!
//! **A holder is judged as the routes standing leave it** ([`Settling::writes`]):
//! where its own route's fate puts it, with the fixes composed there and every
//! link respelled as the cascade writes it, the first spelling naming its
//! document alone ([`candidate_spellings`]). Its link and heading fixes compose
//! later and are not read; a plan they leave broken is planned again with
//! their holder settled too.
//!
//! **Only links at fault wait** ([`Settling::over`]). A link whose text a
//! selector names decides which rules read the holder, so those are settled
//! first, each beside the ones kept. Every other link changes the value
//! holding it alone. The values broken keep their links in one order: those
//! lengthening a value least first, every time it holds one counted, and then in
//! batch order. A link one value has no room for leaves its room in every other,
//! and is offered to the links still waiting there, so **no link is left waiting
//! that would fit beside those kept**, for the first [`OFFERS`] rounds of
//! offers. Which of several such choices moves the most is not sought.
//!
//! **A skipped route is followed to what it changes, and no further**: its own
//! document, which stays, and the holders of links its stem's documents could
//! answer. A holder whose own route another unsettled holder may skip is
//! settled after that one, so it is judged where it ends. Where a later skip
//! still changes the holder a route was skipped for, the route is tried again,
//! [`RETRIES`] times at most.
//!
//! **The cost follows what breaks**: each holder reached is judged a bounded
//! number of times for each skip that reaches it, and a value of many links
//! takes a number of judgments that grows with the logarithm of their count.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use norn_store::{LinkFact, PathOverlay};
use norn_wire::{DocumentPath, LinkFamily, LinkKey, LinkRewrite, Resolves, SkippedFinding};

use super::{Address, Holder, Respelling, State, breaking_skip, respelled_as, stem, stored};
use crate::applier::{standing, verdict};
use crate::derivation::frontmatter_field_links;
use crate::planner::link_spelling::candidate_spellings;
use crate::planner::links::{address, entry_key, spelled};
use crate::planner::repair::declared::{Draft, routes};
use crate::planner::repair::{Before, Hold, Reading, Repairing};

/// How many times a skipped route is tried again.
const RETRIES: usize = 2;

/// How many times the room the values of a holder have left is offered to the
/// links still waiting.
const OFFERS: usize = 32;

/// The routes off the root, and the links they respell.
pub(super) struct Settling<'a, 'd, R> {
    drafts: &'a [Draft<'d>],
    repairing: &'a Repairing<'a>,
    vault: &'a R,
    /// The bare links such routes leave naming several documents, by their
    /// holder and the address each writes, with the route.
    leaving: &'a BTreeMap<Holder, BTreeMap<Address, usize>>,
    /// Every other link a route may respell, as the module names them.
    named: &'a BTreeMap<Holder, BTreeMap<Address, BTreeSet<usize>>>,
    /// The rewrites each route makes of its own document's relative links.
    own: &'a BTreeMap<usize, Vec<LinkRewrite>>,
    /// The holders of a link a stem's documents could answer, by the stem.
    holding: BTreeMap<String, BTreeSet<&'a Holder>>,
    /// The routes taking a document from a stem or bringing it to one.
    routed: BTreeMap<String, BTreeSet<usize>>,
    /// The link targets the rules' selectors name, by field.
    selecting: BTreeMap<&'a str, BTreeSet<&'a str>>,
    /// Each holder outside the batch as it stands, read once; `None` where its
    /// frontmatter holds no such link the text layer can respell.
    outside: RefCell<BTreeMap<&'a Holder, Option<State>>>,
}

/// One rewrite of a holder's link, with the route off the root it follows, or
/// none where it follows another route.
#[derive(Clone, PartialEq)]
struct Written {
    off_the_root: Option<usize>,
    rewrite: LinkRewrite,
}

impl Written {
    /// How many characters longer the rewrite leaves one link.
    fn grown(&self) -> i64 {
        let length = |text: &str| text.chars().count() as i64;
        length(&self.rewrite.to) - length(&self.rewrite.from)
    }
}

/// A holder as the routes standing leave it: where it stands, the state its
/// links are respelled in, and the rewrites.
struct Writes<'a> {
    holder: &'a Holder,
    state: State,
    written: Vec<Written>,
}

/// A document whose frontmatter holds a link a settled route off the root
/// respells, as the plan leaves it.
pub(in crate::planner::repair) struct Left {
    /// Its draft's position, where the batch holds it.
    pub(in crate::planner::repair) at: Option<usize>,
    /// Where it stands before the plan.
    pub(in crate::planner::repair) before: DocumentPath,
    /// Where the plan leaves it.
    pub(in crate::planner::repair) after: DocumentPath,
    /// Every rewrite the plan's routes make of its frontmatter links.
    pub(in crate::planner::repair) rewrites: Vec<LinkRewrite>,
}

/// Which routes are made: those skipped for what they respell, and those a
/// destination already taken skips beside them.
struct Fates<'r> {
    refused: &'r mut BTreeMap<usize, SkippedFinding>,
    taken: BTreeSet<usize>,
}

impl Fates<'_> {
    fn makes(&self, route: usize) -> bool {
        !self.refused.contains_key(&route) && !self.taken.contains(&route)
    }
}

impl<'a, 'd, R: Reading> Settling<'a, 'd, R> {
    pub(super) fn new(
        drafts: &'a [Draft<'d>],
        repairing: &'a Repairing<'a>,
        vault: &'a R,
        leaving: &'a BTreeMap<Holder, BTreeMap<Address, usize>>,
        named: &'a BTreeMap<Holder, BTreeMap<Address, BTreeSet<usize>>>,
        own: &'a BTreeMap<usize, Vec<LinkRewrite>>,
    ) -> Self {
        let mut routed: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        let mut holding: BTreeMap<String, BTreeSet<&Holder>> = BTreeMap::new();
        if !leaving.is_empty() {
            for (at, draft) in drafts.iter().enumerate() {
                if let Some((passed, _)) = draft.passed() {
                    for path in [&passed.from, &passed.to] {
                        routed.entry(stem(path)).or_default().insert(at);
                    }
                }
            }
        }
        for (holder, links) in leaving {
            let named = named.get(holder).into_iter().flatten();
            let routes = links
                .values()
                .copied()
                .chain(named.flat_map(|(_, routes)| routes.iter().copied()));
            for route in routes {
                let (passed, _) = drafts[route]
                    .passed()
                    .expect("a route the index names passed its own judgment");
                for path in [&passed.from, &passed.to] {
                    holding.entry(stem(path)).or_default().insert(holder);
                }
            }
        }
        let mut selecting: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for rule in repairing.declared.schema().rules() {
            for (field, values) in rule.selector().frontmatter() {
                let targets = selecting.entry(field).or_default();
                for value in values {
                    targets.insert(value);
                    targets.extend(link_targets(value));
                }
            }
        }
        Settling {
            drafts,
            repairing,
            vault,
            leaving,
            named,
            own,
            holding,
            routed,
            selecting,
            outside: RefCell::default(),
        }
    }

    /// Add to `refused` the routes off the root that wait as `hold` asks, and
    /// answer every document whose frontmatter holds a link those that stand
    /// respell, as the plan leaves it.
    pub(super) fn settle(
        &self,
        hold: &Hold,
        refused: &mut BTreeMap<usize, SkippedFinding>,
    ) -> Result<Vec<Left>, R::Error> {
        if self.leaving.is_empty() {
            return Ok(Vec::new());
        }
        let mut fates = Fates {
            taken: self.taken(refused),
            refused,
        };
        match hold {
            Hold::Nothing => {}
            Hold::Broken(broken) => {
                let pending = self
                    .leaving
                    .keys()
                    .filter(|holder| broken.contains(self.before(holder)))
                    .collect();
                self.settled(pending, &mut fates)?;
            }
            Hold::Every => {
                for writes in self.writes(self.leaving.keys(), &fates)? {
                    for (route, field) in self.fields(&writes) {
                        self.skip(route, &field, &writes.state.at, &mut fates);
                    }
                }
                fates.taken = self.taken(fates.refused);
            }
        }
        Ok(self
            .writes(self.leaving.keys(), &fates)?
            .into_iter()
            .map(|writes| Left {
                at: match writes.holder {
                    Holder::Batch(at) => Some(*at),
                    Holder::Outside(_) => None,
                },
                before: self.before(writes.holder).clone(),
                after: writes.state.at.clone(),
                rewrites: writes.written.into_iter().map(|to| to.rewrite).collect(),
            })
            .collect())
    }

    /// Settle the holders `pending`, and each holder a skip then reaches.
    fn settled(
        &self,
        mut pending: BTreeSet<&'a Holder>,
        fates: &mut Fates<'_>,
    ) -> Result<(), R::Error> {
        // The holder each route was last skipped for, and what the routes
        // standing then wrote in it, held once for every route skipped there
        // together; and how often each was tried again.
        type Cause<'h> = (&'h Holder, DocumentPath, Vec<Written>);
        let mut cause: BTreeMap<usize, Rc<Cause<'_>>> = BTreeMap::new();
        let mut tried: BTreeMap<usize, usize> = BTreeMap::new();
        loop {
            while !pending.is_empty() {
                let ready = self.ready(&pending, fates);
                pending.retain(|holder| !ready.contains(holder));
                let mut skipped = BTreeSet::new();
                for mut writes in self.writes(ready.iter().copied(), fates)? {
                    writes
                        .written
                        .retain(|to| to.off_the_root.is_none_or(|route| fates.makes(route)));
                    let over = self.over(&writes);
                    if over.is_empty() {
                        continue;
                    }
                    writes
                        .written
                        .retain(|to| to.off_the_root.is_none_or(|at| !over.contains_key(&at)));
                    let left = Rc::new((writes.holder, writes.state.at, writes.written));
                    for (route, field) in over {
                        self.skip(route, &field, &left.1, fates);
                        cause.insert(route, Rc::clone(&left));
                        skipped.insert(route);
                    }
                }
                pending.extend(self.reached(skipped, fates));
            }
            // A route skipped for a holder a later skip changed is tried again.
            let mut again = BTreeSet::new();
            let holders: BTreeSet<&Holder> = cause.values().map(|left| left.0).collect();
            let now: BTreeMap<&Holder, Writes<'_>> = self
                .writes(holders, fates)?
                .into_iter()
                .map(|writes| (writes.holder, writes))
                .collect();
            let mut standing: BTreeMap<*const Cause<'_>, bool> = BTreeMap::new();
            for (route, left) in &cause {
                let stands = *standing.entry(Rc::as_ptr(left)).or_insert_with(|| {
                    let (holder, at, written) = &**left;
                    match now.get(holder) {
                        Some(writes) => writes.state.at == *at && writes.written == *written,
                        None => {
                            self.ends(holder, fates) == *at
                                && written.iter().all(|to| to.off_the_root.is_none())
                        }
                    }
                });
                let tries = tried.entry(*route).or_default();
                if !stands && *tries < RETRIES {
                    *tries += 1;
                    again.insert(*route);
                }
            }
            if again.is_empty() {
                return Ok(());
            }
            for route in &again {
                cause.remove(route);
                fates.refused.remove(route);
            }
            pending = self.reached(again, fates);
        }
    }

    /// The holders of `pending` whose own route no other of them may skip; one
    /// of them where each waits on another.
    fn ready(&self, pending: &BTreeSet<&'a Holder>, fates: &Fates<'_>) -> BTreeSet<&'a Holder> {
        let waits = |holder: &Holder| {
            let Holder::Batch(at) = holder else {
                return false;
            };
            fates.makes(*at)
                && self.stems(*at).iter().any(|stem| {
                    self.holding.get(stem).into_iter().flatten().any(|other| {
                        *other != holder
                            && pending.contains(other)
                            && self.leaving[*other].values().any(|route| route == at)
                    })
                })
        };
        let ready: BTreeSet<&Holder> = pending
            .iter()
            .copied()
            .filter(|holder| !waits(holder))
            .collect();
        if ready.is_empty() {
            return pending.first().copied().into_iter().collect();
        }
        ready
    }

    /// Every holder the change of `changed` routes' fates reaches, the routes
    /// a destination they free or take settles anew among them.
    fn reached(&self, mut changed: BTreeSet<usize>, fates: &mut Fates<'_>) -> BTreeSet<&'a Holder> {
        // A skip only frees places: where none was taken, none is.
        if !fates.taken.is_empty() || changed.iter().any(|route| fates.makes(*route)) {
            let taken = self.taken(fates.refused);
            changed.extend(taken.symmetric_difference(&fates.taken));
            fates.taken = taken;
        }
        let mut reached = BTreeSet::new();
        for route in changed {
            for stem in self.stems(route) {
                reached.extend(self.holding.get(&stem).into_iter().flatten().copied());
            }
            if let Some((holder, _)) = self.leaving.get_key_value(&Holder::Batch(route)) {
                reached.insert(holder);
            }
        }
        reached
    }

    /// The routes whose destination is taken once `refused` are skipped.
    fn taken(&self, refused: &BTreeMap<usize, SkippedFinding>) -> BTreeSet<usize> {
        routes::colliding(self.drafts, refused)
            .into_keys()
            .collect()
    }

    /// The stem the route `at` takes its document from, and the one it brings
    /// it to.
    fn stems(&self, at: usize) -> BTreeSet<String> {
        self.drafts[at]
            .passed()
            .map(|(passed, _)| [stem(&passed.from), stem(&passed.to)].into())
            .unwrap_or_default()
    }

    /// Where `holder` stands before the plan.
    fn before<'s>(&'s self, holder: &'s Holder) -> &'s DocumentPath {
        match holder {
            Holder::Outside(path) => path,
            Holder::Batch(at) => {
                let compositions = self.drafts[*at].compositions();
                &compositions
                    .expect("a batch holder composes")
                    .reckoned
                    .start
                    .at
            }
        }
    }

    /// Where the routes standing leave `holder`.
    fn ends(&self, holder: &Holder, fates: &Fates<'_>) -> DocumentPath {
        match holder {
            Holder::Batch(at) if fates.makes(*at) => match self.drafts[*at].passed() {
                Some((passed, _)) => passed.to.clone(),
                None => self.before(holder).clone(),
            },
            _ => self.before(holder).clone(),
        }
    }

    /// Skip the route at `route` for the link its move respells in `field` of
    /// the document at `holder`.
    fn skip(&self, route: usize, field: &str, holder: &DocumentPath, fates: &mut Fates<'_>) {
        fates.refused.entry(route).or_insert_with(|| {
            let (passed, _) = self.drafts[route]
                .passed()
                .expect("a route the index names passed its own judgment");
            breaking_skip(passed, field, holder)
        });
    }

    /// `holder` as the routes standing leave it before its links are
    /// respelled, or none where its frontmatter holds no link they could.
    fn state(&self, holder: &'a Holder, fates: &Fates<'_>) -> Result<Option<State>, R::Error> {
        let path = match holder {
            Holder::Batch(at) => {
                let Some(compositions) = self.drafts[*at].compositions() else {
                    return Ok(None);
                };
                return Ok(Some(match &compositions.destination {
                    Some(destination) if fates.makes(*at) => destination.state.clone(),
                    _ => compositions.origin.state.clone(),
                }));
            }
            Holder::Outside(path) => path,
        };
        if let Some(state) = self.outside.borrow().get(holder) {
            return Ok(state.clone());
        }
        let state = match self.vault.before(path)? {
            Before::Held(bytes)
                if placed(&bytes)
                    .any(|(_, link)| self.leaving[holder].contains_key(&written(&link))) =>
            {
                let judged = standing(path, &bytes, self.repairing.declared, self.repairing.case);
                Some(State::of(path.clone(), bytes, judged))
            }
            Before::Held(_) | Before::Unread => None,
        };
        self.outside.borrow_mut().insert(holder, state.clone());
        Ok(state)
    }

    /// Each of `holders` whose frontmatter holds a link a route standing
    /// respells off the root, with every rewrite the routes standing make of
    /// its frontmatter links. **Read in one resolution**, over the paths of
    /// the routes sharing a stem with a link asked about: no other changes
    /// what one names.
    fn writes(
        &self,
        holders: impl IntoIterator<Item = &'a Holder>,
        fates: &Fates<'_>,
    ) -> Result<Vec<Writes<'a>>, R::Error> {
        /// A link asked about: the route it follows, where it is read from,
        /// and its candidates, the text it holds first.
        struct Asked<'p> {
            off_the_root: bool,
            to: &'p DocumentPath,
            link: LinkFact,
            from: DocumentPath,
            spellings: Vec<String>,
        }
        let key = |asked: &Asked<'_>, spelling: &str| {
            LinkKey::new(
                asked.from.clone(),
                LinkFamily::Wikilink,
                address(&spelled(&asked.link, spelling)),
            )
        };
        let mut read = Vec::new();
        let mut near: BTreeSet<usize> = BTreeSet::new();
        for holder in holders {
            let links = &self.leaving[holder];
            if !links.values().any(|route| fates.makes(*route)) {
                continue;
            }
            let Some(state) = self.state(holder, fates)? else {
                continue;
            };
            let mut asked: BTreeMap<Address, Asked<'_>> = BTreeMap::new();
            for (_, link) in placed(&state.bytes) {
                let address = written(&link);
                if asked.contains_key(&address) {
                    continue;
                }
                let off_the_root = links
                    .get(&address)
                    .copied()
                    .filter(|route| fates.makes(*route));
                let route = off_the_root.or_else(|| {
                    let routes = self.named.get(holder)?.get(&address)?;
                    routes.iter().copied().find(|route| fates.makes(*route))
                });
                let Some(route) = route else { continue };
                let (landing, _) = self.drafts[route]
                    .passed()
                    .expect("a route the index names passed its own judgment");
                for stem in self.stems(route) {
                    near.extend(self.routed.get(&stem).into_iter().flatten());
                }
                // Only a relative link reads from its holder's folder, so
                // every other is asked about once however many hold it.
                let from = if link.target.starts_with('.') {
                    state.at.clone()
                } else {
                    landing.to.clone()
                };
                let mut spellings = vec![link.target.clone()];
                spellings.extend(candidate_spellings(
                    &stored(&from),
                    &link,
                    &stored(&landing.to),
                ));
                asked.insert(
                    address,
                    Asked {
                        off_the_root: off_the_root.is_some(),
                        to: &landing.to,
                        link,
                        from,
                        spellings,
                    },
                );
            }
            if asked.values().any(|asked| asked.off_the_root) {
                read.push((holder, state, asked));
            }
        }
        if read.is_empty() {
            return Ok(Vec::new());
        }
        let keys: BTreeMap<_, LinkKey> = read
            .iter()
            .flat_map(|(_, _, asked)| asked.values())
            .flat_map(|asked| asked.spellings.iter().map(move |to| key(asked, to)))
            .map(|key| (entry_key(&key), key))
            .collect();
        let keys: Vec<LinkKey> = keys.into_values().collect();
        let mut overlay = PathOverlay::new();
        let made = near.into_iter().filter(|route| fates.makes(*route));
        let made: Vec<_> = made
            .filter_map(|route| self.drafts[route].passed())
            .collect();
        for (passed, _) in &made {
            overlay = overlay.with(stored(&passed.from), false, false);
        }
        for (passed, _) in &made {
            overlay = overlay.with(stored(&passed.to), true, true);
        }
        let resolved = self.vault.resolutions(&overlay, &keys)?;
        Ok(read
            .into_iter()
            .map(|(holder, state, asked)| {
                let mut writes: BTreeMap<String, Written> = BTreeMap::new();
                if let Holder::Batch(at) = holder
                    && fates.makes(*at)
                {
                    writes.extend(self.own.get(at).into_iter().flatten().map(|rewrite| {
                        let written = Written {
                            off_the_root: None,
                            rewrite: rewrite.clone(),
                        };
                        (rewrite.from.clone(), written)
                    }));
                }
                for (written, asked) in &asked {
                    let from = address(&asked.link);
                    let lands = self.vault.place(asked.to);
                    let alone = asked.spellings.iter().find(|spelling| {
                        matches!(
                            resolved.get(&entry_key(&key(asked, spelling))),
                            Some(Resolves::One { path }) if self.vault.place(path) == lands
                        )
                    });
                    // A link still naming its document, and one no spelling
                    // reaches, is left as written.
                    let Some(to) = alone.filter(|to| **to != asked.link.target) else {
                        writes.remove(&from);
                        continue;
                    };
                    let rewrite = LinkRewrite::new(
                        state.at.clone(),
                        LinkFamily::Wikilink,
                        from.clone(),
                        address(&spelled(&asked.link, to)),
                    );
                    let off_the_root = asked.off_the_root.then(|| self.leaving[holder][written]);
                    writes.insert(
                        from,
                        Written {
                            off_the_root,
                            rewrite,
                        },
                    );
                }
                Writes {
                    holder,
                    state,
                    written: writes.into_values().collect(),
                }
            })
            .filter(|writes| writes.written.iter().any(|to| to.off_the_root.is_some()))
            .collect())
    }

    /// `writes`' holder with the rewrites of `kept` made, where that leaves it
    /// judged differently.
    fn broken(&self, writes: &Writes<'_>, kept: impl Fn(&Written) -> bool) -> Option<Respelling> {
        let state = &writes.state;
        let rewrites: Vec<LinkRewrite> = writes
            .written
            .iter()
            .filter(|written| kept(written))
            .map(|written| written.rewrite.clone())
            .collect();
        let schema = self.repairing.declared.schema();
        let respelling = match writes.holder {
            Holder::Batch(at) => {
                let compositions = self.drafts[*at].compositions()?;
                let reckoned = &compositions.reckoned;
                respelled_as(state, &rewrites, schema, &reckoned.found, |bytes| {
                    reckoned.document.assessed(state, &state.at, bytes)
                })
            }
            Holder::Outside(path) => respelled_as(state, &rewrites, schema, &[], |bytes| {
                let judged = verdict(
                    &state.standing,
                    &state.standing,
                    path,
                    &bytes,
                    self.repairing.declared,
                    self.repairing.case,
                );
                let left = State::of(path.clone(), bytes, judged.standing);
                (left, judged.introduced)
            }),
        };
        respelling.filter(|respelling| respelling.broken.is_some())
    }

    /// The routes off the root that must wait for `writes` to leave its holder
    /// judged alike, each with the field holding its link: none where it is.
    fn over(&self, writes: &Writes<'_>) -> BTreeMap<usize, String> {
        if self.broken(writes, |_| true).is_none() {
            return BTreeMap::new();
        }
        let fields = self.fields(writes);
        // How much longer each route's links leave a value, then batch order.
        let mut lengthened: BTreeMap<usize, i64> = BTreeMap::new();
        for to in &writes.written {
            if let Some(route) = to.off_the_root {
                let most = lengthened.entry(route).or_insert(to.grown());
                *most = to.grown().max(*most);
            }
        }
        let mut order: Vec<usize> = fields.keys().copied().collect();
        order.sort_by_key(|route| (lengthened[route], *route));
        let selects = self.selects(writes);
        let (selecting, rest): (Vec<usize>, Vec<usize>) =
            order.iter().partition(|route| selects.contains(route));

        let mut kept: BTreeSet<usize> = selecting.iter().copied().collect();
        let breaks = |routes: &BTreeSet<usize>| {
            self.broken(writes, |to| {
                to.off_the_root.is_none_or(|route| routes.contains(&route))
            })
        };
        if breaks(&kept).is_some() {
            kept.clear();
            // Twice, since one may pass only beside one tried after it.
            for _ in 0..2 {
                for route in &selecting {
                    if kept.insert(*route) && breaks(&kept).is_some() {
                        kept.remove(route);
                    }
                }
            }
        }
        // The rules reading the holder are settled, so each value broken now
        // is broken by the links it holds.
        let mut waits: BTreeMap<usize, String> = BTreeMap::new();
        let mut free: BTreeSet<usize> = rest.iter().copied().collect();
        for offer in 0.. {
            let beside = |routes: &BTreeSet<usize>| breaks(&kept.union(routes).copied().collect());
            let Some(respelling) = beside(&free) else {
                break;
            };
            let mut spans = self.spans(writes, &respelling.left, &free);
            if spans.is_empty() || offer >= OFFERS {
                waits.extend(free.iter().map(|route| (*route, fields[route].clone())));
                break;
            }
            // How many links each value has room for, every value searched at
            // once.
            while spans.iter().any(|span| span.breaks - span.passes > 1) {
                let mut offered = free.clone();
                for span in &spans {
                    for (_, route) in &span.routes[span.middle()..] {
                        offered.remove(route);
                    }
                }
                let broken = self.broken_values(writes, beside(&offered));
                for span in &mut spans {
                    if span.breaks - span.passes <= 1 {
                        continue;
                    }
                    if broken.contains_key(&span.at) {
                        span.breaks = span.middle();
                    } else {
                        // Another value may have held some of these back, so
                        // only what was offered is known to fit.
                        let shown = span.routes.iter().filter(|(_, at)| offered.contains(at));
                        span.room = span.room.max(shown.map(|(grown, _)| grown).sum());
                        span.passes = span.middle();
                    }
                }
            }
            // A value with no room for its first link has none for any
            // lengthening it as much, now or once more are kept.
            let mut out: BTreeMap<usize, String> = BTreeMap::new();
            let mut holding: BTreeMap<usize, Vec<(usize, i64)>> = BTreeMap::new();
            for (at, span) in spans.iter().enumerate() {
                for (grown, route) in &span.routes {
                    holding.entry(*route).or_default().push((at, *grown));
                    if span.passes == 0 && *grown >= span.routes[0].0 {
                        out.insert(*route, span.at.0.clone());
                    }
                }
            }
            // What each value is known to have room for goes in the one order;
            // a link sharing no value with those is offered beside them.
            let mut room: Vec<i64> = spans.iter().map(|span| span.room).collect();
            let mut taken: BTreeSet<usize> = BTreeSet::new();
            let mut fits: BTreeSet<usize> = BTreeSet::new();
            let mut ranked: Vec<usize> = free.iter().copied().collect();
            ranked.sort_by_key(|route| (most(holding.get(route)), *route));
            ranked.retain(|route| !out.contains_key(route));
            let held = |route: &usize| holding.get(route).map(Vec::as_slice).unwrap_or_default();
            for route in &ranked {
                if held(route).iter().all(|(at, grown)| *grown <= room[*at]) {
                    for (at, grown) in held(route) {
                        room[*at] -= grown;
                        taken.insert(*at);
                    }
                    fits.insert(*route);
                }
            }
            let mut trying: BTreeSet<usize> = BTreeSet::new();
            for route in ranked.iter().filter(|route| !fits.contains(route)) {
                if held(route).iter().all(|(at, _)| !taken.contains(at)) {
                    taken.extend(held(route).iter().map(|(at, _)| *at));
                    trying.insert(*route);
                }
            }
            if !trying.is_empty() {
                let offered = fits.union(&trying).copied().collect();
                let broken = self.broken_values(writes, beside(&offered));
                for route in trying {
                    let over = held(&route)
                        .iter()
                        .find(|(at, _)| broken.contains_key(&spans[*at].at));
                    match over {
                        Some((at, _)) => {
                            out.insert(route, spans[*at].at.0.clone());
                        }
                        None => {
                            fits.insert(route);
                        }
                    }
                }
            }
            free.retain(|route| !fits.contains(route) && !out.contains_key(route));
            // A link respelled shorter, as one typed with decomposed accents
            // is, makes room only while it moves, so these may pass a limit
            // once it waits: its route's skip has the holder settled again.
            kept.extend(fits);
            waits.extend(out);
        }
        let selecting = selecting.into_iter().filter(|route| !kept.contains(route));
        selecting
            .map(|route| (route, fields[&route].clone()))
            .chain(waits)
            .collect()
    }

    /// Each value `left` breaks that holds a link of a route in `free`, their
    /// routes in the one order they are kept in: by how much longer one's links
    /// leave the value they lengthen most, and then batch order.
    fn spans(&self, writes: &Writes<'_>, left: &State, free: &BTreeSet<usize>) -> Vec<Span> {
        let mut values = self.values(writes, left);
        let mut longest: BTreeMap<usize, i64> = BTreeMap::new();
        for routes in values.values_mut() {
            routes.retain(|route, _| free.contains(route));
            for (route, grown) in routes {
                let most = longest.entry(*route).or_insert(*grown);
                *most = (*grown).max(*most);
            }
        }
        values
            .into_iter()
            .filter(|(_, routes)| !routes.is_empty())
            .map(|(at, routes)| {
                let mut routes: Vec<(i64, usize)> = routes
                    .into_iter()
                    .map(|(route, grown)| (grown, route))
                    .collect();
                routes.sort_by_key(|(_, route)| (longest[route], *route));
                Span {
                    at,
                    breaks: routes.len(),
                    passes: 0,
                    room: 0,
                    routes,
                }
            })
            .collect()
    }

    /// The values `respelling` breaks; none where it breaks nothing.
    fn broken_values(&self, writes: &Writes<'_>, respelling: Option<Respelling>) -> Values {
        respelling
            .map(|respelling| self.values(writes, &respelling.left))
            .unwrap_or_default()
    }

    /// Each value of `writes`' holder that `left`, the state its links leave,
    /// holds a new finding on, by its field and the text it held before, with
    /// the routes off the root whose links it holds and how much longer all of
    /// each one's links leave it.
    fn values(&self, writes: &Writes<'_>, left: &State) -> Values {
        let respelled: BTreeMap<&str, &Written> = writes
            .written
            .iter()
            .flat_map(|to| [(to.rewrite.to.as_str(), to), (to.rewrite.from.as_str(), to)])
            .collect();
        let mut values = Values::new();
        let new = left
            .holds
            .iter()
            .filter(|held| writes.state.holding(held).is_none());
        for held in new {
            let (Some(field), Some(value)) = (&held.field, &held.value) else {
                continue;
            };
            let mut routes: BTreeMap<usize, i64> = BTreeMap::new();
            let mut text = String::new();
            let mut parts = value.split("[[");
            text.push_str(parts.next().unwrap_or_default());
            for part in parts {
                text.push_str("[[");
                let end = part.find([']', '|', '#']).unwrap_or(part.len());
                let (target, rest) = part.split_at(end);
                match respelled.get(target) {
                    Some(to) => {
                        text.push_str(&to.rewrite.from);
                        if let Some(route) = to.off_the_root {
                            *routes.entry(route).or_default() += to.grown();
                        }
                    }
                    None => text.push_str(target),
                }
                text.push_str(rest);
            }
            values
                .entry((field.clone(), text))
                .or_default()
                .extend(routes);
        }
        values
    }

    /// The routes off the root whose link in `writes`' holder a selector
    /// names, as it was written or as it is respelled.
    fn selects(&self, writes: &Writes<'_>) -> BTreeSet<usize> {
        let respelled: BTreeMap<&str, &Written> = writes
            .written
            .iter()
            .map(|to| (to.rewrite.from.as_str(), to))
            .collect();
        placed(&writes.state.bytes)
            .filter_map(|(field, link)| {
                let targets = self.selecting.get(field.as_str())?;
                let to = respelled.get(address(&link).as_str())?;
                let named = [&to.rewrite.from, &to.rewrite.to]
                    .into_iter()
                    .any(|text| targets.contains(text.as_str()));
                to.off_the_root.filter(|_| named)
            })
            .collect()
    }

    /// Each route off the root `writes` follow, with the field of its holder
    /// holding the link: one a rule selects by, where one is.
    fn fields(&self, writes: &Writes<'_>) -> BTreeMap<usize, String> {
        let routes: BTreeMap<&str, usize> = writes
            .written
            .iter()
            .filter_map(|to| Some((to.rewrite.from.as_str(), to.off_the_root?)))
            .collect();
        let mut fields: BTreeMap<usize, String> = BTreeMap::new();
        for (field, link) in placed(&writes.state.bytes) {
            let Some(route) = routes.get(address(&link).as_str()) else {
                continue;
            };
            let kept = fields.entry(*route).or_insert_with(|| field.clone());
            let selects = |field: &str| self.selecting.contains_key(field);
            if selects(&field) && !selects(kept) {
                *kept = field;
            }
        }
        fields
    }
}

/// Values a holder's links break: by the field and the text each held before,
/// the routes off the root whose links it holds, and how much longer all of
/// each one's leave it.
type Values = BTreeMap<(String, String), BTreeMap<usize, i64>>;

/// A value several links break together: its field and the text it held, how
/// much longer each route's links leave it, in the order they are kept, and
/// how many of them it is searched to keep and known to break with; and how much
/// longer it was shown to stay unbroken.
struct Span {
    at: (String, String),
    routes: Vec<(i64, usize)>,
    passes: usize,
    breaks: usize,
    room: i64,
}

impl Span {
    fn middle(&self) -> usize {
        self.passes + (self.breaks - self.passes) / 2
    }
}

/// How much longer a route's links leave the value they lengthen most, of
/// `held`, the broken values holding one.
fn most(held: Option<&Vec<(usize, i64)>>) -> i64 {
    held.into_iter()
        .flatten()
        .map(|(_, grown)| *grown)
        .max()
        .unwrap_or(0)
}

/// The target of each wikilink `text` writes.
fn link_targets(text: &str) -> impl Iterator<Item = &str> {
    text.split("[[")
        .skip(1)
        .filter_map(|link| link.split([']', '|', '#']).next())
}

/// Each frontmatter wikilink `bytes` spell that the text layer can respell,
/// with its field.
fn placed(bytes: &[u8]) -> impl Iterator<Item = (String, LinkFact)> {
    frontmatter_field_links(bytes)
        .into_iter()
        .filter(|(_, link)| link.span.is_some())
}

/// The address `link` is written with.
fn written(link: &LinkFact) -> Address {
    (link.target.clone(), link.protocol.clone())
}
