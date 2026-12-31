//! A request's conjunction compiled once, for every read builder: the filters
//! its parts spell, and the parts it could not apply as asked.

use std::collections::BTreeSet;

use norn_db::rusqlite::types::Value;
use norn_wire::{OnDay, Pattern, Predicate, RequestPart, Unsatisfied, fold_tag};

use super::advisory::{Compared, DateComparison};
use super::filter::{Filter, Found, MERGED_SOURCE_VALUES, PathPart, ReadFilter, tag_tree_values};
use super::naming::Naming;
use super::run::StatementFailure;
use super::{
    FieldMatch, FieldOrder, IN_VALUES_CEILING, Lookups, MatchedColumn, PageRefusal, PartialText,
    Ran, ReadBound, suggest,
};
use crate::error::{self, StoreError};
use crate::fields::{ContentModel, TextPlace};
use crate::find::{
    FindStatement, compose_bare_directory, compose_known_key, compose_match_probe,
    compose_tag_descendants, compose_universe,
};
use crate::json::{FrontmatterValue, canonical_json};
use crate::link::keys_naming;
use crate::path::{DirectoryPrefix, DocumentPath, SuffixKey};
use crate::resolve::TargetClass;
use crate::search::words::expression_holds_word;
use crate::store::Snapshot;

/// Where a request named a key.
#[derive(Clone, Copy, Debug)]
pub(crate) enum KeyPlace {
    Sort,
    Projection,
    Predicate,
    Group,
}

/// One part of a request that could not be applied as asked, before the
/// field universe an unknown key's suggestions are drawn from is read.
pub(crate) enum Report {
    /// A part reported as it stands.
    Part(Unsatisfied),
    /// A key outside the field universe, named at `KeyPlace`.
    Unknown(KeyPlace, String),
}

/// A conjunction compiled: the filters its parts spell, the parts it could
/// not apply as asked, and whether one of those matches nothing.
pub(crate) struct Conjunction {
    pub(crate) filters: Vec<Filter>,
    pub(crate) reports: Vec<Report>,
    /// Whether the conjunction is already known to match zero documents — either
    /// because a part cannot be applied or names an unknown predicate key, or
    /// because a valid probe (such as [`FindStatement::MatchProbe`]) proved zero
    /// documents match. Used to short-circuit page execution.
    pub(crate) matches_nothing: bool,
    /// Whether an unapplicable part or unknown predicate key emptied the
    /// conjunction (suppressing date-comparison advisories, unlike a valid
    /// zero-hit probe).
    pub(crate) unapplicable_empty: bool,
    /// The parts comparing a key with a dated order against values they name,
    /// in the order the request names them: what a read's mixed-offset
    /// advisory is asked about.
    pub(crate) compared_dates: Vec<DateComparison>,
}

/// Whether the verb compiling a conjunction answers a `resolves` part.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResolvesPart {
    /// The part filters by the class its target opens.
    Answered,
    /// The part is reported as not applicable and filters nothing.
    NotApplicable,
}

/// A compiled part of the conjunction.
pub(crate) enum Part {
    Filter(Filter),
    /// A valid part whose probe already proved zero documents match; empties
    /// the conjunction without reporting an unsatisfied predicate.
    Empty,
    /// A part that cannot be applied as asked, so no document satisfies it:
    /// reported, and every section is empty.
    MatchesNothing(Unsatisfied),
}

enum MatchProbeOutcome {
    Problem(String),
    Empty,
    Matched,
}

impl Snapshot {
    /// Whether `key` is in the field universe: named by the schema, or carried
    /// by some document. A key the schema names asks the snapshot nothing; any
    /// other is one existence seek, asked once per request.
    pub(crate) fn is_known(
        &self,
        key: &str,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<bool, StoreError> {
        if declared.names_field(key) {
            return Ok(true);
        }
        if let Some(known) = lookups.known.get(key) {
            return Ok(*known);
        }
        let known = self.ask(
            &mut lookups.ran,
            Ran::new(FindStatement::KnownKey, compose_known_key(key)),
            "asking whether a document carries a key",
        )?;
        lookups.known.insert(key.to_string(), known);
        Ok(known)
    }

    /// Hold every one of `fields` to the field universe, or refuse the first
    /// outside it with the known fields near it
    /// ([`PageRefusal::UnknownField`]).
    pub(crate) fn known_fields(
        &self,
        fields: &[String],
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<(), PageRefusal> {
        for field in fields {
            if !self.is_known(field, declared, lookups)? {
                let universe = self.field_universe(declared, lookups)?;
                return Err(PageRefusal::UnknownField {
                    field: field.clone(),
                    did_you_mean: suggest::did_you_mean(field, universe.iter().map(String::as_str)),
                });
            }
        }
        Ok(())
    }

    /// The field universe: every key the schema names, in a declaration or a
    /// rule, and every key a document carries.
    fn field_universe(
        &self,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<BTreeSet<String>, StoreError> {
        const OPERATION: &str = "reading the keys the vault's documents carry";
        let carried: Vec<String> = self
            .run_statement(
                &mut lookups.ran,
                Ran::new(FindStatement::FieldUniverse, compose_universe()),
                |row| row.get(0),
            )
            .map_err(|problem| error::sql(OPERATION, problem))?;
        Ok(carried
            .into_iter()
            .chain(declared.named_fields().map(str::to_string))
            .collect())
    }

    /// The reports a request's compile made, with an unknown key's
    /// suggestions drawn from the field universe — which is read once, and
    /// only where some key is unknown.
    pub(crate) fn resolve(
        &self,
        reports: Vec<Report>,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<Vec<Unsatisfied>, StoreError> {
        let universe = if reports
            .iter()
            .any(|report| matches!(report, Report::Unknown(..)))
        {
            self.field_universe(declared, lookups)?
        } else {
            BTreeSet::new()
        };
        Ok(reports
            .into_iter()
            .map(|report| match report {
                Report::Part(part) => part,
                Report::Unknown(place, key) => {
                    let near = suggest::did_you_mean(&key, universe.iter().map(String::as_str));
                    match place {
                        KeyPlace::Sort => Unsatisfied::unknown_sort_key(key, near),
                        KeyPlace::Projection => Unsatisfied::unknown_projection_key(key, near),
                        KeyPlace::Predicate => Unsatisfied::unknown_predicate_key(key, near),
                        KeyPlace::Group => Unsatisfied::unknown_group_key(key, near),
                    }
                }
            })
            .collect())
    }

    /// A request's conjunction compiled under `declared`: the filters its
    /// parts spell, and the parts it could not apply as asked, in the order
    /// the request names them.
    ///
    /// Every read that filters by a conjunction compiles it here, so a part
    /// means one thing on every verb. A part whose key is outside the field
    /// universe is reported with the keys near it and matches no document,
    /// as a part that cannot be applied is reported and matches nothing: a
    /// key neither named by the schema nor carried by any document is read as a likely
    /// misspelling and not applied, so a typo never widens an answer. That
    /// holds for an absence or an inequality too, which over a key no
    /// document carries would otherwise match every document. A `resolves` part is compiled into a
    /// filter where `resolves` answers it, and reported as not applicable,
    /// filtering nothing, where it does not.
    pub(crate) fn compile_conjunction(
        &self,
        predicates: &[Predicate],
        resolves: ResolvesPart,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<Conjunction, PageRefusal> {
        let mut conjunction = Conjunction {
            filters: Vec::new(),
            reports: Vec::new(),
            matches_nothing: false,
            unapplicable_empty: false,
            compared_dates: Vec::new(),
        };
        for predicate in predicates {
            membership_bound(predicate)?;
            if let Predicate::Resolves { target, .. } = predicate
                && resolves == ResolvesPart::NotApplicable
            {
                conjunction
                    .reports
                    .push(Report::Part(Unsatisfied::resolves_not_applicable(
                        target.clone(),
                    )));
                continue;
            }
            if let Some(key) = predicate_key(predicate)
                && !self.is_known(key, declared, lookups)?
            {
                conjunction
                    .reports
                    .push(Report::Unknown(KeyPlace::Predicate, key.to_string()));
                conjunction.matches_nothing = true;
                conjunction.unapplicable_empty = true;
                continue;
            }
            match self.compile_predicate(predicate, declared, lookups)? {
                Part::Filter(filter) => {
                    conjunction.filters.push(filter);
                    conjunction
                        .compared_dates
                        .extend(date_comparison(predicate, declared));
                }
                Part::Empty => {
                    conjunction.matches_nothing = true;
                }
                Part::MatchesNothing(part) => {
                    conjunction.matches_nothing = true;
                    conjunction.unapplicable_empty = true;
                    conjunction.reports.push(Report::Part(part));
                }
            }
        }
        Ok(conjunction)
    }

    /// One part of the conjunction as the filter a statement spells, or the
    /// report that it matches nothing.
    ///
    /// Only a finding part reads the fingerprint, only a path part with no
    /// wildcard probes whether it names a bare directory, only a tag part reads
    /// the tags nested under it, and only a match
    /// part probes whether the full-text engine parses its query: the other
    /// parts bind nothing the snapshot has to be asked for.
    pub(crate) fn compile_predicate(
        &self,
        predicate: &Predicate,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<Part, PageRefusal> {
        self.compile_predicate_reading(predicate, declared, lookups, false)
    }

    /// Compile a part with its declared reading or an exact written membership.
    pub(crate) fn compile_predicate_reading(
        &self,
        predicate: &Predicate,
        declared: &ContentModel,
        lookups: &mut Lookups,
        written: bool,
    ) -> Result<Part, PageRefusal> {
        let text = |value: &str| Value::Text(value.to_string());
        let filter = |shape: ReadFilter, values: Vec<Value>| {
            Ok(Part::Filter(Filter::Bound {
                shape,
                values,
                members: Vec::new(),
                found: Found::default(),
            }))
        };
        // The order a key's values compare under, and a request's value as a
        // place in it: its typed sort key where the key carries a typed order,
        // its text where it does not.
        let order = |key: &str| match declared.typed_order(key) {
            None => FieldOrder::Raw,
            Some(_) => FieldOrder::Typed,
        };
        let compared = |key: &String, value: &String| match declared.typed_order(key) {
            None => Ok(value.clone()),
            Some(typed) => typed
                .sort_key(value)
                .ok_or_else(|| PageRefusal::UnreadableBound {
                    key: key.clone(),
                    value: value.clone(),
                }),
        };
        // How an equality, an inequality and a membership read a key's values
        // ([`FieldMatch`]): a tag key under the tag fold, a link key by its link
        // key, a key with a typed order by its typed value, any other key as
        // written; and only the values standing in the container a declared
        // shape holds.
        let matched = |key: &str| FieldMatch {
            column: if written {
                MatchedColumn::Raw
            } else if declared.folds(key) {
                MatchedColumn::Folded
            } else if declared.typed_order(key).is_some() {
                MatchedColumn::Typed
            } else {
                MatchedColumn::Raw
            },
            shaped: declared.container(key).is_some(),
        };
        // A request's value as the reading compares it: the tag it names
        // under a tag key, or the link it names under a link key, refused where
        // the key's typed order cannot read it or the text names no link, as a
        // typed key's value is; otherwise the place it takes in the key's
        // order.
        let matched_value = |key: &String, value: &String| match matched(key).column {
            MatchedColumn::Folded => {
                compared(key, value)?;
                declared
                    .fold_request(key, value)
                    .ok_or_else(|| PageRefusal::UnreadableBound {
                        key: key.clone(),
                        value: value.clone(),
                    })
            }
            MatchedColumn::Raw if written => Ok(value.clone()),
            MatchedColumn::Raw | MatchedColumn::Typed => compared(key, value),
        };
        // The values a reading binds after the key and the compared value:
        // whether a tag key's typed order must also read the row, and the
        // container a declared shape holds.
        let reading_values = |key: &str| {
            let reading = matched(key);
            let mut values = Vec::new();
            if reading.column == MatchedColumn::Folded {
                values.push(Value::Integer(i64::from(
                    declared.typed_order(key).is_some(),
                )));
            }
            if let Some(container) = declared.container(key) {
                values.push(text(container.as_str()));
            }
            values
        };
        match predicate {
            Predicate::Eq { key, value, .. } => filter(
                ReadFilter::Equal(matched(key)),
                [text(key), Value::Text(matched_value(key, value)?)]
                    .into_iter()
                    .chain(reading_values(key))
                    .collect(),
            ),
            Predicate::NotEq { key, value, .. } => filter(
                ReadFilter::NotEqual(matched(key)),
                [text(key), Value::Text(matched_value(key, value)?)]
                    .into_iter()
                    .chain(reading_values(key))
                    .collect(),
            ),
            Predicate::In { key, values, .. } => {
                let listed = canonical_json(&FrontmatterValue::Sequence(
                    values
                        .iter()
                        .map(|value| matched_value(key, value).map(FrontmatterValue::String))
                        .collect::<Result<Vec<FrontmatterValue>, PageRefusal>>()?,
                ))?;
                let members = values
                    .iter()
                    .map(|value| matched_value(key, value).map(Value::Text))
                    .collect::<Result<Vec<Value>, PageRefusal>>()?;
                Ok(Part::Filter(Filter::Bound {
                    shape: ReadFilter::Member(matched(key)),
                    values: [text(key), Value::Text(listed)]
                        .into_iter()
                        .chain(reading_values(key))
                        .collect(),
                    members,
                    found: Found::default(),
                }))
            }
            Predicate::Has { key, .. } => filter(ReadFilter::Present, vec![text(key)]),
            Predicate::Missing { key, .. } => filter(ReadFilter::Absent, vec![text(key)]),
            Predicate::Before { key, value, .. } | Predicate::After { key, value, .. } => {
                let (order, bound) = (order(key), compared(key, value)?);
                let shape = if matches!(predicate, Predicate::Before { .. }) {
                    ReadFilter::Before(order)
                } else {
                    ReadFilter::After(order)
                };
                filter(shape, vec![text(key), Value::Text(bound)])
            }
            Predicate::On { key, day, .. } => match day {
                OnDay::Day(day) => filter(ReadFilter::OnDay, super::day::filter_values(key, *day)?),
                // The host reads `today` as a day before a request reaches the
                // store, which holds no clock.
                OnDay::Today => Err(PageRefusal::UnknownPart {
                    part: RequestPart::unknown("`today`, which the host reads as a day"),
                }),
            },
            Predicate::StartsWith { key, value, .. } => {
                let (compared, text) = partial_text(key, TextPlace::Start, value, declared)?;
                filter(
                    ReadFilter::StartsWith(compared),
                    super::filter::starts_with_values(key, text),
                )
            }
            Predicate::EndsWith { key, value, .. } => {
                let (compared, text) = partial_text(key, TextPlace::End, value, declared)?;
                filter(
                    ReadFilter::EndsWith(compared),
                    super::filter::ends_with_values(key, text),
                )
            }
            Predicate::Contains { key, value, .. } => {
                let (compared, held) = partial_text(key, TextPlace::Anywhere, value, declared)?;
                filter(
                    ReadFilter::Contains(compared),
                    vec![text(key), Value::Text(held)],
                )
            }
            // A query the engine parses can still hold no word — a quoted run
            // of punctuation, or every phrase of an `AND`, `OR`, `NOT` or
            // `NEAR` alike — which FTS5 reads as a phrase of no token, so the
            // part is reported the same way an unsatisfiable search query is,
            // rather than answered as an empty match in silence.
            Predicate::Matches { query, .. } => match self.match_probe(query, lookups)? {
                MatchProbeOutcome::Problem(problem) => Ok(Part::MatchesNothing(
                    Unsatisfied::malformed_query(query.clone(), problem),
                )),
                _ if !expression_holds_word(query) => Ok(Part::MatchesNothing(
                    Unsatisfied::query_names_no_word(query.clone()),
                )),
                MatchProbeOutcome::Empty => Ok(Part::Empty),
                MatchProbeOutcome::Matched => filter(ReadFilter::FullText, vec![text(query)]),
            },
            Predicate::Path { glob, .. } => match Pattern::parse(glob) {
                Err(problem) => Ok(Part::MatchesNothing(Unsatisfied::malformed_glob(
                    glob.clone(),
                    problem.to_string(),
                ))),
                Ok(pattern) => {
                    if let Some(part) = self.unmatchable_path(&pattern, lookups)? {
                        return Ok(Part::MatchesNothing(part));
                    }
                    Ok(Part::Filter(Filter::Path(PathPart {
                        pattern,
                        order: self.path_order(),
                    })))
                }
            },
            Predicate::LinksTo { target, .. } => {
                let ignore = declared.ambiguity_ignore();
                match self.name_target(target.address(), ignore, &mut lookups.ran)? {
                    Naming::Nothing => Ok(Part::MatchesNothing(Unsatisfied::links_to_unknown(
                        target.clone(),
                    ))),
                    Naming::Several(head) => Ok(Part::MatchesNothing(
                        Unsatisfied::links_to_ambiguous(target.clone(), head),
                    )),
                    Naming::One { document, path } => {
                        let key = SuffixKey::Comparison;
                        let mut values: Vec<Value> = keys_naming(&DocumentPath::new(&path)?, key)
                            .into_iter()
                            .map(Value::Text)
                            .collect();
                        values.push(Value::Integer(document));
                        filter(ReadFilter::LinksTo(key), values)
                    }
                }
            }
            Predicate::Resolves { target, .. } => {
                match TargetClass::compile(target.address(), declared.ambiguity_ignore()) {
                    Err(_) => Ok(Part::MatchesNothing(Unsatisfied::impossible_path(
                        target.address(),
                    ))),
                    Ok(class) => filter(
                        ReadFilter::Resolves(class.probe().key()),
                        class.parameters(),
                    ),
                }
            }
            Predicate::Tag { name, .. } => {
                Ok(Part::Filter(self.tag_tree(&fold_tag(name), lookups)?))
            }
            Predicate::TagExact { name, .. } => {
                filter(ReadFilter::Tag, vec![text(&fold_tag(name))])
            }
            Predicate::HasFinding { kind, .. } => {
                let kinds: Vec<Value> = kind
                    .kinds()
                    .iter()
                    .map(|kind| text(kind.as_str()))
                    .collect();
                // A finding recorded under no schema is stamped with the
                // empty fingerprint.
                let fingerprint = Value::Text(self.fingerprint(lookups)?.unwrap_or_default());
                let values = [fingerprint].into_iter().chain(kinds.clone()).collect();
                match kinds.len() {
                    1 => filter(ReadFilter::Finding, values),
                    _ => Ok(Part::Filter(Filter::Bound {
                        shape: ReadFilter::AnyFinding,
                        values,
                        members: kinds,
                        found: Found::default(),
                    })),
                }
            }
            _ => Err(PageRefusal::UnknownPart {
                part: RequestPart::unknown("a predicate"),
            }),
        }
    }

    /// The filter keeping the documents that carry the tag folding to `name` or
    /// one nested under it: a [`ReadFilter::Tag`] where one
    /// [`FindStatement::TagDescendants`] finds none nested, so such a tag costs
    /// that seek beside its complete match, and otherwise a
    /// [`ReadFilter::TagTree`]. An empty name is no tag, so none nests under it.
    fn tag_tree(&self, name: &str, lookups: &mut Lookups) -> Result<Filter, StoreError> {
        const OPERATION: &str = "reading the tags nested under a tag";
        let values = tag_tree_values(name);
        let nested: Vec<Value> = if name.is_empty() {
            Vec::new()
        } else {
            let [_, above, below] = values.clone();
            // With the tag itself, one name past the most a source merges.
            let composed = compose_tag_descendants(above, below, MERGED_SOURCE_VALUES);
            self.run_statement(
                &mut lookups.ran,
                Ran::new(FindStatement::TagDescendants, composed),
                |row| row.get(0),
            )
            .map_err(|problem| error::sql(OPERATION, problem))?
        };
        let [named, ..] = values.clone();
        let (shape, values, members) = match nested.len() {
            0 => (ReadFilter::Tag, vec![named], Vec::new()),
            MERGED_SOURCE_VALUES.. => (ReadFilter::TagTree, values.to_vec(), Vec::new()),
            _ => {
                let names = [named].into_iter().chain(nested).collect();
                (ReadFilter::TagTree, values.to_vec(), names)
            }
        };
        Ok(Filter::Bound {
            shape,
            values,
            members,
            found: Found::default(),
        })
    }

    /// Probe `query` against the full-text index: whether it fails to parse,
    /// parses with zero matching documents, or matches at least one document.
    /// One [`FindStatement::MatchProbe`].
    ///
    /// A probe that does not prepare or bind is the store's problem and
    /// refused as one, whatever code it failed with: the query is bound as a
    /// value, so nothing before the probe is stepped reads it. Only a failure
    /// met stepping the prepared probe can be the request's, and it is read as
    /// that exactly where [`query_problem`] says so.
    fn match_probe(
        &self,
        query: &str,
        lookups: &mut Lookups,
    ) -> Result<MatchProbeOutcome, StoreError> {
        const OPERATION: &str = "asking whether a full-text query parses";
        let answered = self.run_statement_staged(
            &mut lookups.ran,
            Ran::new(FindStatement::MatchProbe, compose_match_probe(query)),
            |row| row.get::<_, bool>(0),
        );
        match answered {
            Ok(rows) => {
                if rows.first() == Some(&true) {
                    Ok(MatchProbeOutcome::Matched)
                } else {
                    Ok(MatchProbeOutcome::Empty)
                }
            }
            Err(StatementFailure::Stepping(problem)) => match query_problem(&problem) {
                Some(said) => Ok(MatchProbeOutcome::Problem(said)),
                None => Err(error::sql(OPERATION, problem)),
            },
            Err(StatementFailure::Preparing(problem)) => Err(error::sql(OPERATION, problem)),
        }
    }

    /// The report a parsed glob is answered with where it can match nothing by
    /// construction, or `None` where it can be applied.
    ///
    /// A glob with no wildcard is asked first whether it is a bare directory —
    /// no document at the path, and some beneath it, each under the snapshot's
    /// path order as the glob itself matches — because that is the report that
    /// says what the request meant. The probe is spelled with the glob as
    /// written on either root: where the root folds, it compares under
    /// `NOCASE`, which folds both sides, and the descendant range's bounds
    /// differ from the path only by the separator and its successor, which no
    /// fold moves. Then any glob is impossible
    /// where, read with each wildcard as a letter, it is no document path the
    /// store accepts: every path the glob could match is spelled that way with
    /// other characters in the holes, and the refusals the grammar makes are
    /// about the separators and segments a hole does not change.
    fn unmatchable_path(
        &self,
        pattern: &Pattern,
        lookups: &mut Lookups,
    ) -> Result<Option<Unsatisfied>, StoreError> {
        let source = pattern.as_str();
        let literal = !source.contains(['*', '?']);
        if literal && let Ok(directory) = DirectoryPrefix::new(source) {
            let (lower, upper) = directory.descendant_bounds();
            let bare = self.ask(
                &mut lookups.ran,
                Ran::new(
                    FindStatement::BareDirectory,
                    compose_bare_directory(source, &lower, &upper, self.path_order()),
                ),
                "asking whether a path names a bare directory",
            )?;
            if bare {
                return Ok(Some(Unsatisfied::bare_directory(source)));
            }
        }
        if DocumentPath::new(&source.replace(['*', '?'], "a")).is_err() {
            return Ok(Some(Unsatisfied::impossible_path(source)));
        }
        Ok(None)
    }
}

/// What `problem`, met stepping a prepared [`FindStatement::MatchProbe`], says
/// is wrong with the query it bound, or `None` where it is a problem of the
/// store's.
///
/// The full-text engine parses a query when the probe is stepped, and reports
/// every query it cannot read — `fts5: syntax error near …`, an unterminated
/// string, a column filter naming no column — as the plain `SQLITE_ERROR`, with
/// its words as the message. A damaged index, a failed read, a busy or an
/// interrupted connection each report a code of their own, and stay the
/// store's.
fn query_problem(problem: &norn_db::rusqlite::Error) -> Option<String> {
    match problem {
        norn_db::rusqlite::Error::SqliteFailure(failure, message)
            if failure.extended_code.get() == norn_db::rusqlite::ffi::SQLITE_ERROR =>
        {
            Some(message.clone().unwrap_or_else(|| failure.to_string()))
        }
        _ => None,
    }
}

/// The text a partial match of `text` at `place` compares under `key`, and
/// which of a value's texts it compares it in: under a key declared `link`, the
/// link as the host's reading spells the piece, refused where no link could
/// hold it; and under any other key, whatever type it is declared, `text` in the
/// value as written. An empty text, which the wire refuses on read, is refused.
fn partial_text(
    key: &str,
    place: TextPlace,
    text: &str,
    declared: &ContentModel,
) -> Result<(PartialText, String), PageRefusal> {
    let read = if text.is_empty() {
        None
    } else if declared.is_link(key) {
        declared
            .partial_link(key, place, text)
            .map(|text| (PartialText::Link, text))
    } else {
        Some((PartialText::Written, text.to_string()))
    };
    read.ok_or_else(|| PageRefusal::UnreadableBound {
        key: key.to_string(),
        value: text.to_string(),
    })
}

/// The comparison `predicate` makes over a key with a dated order, naming the
/// spellings of the values it compares the key's dates against, or `None`
/// where it compares no value against a dated key. A day part compares the
/// days as written and applies no offset, so it assumes none, and a partial
/// match compares text.
///
/// Called on a part that compiled, so every value it names reads as a date.
fn date_comparison(predicate: &Predicate, declared: &ContentModel) -> Option<DateComparison> {
    let (key, values): (&String, Vec<&String>) = match predicate {
        Predicate::Eq { key, value, .. }
        | Predicate::NotEq { key, value, .. }
        | Predicate::Before { key, value, .. }
        | Predicate::After { key, value, .. } => (key, vec![value]),
        Predicate::In { key, values, .. } => (key, values.iter().collect()),
        _ => return None,
    };
    let order = declared.typed_order(key)?;
    let named = values
        .into_iter()
        .filter_map(|value| order.read(value).and_then(|(_, offset)| offset))
        .collect();
    DateComparison::of_dated(key, Compared::Parts(named), declared)
}

/// The key a predicate names, where it names one.
pub(crate) fn predicate_key(predicate: &Predicate) -> Option<&str> {
    match predicate {
        Predicate::Eq { key, .. }
        | Predicate::NotEq { key, .. }
        | Predicate::In { key, .. }
        | Predicate::Has { key, .. }
        | Predicate::Missing { key, .. }
        | Predicate::Before { key, .. }
        | Predicate::After { key, .. }
        | Predicate::On { key, .. }
        | Predicate::StartsWith { key, .. }
        | Predicate::EndsWith { key, .. }
        | Predicate::Contains { key, .. } => Some(key),
        _ => None,
    }
}

/// A membership part's values held to `1..=`[`super::IN_VALUES_CEILING`]; every other
/// part passes.
fn membership_bound(predicate: &Predicate) -> Result<(), PageRefusal> {
    let Predicate::In { key, values, .. } = predicate else {
        return Ok(());
    };
    if values.is_empty() {
        return Err(PageRefusal::EmptyMembership { key: key.clone() });
    }
    if values.len() > IN_VALUES_CEILING {
        return Err(PageRefusal::OutOfBound {
            bound: ReadBound::MembershipValues { key: key.clone() },
            given: values.len(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use norn_db::rusqlite::{Error, ffi};

    use super::query_problem;

    fn failure(extended_code: i32, message: &str) -> Error {
        Error::SqliteFailure(ffi::Error::new(extended_code), Some(message.to_string()))
    }

    /// The engine's words for a query it cannot read are the request's
    /// problem; a damaged index, a failed read, a busy or an interrupted
    /// connection is the store's, whatever its message says.
    #[test]
    fn only_a_query_the_engine_cannot_read_is_the_requests_problem() {
        for said in [
            "fts5: syntax error near \"\"",
            "unterminated string",
            "no such column: title",
        ] {
            assert_eq!(
                query_problem(&failure(ffi::SQLITE_ERROR, said)).as_deref(),
                Some(said)
            );
        }
        for code in [
            ffi::SQLITE_CORRUPT_VTAB,
            ffi::SQLITE_CORRUPT,
            ffi::SQLITE_IOERR_READ,
            ffi::SQLITE_BUSY,
            ffi::SQLITE_INTERRUPT,
            ffi::SQLITE_NOMEM,
        ] {
            assert_eq!(
                query_problem(&failure(code, "fts5: syntax error near \"\"")),
                None,
                "code {code} was read as the request's"
            );
        }
        assert_eq!(query_problem(&Error::QueryReturnedNoRows), None);
    }
}
