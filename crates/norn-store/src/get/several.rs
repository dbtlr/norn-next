//! A get of several targets: one result each, in the request's order.
//!
//! **Every place answers what a get of its target alone answers**, read
//! through the same resolution, the same hydration and the same section and
//! block readers, on the one snapshot. A target naming no document or several
//! takes its own place and the answer says so among its unsatisfied parts; the
//! others are answered beside it.
//!
//! **The cost follows the documents named.** Each distinct address is resolved
//! once. The records are hydrated as one set, so a column costs the statements
//! it costs one record, however many targets there are. A document whose
//! sections or blocks are asked for has its headings and body read once, its
//! body is parsed once for all its blocks, and one document's body is held at
//! a time. A target named twice is read once
//! and answered twice.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use norn_wire::{
    AnswerShape, BodyText, Content, DocumentRow, GetParams, GetReport, GetResult, MAX_TARGETS,
    RequestPart, ResolutionTarget, Unsatisfied,
};

use super::{
    AnchorSource, Answered, DocumentText, GetWork, Named, Place, PlaceAnswer, Resolved, class_hint,
    not_taken, record_projection,
};
use crate::fields::ContentModel;
use crate::find::{FindWork, FoundKey, Projection, head_within};
use crate::read::{Lookups, PageRefusal, ReadBound, projected_findings};
use crate::store::Snapshot;

/// The most bytes of body text one answer of several targets holds, over every
/// record, section and block in it.
///
/// Once the results before a body have used it up, that body is cut further
/// than its own [`crate::BODY_ROW_CEILING`], to nothing if need be, and still
/// says how long it is.
///
/// **No request reaches it yet**: a target answers one body, and
/// [`MAX_TARGETS`] of them at the row ceiling come to 6.25 MiB. It is what
/// bounds a get that answers several sections of each document, so it stands
/// before an answer can outgrow it, and this module's tests hold it.
pub const ANSWER_BODY_CEILING: usize = 8 * 1024 * 1024;

/// The places `params` asks about, one per target, and the columns its records
/// carry.
///
/// Refused before any statement runs: a list of none or of more than
/// [`MAX_TARGETS`]; a collection, a cursor or a limit, which page one
/// document; and a column beside a target naming a section or a block, as a
/// get of that target alone refuses it.
fn asked<'a>(
    params: &'a GetParams,
    targets: &'a [ResolutionTarget],
) -> Result<(Vec<Place<'a>>, Projection<'a>), PageRefusal> {
    if targets.is_empty() || targets.len() > MAX_TARGETS {
        return Err(PageRefusal::OutOfBound {
            bound: ReadBound::Targets,
            given: targets.len(),
        });
    }
    for (part, carried) in [
        (RequestPart::Collection, params.collection.is_some()),
        (RequestPart::Cursor, params.after.is_some()),
        (RequestPart::Limit, params.limit.is_some()),
    ] {
        if carried {
            return not_taken(part, AnswerShape::Targets);
        }
    }
    let places = targets
        .iter()
        .map(|target| match Place::of(target)? {
            Place::Record => Ok(Place::Record),
            place if params.columns.is_empty() => Ok(place),
            place => not_taken(RequestPart::Column, place.answer()),
        })
        .collect::<Result<_, _>>()?;
    Ok((places, record_projection(params)?))
}

impl Snapshot {
    /// One result for each of `targets`, the parts of the request the answer
    /// left unsatisfied, and the reading it was answered under.
    pub(super) fn get_several(
        &self,
        params: &GetParams,
        targets: &[ResolutionTarget],
        declared: &ContentModel,
        text: &dyn DocumentText,
        lookups: &mut Lookups,
        work: &mut GetWork,
    ) -> Result<(GetReport, Vec<Unsatisfied>, norn_wire::Snapshot), PageRefusal> {
        let (places, projection) = asked(params, targets)?;
        let names = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("read.get.resolve");
            self.declaration_pinned(declared, lookups)?;
            let mut names: HashMap<&str, Resolved> = HashMap::new();
            for target in targets {
                if let Entry::Vacant(unread) = names.entry(target.address()) {
                    unread.insert(self.resolved(target.address(), declared, lookups)?);
                }
            }
            names
        };
        let snapshot = self.reading_facts(None, lookups)?;
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("read.get.hydrate");

        // Each place with the document it named, where it named one.
        let named: Vec<(Place<'_>, &Named)> = targets
            .iter()
            .zip(&places)
            .filter_map(|(target, place)| match &names[target.address()] {
                Resolved::One(named) => Some((*place, named)),
                _ => None,
            })
            .collect();
        let mut unknown = Vec::new();
        let fields = self.projected_keys(&projection, declared, lookups, &mut unknown)?;
        let rows = self.records(&named, &projection, &fields, declared, lookups, work)?;
        let mut unsatisfied = self.resolve(unknown, declared, lookups)?;
        let rule_sets = self.rule_sets(&mut lookups.ran, projected_findings(rows.values()))?;
        let anchored = self.anchored(&named, text, lookups, work)?;

        let mut results = Vec::with_capacity(targets.len());
        for (target, place) in targets.iter().zip(&places) {
            let own = target.clone();
            let named = match &names[target.address()] {
                Resolved::One(named) => named,
                Resolved::Nothing => {
                    unsatisfied.push(Unsatisfied::missing_target(own.clone()));
                    results.push(GetResult::missing(own));
                    continue;
                }
                Resolved::Several(head) => {
                    unsatisfied.push(Unsatisfied::ambiguous_target(own.clone()));
                    let hint = class_hint(target);
                    results.push(GetResult::ambiguous(own, head.clone(), hint));
                    continue;
                }
            };
            results.push(match place {
                Place::Record => GetResult::record(own, rows[&named.document].clone()),
                _ => {
                    let (answered, missing) = anchored[&(named.document, *place)].clone();
                    unsatisfied.extend(missing.map(|part| part.of_target(own.clone())));
                    match answered {
                        Answered::Record(document) => GetResult::record(own, document),
                        Answered::Section {
                            path,
                            heading,
                            body,
                        } => GetResult::section(own, path, heading, body),
                        Answered::Block { path, block, body } => {
                            GetResult::block(own, path, block, body)
                        }
                    }
                }
            });
        }
        hold_bodies_within(&mut results, ANSWER_BODY_CEILING);
        Ok((
            GetReport::targets(results, rule_sets),
            unsatisfied,
            snapshot,
        ))
    }

    /// The record of each document a target names whole, by its row id, all
    /// hydrated as one set.
    fn records(
        &self,
        named: &[(Place<'_>, &Named)],
        projection: &Projection<'_>,
        fields: &[&str],
        declared: &ContentModel,
        lookups: &mut Lookups,
        work: &mut GetWork,
    ) -> Result<HashMap<i64, DocumentRow>, PageRefusal> {
        let mut documents = Vec::new();
        let mut keys = Vec::new();
        for (place, named) in named {
            if *place == Place::Record && !documents.contains(&named.document) {
                documents.push(named.document);
                keys.push(FoundKey::unsorted(named.document, named.path.clone()));
            }
        }
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        let mut hydration = FindWork::default();
        let rows =
            self.hydrate_rows(&keys, projection, fields, declared, lookups, &mut hydration)?;
        work.link_candidates_read += hydration.link_candidates_read;
        Ok(documents.into_iter().zip(rows).collect())
    }

    /// What each section and block a target names answered, by its document
    /// and place, one document's places after another's so that one body is
    /// held at a time.
    fn anchored<'a>(
        &self,
        named: &[(Place<'a>, &Named)],
        text: &dyn DocumentText,
        lookups: &mut Lookups,
        work: &mut GetWork,
    ) -> Result<HashMap<(i64, Place<'a>), PlaceAnswer>, PageRefusal> {
        let mut documents: Vec<(&Named, Vec<Place<'a>>)> = Vec::new();
        for (place, named) in named {
            if *place == Place::Record {
                continue;
            }
            match documents
                .iter_mut()
                .find(|(held, _)| held.document == named.document)
            {
                Some((_, places)) if places.contains(place) => {}
                Some((_, places)) => places.push(*place),
                None => documents.push((named, vec![*place])),
            }
        }
        let mut answered = HashMap::new();
        for (named, places) in documents {
            let mut source = AnchorSource::default();
            let mut blocks = Vec::new();
            for place in places {
                match place {
                    Place::Record => {}
                    Place::Section(anchor) => {
                        let answer =
                            self.section(named, anchor, &mut source, text, lookups, work)?;
                        answered.insert((named.document, place), answer);
                    }
                    Place::Block(id) => blocks.push(id),
                }
            }
            if !blocks.is_empty() {
                let answers = self.blocks(named, &blocks, &mut source, text, lookups)?;
                answered.extend(
                    blocks
                        .into_iter()
                        .zip(answers)
                        .map(|(id, answer)| ((named.document, Place::Block(id)), answer)),
                );
            }
        }
        Ok(answered)
    }
}

/// Cut the bodies of `results`, in their order, so that all of them hold at
/// most `ceiling` bytes of text. A body cut here keeps the whole body's length
/// beside what is left of it.
fn hold_bodies_within(results: &mut [GetResult], ceiling: usize) {
    let mut left = ceiling;
    for result in results {
        let body = match result {
            GetResult::Record { document, .. } => document.body.as_mut(),
            GetResult::Section { body, .. } | GetResult::Block { body, .. } => Some(body),
            _ => None,
        };
        let Some(Content::Known { value, .. }) = body else {
            continue;
        };
        if value.text().len() > left {
            *value = BodyText::new(head_within(value.text(), left), value.byte_length())
                .expect("a head of a head is never longer than the whole");
        }
        left -= value.text().len();
    }
}

#[cfg(test)]
mod tests {
    use norn_wire::DocumentPath;

    use super::*;
    use crate::find::BODY_ROW_CEILING;

    fn record(text: &str, whole: u64) -> GetResult {
        let mut document = DocumentRow::new(DocumentPath::new("a.md").unwrap());
        document.body = Some(Content::known(BodyText::new(text, whole).unwrap()));
        GetResult::record(ResolutionTarget::new("a").unwrap(), document)
    }

    fn body(result: &GetResult) -> (usize, u64) {
        let body = match result {
            GetResult::Record { document, .. } => document.body.as_ref().unwrap(),
            GetResult::Section { body, .. } | GetResult::Block { body, .. } => body,
            other => panic!("{other:?} holds no body"),
        };
        match body {
            Content::Known { value, .. } => (value.text().len(), value.byte_length()),
            other => panic!("{other:?}"),
        }
    }

    /// **An answer holds 8 MiB of body text and no more**: bodies that come to
    /// just under it or exactly to it are untouched, one byte more cuts the
    /// last by that byte, and every body past it is empty. Each still says how
    /// long the whole body is.
    #[test]
    fn bodies_are_cut_only_past_the_answers_ceiling_and_keep_their_length() {
        assert_eq!(ANSWER_BODY_CEILING, 8_388_608);
        let full = "x".repeat(BODY_ROW_CEILING);
        let filling = ANSWER_BODY_CEILING / BODY_ROW_CEILING;
        let whole = 70_000;
        let of = |last: &str| {
            let mut results = vec![record(&full, whole); filling - 1];
            results.push(record(last, whole));
            results
        };
        for exact in [&full[1..], &full[..]] {
            let mut results = of(exact);
            let before = results.clone();
            hold_bodies_within(&mut results, ANSWER_BODY_CEILING);
            assert_eq!(results, before);
        }

        let mut over = vec![record("y", 1)];
        over.extend(of(&full));
        over.push(record("later", 5));
        over.push(record("", 0));
        hold_bodies_within(&mut over, ANSWER_BODY_CEILING);
        assert_eq!(body(&over[0]), (1, 1));
        assert_eq!(body(&over[filling - 1]), (BODY_ROW_CEILING, whole));
        assert_eq!(body(&over[filling]), (BODY_ROW_CEILING - 1, whole));
        assert_eq!(body(&over[filling + 1]), (0, 5));
        assert_eq!(body(&over[filling + 2]), (0, 0));
        let held: usize = over.iter().map(|result| body(result).0).sum();
        assert_eq!(held, ANSWER_BODY_CEILING);
    }

    /// A cut falls between characters, and sections, blocks and records draw
    /// on one ceiling; a place with no body takes nothing.
    #[test]
    fn every_kind_of_body_draws_on_one_ceiling_between_characters() {
        let target = || ResolutionTarget::new("a").unwrap();
        let path = || DocumentPath::new("a.md").unwrap();
        fn unreadable<T>() -> Content<T> {
            Content::unknown(norn_wire::UnknownReason::Unreadable)
        }
        let text = |text: &str| BodyText::new(text, 9).unwrap();
        let mut results = vec![
            GetResult::missing(target()),
            GetResult::section(target(), path(), unreadable(), text("abc")),
            GetResult::section(target(), path(), unreadable(), unreadable()),
            GetResult::block(target(), path(), unreadable(), text("\u{e9}\u{e9}")),
            record("abc", 9),
        ];
        hold_bodies_within(&mut results, 6);
        assert_eq!(body(&results[1]), (3, 9));
        assert_eq!(body(&results[3]), (2, 9));
        assert_eq!(body(&results[4]), (1, 9));
    }
}
