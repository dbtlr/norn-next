//! Which routes off the vault root stand, judged by what the plan writes.
//!
//! **Each round reads the plan the routes still standing make, and judges it.**
//! With a set of routes settled, everything a holder of such a link ends as is
//! known: where it stands and which of its fixes are composed, by its own
//! route's fate; which routes a taken destination skips; and the one spelling
//! each of its links takes, the first naming its document alone over the paths
//! those routes leave ([`candidate_spellings`]), as the cascade writes it. The
//! holder is judged once with all of them written. Where that breaks a rule, a
//! route whose link causes it is skipped and the next round reads the plan
//! without it, its destination free again. The last round finds nothing
//! broken, so it is the plan. The first reads every route, so a repair whose
//! links break nothing skips none.
//!
//! **A route is skipped where its own link is at fault** ([`Fault`]): alone
//! where it breaks a rule beside no other such link, else the last in batch
//! order of the links that break it together, and only where no link of that
//! group is skipped in the round already, since the rest may then pass.
//!
//! **The rounds are few.** One skips every link at fault alone. Links at fault
//! together are skipped one a round; past [`ROUNDS`] every such link of a
//! broken holder is, so the cost stays linear in the links held.

use std::collections::{BTreeMap, BTreeSet};

use norn_store::LinkFact;
use norn_wire::{LinkFamily, LinkKey, LinkRewrite, Resolves, SkippedFinding};

use super::{Address, Holder, Respelling, State, breaking_skip, respelled_as, selector_keys};
use crate::applier::{standing, verdict};
use crate::derivation::frontmatter_field_links;
use crate::planner::link_spelling::candidate_spellings;
use crate::planner::links::{address, entry_key, spelled};
use crate::planner::repair::declared::{Draft, routes, settled};
use crate::planner::repair::{Before, Reading, Repairing};

/// How many rounds skip the links at fault together one at a time.
const ROUNDS: usize = 8;

/// The routes off the root still to settle, and the links they respell.
pub(super) struct Settling<'a, 'd, R> {
    pub(super) drafts: &'a [Draft<'d>],
    pub(super) repairing: &'a Repairing<'a>,
    pub(super) vault: &'a R,
    /// The bare links such routes leave naming several documents, by their
    /// holder and the address each writes, with the route.
    pub(super) leaving: &'a BTreeMap<Holder, BTreeMap<Address, usize>>,
    /// Every other link a route may respell, as the module names them.
    pub(super) named: &'a BTreeMap<Holder, BTreeMap<Address, BTreeSet<usize>>>,
    /// The rewrites each route makes of its own document's relative links.
    pub(super) own: &'a BTreeMap<usize, Vec<LinkRewrite>>,
}

/// One rewrite of a holder's link, with the route off the root it follows, or
/// none where it follows another route.
#[derive(Clone, PartialEq)]
struct Written {
    off_the_root: Option<usize>,
    rewrite: LinkRewrite,
}

/// The routes off the root whose links break a holder, each with the field
/// holding its link.
enum Fault {
    /// Each breaks it beside no other such link.
    Alone(BTreeMap<usize, String>),
    /// Each group breaks it together.
    Together(Vec<BTreeMap<usize, String>>),
}

impl<R: Reading> Settling<'_, '_, R> {
    /// Add to `refused` each route off the root whose links would leave a
    /// holder judged differently, and answer the rewrites those that stand
    /// make in each batch document, by its draft's position.
    pub(super) fn settle(
        &self,
        refused: &mut BTreeMap<usize, SkippedFinding>,
    ) -> Result<BTreeMap<usize, Vec<LinkRewrite>>, R::Error> {
        let mut outside = BTreeMap::new();
        for holder in self.leaving.keys() {
            if let Holder::Outside(path) = holder
                && let Before::Held(bytes) = self.vault.before(path)?
            {
                outside.insert(holder, (path, bytes));
            }
        }
        // A holder whose links stand in its body alone is never judged.
        let outside: BTreeMap<&Holder, State> = outside
            .into_iter()
            .filter(|(holder, (_, bytes))| {
                placed(bytes).any(|(_, link)| self.leaving[*holder].contains_key(&written(&link)))
            })
            .map(|(holder, (path, bytes))| {
                let judged = standing(path, &bytes, self.repairing.declared, self.repairing.case);
                (holder, State::of(path.clone(), bytes, judged))
            })
            .collect();
        // What each holder was last judged to hold without breaking a rule.
        let mut passed: BTreeMap<&Holder, (norn_wire::DocumentPath, Vec<Written>)> =
            BTreeMap::new();
        for round in 0.. {
            let mut skipped = refused.clone();
            skipped.extend(routes::colliding(self.drafts, &skipped));
            let holders = self.writes(&outside, &skipped)?;
            let mut faults = Vec::new();
            for (holder, state, writes) in &holders {
                if passed
                    .get(holder)
                    .is_some_and(|(at, before)| *at == state.at && before == writes)
                {
                    continue;
                }
                match self.fault(holder, state, writes) {
                    Some(fault) => faults.push((state, writes, fault)),
                    None => {
                        passed.insert(holder, (state.at.clone(), writes.clone()));
                    }
                }
            }
            if faults.is_empty() {
                return Ok(holders
                    .into_iter()
                    .filter_map(|(holder, _, writes)| match holder {
                        Holder::Batch(at) => Some((*at, off_the_root(&writes))),
                        Holder::Outside(_) => None,
                    })
                    .collect());
            }
            let mut skip = |route: usize, field: &str, state: &State| {
                refused.entry(route).or_insert_with(|| {
                    let (passed, _) = self.drafts[route]
                        .passed()
                        .expect("a route the index names passed its own judgment");
                    breaking_skip(passed, field, &state.at)
                });
            };
            if round >= ROUNDS {
                for (state, writes, _) in &faults {
                    for (route, field) in self.fields(state, writes) {
                        skip(route, &field, state);
                    }
                }
                continue;
            }
            let mut fell = BTreeSet::new();
            for (state, _, fault) in &faults {
                if let Fault::Alone(routes) = fault {
                    for (route, field) in routes {
                        fell.insert(*route);
                        skip(*route, field, state);
                    }
                }
            }
            for (state, _, fault) in &faults {
                let Fault::Together(groups) = fault else {
                    continue;
                };
                for group in groups {
                    if group.keys().any(|route| fell.contains(route)) {
                        continue;
                    }
                    if let Some((route, field)) = group.last_key_value() {
                        fell.insert(*route);
                        skip(*route, field, state);
                    }
                }
            }
        }
        unreachable!("each round skips a route or ends")
    }

    /// Each holder of a link a route not `skipped` respells off the root, as
    /// the plan of those routes leaves it before its links are respelled, with
    /// every rewrite that plan makes of its frontmatter links.
    #[allow(clippy::type_complexity)] // One row per holder, read at its one call.
    fn writes<'s>(
        &'s self,
        outside: &'s BTreeMap<&'s Holder, State>,
        skipped: &BTreeMap<usize, SkippedFinding>,
    ) -> Result<Vec<(&'s Holder, &'s State, Vec<Written>)>, R::Error> {
        let moves = |route: &usize| !skipped.contains_key(route);
        // Each link asked about: where it is read from, and its candidates,
        // the text it holds first.
        struct Asked {
            off_the_root: bool,
            route: usize,
            link: LinkFact,
            from: norn_wire::DocumentPath,
            spellings: Vec<String>,
        }
        let mut holders = Vec::new();
        for (holder, links) in self.leaving {
            if !links.values().any(moves) {
                continue;
            }
            let state = match holder {
                Holder::Batch(at) => {
                    let Some(compositions) = self.drafts[*at].compositions() else {
                        continue;
                    };
                    match &compositions.destination {
                        Some(destination) if moves(at) => &destination.state,
                        _ => &compositions.origin.state,
                    }
                }
                Holder::Outside(_) => match outside.get(holder) {
                    Some(state) => state,
                    None => continue,
                },
            };
            let mut asked: BTreeMap<Address, Asked> = BTreeMap::new();
            for (_, link) in placed(&state.bytes) {
                let address = written(&link);
                let off_the_root = links.get(&address).copied().filter(|route| moves(route));
                let route = off_the_root.or_else(|| {
                    let routes = self.named.get(holder)?.get(&address)?;
                    routes.iter().copied().find(|route| moves(route))
                });
                let Some(route) = route else { continue };
                let (landing, _) = self.drafts[route]
                    .passed()
                    .expect("a route the index names passed its own judgment");
                let to = super::stored(&landing.to);
                // Only a relative link reads from its holder's folder, so
                // every other is asked about once however many hold it.
                let from = if link.target.starts_with('.') {
                    &state.at
                } else {
                    &landing.to
                };
                let mut spellings = vec![link.target.clone()];
                spellings.extend(candidate_spellings(&super::stored(from), &link, &to));
                asked.entry(address).or_insert_with(|| Asked {
                    off_the_root: off_the_root.is_some(),
                    route,
                    from: from.clone(),
                    link,
                    spellings,
                });
            }
            holders.push((holder, state, asked));
        }
        let key = |asked: &Asked, spelling: &str| {
            LinkKey::new(
                asked.from.clone(),
                LinkFamily::Wikilink,
                address(&spelled(&asked.link, spelling)),
            )
        };
        let keys: BTreeMap<_, LinkKey> = holders
            .iter()
            .flat_map(|(_, _, asked)| asked.values())
            .flat_map(|asked| asked.spellings.iter().map(move |to| key(asked, to)))
            .map(|key| (entry_key(&key), key))
            .collect();
        let keys: Vec<LinkKey> = keys.into_values().collect();
        let (overlay, _) = settled(self.drafts, skipped);
        let resolved = self.vault.resolutions(&overlay, &keys)?;
        Ok(holders
            .into_iter()
            .map(|(holder, state, asked)| {
                let mut writes: BTreeMap<String, Written> = BTreeMap::new();
                if let Holder::Batch(at) = holder
                    && moves(at)
                {
                    for rewrite in self.own.get(at).into_iter().flatten() {
                        writes.insert(
                            rewrite.from.clone(),
                            Written {
                                off_the_root: None,
                                rewrite: rewrite.clone(),
                            },
                        );
                    }
                }
                for asked in asked.values() {
                    let from = address(&asked.link);
                    let (landing, _) = self.drafts[asked.route]
                        .passed()
                        .expect("a route the index names passed its own judgment");
                    let lands = self.vault.place(&landing.to);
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
                    writes.insert(
                        from.clone(),
                        Written {
                            off_the_root: asked.off_the_root.then_some(asked.route),
                            rewrite: LinkRewrite::new(
                                state.at.clone(),
                                LinkFamily::Wikilink,
                                from,
                                address(&spelled(&asked.link, to)),
                            ),
                        },
                    );
                }
                (holder, state, writes.into_values().collect::<Vec<_>>())
            })
            .filter(|(_, _, writes)| writes.iter().any(|write| write.off_the_root.is_some()))
            .collect())
    }

    /// `state` of `holder` as `writes` leave it; `None` where they write
    /// nothing.
    fn judged<'w>(
        &self,
        holder: &Holder,
        state: &State,
        writes: impl IntoIterator<Item = &'w Written>,
    ) -> Option<Respelling> {
        let rewrites: Vec<LinkRewrite> = writes.into_iter().map(|to| to.rewrite.clone()).collect();
        let schema = self.repairing.declared.schema();
        match holder {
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
        }
    }

    /// Which routes off the root are at fault where `writes` leave `holder`,
    /// standing as `state`, judged differently; `None` where they do not.
    fn fault(&self, holder: &Holder, state: &State, writes: &[Written]) -> Option<Fault> {
        let judged = |routes: &dyn Fn(usize) -> bool| {
            self.judged(
                holder,
                state,
                writes
                    .iter()
                    .filter(|write| write.off_the_root.is_none_or(routes)),
            )
            .filter(|respelling| respelling.broken.is_some())
        };
        let whole = judged(&|_| true)?;
        // The values the new text puts at fault name their links themselves.
        let groups = at_fault(state, &whole.left, writes);
        let single: BTreeSet<usize> = groups
            .iter()
            .filter(|group| group.len() == 1)
            .flat_map(|group| group.keys().copied())
            .collect();
        // One such value may stand under a rule another link brings in.
        if !single.is_empty()
            && let Some(respelling) = judged(&|route| single.contains(&route))
        {
            let alone: BTreeMap<usize, String> = at_fault(state, &respelling.left, writes)
                .into_iter()
                .filter(|group| group.len() == 1)
                .flatten()
                .collect();
            if !alone.is_empty() {
                return Some(Fault::Alone(alone));
            }
        }
        let together: Vec<_> = groups.into_iter().filter(|group| group.len() > 1).collect();
        if !together.is_empty() {
            return Some(Fault::Together(together));
        }
        // The rule is brought in or let go by a link's new text: the fewest
        // links in batch order that do so end in one at fault.
        let fields = self.fields(state, writes);
        let routes: Vec<usize> = fields.keys().copied().collect();
        let (mut passes, mut breaks) = (0, routes.len());
        while breaks - passes > 1 {
            let middle = passes + (breaks - passes) / 2;
            match judged(&|route| routes[..middle].contains(&route)) {
                Some(_) => breaks = middle,
                None => passes = middle,
            }
        }
        let last = *routes.get(breaks.checked_sub(1)?)?;
        if judged(&|route| route == last).is_some() {
            let field = fields[&last].clone();
            return Some(Fault::Alone(BTreeMap::from([(last, field)])));
        }
        let group = fields
            .into_iter()
            .filter(|(route, _)| *route <= last)
            .collect();
        Some(Fault::Together(vec![group]))
    }

    /// Each route off the root `writes` follow, with the field of `state`
    /// holding its link: one a rule selects by, where one is.
    fn fields(&self, state: &State, writes: &[Written]) -> BTreeMap<usize, String> {
        let selecting = selector_keys(self.repairing.declared.schema());
        let routes: BTreeMap<&str, usize> = writes
            .iter()
            .filter_map(|write| Some((write.rewrite.from.as_str(), write.off_the_root?)))
            .collect();
        let mut fields: BTreeMap<usize, String> = BTreeMap::new();
        for (field, link) in placed(&state.bytes) {
            let Some(route) = routes.get(address(&link).as_str()) else {
                continue;
            };
            let kept = fields.entry(*route).or_insert_with(|| field.clone());
            if selecting.contains(field.as_str()) && !selecting.contains(kept.as_str()) {
                *kept = field;
            }
        }
        fields
    }
}

/// The routes off the root whose links `writes` respell in each value a
/// finding `left` holds and `state` does not names, with the finding's field;
/// a value holding none left out.
fn at_fault(state: &State, left: &State, writes: &[Written]) -> Vec<BTreeMap<usize, String>> {
    let routes: BTreeMap<&str, usize> = writes
        .iter()
        .filter_map(|write| Some((write.rewrite.to.as_str(), write.off_the_root?)))
        .collect();
    left.holds
        .iter()
        .filter(|held| state.holding(held).is_none())
        .filter_map(|held| {
            let (field, value) = (held.field.as_ref()?, held.value.as_ref()?);
            let group: BTreeMap<usize, String> = value
                .split("[[")
                .skip(1)
                .filter_map(|link| link.split([']', '|', '#']).next())
                .filter_map(|target| Some((*routes.get(target)?, field.clone())))
                .collect();
            (!group.is_empty()).then_some(group)
        })
        .collect()
}

/// The rewrites of `writes` following a route off the root.
fn off_the_root(writes: &[Written]) -> Vec<LinkRewrite> {
    writes
        .iter()
        .filter(|write| write.off_the_root.is_some())
        .map(|write| write.rewrite.clone())
        .collect()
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
