//! The filters a conjunction's parts spell, named, and the binder every
//! read builder's composer numbers its parameters with.

use std::cell::OnceCell;

use norn_db::rusqlite::types::Value;
use norn_wire::Pattern;

use super::{FieldMatch, FieldOrder, MatchedColumn, PartialText};
use crate::facts::StoredPathOrder;
use crate::fields::FieldContainer;
use crate::path::SuffixKey;
use crate::resolve;

/// Every filter shape a page statement narrows by, named.
///
/// Each reads rows one index seek reaches, so a filter costs the rows it
/// matches rather than the vault, three ways: as the set of documents it keeps,
/// as a test of one document at its key, and — where it keeps its documents in
/// the answer's path order ([`ReadFilter::is_path_ordered`]) — as those
/// documents from a place in that order, a seek of the same index past its
/// key and value, or one such seek per value or container, merged. A day
/// ([`ReadFilter::OnDay`]) seeks a few ranges rather than one place and costs
/// the values they hold, of which it keeps the dates on the day.
/// [`ReadFilter::all`] and [`ReadFilter::slot`] keep the same discipline as
/// [`crate::FindStatement`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadFilter {
    /// A value row under the key equals the value under the reading: `(key,
    /// raw)` on `document_fields_raw`, `(key, typed)` on
    /// `document_fields_typed` against the value's typed sort key, or `(key,
    /// folded)` on `document_fields_folded` against the tag or link the value
    /// names. Each index holds the path after them, so the documents at one
    /// value stand in the answer's path order.
    /// A shaped reading counts a row only where its key's presence row, one
    /// primary-key seek, names the container the declared shape holds.
    Equal(FieldMatch),
    /// A document whose fields are known has no value row under the key equal
    /// to the value under the reading, including a document without the key.
    NotEqual(FieldMatch),
    /// A value row under the key equals one of the values under the reading.
    Member(FieldMatch),
    /// The document holds the key with a value other than null. One
    /// document's answer is one primary-key range over the key's presence row
    /// and first value row. The set of them is the
    /// key's non-null scalar rows on `document_fields_value_type` and its list
    /// and map presence rows on `document_fields_presence`, so no null scalar
    /// is read. A source walks the presence rows in path order and passes each
    /// null scalar, so it drives a page only where the key holds few nulls
    /// ([`NULL_SKIP_CEILING`]).
    Present,
    /// A document whose fields are known holds no value for the key other than
    /// null: it omits the key or holds null at it.
    Absent,
    /// A value row under the key sorts before the bound under the order.
    Before(FieldOrder),
    /// A value row under the key sorts after the bound under the order.
    After(FieldOrder),
    /// A value row under the key is a date written on the day, whatever type
    /// the key is declared. Its set seeks each range the day's dates are
    /// written in on `document_fields_raw`, and the written-day function reads
    /// each value a range reaches. One document's answer reads the document's
    /// own rows under the key.
    OnDay,
    /// A value row under the key starts with the text, bytewise: one range of
    /// `document_fields_raw`, or of `document_fields_folded` under a key
    /// declared `link`, from the text to the least text past every one starting
    /// with it, which holds those values and no others.
    StartsWith(PartialText),
    /// A value row under the key ends with the text, bytewise. No index holds a
    /// value by its end, so its set reads every value under the key, off the
    /// index a [`ReadFilter::StartsWith`] seeks.
    EndsWith(PartialText),
    /// A value row under the key contains the text, bytewise, read as a
    /// [`ReadFilter::EndsWith`] is.
    Contains(PartialText),
    /// The body matches a full-text query, through `documents_fts`.
    FullText,
    /// The path matches a glob under the root's path order: the glob's
    /// literal-prefix range on `documents_path` where the root tells
    /// spellings apart, and the folded prefix's `NOCASE` range on
    /// `documents_path_nocase` where it folds ASCII case, and the glob
    /// function, under the same order, over the paths the range reaches. A
    /// validate spells the part over a finding's own path instead
    /// ([`crate::ValidateStatement`]).
    PathGlob(StoredPathOrder),
    /// The document does not match a path glob, tested at its row key.
    ExcludePathGlob(StoredPathOrder),
    /// The document is in the class a resolution target opens on the root:
    /// the target's normalized suffix ranges in each admitted-count run on
    /// `documents_admitted_suffix_key`.
    Resolves(SuffixKey),
    /// The document carries the tag: its folded name, bound folded, on
    /// `document_tags_folded_name`.
    Tag,
    /// The document carries the tag or a tag nested under it, where the vault
    /// holds one nested: on `document_tags_folded_name`, the tag's folded name,
    /// and the range of the names starting with it and a `/` and holding more. A
    /// tag nothing is nested under is a [`ReadFilter::Tag`]. A source merges
    /// one seek per name, where there are at most [`MERGED_SOURCE_VALUES`].
    TagTree,
    /// The document holds a link that resolves to exactly the one document a
    /// links-to part's target names: an equality seek of `link_keys_key`
    /// at each normalized key that document is named by, then
    /// for each link reached, a seek of `link_keys_link` for the link's keys
    /// and of the documents each of them reaches — a range of the suffix key
    /// the comparison probe opens, or the path key — to confirm no other document is in the
    /// link's resolution. A path key is confirmed as a suffix key is: a
    /// rooted wikilink ending in `.md` holds two path keys, so a link reached at
    /// the named document's path may name another document at its other one.
    LinksTo(SuffixKey),
    /// A finding of the kind stands over the document under the active
    /// fingerprint: one covering seek of `findings_fingerprint_kind_nocase` at
    /// `(fingerprint, kind)`, which carries the path after them, each
    /// finding's path read back to its document on `documents_path`.
    Finding,
    /// A finding of one of several kinds stands over the document under the
    /// active fingerprint: the seek a [`ReadFilter::Finding`] is, once per
    /// kind. A source merges them.
    AnyFinding,
}

/// How many filter shapes [`ReadFilter::all`] holds.
pub const READ_FILTERS: usize = 20;

impl ReadFilter {
    /// Every filter shape, in slot order. A filter that compares values is
    /// named under the raw order, and a filter a root's case behaviour selects
    /// under the order that tells spellings apart; the other form is the same
    /// slot.
    pub fn all() -> [Self; READ_FILTERS] {
        [
            Self::Equal(FieldMatch::RAW),
            Self::NotEqual(FieldMatch::RAW),
            Self::Member(FieldMatch::RAW),
            Self::Present,
            Self::Absent,
            Self::Before(FieldOrder::Raw),
            Self::After(FieldOrder::Raw),
            Self::FullText,
            Self::PathGlob(StoredPathOrder::Sensitive),
            Self::Resolves(SuffixKey::Comparison),
            Self::Tag,
            Self::Finding,
            Self::LinksTo(SuffixKey::Comparison),
            Self::ExcludePathGlob(StoredPathOrder::Sensitive),
            Self::OnDay,
            Self::StartsWith(PartialText::Written),
            Self::EndsWith(PartialText::Written),
            Self::Contains(PartialText::Written),
            Self::TagTree,
            Self::AnyFinding,
        ]
    }

    /// Whether this filter excludes: its seek reaches the documents a page
    /// must not hold rather than the ones it keeps, so a page is never driven
    /// from it. Inequality, absence and a schema selector's path exclusion
    /// exclude; every other filter keeps what its seek reaches.
    pub fn excludes(self) -> bool {
        matches!(
            self,
            Self::NotEqual(_) | Self::Absent | Self::ExcludePathGlob(_)
        )
    }

    /// Whether this filter hands the documents it keeps back in the answer's
    /// path order, running `descending` or not, from any place in it: an
    /// equality, a tag, a finding and a path part either way, and a
    /// membership, a tag beside the tags under it, a finding of several kinds
    /// and a presence ascending, each merging several seeks. Such
    /// a filter drives a page from the place it resumes at, so a continuation
    /// costs its page, not what the filter keeps, unless a filter in another
    /// order keeps few and fewer and drives in its place
    /// ([`Self::counts_to_a_cap`]). A range, a day, a partial match, a
    /// full-text match, a resolution and a links-to part reach their documents
    /// in another order, and an excluding filter keeps no documents of its own.
    pub fn is_path_ordered(self, descending: bool) -> bool {
        match self {
            Self::Equal(_) | Self::Tag | Self::Finding | Self::PathGlob(_) => true,
            Self::Member(_) | Self::TagTree | Self::AnyFinding | Self::Present => !descending,
            Self::NotEqual(_)
            | Self::ExcludePathGlob(_)
            | Self::Absent
            | Self::Before(_)
            | Self::After(_)
            | Self::OnDay
            | Self::StartsWith(_)
            | Self::EndsWith(_)
            | Self::Contains(_)
            | Self::FullText
            | Self::Resolves(_)
            | Self::LinksTo(_) => false,
        }
    }

    /// Whether counting what this filter keeps, up to a cap, costs at most the
    /// rows of the cap's documents, whatever the filter keeps: its seek hands
    /// its rows back one at a time off an index, so
    /// [`FindStatement::PartCount`] stops one document past the cap. Such a
    /// filter is asked whether it keeps fewer documents than the path-ordered
    /// filter that would otherwise drive a page, and drives in its place where
    /// it does.
    ///
    /// A full-text match is left out: the engine merges a query's postings
    /// inside its own virtual table, where a match of several common words
    /// reads many postings per document it hands back and no counter of
    /// SQLite's sees them. An excluding filter's seek reaches the documents a
    /// page must not hold, so it says nothing of what the filter keeps. A suffix
    /// and a substring are counted by the documents holding their key, which is
    /// what an index bounds of them: a key few documents hold drives, and any
    /// other is one the count takes to keep many
    /// ([`ReadFilter::is_found_by_a_pass`]).
    ///
    /// Exhaustive, so a filter added to the enum has to say which it is. One
    /// that answers `true` owes a seek-only reading whose rows an index bounds
    /// (`Reached::Seek` in this module's `rows_of`) that reaches every document
    /// the filter keeps; one that reaches more is only taken to keep more.
    ///
    /// [`FindStatement::PartCount`]: crate::FindStatement::PartCount
    pub fn counts_to_a_cap(self) -> bool {
        match self {
            Self::Equal(_)
            | Self::Member(_)
            | Self::Present
            | Self::Before(_)
            | Self::After(_)
            | Self::OnDay
            | Self::StartsWith(_)
            | Self::EndsWith(_)
            | Self::Contains(_)
            | Self::PathGlob(_)
            | Self::Resolves(_)
            | Self::Tag
            | Self::TagTree
            | Self::LinksTo(_)
            | Self::Finding
            | Self::AnyFinding => true,
            Self::FullText | Self::NotEqual(_) | Self::Absent | Self::ExcludePathGlob(_) => false,
        }
    }

    /// Whether only a pass over every value its key holds says which documents
    /// this filter keeps: a suffix and a substring, which no index bounds.
    ///
    /// The pass costs the key's values however few match. Each read of a page
    /// takes it once at most, only after reading as many documents as it may be driven from
    /// without filling, and only where it costs less than the page expects to
    /// pay for reading on ([`FindStatement::PartPass`]). A count has no order
    /// to read on in, and takes the pass at once where every filter that keeps
    /// documents is of this kind. The filter
    /// keeps the documents the pass found, so a request of many statements does
    /// not read the key's values once for each.
    ///
    /// Exhaustive, so a filter added to the enum has to say which it is.
    ///
    /// [`FindStatement::PartPass`]: crate::FindStatement::PartPass
    pub fn is_found_by_a_pass(self) -> bool {
        match self {
            Self::EndsWith(_) | Self::Contains(_) => true,
            Self::Equal(_)
            | Self::NotEqual(_)
            | Self::Member(_)
            | Self::Present
            | Self::Absent
            | Self::Before(_)
            | Self::After(_)
            | Self::OnDay
            | Self::StartsWith(_)
            | Self::FullText
            | Self::PathGlob(_)
            | Self::ExcludePathGlob(_)
            | Self::Resolves(_)
            | Self::Tag
            | Self::TagTree
            | Self::LinksTo(_)
            | Self::Finding
            | Self::AnyFinding => false,
        }
    }

    /// Whether this filter keeps only documents whose fields are known: an
    /// inequality and an absence, which unknown fields cannot establish.
    pub(crate) fn needs_known_fields(self) -> bool {
        matches!(self, Self::NotEqual(_) | Self::Absent)
    }

    /// Where this filter stands in [`Self::all`]. Exhaustive, so a shape added
    /// to the enum has to take a slot.
    pub fn slot(self) -> usize {
        let slot = match self {
            Self::Equal(_) => 0,
            Self::NotEqual(_) => 1,
            Self::Member(_) => 2,
            Self::Present => 3,
            Self::Absent => 4,
            Self::Before(_) => 5,
            Self::After(_) => 6,
            Self::FullText => 7,
            Self::PathGlob(_) => 8,
            Self::Resolves(_) => 9,
            Self::Tag => 10,
            Self::Finding => 11,
            Self::LinksTo(_) => 12,
            Self::ExcludePathGlob(_) => 13,
            Self::OnDay => 14,
            Self::StartsWith(_) => 15,
            Self::EndsWith(_) => 16,
            Self::Contains(_) => 17,
            Self::TagTree => 18,
            Self::AnyFinding => 19,
        };
        assert!(
            slot < READ_FILTERS,
            "slot {slot} is outside the enumeration: grow `all` and `READ_FILTERS` with the \
             filter that took it"
        );
        slot
    }
}

/// One filter as a statement spells it.
#[derive(Clone, Debug)]
pub(crate) enum Filter {
    /// A path part, typed, so each read derives the range its own order
    /// seeks from the glob: a find and a count the root's
    /// ([`super::glob::path_range`]), a validate the answer's
    /// ([`super::answer_order::answer_range`]).
    Path(PathPart),
    /// A schema selector exclusion, tested by the same glob reading.
    ExcludedPath(PathPart),
    /// Every other part: its shape, and the values it binds.
    Bound {
        shape: ReadFilter,
        /// The values the fragment binds, in the order [`Filter::spell`]
        /// writes their placeholders. A resolution filter binds two per
        /// suffix range and the target's segment count, so the count also
        /// says how many ranges it opens. A links-to filter
        /// binds each key it seeks and [`LINKS_TO_PARAMETERS`] more.
        values: Vec<Value>,
        /// The values a membership names, one by one, which its source seeks
        /// each of apart ([`Filter::source`]); `values` binds them as one list.
        /// For a [`ReadFilter::TagTree`], the tag's folded name and each the
        /// vault holds under it, or none where they are more than a source
        /// merges. For a [`ReadFilter::AnyFinding`], each kind. Empty for
        /// every other shape.
        members: Vec<Value>,
        /// The documents the filter keeps, once a page's pass has read them.
        found: Found,
    },
}

/// `documents` as the JSON array a statement binds a set of them as.
pub(crate) fn listed(documents: &[i64]) -> String {
    let listed: Vec<String> = documents.iter().map(i64::to_string).collect();
    format!("[{}]", listed.join(","))
}

/// The documents a pass found a filter keeps ([`ReadFilter::is_found_by_a_pass`]),
/// as the JSON array a statement binds; empty until a page runs the pass.
///
/// A filter is compiled for one request against one snapshot, so what a pass
/// found stays what the filter keeps for as long as the filter stands.
pub(crate) type Found = OnceCell<String>;

/// A path part as compiled: its glob, parsed, and the root's path order the
/// glob matches under.
#[derive(Clone, Debug)]
pub(crate) struct PathPart {
    pub(crate) pattern: Pattern,
    pub(crate) order: StoredPathOrder,
}

impl PathPart {
    /// The test that `path`, a column holding a path, matches the glob under
    /// the root's fold, its two values bound by `binder`.
    pub(crate) fn glob_test(&self, path: &str, binder: &mut Binder) -> String {
        let pattern = binder.bind(Value::Text(self.pattern.as_str().to_string()));
        let order = binder.bind(Value::Text(self.order.as_str().to_string()));
        glob_test(&pattern, path, &order)
    }

    /// Whether the glob starts with a non-empty literal prefix that can bound
    /// an index seek or reject non-matching paths before running `norn_glob`.
    pub(crate) fn has_literal_prefix(&self) -> bool {
        !super::glob::literal_prefix(&self.pattern).is_empty()
    }

    /// Direct prefix-bounded glob test on an in-scope `path` column, rejecting
    /// non-matching prefixes in SQLite before calling `norn_glob`.
    pub(crate) fn direct_path_test(&self, path: &str, binder: &mut Binder) -> String {
        let glob = self.glob_test(path, binder);
        if !self.has_literal_prefix() {
            return glob;
        }
        let (lower, upper) = super::glob::path_range(&self.pattern, self.order);
        let lower = binder.bind(Value::Text(lower));
        let upper = binder.bind(upper);
        let collation = self.order.collation();
        format!("(+{path} >= {lower}{collation} AND +{path} < {upper}{collation} AND {glob})")
    }
}

impl Filter {
    /// The shape this filter narrows by.
    pub(crate) fn shape(&self) -> ReadFilter {
        match self {
            Filter::Path(part) => ReadFilter::PathGlob(part.order),
            Filter::ExcludedPath(part) => ReadFilter::ExcludePathGlob(part.order),
            Filter::Bound { shape, .. } => *shape,
        }
    }

    /// A path part's glob and the order it matches under, and `None` for any
    /// other part.
    pub(crate) fn path_part(&self) -> Option<&PathPart> {
        match self {
            Filter::Path(part) => Some(part),
            Filter::Bound { .. } | Filter::ExcludedPath(_) => None,
        }
    }

    /// This filter's fragment: a membership test of `id`, the column holding
    /// the page's document id, against the set of documents the filter keeps,
    /// its placeholders numbered by `binder`.
    ///
    /// A filter a pass has read is spelled as the documents the pass found.
    pub(crate) fn spell(&self, id: &str, binder: &mut Binder) -> String {
        if let Some(found) = self.found() {
            let found = binder.bind(Value::Text(found.to_string()));
            return format!("{id} IN (SELECT value FROM json_each({found}))");
        }
        let Rows {
            table,
            document,
            condition,
            ..
        } = self.kept_rows(Reached::Set, binder);
        let membership = if self.shape().excludes() {
            "NOT IN"
        } else {
            "IN"
        };
        let membership = format!(
            "{id} {membership} (SELECT {document} FROM {table}
                     WHERE {condition})"
        );
        if self.shape().needs_known_fields() {
            format!("({membership} AND {})", fields_known(id, binder))
        } else {
            membership
        }
    }

    /// The documents a pass found this filter keeps, where one has run.
    pub(crate) fn found(&self) -> Option<&str> {
        match self {
            Filter::Bound { found, .. } => found.get().map(String::as_str),
            Filter::Path(_) | Filter::ExcludedPath(_) => None,
        }
    }

    /// Keep `documents` as the ones this filter keeps, which a pass read whole.
    pub(crate) fn keep_found(&self, documents: &[i64]) {
        let Filter::Bound { found, .. } = self else {
            unreachable!("a path part is found by no pass");
        };
        found
            .set(listed(documents))
            .expect("a filter is passed over once");
    }

    /// How many documents this filter's source hands back over `reach`, which it
    /// keeps an order for ([`Filter::source`]). An equality's, a tag's or a
    /// finding's rows are counted ungrouped, so a document holding several of
    /// them, which a list naming one value twice does, counts once for each.
    /// Every other source is counted as it hands its documents back, each once.
    pub(crate) fn source_count(&self, reach: &Reach) -> (String, Vec<Value>) {
        let mut binder = Binder::default();
        let source = match self {
            Filter::Bound {
                shape: shape @ (ReadFilter::Equal(_) | ReadFilter::Tag | ReadFilter::Finding),
                values,
                ..
            } => {
                let rows = rows_of(*shape, values, Reached::Set, &mut binder);
                let rows = reach.rows(&rows, &mut binder);
                reach.cut(rows, &mut binder)
            }
            _ => self
                .source(reach, &mut binder)
                .expect("a filter that keeps its documents in path order has a source"),
        };
        (
            format!("SELECT count(*) FROM ({source})"),
            binder.into_values(),
        )
    }

    /// The distinct documents this filter keeps, read until one past `ceiling`:
    /// for a filter only a pass finds, one read of its key's values.
    pub(crate) fn pass(&self, ceiling: usize) -> (String, Vec<Value>) {
        let mut binder = Binder::default();
        let sql = self.to_one_past(ceiling, Reached::Set, &mut binder);
        (sql, binder.into_values())
    }

    /// Whether the key a filter only a pass finds names holds at most `ceiling`
    /// values the pass would read, as one statement answers it: the rows of the
    /// pass's own seek, untested, passed until one stands past the ceiling.
    pub(crate) fn values_within(&self, ceiling: usize) -> (String, Vec<Value>) {
        let Filter::Bound {
            shape: ReadFilter::EndsWith(text) | ReadFilter::Contains(text),
            values,
            ..
        } = self
        else {
            unreachable!("{:?} is found by no pass", self.shape());
        };
        let ceiling = i64::try_from(ceiling).expect("a ceiling fits i64");
        (
            format!(
                "SELECT (SELECT 1 FROM document_fields AS fx
                     WHERE fx.key = ?1 AND fx.{} > ''
                     LIMIT 1 OFFSET ?2) IS NULL",
                text.column()
            ),
            vec![values[0].clone(), Value::Integer(ceiling)],
        )
    }

    /// Whether the documents this filter keeps are at most `ceiling`, as one
    /// statement answers it: the distinct documents among the rows its index
    /// seek reaches, read until one past the ceiling and counted. Every
    /// condition the index does not answer — a glob, a reading's shape or fold,
    /// a links-to part's ambiguity, a finding's document row — is dropped, so
    /// the count reads no row past the seek's own and costs the ceiling's
    /// documents' rows whatever the filter keeps. A dropped condition can only
    /// count a document the filter does not keep, so a filter is never taken to
    /// keep fewer documents than it does.
    pub(crate) fn kept_within(&self, ceiling: usize) -> (String, Vec<Value>) {
        let mut binder = Binder::default();
        let kept = self.to_one_past(ceiling, Reached::Seek, &mut binder);
        let ceiling = i64::try_from(ceiling).expect("a ceiling fits i64");
        let within = binder.bind(Value::Integer(ceiling));
        (
            format!("SELECT count(*) <= {within} FROM ({kept})"),
            binder.into_values(),
        )
    }

    /// How many documents this filter keeps, read and over-counted as
    /// [`Filter::kept_within`] reads them: the count where it is at most
    /// `ceiling`, and one past the ceiling where the filter keeps more. Where
    /// `findings`, each document counts once per finding standing at its path,
    /// under any fingerprint, and once where none does, so the count still
    /// costs the ceiling's rows whatever the documents hold.
    pub(crate) fn kept_count(&self, ceiling: usize, findings: bool) -> (String, Vec<Value>) {
        let mut binder = Binder::default();
        let mut kept = self.to_one_past(ceiling, Reached::Seek, &mut binder);
        if findings {
            let ceiling = i64::try_from(ceiling).expect("a ceiling fits i64");
            let past = binder.bind(Value::Integer(ceiling + 1));
            kept = format!(
                "SELECT 1 FROM ({kept}) AS k
                     LEFT JOIN documents AS dk ON dk.id = k.document
                     LEFT JOIN findings AS fk ON fk.path = dk.path
                     LIMIT {past}"
            );
        }
        (
            format!("SELECT count(*) FROM ({kept})"),
            binder.into_values(),
        )
    }

    /// The distinct documents among the rows this filter reads for `reached`,
    /// read until one past `ceiling`, or among those a pass found it keeps.
    fn to_one_past(&self, ceiling: usize, reached: Reached, binder: &mut Binder) -> String {
        if let Some(found) = self.found() {
            let found = binder.bind(Value::Text(found.to_string()));
            let past = i64::try_from(ceiling).expect("a ceiling fits i64") + 1;
            let past = binder.bind(Value::Integer(past));
            return format!("SELECT value AS document FROM json_each({found}) LIMIT {past}");
        }
        let Rows {
            table,
            document,
            condition,
            ..
        } = self.kept_rows(reached, binder);
        let ceiling = i64::try_from(ceiling).expect("a ceiling fits i64");
        let past = binder.bind(Value::Integer(ceiling + 1));
        format!(
            "SELECT DISTINCT {document} AS document FROM {table}
                     WHERE {condition}
                     LIMIT {past}"
        )
    }

    /// The rows this filter's seek reads, read for `reached`: a path part's
    /// glob range under the root's order, then the glob and the order; every
    /// other part its own rows.
    fn kept_rows(&self, reached: Reached, binder: &mut Binder) -> Rows {
        match self {
            Filter::Path(part) | Filter::ExcludedPath(part) => {
                let (lower, upper) = super::glob::path_range(&part.pattern, part.order);
                rows_of(
                    self.shape(),
                    &[
                        Value::Text(lower),
                        upper,
                        Value::Text(part.pattern.as_str().to_string()),
                        Value::Text(part.order.as_str().to_string()),
                    ],
                    reached,
                    binder,
                )
            }
            Filter::Bound { shape, values, .. } => rows_of(*shape, values, reached, binder),
        }
    }

    /// Whether the one document whose id `id` names passes this filter: a
    /// test correlated with that document, which reaches only its rows — a
    /// seek at the document's key, or at its path — so a page testing each
    /// document it reads costs those documents, never the rows the part
    /// matches across the vault ([`Filter::spell`] reads those once per
    /// statement). Its placeholders are numbered by `binder`.
    pub(crate) fn test(&self, id: &str, binder: &mut Binder) -> String {
        match self {
            Filter::Path(part) => format!(
                "EXISTS (SELECT 1 FROM documents AS dg
                     WHERE dg.id = {id} AND {})",
                part.glob_test("dg.path", binder)
            ),
            Filter::ExcludedPath(part) => format!(
                "NOT EXISTS (SELECT 1 FROM documents AS dg
                     WHERE dg.id = {id} AND {})",
                part.glob_test("dg.path", binder)
            ),
            Filter::Bound { shape, values, .. } => test_bound(*shape, values, id, binder),
        }
    }

    /// Like [`Filter::test`], when `documents AS {doc_alias}` is already in
    /// scope. Avoids redundant correlated `EXISTS (... FROM documents ...)`
    /// lookups for path globs, findings, and readability checks.
    pub(crate) fn test_on_document(&self, doc_alias: &str, binder: &mut Binder) -> String {
        let id = format!("{doc_alias}.id");
        let path = format!("{doc_alias}.path");
        match self {
            Filter::Path(part) => part.direct_path_test(&path, binder),
            Filter::ExcludedPath(part) => format!("NOT {}", part.direct_path_test(&path, binder)),
            Filter::Bound {
                shape: ReadFilter::Finding | ReadFilter::AnyFinding,
                values,
                ..
            } => {
                let fingerprint = binder.bind(values[0].clone());
                let kinds = one_of(values[1..].iter().map(|kind| binder.bind(kind.clone())));
                format!(
                    "EXISTS (SELECT 1 FROM findings AS fg
                         WHERE fg.path = {path} AND fg.vault_schema_fingerprint = {fingerprint}
                           AND +fg.kind {kinds})"
                )
            }
            Filter::Bound {
                shape: shape @ (ReadFilter::NotEqual(_) | ReadFilter::Absent),
                values,
                ..
            } => {
                let Rows {
                    table,
                    document,
                    condition,
                    ..
                } = rows_of(*shape, values, Reached::OneDocument, binder);
                format!(
                    "(NOT EXISTS (SELECT 1 FROM {table}
                         WHERE {document} = {id} AND {condition}) AND {})",
                    fields_known_on(doc_alias, binder)
                )
            }
            Filter::Bound { shape, values, .. } => test_bound(*shape, values, &id, binder),
        }
    }

    /// Whether this filter hands the documents it keeps back in the answer's
    /// path order, running `descending` or not: its shape does
    /// ([`ReadFilter::is_path_ordered`]), and a membership names at most
    /// [`MERGED_SOURCE_VALUES`] values, or a tag tree at most as many names.
    pub(crate) fn is_path_ordered(&self, descending: bool) -> bool {
        let merges_few = match self {
            Filter::Bound {
                shape: ReadFilter::TagTree,
                members,
                ..
            } => !members.is_empty(),
            Filter::Bound { members, .. } => members.len() <= MERGED_SOURCE_VALUES,
            Filter::Path(_) | Filter::ExcludedPath(_) => true,
        };
        self.shape().is_path_ordered(descending) && merges_few
    }

    /// Whether the key this presence part names holds at most `ceiling` null
    /// values, as one statement answers it: one seek of
    /// `document_fields_value_type` at `(key, 'null')`, read until one past
    /// the ceiling. A null inside a list counts too, though a presence source
    /// passes no document for it, so the answer only ever errs toward not
    /// driving from the source. `None` for any other part.
    pub(crate) fn nulls_within(&self, ceiling: usize) -> Option<(String, Vec<Value>)> {
        let Filter::Bound {
            shape: ReadFilter::Present,
            values,
            ..
        } = self
        else {
            return None;
        };
        let ceiling = i64::try_from(ceiling).expect("a ceiling fits i64");
        Some((
            "SELECT count(*) <= ?2 FROM (SELECT 1 FROM document_fields AS fz
                     WHERE fz.key = ?1 AND fz.value_type = 'null'
                     LIMIT ?3)"
                .to_string(),
            vec![
                values[0].clone(),
                Value::Integer(ceiling),
                Value::Integer(ceiling + 1),
            ],
        ))
    }

    /// The documents this filter keeps, in the answer's path order from
    /// `reach`'s place on, each once, as a statement's `FROM` names one: the
    /// columns `folded`, `path` and `id`, ordered by the first two and
    /// running `reach`'s way. `None` where the filter has no such order
    /// `reach`'s way ([`ReadFilter::is_path_ordered`]).
    ///
    /// **A source seeks past its place**, so a continuation driven by it
    /// reads the documents from the place it resumes at and stops where the
    /// statement does. Each is one seek of an index holding the part's key
    /// and then the path in the answer order — a key's value rows, a tag's
    /// rows, a key's presence rows in each container, a finding kind's rows,
    /// or the documents in a path part's folded range — grouped by the path
    /// where one document holds several of the rows. A membership merges one
    /// seek per value it names, a tag tree one per name and a finding of
    /// several kinds one per kind, so a document holding several stands once,
    /// and a presence one per container, which
    /// SQLite merges in either direction but hands back in order only
    /// ascending.
    pub(crate) fn source(&self, reach: &Reach, binder: &mut Binder) -> Option<String> {
        if !self.is_path_ordered(reach.descending) {
            return None;
        }
        let source = match self {
            Filter::Path(part) => {
                // The reach is the seek: a page a path part drives folds the
                // part's range in the answer order into where its source
                // starts and stops ([`answer_range`]), so the source seeks
                // from the page's place, and the glob decides each document.
                // A bound of the range's own beside the reach's would be a
                // second bound on the same column, which SQLite may seek by
                // instead, from the range's opening on every page.
                //
                // [`answer_range`]: super::answer_order::answer_range
                let glob = part.glob_test("dg.path", binder);
                let rows = Rows::new("documents AS dg", "dg.id", glob);
                Some(reach.arm(&rows, false, binder))
            }
            Filter::ExcludedPath(_) => None,
            Filter::Bound {
                shape,
                values,
                members,
                ..
            } => Some(source_bound(*shape, values, members, reach, binder)),
        }?;
        Some(reach.cut(source, binder))
    }
}

/// Where a [`Filter::source`] starts and stops in the answer's path order,
/// and which way it runs.
pub(crate) struct Reach {
    /// Whether the source runs from the greatest path down.
    pub(crate) descending: bool,
    /// The place the source starts from, folded and bytewise: the documents
    /// standing past it the source's way, and the one at it where `inclusive`.
    /// A source starting at its first document starts past a place no path
    /// stands at — the empty text ascending, and the empty blob, which SQLite
    /// orders after every text, descending — so its text does not branch on
    /// whether it resumes.
    pub(crate) from: (Value, Value),
    /// Whether the document at `from` is read too.
    pub(crate) inclusive: bool,
    /// The folded path the source stops at, or `None`: an ascending source
    /// reads the paths folding below it, and a descending one the paths
    /// folding at or above it — a path part's range, from the end the source
    /// runs toward.
    pub(crate) until: Option<Value>,
    /// The most documents the source hands back, or `None` where the statement
    /// alone says when it stops.
    pub(crate) documents: Option<usize>,
}

impl Reach {
    /// One arm of a source: `rows`, bounded by this reach, ordered its way,
    /// and grouped by the path where `grouped`, which is where a document
    /// holds several of the rows.
    fn arm(&self, rows: &Rows, grouped: bool, binder: &mut Binder) -> String {
        let body = self.rows(rows, binder);
        let grouping = if grouped { " GROUP BY 1, 2" } else { "" };
        format!("{body}{grouping} ORDER BY {}", self.ordering())
    }

    /// `rows` bounded by this reach and unordered, each as its document's
    /// folded path, path and id: what a merge of several arms joins before
    /// ordering them together.
    fn rows(&self, rows: &Rows, binder: &mut Binder) -> String {
        let document = format!(", {} AS id", rows.document);
        self.selected(rows, &document, binder)
    }

    /// `rows` bounded by this reach and unordered, each as its document's
    /// folded path and path alone, which every index a source seeks orders by.
    fn paths(&self, rows: &Rows, binder: &mut Binder) -> String {
        self.selected(rows, "", binder)
    }

    /// `rows` bounded by this reach and unordered, each as its document's
    /// folded path and path, and the columns `beside` lists after them.
    fn selected(&self, rows: &Rows, beside: &str, binder: &mut Binder) -> String {
        let Rows {
            table,
            path,
            condition,
            ..
        } = rows;
        let mut conditions = vec![condition.clone()];
        let comparison = match (self.descending, self.inclusive) {
            (false, false) => ">",
            (false, true) => ">=",
            (true, false) => "<",
            (true, true) => "<=",
        };
        let (folded, bytewise) = (
            binder.bind(self.from.0.clone()),
            binder.bind(self.from.1.clone()),
        );
        conditions.push(format!(
            "({path}, {path}) {comparison} ({folded} COLLATE NOCASE, {bytewise})"
        ));
        if let Some(until) = &self.until {
            let until = binder.bind(until.clone());
            let comparison = if self.descending { ">=" } else { "<" };
            conditions.push(format!("{path} {comparison} {until} COLLATE NOCASE"));
        }
        format!(
            "SELECT {path} COLLATE NOCASE AS folded, {path} AS path{beside} FROM {table}
                     WHERE {}",
            conditions.join(" AND ")
        )
    }

    /// `source`, stopped after the documents this reach bounds it to.
    fn cut(&self, source: String, binder: &mut Binder) -> String {
        match self.documents {
            None => source,
            Some(documents) => {
                let documents = i64::try_from(documents).expect("a ceiling fits i64");
                format!("{source} LIMIT {}", binder.bind(Value::Integer(documents)))
            }
        }
    }

    /// The order a source hands its documents back in.
    fn ordering(&self) -> &'static str {
        if self.descending {
            "1 DESC, 2 DESC"
        } else {
            "1, 2"
        }
    }

    /// Several arms' rows merged into one order, each document once: what a
    /// membership's values and a presence's containers drive. SQLite merges
    /// the arms' own orders, which it reuses past the merge only ascending,
    /// so a descending reach has no merged source. The merge is what makes a
    /// document holding several of the rows stand once, so an arm alone is
    /// grouped by the path, as [`Reach::arm`] groups an equality's rows.
    fn merged(&self, arms: Vec<String>) -> String {
        debug_assert!(!self.descending, "a merged source runs ascending");
        if let [arm] = arms.as_slice() {
            return format!("{arm} GROUP BY 1, 2 ORDER BY {}", self.ordering());
        }
        format!(
            "{}\n                     ORDER BY {}",
            arms.join("\n                     UNION\n                     "),
            self.ordering()
        )
    }
}

/// The test of a filter of `shape` binding `values` on the one document `id`
/// names: whether any of the rows the filter reads stands for it, reached by
/// that document's key, its placeholders numbered by `binder`.
fn test_bound(shape: ReadFilter, values: &[Value], id: &str, binder: &mut Binder) -> String {
    let Rows {
        table,
        document,
        condition,
        ..
    } = rows_of(shape, values, Reached::OneDocument, binder);
    let existence = if shape.excludes() {
        "NOT EXISTS"
    } else {
        "EXISTS"
    };
    let test = format!(
        "{existence} (SELECT 1 FROM {table}
                     WHERE {document} = {id} AND {condition})"
    );
    if shape.needs_known_fields() {
        format!("({test} AND {})", fields_known(id, binder))
    } else {
        test
    }
}

/// That the fields of the document `id` names are known: its file was read, and
/// so was its frontmatter block where it has one. Unknown fields cannot
/// establish absence or inequality, so a test of either asks this, in one
/// primary-key seek, or of the documents `binder` holds where the request has
/// learned whose are unknown ([`Binder::knowing`]).
///
/// A document with no block and one whose block did not read both hold no
/// projection, and a diagnostic sets the second apart. The projection's hash
/// stands exactly where the projection does, and is tested in its place because
/// it is no payload. It is tested first: the count of a block that read can
/// stand past the body's overflow pages.
pub(crate) fn fields_known(id: &str, binder: &mut Binder) -> String {
    match binder.unknown_fields.clone() {
        None => {}
        // Most vaults hold no such document, and testing against none would
        // still cost every document a probe.
        Some(unknown) if unknown == listed(&[]) => return "1".to_string(),
        Some(unknown) => {
            let unknown = binder.bind(Value::Text(unknown));
            return format!("{id} NOT IN (SELECT value FROM json_each({unknown}))");
        }
    }
    format!(
        "EXISTS (SELECT 1 FROM documents AS readable
                         WHERE readable.id = {id} AND readable.content_hash IS NOT NULL
                           AND (readable.frontmatter_projection_hash IS NOT NULL
                                OR readable.frontmatter_diagnostic_count = 0))"
    )
}

/// [`fields_known`] of the document whose row `alias` is in scope. A projection
/// answers alone, off `documents_change_feed` where a statement walks every
/// document, so only a document with none has its row sought. The documents the
/// binder holds answer for every one, a projection or none.
pub(crate) fn fields_known_on(alias: &str, binder: &mut Binder) -> String {
    let known = fields_known(&format!("{alias}.id"), binder);
    if binder.unknown_fields.is_some() {
        return known;
    }
    format!("({alias}.frontmatter_projection_hash IS NOT NULL OR {known})")
}

/// What a filter's rows are read for: the set of every document they stand
/// for, whether they stand for one document, or the rows its index seek
/// reaches alone — every condition the index does not answer dropped, so a
/// count of them stops where the seek does.
#[derive(Clone, Copy, PartialEq)]
enum Reached {
    Set,
    OneDocument,
    Seek,
}

/// The rows a filter reads: the table they stand in, the column naming the
/// document each one stands for, the column holding that document's path
/// where the table carries one, and the condition a row meets. An excluding
/// filter's rows are the documents it does not keep.
struct Rows {
    table: String,
    document: String,
    path: String,
    condition: String,
}

impl Rows {
    /// The rows of `table`, read under its alias, whose `path` column is the
    /// alias's: every table a source reads carries its document's path.
    fn new(table: &str, document: &str, condition: String) -> Self {
        let alias = table.rsplit(" AS ").next().unwrap_or(table);
        Rows {
            table: table.to_string(),
            document: document.to_string(),
            path: format!("{alias}.path"),
            condition,
        }
    }
}

/// The rows a filter of `shape` binding `values` reads, read for `reached`,
/// its values bound by `binder` in the order the condition names them.
///
/// A suffix and a substring read every value under their key off the index
/// holding it and test each there, so their seek alone reaches every document
/// holding a value.
///
/// Every shape reads the same rows either way but three. A day's set is
/// sought in the ranges its dates are written in, and one document's question
/// is asked of its own rows under the key. The set of documents a
/// finding kind stands over, or several do, is its findings, each joined to the
/// document at its path, and one document's question is whether one stands at its path,
/// which a seek at that path answers. A presence and an absence ask one
/// document for its presence row and first value row, and read the set off the
/// key's non-null value rows and its list and map presence rows.
fn rows_of(shape: ReadFilter, values: &[Value], reached: Reached, binder: &mut Binder) -> Rows {
    // The number this fragment's first value takes: a fragment's values
    // are bound in the order it names them, so they number from here.
    let first = binder.next_number();
    // One document's rows are sought at its key, so the column a row is
    // compared in stands behind a unary `+`, which SQLite reads as the same
    // value and never as an index constraint: an index on the value would
    // otherwise reach every row holding it across the vault.
    let compared = match reached {
        Reached::Set | Reached::Seek => "",
        Reached::OneDocument => "+",
    };
    let seek_only = reached == Reached::Seek;
    let mut bound = values.iter().cloned();
    let mut next = || {
        binder.bind(
            bound
                .next()
                .expect("a filter binds every value its fragment names"),
        )
    };
    let bounded = |order: FieldOrder, comparison: &str, next: &mut dyn FnMut() -> String| {
        let column = order.column();
        let (key, bound) = (next(), next());
        Rows::new(
            "document_fields AS fb",
            "fb.document",
            format!("fb.key = {key} AND {compared}fb.{column} {comparison} {bound}"),
        )
    };
    match shape {
        ReadFilter::Equal(matched) | ReadFilter::NotEqual(matched) => {
            let column = matched.column();
            let (key, value) = (next(), next());
            let conditions = if seek_only {
                String::new()
            } else {
                reading_conditions(matched, &mut next)
            };
            Rows::new(
                "document_fields AS fv",
                "fv.document",
                format!("fv.key = {key} AND {compared}fv.{column} = {value}{conditions}"),
            )
        }
        ReadFilter::Member(matched) => {
            let column = matched.column();
            let (key, values) = (next(), next());
            let conditions = if seek_only {
                String::new()
            } else {
                reading_conditions(matched, &mut next)
            };
            Rows::new(
                "document_fields AS fv",
                "fv.document",
                format!(
                    "fv.key = {key}
                       AND {compared}fv.{column} IN (SELECT value FROM json_each({values})){conditions}"
                ),
            )
        }
        ReadFilter::Present | ReadFilter::Absent => {
            let key = next();
            match reached {
                // One range of the primary key: the presence row and the
                // first value row, either of which shows a value where the
                // document holds one.
                Reached::OneDocument => Rows::new(
                    "document_fields AS fp",
                    "fp.document",
                    format!("fp.key = {key} AND {}", shows_held("fp")),
                ),
                // Exactly the documents holding a value, read off the rows
                // that show one: a null scalar holds neither kind of row.
                Reached::Set | Reached::Seek => Rows::new(
                    &format!(
                        "(SELECT fv.document FROM document_fields AS fv
                             WHERE fv.key = {key}
                               AND fv.value_type IN ('boolean', 'integer', 'real', 'string')
                         UNION ALL
                         SELECT fc.document FROM document_fields AS fc
                             WHERE fc.key = {key} AND fc.ordinal = 0
                               AND fc.container IN ('sequence', 'map')) AS fp"
                    ),
                    "fp.document",
                    "1".to_string(),
                ),
            }
        }
        ReadFilter::Before(order) => bounded(order, "<", &mut next),
        ReadFilter::After(order) => bounded(order, ">", &mut next),
        ReadFilter::OnDay => {
            let key = binder.bind(values[0].clone());
            let mut read_on_the_day = || {
                let day = binder.bind(values[1].clone());
                format!("{}(fd.raw, {day})", super::day::WRITTEN_ON_FUNCTION)
            };
            if reached == Reached::OneDocument {
                return Rows::new(
                    "document_fields AS fd",
                    "fd.document",
                    format!("fd.key = {key} AND {}", read_on_the_day()),
                );
            }
            let decided = if seek_only {
                String::new()
            } else {
                format!(" AND {}", read_on_the_day())
            };
            let ranges = binder.bind(values[2].clone());
            Rows::new(
                &format!("json_each({ranges}) AS dy CROSS JOIN document_fields AS fd"),
                "fd.document",
                format!(
                    "fd.key = {key} AND fd.raw >= dy.value ->> 0 AND fd.raw < dy.value ->> 1{decided}"
                ),
            )
        }
        ReadFilter::StartsWith(text) => {
            let column = format!("{compared}fx.{}", text.column());
            let (key, lower, upper) = (next(), next(), next());
            Rows::new(
                "document_fields AS fx",
                "fx.document",
                format!("fx.key = {key} AND {column} >= {lower} AND {column} < {upper}"),
            )
        }
        ReadFilter::EndsWith(text) | ReadFilter::Contains(text) => {
            let column = format!("fx.{}", text.column());
            let key = next();
            // Every text a match stands in sorts past the empty one, and the
            // comparison is what lets the partial index holding it answer.
            let held = format!("fx.key = {key} AND {column} > ''");
            if seek_only {
                return Rows::new("document_fields AS fx", "fx.document", held);
            }
            let tested = if matches!(shape, ReadFilter::EndsWith(_)) {
                // Compared as bytes: a text's own functions count characters
                // and stop at a NUL. The text opens with a character's first
                // byte, so equal bytes start at a character.
                let (from, text) = (next(), next());
                format!("substr(CAST({column} AS BLOB), {from}) = {text}")
            } else {
                format!("instr({column}, {}) > 0", next())
            };
            let condition = if reached == Reached::OneDocument {
                format!("fx.key = {key} AND {tested}")
            } else {
                format!("{held} AND {tested}")
            };
            Rows::new("document_fields AS fx", "fx.document", condition)
        }
        ReadFilter::FullText => {
            let query = next();
            Rows::new(
                "documents_fts",
                "rowid",
                format!("documents_fts MATCH {query}"),
            )
        }
        ReadFilter::PathGlob(order) | ReadFilter::ExcludePathGlob(order) => {
            let (lower, upper) = (next(), next());
            let collation = order.collation();
            let range = format!("dg.path >= {lower}{collation} AND dg.path < {upper}{collation}");
            let condition = if seek_only {
                range
            } else {
                let (pattern, recorded) = (next(), next());
                format!(
                    "{range}
                       AND {}",
                    glob_test(&pattern, "dg.path", &recorded)
                )
            };
            Rows::new("documents AS dg", "dg.id", condition)
        }
        ReadFilter::Resolves(key) => {
            // Admission is part of each index seek, so a seek-only count
            // keeps it too. Streaming the runs lets a ceiling stop the read.
            // The exact-path step only narrows what the runs reach, so a
            // seek-only count drops it and never counts fewer documents.
            let ranges = (values.len() - resolve::TARGET_PARAMETERS) / 2;
            for _ in values {
                next();
            }
            if reached == Reached::OneDocument {
                Rows::new(
                    "documents AS dr",
                    "dr.id",
                    resolve::predicate("dr", key, ranges, first),
                )
            } else {
                let rows = resolve::target_rows(key, ranges, first, None);
                let exact = if seek_only {
                    "1".to_string()
                } else {
                    resolve::target_exact_first("dr", key, ranges, first)
                };
                Rows::new(&format!("({rows}) AS dr"), "dr.id", exact)
            }
        }
        ReadFilter::Tag => {
            let name = next();
            Rows::new(
                "document_tags AS tg",
                "tg.document",
                format!("{compared}tg.folded_name = {name}"),
            )
        }
        ReadFilter::TagTree => {
            let (name, above, below) = (next(), next(), next());
            if reached == Reached::OneDocument {
                return Rows::new(
                    "document_tags AS tg",
                    "tg.document",
                    format!(
                        "(+tg.folded_name = {name}
                           OR (+tg.folded_name > {above} AND +tg.folded_name < {below}))"
                    ),
                );
            }
            // Two seeks, handed on a row at a time, so a count stops at its cap.
            Rows::new(
                &format!(
                    "(SELECT tn.document FROM document_tags AS tn
                             WHERE tn.folded_name = {name}
                         UNION ALL
                         SELECT tu.document FROM document_tags AS tu
                             WHERE tu.folded_name > {above} AND tu.folded_name < {below}) AS tg"
                ),
                "tg.document",
                "1".to_string(),
            )
        }
        ReadFilter::LinksTo(key) => {
            let listed: Vec<String> = (0..values.len() - LINKS_TO_PARAMETERS)
                .map(|_| next())
                .collect();
            let link_key = resolve::link_key_column(key);
            if seek_only {
                return Rows::new(
                    "link_keys AS lk",
                    "lk.document",
                    format!("lk.{link_key} IN ({})", listed.join(", ")),
                );
            }
            let document = next();
            let counts = resolve::admitting_counts(&format!("lo.{link_key}"));
            // The link's own suffix keys are its exact keys: the document
            // is named where it stands at one, or where no admitted document
            // does, and so is every other member it would share the link with.
            let exact_keys = format!(
                "SELECT le.{link_key} FROM link_keys AS le
                 WHERE le.link = lk.link AND le.segments IS NOT NULL"
            );
            let files = "NOT EXISTS (SELECT 1 FROM link_keys AS lx WHERE lx.link = lk.link AND lx.key <> lk.key)";
            let named = resolve::CANDIDATES
                .map(|candidates| {
                    let table = candidates.table;
                    let dn = candidates.alias("n");
                    format!(
                        "EXISTS (SELECT 1 FROM {table} AS {dn} WHERE {dn}.id = {document}
                 AND {dn}.admitting_segments <= lk.segments AND {first} AND {eligible})",
                        first = resolve::exact_first(&dn, key, &exact_keys, "lk.segments", files),
                        eligible = if table == "vault_files" { files } else { "1" },
                    )
                })
                .join(" OR ");
            let competitors = resolve::CANDIDATES
                .map(|candidates| {
                    let table = candidates.table;
                    let dl = candidates.alias("l");
                    let dp = candidates.alias("p");
                    format!(
                        "NOT EXISTS (SELECT 1 FROM link_keys AS lo
                    CROSS JOIN {counts} AS n CROSS JOIN {table} AS {dl}
                    WHERE lo.link = lk.link AND lo.segments IS NOT NULL AND {within}
                      AND {eligible} AND {other_in_class} AND {other_first} AND {dl}.id <> {document})
                 AND NOT EXISTS (SELECT 1 FROM link_keys AS lp, {table} AS {dp}
                    WHERE lp.link = lk.link AND lp.segments IS NULL
                      AND {other_at_path} AND {dp}.id <> {document})",
                            other_first =
                                resolve::exact_first(&dl, key, &exact_keys, "lo.segments", files),
                            eligible = if table == "vault_files" { files } else { "1" },
                            within = resolve::admitting_count_within("n", "lo.segments"),
                            other_in_class = resolve::range_admitted(
                                &dl,
                                key,
                                (
                                    &format!("lo.{link_key}"),
                                    &format!("{}(lo.{link_key})", resolve::SUCCESSOR_FUNCTION)
                                ),
                                &resolve::admitting_count("n")
                            ),
                            other_at_path =
                                resolve::link_key_path(&dp, key, &format!("lp.{link_key}")),
                    )
                })
                .join(" AND ");
            Rows::new(
                "link_keys AS lk",
                "lk.document",
                format!(
                    "lk.{link_key} IN ({listed})
                 AND (lk.segments IS NULL OR ({named})) AND {competitors}",
                    listed = listed.join(", "),
                ),
            )
        }
        ReadFilter::Finding | ReadFilter::AnyFinding => {
            let fingerprint = next();
            let kinds = one_of(values[1..].iter().map(|_| next()));
            match reached {
                // The kinds' findings, off their index, each kind's in the
                // answer's path order, each joined to the document at its
                // path: rows a reader can stop reading at any point, so a
                // count of them bounded at a ceiling costs the ceiling.
                Reached::Set => Rows {
                    table: "findings AS fg CROSS JOIN documents AS df ON df.path = fg.path"
                        .to_string(),
                    document: "df.id".to_string(),
                    path: "fg.path".to_string(),
                    condition: format!(
                        "fg.vault_schema_fingerprint = {fingerprint} AND fg.kind {kinds}"
                    ),
                },
                Reached::OneDocument => Rows::new(
                    "documents AS df",
                    "df.id",
                    format!(
                        "EXISTS (SELECT 1 FROM findings AS fg
                         WHERE fg.path = df.path AND fg.vault_schema_fingerprint = {fingerprint}
                           AND {compared}fg.kind {kinds})"
                    ),
                ),
                // The kinds' findings alone, each named by its path, a
                // finding at a path no document stands at among them.
                Reached::Seek => Rows {
                    table: "findings AS fg".to_string(),
                    document: "fg.path".to_string(),
                    path: "fg.path".to_string(),
                    condition: format!(
                        "fg.vault_schema_fingerprint = {fingerprint} AND fg.kind {kinds}"
                    ),
                },
            }
        }
    }
}

/// The comparison that a column holds one of the values bound at
/// `placeholders`: an equality where there is one, so it seeks as one.
fn one_of(placeholders: impl Iterator<Item = String>) -> String {
    let placeholders: Vec<String> = placeholders.collect();
    match &placeholders[..] {
        [one] => format!("= {one}"),
        several => format!("IN ({})", several.join(", ")),
    }
}

/// That the row `alias` of `document_fields`, under one document and key,
/// shows the document holds the key as anything but null: its presence row
/// naming a list or a map, or its first value row a type other than null.
pub(crate) fn shows_held(alias: &str) -> String {
    format!(
        "{alias}.ordinal <= 1
                           AND ({alias}.container IN ('sequence', 'map')
                                OR {alias}.value_type IN ('boolean', 'integer', 'real', 'string'))"
    )
}

/// The conditions a reading adds to a value row `fv` beside its comparison:
/// under the tag fold, the bound flag saying whether the key's typed order
/// must also read the value; under a declared shape, the container the key's
/// presence row must name. Their values are bound through `next`.
fn reading_conditions(reading: FieldMatch, next: &mut dyn FnMut() -> String) -> String {
    let mut conditions = String::new();
    if reading.column == MatchedColumn::Folded {
        let typed = next();
        conditions.push_str(&format!(" AND ({typed} = 0 OR fv.typed IS NOT NULL)"));
    }
    if reading.shaped {
        let container = next();
        conditions.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM document_fields AS fs
                         WHERE fs.document = fv.document AND fs.key = fv.key
                           AND fs.ordinal = 0 AND fs.container = {container})"
        ));
    }
    conditions
}

/// The source of a filter of `shape` binding `values`, whose documents stand
/// in the answer's path order `reach`'s way ([`Filter::source`]), bounded by
/// the reach. An equality, a tag and a finding read the rows their set reads
/// ([`rows_of`]). A membership is one arm per member, each the equality its
/// member is — a membership's values are an equality's with its list where the
/// equality's value stands. A tag tree is one arm per name, each the tag that
/// name is, and a finding of several kinds one arm per kind, each the finding
/// that kind is. A presence is one arm per container, merged, over
/// the presence rows, which stand in path order where the value rows its set
/// reads do not; the scalar arm leaves out the documents holding null.
fn source_bound(
    shape: ReadFilter,
    values: &[Value],
    members: &[Value],
    reach: &Reach,
    binder: &mut Binder,
) -> String {
    match shape {
        ReadFilter::Equal(_) | ReadFilter::Tag | ReadFilter::Finding => {
            let rows = rows_of(shape, values, Reached::Set, binder);
            reach.arm(&rows, true, binder)
        }
        ReadFilter::Member(matched) => {
            let arms = members
                .iter()
                .map(|member| {
                    let mut equal = values.to_vec();
                    equal[1] = member.clone();
                    let rows = rows_of(ReadFilter::Equal(matched), &equal, Reached::Set, binder);
                    reach.rows(&rows, binder)
                })
                .collect();
            reach.merged(arms)
        }
        ReadFilter::TagTree => {
            let arms = members
                .iter()
                .map(|name| {
                    let name = std::slice::from_ref(name);
                    let rows = rows_of(ReadFilter::Tag, name, Reached::Set, binder);
                    reach.rows(&rows, binder)
                })
                .collect();
            reach.merged(arms)
        }
        ReadFilter::AnyFinding => {
            // The paths merge before a document is read at any: a merge orders
            // each arm by every column it takes, and no finding's index holds
            // the document's id. SQLite flattens the join into the statement,
            // which leaves the merge as the source a plan names, so it takes
            // the source's alias.
            let arms = members
                .iter()
                .map(|kind| {
                    let finding = [values[0].clone(), kind.clone()];
                    let rows = rows_of(ReadFilter::Finding, &finding, Reached::Seek, binder);
                    reach.paths(&rows, binder)
                })
                .collect();
            format!(
                "SELECT dv.folded AS folded, dv.path AS path, df.id AS id FROM ({}) AS dv
                     CROSS JOIN documents AS df ON df.path = dv.path
                     ORDER BY {}",
                reach.merged(arms),
                reach.ordering()
            )
        }
        ReadFilter::Present => {
            let arms = FieldContainer::ALL
                .iter()
                .map(|&container| {
                    let key = binder.bind(values[0].clone());
                    let held = binder.bind(Value::Text(container.as_str().to_string()));
                    let mut condition =
                        format!("fp.key = {key} AND fp.ordinal = 0 AND fp.container = {held}");
                    // Only a scalar can be null. The key's null rows are read
                    // once for the whole arm, at most [`NULL_SKIP_CEILING`] of
                    // them where the part drives a page: a seek per document
                    // would cost a read of many arms, as a validate page is,
                    // more than the arms themselves.
                    if container == FieldContainer::Scalar {
                        condition.push_str(&format!(
                            " AND fp.document NOT IN (SELECT fz.document FROM document_fields AS fz
                         WHERE fz.key = {key} AND fz.value_type = 'null')"
                        ));
                    }
                    let rows = Rows::new("document_fields AS fp", "fp.document", condition);
                    reach.rows(&rows, binder)
                })
                .collect();
            reach.merged(arms)
        }

        ReadFilter::NotEqual(_)
        | ReadFilter::Absent
        | ReadFilter::Before(_)
        | ReadFilter::After(_)
        | ReadFilter::OnDay
        | ReadFilter::StartsWith(_)
        | ReadFilter::EndsWith(_)
        | ReadFilter::Contains(_)
        | ReadFilter::FullText
        | ReadFilter::PathGlob(_)
        | ReadFilter::ExcludePathGlob(_)
        | ReadFilter::Resolves(_)
        | ReadFilter::LinksTo(_) => {
            unreachable!("{shape:?} is no part a bound source spells")
        }
    }
}

/// The most null values a key may hold and a presence part still drive a page
/// from its source. The source reads presence rows in path order and passes
/// each null scalar, so this bounds what one page passes; past it, the part
/// drives from what it matched or the page walks, as any part in another
/// order does.
pub const NULL_SKIP_CEILING: usize = 1024;

/// The most values a membership drives a page from its source with, and the most
/// names a tag tree does, one seek of each merged.
///
/// Every read prepares its statement afresh, and a merge of one arm per value
/// costs its preparation per arm: at 256 values a page spent about 9 ms
/// preparing a source whose rows took a fraction of that, so a wider
/// membership drives a page as a part in no page's order does.
pub const MERGED_SOURCE_VALUES: usize = 16;

/// The values a [`ReadFilter::StartsWith`] of `text` under `key` binds: the key,
/// and the range of texts starting with it.
pub(crate) fn starts_with_values(key: &str, text: String) -> Vec<Value> {
    let (lower, upper) = super::glob::prefix_range(text);
    vec![Value::Text(key.to_string()), Value::Text(lower), upper]
}

/// The values a [`ReadFilter::TagTree`] of the folded `name` binds: the name, and
/// the two texts every name nested under it stands strictly between.
pub(crate) fn tag_tree_values(name: &str) -> [Value; 3] {
    let (above, below) = super::glob::prefix_range(format!("{name}/"));
    [Value::Text(name.to_string()), Value::Text(above), below]
}

/// The values a [`ReadFilter::EndsWith`] of `text` under `key` binds: the key,
/// where in a value the text's bytes start, counted back from its end, and the
/// bytes.
pub(crate) fn ends_with_values(key: &str, text: String) -> Vec<Value> {
    let bytes = i64::try_from(text.len()).expect("a request's text fits i64");
    vec![
        Value::Text(key.to_string()),
        Value::Integer(-bytes),
        Value::Blob(text.into_bytes()),
    ]
}

/// How many values a links-to filter binds after the keys it seeks: the
/// named document's row id, which also reaches its stored admitting count.
pub(crate) const LINKS_TO_PARAMETERS: usize = 1;

/// The test that `path`, a column holding a path, matches the glob bound at
/// `pattern` under the path order whose recorded spelling is bound at
/// `order`: the one spelling of a glob match every statement runs.
fn glob_test(pattern: &str, path: &str, order: &str) -> String {
    format!("{}({pattern}, {path}, {order})", super::glob::GLOB_FUNCTION)
}

/// Numbers placeholders as they are written, holding the values in that order.
#[derive(Default)]
pub(crate) struct Binder {
    values: Vec<Value>,
    /// The documents whose fields are unknown, as a JSON array of their ids,
    /// where the request has learned them.
    unknown_fields: Option<String>,
}

impl Binder {
    /// A binder for one statement of a request that has learned which documents
    /// have unknown fields, or has not. Learned in the statement's own
    /// snapshot, they answer [`fields_known`] with no seek.
    pub(crate) fn knowing(unknown_fields: Option<&str>) -> Self {
        Binder {
            values: Vec::new(),
            unknown_fields: unknown_fields.map(str::to_string),
        }
    }

    /// The number the next placeholder takes.
    pub(crate) fn next_number(&self) -> usize {
        self.values.len() + 1
    }

    /// The placeholder for `value`, which takes the next number.
    pub(crate) fn bind(&mut self, value: Value) -> String {
        self.values.push(value);
        format!("?{}", self.values.len())
    }

    /// The values bound, in their placeholders' numbering.
    pub(crate) fn into_values(self) -> Vec<Value> {
        self.values
    }
}
