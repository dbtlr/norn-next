//! A count's summary: the total, and each key broken down on its own.
//!
//! **A summary is the ordinary counts it stands for, read at one instant.**
//! Its total is the count grouped by nothing, and a key's breakdown is the
//! count grouped by that key alone: the same groups, holding the same
//! documents under the same labels, ranked by size and cut at the request's
//! limit with the number left out. No combination of keys is read, so its
//! cost is the sum of its keys' and never their product.
//!
//! **It reads one statement for the total and every key's special groups, and
//! one or two per key for its values.** The first walks the matched documents
//! once, or every document where no part keeps what it seeks, whatever number
//! of keys up to [`STANDING_KEYS`] it names ([`CountStatement::Standings`]).
//! A key's values are read to their end, because a rank is not known before
//! every group is. Unfiltered, they come off the key's value index
//! ([`CountStatement::RankedGroups`]), with the groups shown labelled after
//! ([`CountStatement::RankedLabels`]). Filtered, they come by document, as the
//! valued section an ordinary count reads ([`CountStatement::ValuedLead`]):
//! from the matched documents where a part drives, and from a walk of every
//! document where each part only excludes, so a part is tested once a document
//! and not once for every value a list holds. Every key then walks every
//! document, and a part needing a document's fields known would seek the row of
//! each one holding no projection in every walk. One walk before them learns
//! which documents' fields are unknown ([`CountStatement::UnknownFields`]), and
//! the others test against those.
//!
//! **No statement's groups are held.** They are streamed in their order past a
//! heap of the limit ([`Largest`]), so a key with a group per document costs
//! the memory of the groups it shows.
//!
//! **A date field's range is read off that stream.** Its groups come in the
//! declared type's order, so its bounds are the first and the last, each
//! labelled as its group is.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use norn_db::rusqlite::{self, Row};
use norn_wire::{CountParams, CountSummary, DateSummary, GroupEntry, GroupKey, KeySummary, Tally};

use super::statement::{
    Member, STANDING_COLUMNS, Tallies, compose_ranked, compose_standings, compose_tallies,
    compose_unknown_fields,
};
use super::{CountStatement, CountWork};
use crate::error::{self, StoreError};
use crate::fields::ContentModel;
use crate::read::{
    Conjunction, Driver, Filter, Lookups, PageRefusal, Ran, ReadBound, StatementFailure,
    StreamFailure, listed,
};
use crate::store::Snapshot;

/// How many groups of each key a summary shows when a request names no limit.
pub const DEFAULT_SUMMARY_GROUPS: usize = 10;

/// The most keys one walk of the documents reads the special groups of. It
/// holds the statement's columns well inside what SQLite takes; a summary
/// naming more keys walks once per this many.
pub const STANDING_KEYS: usize = 32;

/// What a summary asks for: its keys, each once in the order first named, and
/// how many groups of each it shows.
pub(super) struct Asked {
    pub(super) by: Vec<GroupKey>,
    pub(super) groups: usize,
}

impl Asked {
    /// What `params` asks for, or the refusal of a summary that carries a
    /// cursor, names no key, or asks for no group or for more than one answer
    /// holds.
    pub(super) fn of(params: &CountParams) -> Result<Self, PageRefusal> {
        if params.after.is_some() {
            return Err(PageRefusal::SummaryNotPaged);
        }
        let mut by: Vec<GroupKey> = Vec::with_capacity(params.by.len());
        for key in &params.by {
            if !by.contains(key) {
                by.push(key.clone());
            }
        }
        if by.is_empty() {
            return Err(PageRefusal::EmptySummary);
        }
        let groups = params.limit.map_or(DEFAULT_SUMMARY_GROUPS, |limit| {
            usize::try_from(limit).unwrap_or(usize::MAX)
        });
        let given = by.len().saturating_mul(groups);
        let bound = ReadBound::SummaryGroups {
            keys: by.len(),
            limit: groups,
        };
        if given == 0 || given > bound.ceiling() {
            return Err(PageRefusal::OutOfBound { bound, given });
        }
        Ok(Asked { by, groups })
    }
}

/// Where the matched documents stand under one key, as the walk counts them.
#[derive(Clone, Copy, Default)]
struct Standing {
    missing: u64,
    no_usable_value: u64,
    /// Documents holding a value and, beside it, something the key's order
    /// does not read. Counted for a dated key alone.
    partly_read: u64,
}

/// The groups of one key a summary shows, out of all it is offered.
struct Largest {
    limit: usize,
    offered: u64,
    /// The smallest group kept is at the top: the least count and, among
    /// equal ones, the last offered.
    kept: BinaryHeap<Reverse<(u64, Reverse<u64>, String)>>,
}

impl Largest {
    fn new(limit: usize) -> Self {
        Largest {
            limit,
            offered: 0,
            kept: BinaryHeap::with_capacity(limit + 1),
        }
    }

    /// Offer the group of `count` documents named `text`, the next in the
    /// key's order. A group no larger than every one kept is left out, so
    /// groups of one size are kept in that order.
    fn offer(&mut self, count: u64, text: &str) {
        let place = self.offered;
        self.offered += 1;
        if self.kept.len() == self.limit {
            let Some(Reverse((least, ..))) = self.kept.peek() else {
                return;
            };
            if count <= *least {
                return;
            }
            self.kept.pop();
        }
        self.kept
            .push(Reverse((count, Reverse(place), text.to_owned())));
    }

    /// The groups kept, each its text and size, largest first, and how many
    /// were left out.
    fn ranked(self) -> (Vec<(String, u64)>, u64) {
        let omitted = self.offered - self.kept.len() as u64;
        let ranked = self
            .kept
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((count, _, text))| (text, count))
            .collect();
        (ranked, omitted)
    }
}

/// The documents a summary's statements read.
struct Matched<'a> {
    filters: &'a [Filter],
    driver: Driver,
    /// The documents whose fields are unknown, where the summary learned them
    /// ([`Snapshot::unknown_fields`]).
    unknown_fields: Option<String>,
}

/// The value groups of one key: the largest, how many more, and, for a dated
/// key holding any, the labels of the first and the last in its order.
#[derive(Default)]
struct Values {
    groups: Vec<Tally>,
    omitted: u64,
    ends: Option<(String, String)>,
}

impl Snapshot {
    /// The summary of `members`, the keys `asked` names, over the documents
    /// `conjunction` matches. `work` takes the groups streamed and what
    /// SQLite counted.
    pub(super) fn summarize_count(
        &self,
        asked: Asked,
        members: &[Member<'_>],
        conjunction: &Conjunction,
        declared: &ContentModel,
        lookups: &mut Lookups,
        work: &mut CountWork,
    ) -> Result<CountSummary, StoreError> {
        let is_dated = |member: &Member<'_>| {
            member
                .key
                .and_then(|key| declared.typed_order(key))
                .is_some_and(|order| order.is_dated())
        };
        let keyed: Vec<(Member<'_>, bool)> = members
            .iter()
            .map(|member| (*member, is_dated(member)))
            .collect();
        let ran_before = lookups.ran.len();
        let filters = &conjunction.filters;
        let (matched, total, standings) = if conjunction.matches_nothing {
            (None, 0, vec![Standing::default(); keyed.len()])
        } else {
            let parts: Vec<&Filter> = filters.iter().collect();
            let driver = self.matched_driver(&parts, crate::DEFAULT_PAGE, &mut lookups.ran)?;
            let matched = Matched {
                filters,
                driver,
                unknown_fields: self.unknown_fields(filters, driver, &mut lookups.ran)?,
            };
            let (total, standings) = self.standings(&keyed, &matched, lookups)?;
            (Some(matched), total, standings)
        };
        #[cfg(feature = "induced-failure")]
        crate::faults::before_summary_groups();
        let mut keys = Vec::with_capacity(keyed.len());
        for ((by, (member, dated)), standing) in asked.by.into_iter().zip(&keyed).zip(standings) {
            let values = match &matched {
                Some(matched) => {
                    let keyed = (member, *dated);
                    self.largest_values(keyed, matched, asked.groups, lookups, work)?
                }
                None => Values::default(),
            };
            let mut key = KeySummary::new(
                by,
                standing.missing,
                standing.no_usable_value,
                values.groups,
                values.omitted,
            );
            if *dated {
                let (earliest, latest) = values.ends.unzip();
                key = key.with_dates(DateSummary::new(
                    earliest,
                    latest,
                    standing.no_usable_value + standing.partly_read,
                ));
            }
            keys.push(key);
        }
        for ran in &lookups.ran[ran_before..] {
            work.stepped(ran.stepped);
        }
        Ok(CountSummary::new(total, keys))
    }

    /// The documents whose fields are unknown, as the JSON array a statement
    /// binds, where a part of `filters` has every statement of a summary ask it
    /// of every document. `None` where no part does, or where `driver` reads the
    /// documents a part keeps, whose own rows answer at their cost alone.
    fn unknown_fields(
        &self,
        filters: &[Filter],
        driver: Driver,
        record: &mut Vec<Ran>,
    ) -> Result<Option<String>, StoreError> {
        let asked = filters
            .iter()
            .any(|filter| filter.shape().needs_known_fields());
        if !asked || driver != Driver::Walked {
            return Ok(None);
        }
        let walk = Ran::new(CountStatement::UnknownFields, compose_unknown_fields());
        self.run_statement(record, walk, |row| row.get(0))
            .map(|unknown: Vec<i64>| Some(listed(&unknown)))
            .map_err(|problem| error::sql("reading which documents have unknown fields", problem))
    }

    /// How many documents are `matched`, and where they stand under each of
    /// `keyed`.
    fn standings(
        &self,
        keyed: &[(Member<'_>, bool)],
        matched: &Matched<'_>,
        lookups: &mut Lookups,
    ) -> Result<(u64, Vec<Standing>), StoreError> {
        let Matched {
            filters,
            driver,
            unknown_fields,
        } = matched;
        let mut total = 0;
        let mut standings = Vec::with_capacity(keyed.len());
        for walked in keyed.chunks(STANDING_KEYS) {
            let walk = Ran::new(
                CountStatement::Standings,
                compose_standings(walked, filters, unknown_fields.as_deref(), *driver),
            )
            .narrowed_by(filters.iter().map(Filter::shape).collect());
            let read = self
                .run_statement(&mut lookups.ran, walk, |row| {
                    let standing = |at: usize| {
                        let first = 1 + at * STANDING_COLUMNS;
                        Ok::<_, rusqlite::Error>(Standing {
                            missing: row.get(first)?,
                            no_usable_value: row.get(first + 1)?,
                            partly_read: row.get(first + 2)?,
                        })
                    };
                    let standings = (0..walked.len())
                        .map(standing)
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok((row.get::<_, u64>(0)?, standings))
                })
                .map_err(|problem| error::sql("reading a count summary's total", problem))?;
            let (matched, read) = read
                .into_iter()
                .next()
                .expect("an aggregate over no group returns a row");
            total = matched;
            standings.extend(read);
        }
        Ok((total, standings))
    }

    /// The value groups of `member` a summary shows: the `limit` largest, and
    /// for a dated one the labels its order's ends carry.
    ///
    /// Where a part narrows, the groups come labelled from the section an
    /// ordinary count reads. Where none does, the value index is walked and
    /// they come as sort keys, and only the ones shown are labelled, in one
    /// statement more.
    fn largest_values(
        &self,
        (member, dated): (&Member<'_>, bool),
        matched: &Matched<'_>,
        limit: usize,
        lookups: &mut Lookups,
        work: &mut CountWork,
    ) -> Result<Values, StoreError> {
        let &Matched {
            filters, driver, ..
        } = matched;
        let shapes = || filters.iter().map(Filter::shape).collect();
        let walked = driver == Driver::Walked && filters.is_empty();
        let source = if walked {
            Ran::new(
                CountStatement::RankedGroups(member.shape),
                compose_ranked(*member, None),
            )
        } else {
            let statement = CountStatement::ValuedLead(member.shape);
            Ran::new(
                statement,
                compose_tallies(&Tallies {
                    statement,
                    members: std::slice::from_ref(member),
                    after: None,
                    filters,
                    unknown_fields: matched.unknown_fields.as_deref(),
                    driver,
                    by_document: true,
                    past: None,
                    until: None,
                    rows: None,
                    offset: 0,
                }),
            )
        };
        let mut largest = Largest::new(limit);
        let mut ends: Option<(String, String)> = None;
        let read = |row: &Row<'_>| {
            let count: u64 = row.get(1)?;
            let text = if walked {
                row.get_ref(0)?.as_str()?
            } else {
                member.shape.read_label(row, 0)?
            };
            if dated {
                match &mut ends {
                    None => ends = Some((text.to_owned(), text.to_owned())),
                    Some((_, last)) => {
                        last.clear();
                        last.push_str(text);
                    }
                }
            }
            largest.offer(count, text);
            Ok(())
        };
        self.stream_statement(&mut lookups.ran, source.narrowed_by(shapes()), read)
            .map_err(|failure| {
                let problem = match failure {
                    StreamFailure::Source(problem) => StatementFailure::into_inner(problem),
                    StreamFailure::Consumer(problem) => problem,
                };
                error::sql("reading a count summary's groups", problem)
            })?;
        work.tallies_read += largest.offered;
        let (mut groups, omitted) = largest.ranked();
        if walked && !member.shape.labels_itself() && !groups.is_empty() {
            let mut shown: Vec<String> = groups.iter().map(|(text, _)| text.clone()).collect();
            if let Some((first, last)) = &ends {
                shown.extend([first.clone(), last.clone()]);
            }
            shown.sort_unstable();
            shown.dedup();
            let labelling = Ran::new(
                CountStatement::RankedLabels(member.shape),
                compose_ranked(*member, Some(&shown)),
            );
            let labels: BTreeMap<String, String> = self
                .run_statement(&mut lookups.ran, labelling, |row| {
                    Ok((row.get(0)?, member.shape.read_label(row, 1)?.to_owned()))
                })
                .map_err(|problem| error::sql("reading a count summary's labels", problem))?
                .into_iter()
                .collect();
            let relabel = |text: &mut String| {
                if let Some(label) = labels.get(text) {
                    text.clone_from(label);
                }
            };
            groups.iter_mut().for_each(|(text, _)| relabel(text));
            if let Some((first, last)) = &mut ends {
                relabel(first);
                relabel(last);
            }
        }
        Ok(Values {
            groups: groups
                .into_iter()
                .map(|(label, count)| Tally::new([GroupEntry::value(label)], count))
                .collect(),
            omitted,
            ends,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The heap keeps the largest groups, and among equal ones the first
    /// offered**, at every limit about the number offered, and counts the
    /// rest.
    #[test]
    fn the_largest_groups_are_kept_in_a_stable_order_and_the_rest_counted() {
        let offered = [
            ("a", 1),
            ("b", 3),
            ("c", 2),
            ("d", 3),
            ("e", 1),
            ("f", 2),
            ("g", 3),
        ];
        let mut ranked: Vec<(&str, u64)> = offered.to_vec();
        ranked.sort_by_key(|(_, count)| Reverse(*count));
        for limit in 1..=offered.len() + 1 {
            let mut largest = Largest::new(limit);
            for (label, count) in offered {
                largest.offer(count, label);
                assert!(largest.kept.len() <= limit);
            }
            let (groups, omitted) = largest.ranked();
            let expected: Vec<(String, u64)> = ranked
                .iter()
                .take(limit)
                .map(|(text, count)| ((*text).to_owned(), *count))
                .collect();
            assert_eq!(groups, expected, "limit {limit}");
            assert_eq!(omitted as usize, offered.len().saturating_sub(limit));
        }
    }
}
