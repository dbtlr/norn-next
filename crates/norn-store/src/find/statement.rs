//! The statements the find builder emits, named, and the one composer that
//! spells each of them with its parameters.
//!
//! **One function writes a statement's text and binds its parameters.**
//! [`compose_page`] numbers each parameter as it writes the placeholder for
//! it, so the text and the values cannot drift apart, and the plan the
//! instrument takes and the page the builder reads are the same call over the
//! same inputs.

use norn_db::rusqlite::types::Value;

use crate::error::StoreError;
use crate::facts::StoredPathOrder;
use crate::json::{FrontmatterValue, canonical_json, write_string};
use crate::path::SuffixKey;
use crate::read::{
    AnswerSeek, Binder, Driver, FINDING_ROW_COLUMNS, FieldOrder, Filter, PathPart, Reach, Term,
    answer_ordering, answer_place, answer_range, key_walk,
};
use crate::resolve::{self, TargetClass};

/// Every statement shape the find builder runs, named.
///
/// The same discipline as [`crate::ExplainedStatement`]: [`FindStatement::all`]
/// holds each shape once, [`FindStatement::slot`] is exhaustive over the enum,
/// and [`FIND_STATEMENTS`] is the count a census is checked against. A page's
/// filters are spelled inside the page statement they narrow, and are named by
/// [`crate::ReadFilter`]. Each page statement below is named by the index it seeks
/// with no filter; a filter that keeps what it seeks may drive the statement
/// instead — a path page from the filter's source where the filter keeps its
/// documents in the answer's path order, and otherwise from the filter's seek
/// where it keeps few enough documents ([`FindStatement::PartCeiling`]), the
/// statement sorting what that seek handed it. A page that walks its order
/// first reads where a window of its walk ends, one document past an offset —
/// a valued section's own statement narrowed by no filter, and otherwise a
/// [`FindStatement::PathPage`] narrowed by none — and then walks no further
/// than that document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FindStatement {
    /// A page in the answer's path order — ASCII case folded, with the
    /// bytewise path as the tie-break — on `documents_path_nocase`. Read one
    /// document past an offset, narrowed by no filter, it is also where a
    /// find's walk in that order ends a window: a path page's and a missing
    /// section's.
    PathPage(PageDirection),
    /// The documents a field sort orders by value: one marker row per document,
    /// its least value under the order, in `(value, path COLLATE NOCASE, path)`
    /// order on that order's marker index, so documents tied at one value
    /// stand in the answer's path order.
    FieldValuePage(FieldOrder, PageDirection),
    /// The documents a field sort holds no value for under the order, in the
    /// answer's path order on `documents_path_nocase`: a walk of it that
    /// probes each document's marker row, passing every document that carries
    /// the key. They stand before every valued document ascending and after
    /// every one descending.
    FieldMissingPage(FieldOrder, PageDirection),
    /// Whether any document carries a key the declaration does not name: one
    /// existence seek of `document_fields_presence`.
    KnownKey,
    /// Every key a document carries, each once, in key order: the key walk
    /// every enumeration of the keys shares, a walk of
    /// `document_fields_presence` that seeks past each key to the next, so it
    /// costs the distinct keys rather than the rows that carry them. Run only
    /// where some key a request named is unknown.
    FieldUniverse,
    /// Whether a path part with no wildcard names a directory documents stand
    /// under and no document, under the root's path order: one seek of
    /// `documents_path` at the path, and one of the range beneath it, where
    /// the root tells spellings apart, and the same two of
    /// `documents_path_nocase` under `NOCASE` where it folds ASCII case.
    BareDirectory,
    /// Whether a date key holds a typed date stating no offset, and whether it
    /// holds one stating an offset: one seek of `document_fields_offset` at
    /// each spelling. Run once for each key with a dated order that a request
    /// sorts or compares by.
    OffsetSpellings,
    /// Whether the full-text engine parses a match part's query: one
    /// selection of `documents_fts` through its `MATCH` constraint, stepped
    /// until it answers whether any document matches, which is where the
    /// engine parses the query and reports a query it cannot parse.
    MatchProbe,
    /// The document rows a page found, by row id, carrying only the columns
    /// the projection names: the frontmatter projection, the head of the body
    /// and the body's length.
    HydrateDocuments,
    /// The head of one nested collection for each document a page found: the
    /// rows below the per-row ceiling, one range seek of the collection's
    /// `(document, ordinal)` index per document.
    NestedHead(Nested),
    /// How many rows one nested collection holds for each document whose head
    /// the ceiling cut: an index-only count over the same index.
    NestedTotal(Nested),
    /// The head of the findings standing at each path a page found, under the
    /// active fingerprint: the findings below the per-row ceiling, in
    /// `(position, kind, id)` order, one seek of `findings_path` per path, each
    /// finding then reached by its row id.
    FindingHead,
    /// How many findings stand at each path whose head the ceiling cut: an
    /// index-only count over `findings_path`.
    FindingTotal,
    /// The candidate heads of a set of findings: one seek of
    /// `finding_candidates`' primary key per finding. Run by every read that
    /// answers finding rows.
    FindingCandidates,
    /// The ambiguity classes of a set of findings: one seek of
    /// `finding_classes`' primary key per finding. Run by every read that
    /// answers finding rows.
    FindingClasses,
    /// The head of the class a target opens: each admitting-count run of
    /// each normalized suffix range on `documents_admitted_suffix_key`, cut
    /// at [`crate::CANDIDATE_HEAD`] in ladder order, then merged and cut
    /// again. Run by every read that resolves one
    /// target: a get's and a links-to part's.
    ClassHead,
    /// How many documents the class holds, run only where the head filled
    /// [`crate::CANDIDATE_HEAD`]: a sum of the disjoint admitted-run counts.
    ClassTotal,
    /// Whether each suffix spelling of each candidate a read names names that
    /// candidate alone, for every candidate at once: for each range of each
    /// spelling's class, at most two of the documents in it — a range of the
    /// suffix comparison key, less the places the schema ignores — each
    /// then reached by its row id. Run once by every read that names
    /// candidates, however many there are.
    CandidateSuffixes,
    /// What each of a page's links names, for every link at once: the keys of
    /// the links on `link_keys_link`, each distinct key read once — a suffix
    /// key's class a range of the suffix comparison key, less the places
    /// the schema ignores, and a path key the documents at the path on
    /// `documents_path` or `documents_path_nocase` — and for each link, at
    /// most [`crate::CANDIDATE_HEAD`] of the documents its keys reached, in
    /// the resolution ladder's order, beside how many there were. Run once by
    /// every read that carries links, however many it carries.
    LinkTargets,
    /// Whether a part that keeps what it seeks keeps few enough documents to
    /// drive a page from what it matched: the distinct documents among the
    /// rows of its index seek alone, read until one past the cap it is asked
    /// at and counted, so it costs the rows of at most that many documents
    /// whatever the part keeps. Every condition the index does not answer is
    /// dropped, so a document the seek reaches and the part rejects counts
    /// too, and a part is never taken to keep fewer documents than it does.
    /// Run once per part per ask, in the request's order until one keeps few
    /// enough, by a find, validate or repair page no part drives from its
    /// documents in the page's order ([`crate::ReadFilter::is_path_ordered`]):
    /// first at the rows the page reads, then each time a window of its walk
    /// leaves it short, at the walk's budget, which doubles to a ceiling, as
    /// the read module's drive sets it. Also run once against a part that does
    /// keep the page's order, where a part beside it was counted within the
    /// ceiling ([`FindStatement::PartCount`]), at that count.
    PartCeiling,
    /// How many documents a part keeping no page's order keeps, or a tag tree
    /// of few names that does keep it, beside a part
    /// whose source would drive the page: [`FindStatement::PartCeiling`]'s
    /// read, answering the count rather than whether it is within the cap, one
    /// past the cap standing for more. For a page or batch of findings each
    /// document counts once per finding at its path, by one seek of
    /// `findings_path`, and once where it holds none: the rows such a page
    /// would sort. Run at most once per such part, by a
    /// page or batch in the answer's path order, at the ceiling and then below
    /// the fewest counted so far. Where one is within the ceiling, one
    /// [`FindStatement::PartCeiling`] asks the ordered part whether it keeps
    /// no more, and the part keeping fewer drives.
    ///
    /// Beside a part only a pass finds, which is counted to the rows the page
    /// reads and no further, it also answers how many documents the ordered
    /// part's source has left, once the first of them leave the page short, and
    /// how many rows the documents a pass found hold.
    PartCount,
    /// The documents a part kept, where only one pass over its key's values
    /// says which ([`crate::ReadFilter::is_found_by_a_pass`]): the distinct
    /// documents among them, read until one past the ceiling a page may be
    /// driven from. It costs the values the key holds, so each read of a page
    /// runs it at most once per such part, and only after reading as many
    /// documents as the ceiling without filling. A repair batch cut inside a
    /// document reads once more, and where a tag tree kept the first read
    /// walking past the ceiling, that read weighs and may run the pass again.
    /// A count has no order to read on in, so it runs
    /// the pass at once where only a pass finds every part that keeps
    /// documents. The documents it hands back drive every statement the request
    /// runs after it.
    PartPass,
    /// Whether a key holds few enough values for a [`FindStatement::PartPass`]
    /// over them to cost less than the page expects to pay for reading on: the
    /// pass's own seek, read to one past the values that would pay for. Run at
    /// most once per part a pass finds by each read of a page an ordered part's
    /// source, or its walk, left short past the ceiling.
    ValueCeiling,
    /// The greatest document row id: one seek of the row ids' last entry,
    /// which bounds how many documents the vault holds — a deleted document's
    /// id is never reused below it — and so scales the ceiling a part is
    /// asked against. Read by a page the first time a round of its walk
    /// leaves it short, or before it counts a part beside an ordered one
    /// ([`FindStatement::PartCount`]), and once more where the page then tries
    /// that ordered part's source for a part only a pass finds.
    DocumentSpan,
    /// Whether a key holds few enough null values for a presence part to
    /// drive a page from its source: one seek of
    /// `document_fields_value_type`, read to one past
    /// [`crate::NULL_SKIP_CEILING`]. Run once by a page such a part would
    /// drive.
    NullCeiling,
    /// The distinct folded names of the tags nested under a tag, in name order:
    /// one seek of `document_tags_folded_name` to each name past the one before,
    /// so it costs the names it hands back and never the documents carrying them.
    /// Read to one past the most a source merges beside the tag itself
    /// ([`crate::MERGED_SOURCE_VALUES`]), once per tag part that includes them.
    TagDescendants,
}

/// How many statement shapes [`FindStatement::all`] holds.
pub const FIND_STATEMENTS: usize = 26;

impl FindStatement {
    /// Every statement shape, in slot order.
    ///
    /// The order and the direction a page carries, and the collection a nested
    /// read reads, are not part of its slot: a bar that cares about those axes
    /// ranges over them itself.
    pub fn all() -> [Self; FIND_STATEMENTS] {
        [
            Self::PathPage(PageDirection::Ascending),
            Self::FieldValuePage(FieldOrder::Raw, PageDirection::Ascending),
            Self::FieldMissingPage(FieldOrder::Raw, PageDirection::Ascending),
            Self::KnownKey,
            Self::FieldUniverse,
            Self::BareDirectory,
            Self::MatchProbe,
            Self::HydrateDocuments,
            Self::NestedHead(Nested::Tags),
            Self::NestedTotal(Nested::Tags),
            Self::FindingHead,
            Self::FindingTotal,
            Self::FindingCandidates,
            Self::FindingClasses,
            Self::ClassHead,
            Self::ClassTotal,
            Self::CandidateSuffixes,
            Self::LinkTargets,
            Self::OffsetSpellings,
            Self::PartCeiling,
            Self::DocumentSpan,
            Self::NullCeiling,
            Self::PartCount,
            Self::PartPass,
            Self::ValueCeiling,
            Self::TagDescendants,
        ]
    }

    /// Where this statement stands in [`Self::all`]. Exhaustive, so a shape
    /// added to the enum has to take a slot.
    pub fn slot(self) -> usize {
        let slot = match self {
            Self::PathPage(_) => 0,
            Self::FieldValuePage(..) => 1,
            Self::FieldMissingPage(..) => 2,
            Self::KnownKey => 3,
            Self::FieldUniverse => 4,
            Self::BareDirectory => 5,
            Self::MatchProbe => 6,
            Self::HydrateDocuments => 7,
            Self::NestedHead(_) => 8,
            Self::NestedTotal(_) => 9,
            Self::FindingHead => 10,
            Self::FindingTotal => 11,
            Self::FindingCandidates => 12,
            Self::FindingClasses => 13,
            Self::ClassHead => 14,
            Self::ClassTotal => 15,
            Self::CandidateSuffixes => 16,
            Self::LinkTargets => 17,
            Self::OffsetSpellings => 18,
            Self::PartCeiling => 19,
            Self::DocumentSpan => 20,
            Self::NullCeiling => 21,
            Self::PartCount => 22,
            Self::PartPass => 23,
            Self::ValueCeiling => 24,
            Self::TagDescendants => 25,
        };
        assert!(
            slot < FIND_STATEMENTS,
            "slot {slot} is outside the enumeration: grow `all` and `FIND_STATEMENTS` with the \
             statement that took it"
        );
        slot
    }
}

/// A nested collection a row can project.
///
/// Each is a table whose rows a document owns, keyed by the document and the
/// row's position in it, so the head of one is a range of that key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Nested {
    /// The tags the document carries, in `document_tags`.
    Tags,
    /// The headings the document carries, in `headings`.
    Headings,
    /// The block identifiers the document defines, in `blocks`.
    Blocks,
    /// The links the document carries, in `links`, each resolved at the read.
    Links,
}

impl Nested {
    /// Every collection, in the order a row's columns are hydrated in.
    pub const ALL: [Nested; 4] = [
        Nested::Tags,
        Nested::Headings,
        Nested::Blocks,
        Nested::Links,
    ];

    /// The table the collection's rows live in.
    pub const fn table(self) -> &'static str {
        match self {
            Nested::Tags => "document_tags",
            Nested::Headings => "headings",
            Nested::Blocks => "blocks",
            Nested::Links => "links",
        }
    }

    /// The columns an item is read from, in the order the stored-fact reader
    /// of the same table reads them, and a link's row id after its own, at
    /// [`LINK_ID_COLUMN`], which a read of what the link names seeks its keys
    /// by.
    pub(crate) const fn columns(self) -> &'static str {
        match self {
            Nested::Tags => "n.name, n.source, n.span_line, n.span_column, n.span_offset",
            Nested::Headings => {
                "n.text, n.slug, n.level, n.span_line, n.span_column, n.span_offset, \
                 n.body_offset, n.inside_container, n.reading"
            }
            Nested::Blocks => "n.block_id, n.span_line, n.span_column, n.span_offset",
            Nested::Links => {
                "n.family, n.embed, n.protocol, n.target, n.title, n.anchor, n.block_ref, \
                 n.span_line, n.span_column, n.span_offset, n.anchor_text, n.anchor_marked, n.field, \
                 n.id"
            }
        }
    }

    /// How many columns [`Nested::columns`] names, which is where the document
    /// id and the ordinal stand after them.
    pub(crate) const fn width(self) -> usize {
        match self {
            Nested::Tags => 5,
            Nested::Headings => 9,
            Nested::Blocks => 4,
            Nested::Links => LINK_ID_COLUMN + 1,
        }
    }
}

/// Where a link's row id stands among [`Nested::columns`] of the links.
pub(crate) const LINK_ID_COLUMN: usize = 13;

/// Which way a page runs.
///
/// The store's own reading of the wire's direction, so the statements it
/// spells are named by a closed set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageDirection {
    /// Smallest first.
    Ascending,
    /// Largest first.
    Descending,
}

/// Where a page section resumes: the sort value and the path of the row it
/// stopped after. `None` in both starts the section at its first row.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SectionStart<'a> {
    pub(crate) sort: Option<&'a str>,
    pub(crate) path: Option<&'a str>,
}

/// What one page section reads: the statement, the key a field section is
/// ordered by, where it resumes, the filters it narrows by, and how many rows.
pub(crate) struct Section<'a> {
    pub(crate) statement: FindStatement,
    pub(crate) key: Option<&'a str>,
    pub(crate) start: SectionStart<'a>,
    pub(crate) filters: &'a [Filter],
    /// How the section reaches the documents its filters keep, as the page
    /// settles it ([`crate::store::Snapshot::drive_page`]).
    pub(crate) driver: Driver,
    pub(crate) rows: usize,
    /// The last place a walked section may read, inclusive: the end of the
    /// walk's window ([`crate::read::Paged::window`]), or `None` where the
    /// section reads to its end.
    pub(crate) until: Option<SectionStart<'a>>,
    /// The rows the section passes before the first it hands back: zero for
    /// a page, and the window's length less one, in documents, where the
    /// section names where a walk's window ends.
    pub(crate) offset: usize,
}

/// One page section's statement and its parameters, in the numbering the text
/// states.
///
/// Every section selects the document id, its path, its sort value — null
/// outside a field sort's valued section — and the content hash the document
/// was indexed under, in the order the page runs. A valued section reads the
/// hash off the document's row by its key, for the rows the page hands back.
///
/// **Where a section resumes is its lower bound**, not a test applied to the
/// rows it read: one row-value seek past its place in the answer order
/// ([`AnswerSeek`]), so a page among paths that fold together starts exactly
/// past its position. An unset position coalesces to a bound below every row
/// ascending — the empty text — and above every row descending — an empty
/// blob, which SQLite orders after every text. So the text does not branch on
/// whether the section resumes, and the plan is the same either way.
///
/// **How a section reaches its documents is the page's driver**, settled as
/// the page reads ([`Driver`]). A path page a filter keeping its documents in
/// the answer's path order narrows is driven from that filter's source
/// ([`compose_ordered_path_page`]). A section a filter keeping few enough
/// documents drives is driven from that filter's seek: the section's own order
/// index is spelled out of reach — the term that would seek it stands behind a
/// unary `+`, which SQLite reads as the same value and never as an index
/// constraint — so the section reaches each document the filter's seek handed
/// it by that document's key and sorts them: its cost is the filter's matches,
/// at most the walk's budget, not the order index's rows. Every other section
/// seeks its order index and tests each row it reads at that document's key
/// against every filter, the driving one's aside; where a window of the walk
/// bounds it, the window's last row is a second bound on the same row value
/// the section seeks past its place, so the seek stops there.
///
/// **A walk's window is a section narrowed by no filter**, reading one row
/// past an offset: the document a walk of that many documents past the place
/// stops at, as the order's index hands it back — a valued section's own, and
/// otherwise the path page's.
pub(crate) fn compose_page(section: &Section<'_>) -> (String, Vec<Value>) {
    let mut binder = Binder::default();
    let text = |value: Option<&str>| value.map_or(Value::Null, |value| Value::Text(value.into()));
    if let (FindStatement::PathPage(direction), Some((at, tried))) =
        (section.statement, section.driver.source())
    {
        return compose_ordered_path_page(section, direction, at, tried, binder);
    }
    let driving = match section.driver {
        Driver::Matched(at) => Some(at),
        Driver::Walked => None,
        Driver::Ordered(_) | Driver::Tried { .. } => {
            unreachable!("only a path page is driven from a source")
        }
    };
    let order_seek = if driving.is_some() { "+" } else { "" };
    let (head, ordering, id) = match section.statement {
        FindStatement::KnownKey
        | FindStatement::FieldUniverse
        | FindStatement::BareDirectory
        | FindStatement::OffsetSpellings
        | FindStatement::MatchProbe
        | FindStatement::HydrateDocuments
        | FindStatement::NestedHead(_)
        | FindStatement::NestedTotal(_)
        | FindStatement::FindingHead
        | FindStatement::FindingTotal
        | FindStatement::FindingCandidates
        | FindStatement::FindingClasses
        | FindStatement::ClassHead
        | FindStatement::ClassTotal
        | FindStatement::CandidateSuffixes
        | FindStatement::LinkTargets
        | FindStatement::PartCeiling
        | FindStatement::PartCount
        | FindStatement::PartPass
        | FindStatement::ValueCeiling
        | FindStatement::DocumentSpan
        | FindStatement::NullCeiling
        | FindStatement::TagDescendants => {
            unreachable!("{:?} is not a page section", section.statement)
        }
        FindStatement::PathPage(direction) => {
            let after = binder.bind(text(section.start.path));
            let (comparison, beyond, descending) = spelled(direction);
            let place = format!("COALESCE({after}, {beyond})");
            let until = path_until(section, direction, &mut binder);
            (
                format!(
                    "SELECT d.id, d.path, NULL, d.content_hash FROM documents AS d
                     WHERE {}{until}",
                    path_seek(order_seek, comparison, &place)
                ),
                answer_ordering("d.path", descending),
                "d.id",
            )
        }
        FindStatement::FieldValuePage(order, direction) => {
            let key = binder.bind(text(section.key));
            let sort = binder.bind(text(section.start.sort));
            let after = binder.bind(text(section.start.path));
            let (comparison, beyond, descending) = spelled(direction);
            let (column, marker) = (order.column(), order.marker());
            let (valued, place, lead) = (
                format!("COALESCE({sort}, {beyond})"),
                format!("COALESCE({after}, {beyond})"),
                format!("f.{column}"),
            );
            let seek = AnswerSeek {
                reach: "",
                comparison,
                lead: Some(Term {
                    column: &lead,
                    bound: &valued,
                }),
                path: "f.path",
                folded: &place,
                bytewise: &place,
                trail: None,
                id: None,
            };
            let until = match section.until {
                Some(until) => {
                    let (sort, path) =
                        (binder.bind(text(until.sort)), binder.bind(text(until.path)));
                    let bound = AnswerSeek {
                        reach: "",
                        comparison: through(direction),
                        lead: Some(Term {
                            column: &lead,
                            bound: &sort,
                        }),
                        path: "f.path",
                        folded: &path,
                        bytewise: &path,
                        trail: None,
                        id: None,
                    };
                    format!("\n                       AND {}", bound.spelled())
                }
                None => String::new(),
            };
            (
                format!(
                    "SELECT f.document, f.path, f.{column},
                         (SELECT h.content_hash FROM documents AS h WHERE h.id = f.document)
                     FROM document_fields AS f
                     WHERE f.key = {key} AND {order_seek}f.{marker} = 1
                       AND {}{until}",
                    seek.spelled()
                ),
                format!(
                    "f.{column}{descending}, {}",
                    answer_ordering("f.path", descending)
                ),
                "f.document",
            )
        }
        FindStatement::FieldMissingPage(order, direction) => {
            let after = binder.bind(text(section.start.path));
            let key = binder.bind(text(section.key));
            let (comparison, beyond, descending) = spelled(direction);
            let marker = order.marker();
            let place = format!("COALESCE({after}, {beyond})");
            let until = path_until(section, direction, &mut binder);
            (
                format!(
                    "SELECT d.id, d.path, NULL, d.content_hash FROM documents AS d
                     WHERE {}{until}
                       AND NOT EXISTS (SELECT 1 FROM document_fields AS m
                           WHERE m.document = d.id AND m.key = {key} AND m.{marker} = 1)",
                    path_seek(order_seek, comparison, &place)
                ),
                answer_ordering("d.path", descending),
                "d.id",
            )
        }
    };
    // The driving filter's set drives the section, and every other filter is
    // tested at each document's key; where none drives, each row the order
    // index hands back is tested.
    let filters: String = section
        .filters
        .iter()
        .enumerate()
        .map(|(at, filter)| {
            let spelled = if driving == Some(at) {
                filter.spell(id, &mut binder)
            } else if id == "d.id" {
                filter.test_on_document("d", &mut binder)
            } else {
                filter.test(id, &mut binder)
            };
            format!("\n                       AND {spelled}")
        })
        .collect();
    let limit = limited(section, &mut binder);
    let sql = format!(
        "{head}{filters}
                     ORDER BY {ordering}
                     LIMIT {limit}"
    );
    (sql, binder.into_values())
}

/// A section's `LIMIT` operand: its rows, and the rows it passes before the
/// first it hands back where it names where a walk's window ends.
fn limited(section: &Section<'_>, binder: &mut Binder) -> String {
    let limit = binder.bind(Value::Integer(
        i64::try_from(section.rows).expect("a page's row count fits i64"),
    ));
    match section.offset {
        0 => limit,
        offset => format!(
            "{limit} OFFSET {}",
            binder.bind(Value::Integer(
                i64::try_from(offset).expect("a window's length fits i64")
            ))
        ),
    }
}

/// The comparison that holds a row at or before a place in the order a
/// `direction` runs: `<=` ascending, `>=` descending.
fn through(direction: PageDirection) -> &'static str {
    match direction {
        PageDirection::Ascending => "<=",
        PageDirection::Descending => ">=",
    }
}

/// The bound a section ordered by the path alone stops at, the window's end
/// inclusive, as a seek of `documents_path_nocase` reads it — a further term
/// on the same row value the section seeks past its place — or nothing where
/// the section reads to its end.
fn path_until(section: &Section<'_>, direction: PageDirection, binder: &mut Binder) -> String {
    match section.until {
        Some(until) => {
            let place = binder.bind(
                until
                    .path
                    .map_or(Value::Null, |path| Value::Text(path.into())),
            );
            format!(
                "\n                       AND {}",
                path_seek("", through(direction), &place)
            )
        }
        None => String::new(),
    }
}

/// A path page the filter at `at` drives from its source ([`Filter::source`]):
/// the documents it keeps, in the answer's path order the page's way, from
/// past the place the page resumes at, each reaching its row by its id and
/// tested against every other filter at its key. So a page reads the
/// documents the filter keeps from where it resumes until it is full, sorts
/// nothing, and costs the same however many the filter keeps before it or
/// after it. Where `tried` bounds it, the source stops after that many
/// documents, whether or not the page is full ([`Driver::Tried`]).
fn compose_ordered_path_page(
    section: &Section<'_>,
    direction: PageDirection,
    at: usize,
    tried: Option<usize>,
    mut binder: Binder,
) -> (String, Vec<Value>) {
    let descending = direction == PageDirection::Descending;
    let reach = Reach {
        documents: tried,
        ..path_page_reach(
            section.start.path,
            section.filters.iter().filter_map(Filter::path_part),
            descending,
        )
    };
    let source = section.filters[at]
        .source(&reach, &mut binder)
        .expect("a filter that keeps its documents in path order has a source");
    let tests: Vec<String> = section
        .filters
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != at)
        .map(|(_, filter)| filter.test("d.id", &mut binder))
        .collect();
    let tested = if tests.is_empty() {
        String::new()
    } else {
        format!(
            "\n                     WHERE {}",
            tests.join("\n                       AND ")
        )
    };
    let (_, _, order) = spelled(direction);
    let limit = limited(section, &mut binder);
    let sql = format!(
        "SELECT d.id, d.path, NULL, d.content_hash FROM ({source}) AS dv
                     CROSS JOIN documents AS d ON d.id = dv.id{tested}
                     ORDER BY dv.folded{order}, dv.path{order}
                     LIMIT {limit}"
    );
    (sql, binder.into_values())
}

/// Where a path page's source reads from and stops: past the place the page
/// resumes at, and within every path part's folded range in the answer order
/// ([`answer_range`]) — from the range's near end where that stands past the
/// place, and to its far end — so a source driven beside a path part reads no
/// document the part's range leaves out, whichever part drives.
pub(crate) fn path_page_reach<'p>(
    after: Option<&str>,
    paths: impl Iterator<Item = &'p PathPart>,
    descending: bool,
) -> Reach {
    let place = after.map(answer_place);
    let ranges: Vec<(String, Value)> = paths.map(|part| answer_range(&part.pattern)).collect();
    let text = |text: String| Value::Text(text);
    if descending {
        // A range's near end is its upper bound, exclusive: the paths folding
        // below it. The least of them, where it stands below the place, is
        // where the source starts; the greatest lower bound is where it stops.
        let near = ranges
            .iter()
            .filter_map(|(_, upper)| match upper {
                Value::Text(upper) => Some(upper.clone()),
                _ => None,
            })
            .min();
        let from = match (place, near) {
            (Some(place), Some(near)) if (near.clone(), String::new()) < place => {
                (text(near), text(String::new()))
            }
            (Some((folded, path)), _) => (text(folded), text(path)),
            (None, Some(near)) => (text(near), text(String::new())),
            (None, None) => (Value::Blob(Vec::new()), Value::Blob(Vec::new())),
        };
        let until = ranges.iter().map(|(lower, _)| lower.clone()).max();
        Reach {
            descending,
            from,
            inclusive: false,
            until: until.map(text),
            documents: None,
        }
    } else {
        // A range's near end is its lower bound, inclusive: every path folding
        // to it or past it. The greatest of them, where it stands past the
        // place, is where the source starts; the least upper bound is where it
        // stops.
        let near = ranges.iter().map(|(lower, _)| lower.clone()).max();
        let (from, inclusive) = match (place, near) {
            (Some(place), Some(near)) if (near.clone(), String::new()) > place => {
                ((text(near), text(String::new())), true)
            }
            (Some((folded, path)), _) => ((text(folded), text(path)), false),
            (None, Some(near)) => ((text(near), text(String::new())), true),
            (None, None) => ((text(String::new()), text(String::new())), false),
        };
        let until = ranges
            .iter()
            .filter_map(|(_, upper)| match upper {
                Value::Text(upper) => Some(upper.clone()),
                _ => None,
            })
            .min();
        Reach {
            descending,
            from,
            inclusive,
            until: until.map(text),
            documents: None,
        }
    }
}

/// The documents past `place` in the answer order, in the direction
/// `comparison` names, as a seek of `documents_path_nocase` reads them: a path
/// is unique, so the folded and the bytewise path name each document's place.
fn path_seek(reach: &str, comparison: &str, place: &str) -> String {
    AnswerSeek {
        reach,
        comparison,
        lead: None,
        path: "d.path",
        folded: place,
        bytewise: place,
        trail: None,
        id: None,
    }
    .spelled()
}

/// A direction's comparison, the bound an unset position coalesces to, and the
/// `ORDER BY` suffix.
fn spelled(direction: PageDirection) -> (&'static str, &'static str, &'static str) {
    match direction {
        PageDirection::Ascending => (">", "''", ""),
        PageDirection::Descending => ("<", "x''", " DESC"),
    }
}

/// The ids a hydration statement reads, as the JSON array `json_each` walks.
fn id_list(ids: &[i64]) -> Value {
    let listed: Vec<String> = ids.iter().map(i64::to_string).collect();
    Value::Text(format!("[{}]", listed.join(",")))
}

/// [`FindStatement::TagDescendants`]: the first `rows` distinct names standing
/// strictly between `above` and `below`.
pub(crate) fn compose_tag_descendants(
    above: Value,
    below: Value,
    rows: usize,
) -> (String, Vec<Value>) {
    let rows = i64::try_from(rows).expect("a ceiling fits i64");
    (
        "WITH RECURSIVE nested(name) AS (
             SELECT (SELECT MIN(tn.folded_name) FROM document_tags AS tn
                      WHERE tn.folded_name > ?1 AND tn.folded_name < ?2)
             UNION ALL
             SELECT (SELECT MIN(tn.folded_name) FROM document_tags AS tn
                      WHERE tn.folded_name > nested.name AND tn.folded_name < ?2)
               FROM nested WHERE nested.name IS NOT NULL
             LIMIT ?3
         )
         SELECT name FROM nested WHERE name IS NOT NULL"
            .to_string(),
        vec![above, below, Value::Integer(rows)],
    )
}

/// [`FindStatement::DocumentSpan`]: the greatest document row id, zero where
/// the vault holds none.
pub(crate) fn compose_document_span() -> (String, Vec<Value>) {
    (
        "SELECT coalesce(max(id), 0) FROM documents".to_string(),
        Vec::new(),
    )
}

/// [`FindStatement::KnownKey`]: whether any document carries `key`.
pub(crate) fn compose_known_key(key: &str) -> (String, Vec<Value>) {
    (
        "SELECT EXISTS (SELECT 1 FROM document_fields AS fk
                         WHERE fk.key = ?1 AND fk.ordinal = 0)"
            .to_string(),
        vec![Value::Text(key.to_string())],
    )
}

/// [`FindStatement::OffsetSpellings`]: whether `key` holds a typed date
/// stating no offset, and whether it holds one stating an offset.
pub(crate) fn compose_offset_spellings(key: &str) -> (String, Vec<Value>) {
    (
        "SELECT EXISTS (SELECT 1 FROM document_fields AS fu
                         WHERE fu.key = ?1 AND fu.offset_stated = 0),
                EXISTS (SELECT 1 FROM document_fields AS fs
                         WHERE fs.key = ?1 AND fs.offset_stated = 1)"
            .to_string(),
        vec![Value::Text(key.to_string())],
    )
}

/// [`FindStatement::FieldUniverse`]: every key a document carries, once each,
/// in key order: the whole [`key_walk`], from the first key.
///
/// Every key is text, and every text sorts at or after the empty one, so the
/// first step's bound excludes none.
pub(crate) fn compose_universe() -> (String, Vec<Value>) {
    (
        format!(
            "{} SELECT key FROM walked WHERE key IS NOT NULL",
            key_walk(">= ''", None)
        ),
        Vec::new(),
    )
}

/// [`FindStatement::BareDirectory`]: true where no document stands at `path`
/// and some document stands in `[lower, upper)`, the range of paths beneath
/// it, each compared under `order`'s collation. Where `order` folds ASCII
/// case that collation is `NOCASE`, which folds both sides of each
/// comparison, so the path and the bounds need not be folded first.
pub(crate) fn compose_bare_directory(
    path: &str,
    lower: &str,
    upper: &str,
    order: StoredPathOrder,
) -> (String, Vec<Value>) {
    let collation = order.collation();
    (
        format!(
            "SELECT NOT EXISTS (SELECT 1 FROM documents AS da WHERE da.path = ?1{collation})
            AND EXISTS (SELECT 1 FROM documents AS du
                WHERE du.path >= ?2{collation} AND du.path < ?3{collation})"
        ),
        vec![
            Value::Text(path.to_string()),
            Value::Text(lower.to_string()),
            Value::Text(upper.to_string()),
        ],
    )
}

/// [`FindStatement::MatchProbe`]: whether any document matches the full-text
/// `query`.
///
/// The answer is not what the probe is run for: the engine parses a query when
/// the selection is first stepped, so a statement that stepped no row — one
/// bounded by `LIMIT 0`, which SQLite answers without opening the selection —
/// would pass a query the page's own statement then fails on. `EXISTS` stops
/// at the first match, so the probe reads at most one.
pub(crate) fn compose_match_probe(query: &str) -> (String, Vec<Value>) {
    (
        "SELECT EXISTS (SELECT 1 FROM documents_fts WHERE documents_fts MATCH ?1)".to_string(),
        vec![Value::Text(query.to_string())],
    )
}

/// Which of a document row's own columns a hydration reads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DocumentColumns {
    /// The frontmatter projection, which a field is read off.
    pub(crate) frontmatter: bool,
    /// The head of the body, and the whole body's length in bytes.
    pub(crate) body: bool,
    /// The content hash, which a page's keys already carry: read here only
    /// for keys that do not.
    pub(crate) content_hash: bool,
}

/// [`FindStatement::HydrateDocuments`]: the rows `ids` name, each as its id,
/// its frontmatter projection, at most `body_ceiling` bytes of its body,
/// the whole body's length in bytes, whether it is unreadable, and its content
/// hash — a column the projection does not name
/// selected as `NULL`, so its value is never handed back.
///
/// The body's head is cut in bytes and may end inside a character; the reader
/// cuts it back to the last whole one.
pub(crate) fn compose_documents(
    ids: &[i64],
    columns: DocumentColumns,
    body_ceiling: usize,
) -> (String, Vec<Value>) {
    let mut binder = Binder::default();
    let filter = if let [single] = ids {
        let bound = binder.bind(Value::Integer(*single));
        format!("d.id = {bound}")
    } else {
        let listed = binder.bind(id_list(ids));
        format!("d.id IN (SELECT value FROM json_each({listed}))")
    };
    let frontmatter = if columns.frontmatter {
        "d.frontmatter".to_string()
    } else {
        "NULL".to_string()
    };
    let (head, length) = if columns.body {
        let ceiling = binder.bind(Value::Integer(
            i64::try_from(body_ceiling).expect("a body ceiling fits i64"),
        ));
        (
            format!("substr(CAST(d.body AS BLOB), 1, {ceiling})"),
            "octet_length(d.body)".to_string(),
        )
    } else {
        ("NULL".to_string(), "NULL".to_string())
    };
    let hash = if columns.content_hash {
        "d.content_hash"
    } else {
        "NULL"
    };
    (
        format!(
            "SELECT d.id, {frontmatter}, {head}, {length}, d.content_hash IS NULL, {hash} FROM documents AS d
             WHERE {filter}"
        ),
        binder.into_values(),
    )
}

/// [`FindStatement::NestedHead`]: the rows of `nested` below `ceiling` for
/// each document `ids` names, each row's item columns followed by its
/// document id and its ordinal.
pub(crate) fn compose_nested_head(
    nested: Nested,
    ids: &[i64],
    ceiling: usize,
) -> (String, Vec<Value>) {
    let ceiling = Value::Integer(i64::try_from(ceiling).expect("a row ceiling fits i64"));
    if let [single] = ids {
        return (
            format!(
                "SELECT {columns}, n.document, n.ordinal FROM {table} AS n
                 WHERE n.document = ?1 AND n.ordinal < ?2",
                columns = nested.columns(),
                table = nested.table(),
            ),
            vec![Value::Integer(*single), ceiling],
        );
    }
    (
        format!(
            "SELECT {columns}, n.document, n.ordinal FROM {table} AS n
             WHERE n.document IN (SELECT value FROM json_each(?1)) AND n.ordinal < ?2",
            columns = nested.columns(),
            table = nested.table(),
        ),
        vec![id_list(ids), ceiling],
    )
}

/// [`FindStatement::NestedTotal`]: how many rows of `nested` each document
/// `ids` names holds, as the id and the count.
pub(crate) fn compose_nested_total(nested: Nested, ids: &[i64]) -> (String, Vec<Value>) {
    if let [single] = ids {
        return (
            format!(
                "SELECT ?1, (SELECT COUNT(*) FROM {table} AS n WHERE n.document = ?1)",
                table = nested.table(),
            ),
            vec![Value::Integer(*single)],
        );
    }
    (
        format!(
            "SELECT j.value, (SELECT COUNT(*) FROM {table} AS n WHERE n.document = j.value)
             FROM json_each(?1) AS j",
            table = nested.table(),
        ),
        vec![id_list(ids)],
    )
}

/// The paths a statement reads, as the JSON array `json_each` walks.
pub(crate) fn path_list(paths: &[&str]) -> Result<Value, StoreError> {
    canonical_json(&FrontmatterValue::Sequence(
        paths
            .iter()
            .map(|path| FrontmatterValue::String((*path).to_string()))
            .collect(),
    ))
    .map(Value::Text)
}

/// [`FindStatement::FindingHead`]: the findings standing at each of `paths`
/// under `fingerprint`, at most `ceiling` of them per path in `(position,
/// kind, id)` order, each as [`FINDING_ROW_COLUMNS`].
///
/// The paths drive the statement — `CROSS JOIN` keeps them the outer loop —
/// and each path's head is a seek of `findings_path` at `(path, fingerprint)`
/// that stops at the ceiling, so a document with more findings than the
/// ceiling costs its row the ceiling. A head is handed back by row id.
pub(crate) fn compose_finding_head(
    paths: &[&str],
    fingerprint: &str,
    ceiling: usize,
) -> Result<(String, Vec<Value>), StoreError> {
    Ok((
        format!(
            "SELECT {FINDING_ROW_COLUMNS} FROM json_each(?1) AS j
             CROSS JOIN findings AS f
             WHERE f.id IN (SELECT h.id FROM findings AS h
                 WHERE h.path = j.value AND h.vault_schema_fingerprint = ?2
                 ORDER BY h.position, h.kind, h.id
                 LIMIT ?3)"
        ),
        vec![
            path_list(paths)?,
            Value::Text(fingerprint.to_string()),
            Value::Integer(i64::try_from(ceiling).expect("a row ceiling fits i64")),
        ],
    ))
}

/// [`FindStatement::FindingTotal`]: how many findings stand at each of
/// `paths` under `fingerprint`, as the path and the count.
pub(crate) fn compose_finding_total(
    paths: &[&str],
    fingerprint: &str,
) -> Result<(String, Vec<Value>), StoreError> {
    Ok((
        "SELECT j.value, (SELECT COUNT(*) FROM findings AS h
                 WHERE h.path = j.value AND h.vault_schema_fingerprint = ?2)
             FROM json_each(?1) AS j"
            .to_string(),
        vec![path_list(paths)?, Value::Text(fingerprint.to_string())],
    ))
}

/// [`FindStatement::FindingCandidates`]: the candidate rows of each finding
/// `ids` names, as the finding, the rank, the path and the suffix.
pub(crate) fn compose_finding_candidates(ids: &[i64]) -> (String, Vec<Value>) {
    (
        "SELECT c.finding, c.rank, c.path, c.suffix FROM finding_candidates AS c
             WHERE c.finding IN (SELECT value FROM json_each(?1))"
            .to_string(),
        vec![id_list(ids)],
    )
}

/// [`FindStatement::FindingClasses`]: the class keys of each finding `ids`
/// names, as the finding and the key.
pub(crate) fn compose_finding_classes(ids: &[i64]) -> (String, Vec<Value>) {
    (
        "SELECT k.finding, k.class_key FROM finding_classes AS k
             WHERE k.finding IN (SELECT value FROM json_each(?1))"
            .to_string(),
        vec![id_list(ids)],
    )
}

/// [`FindStatement::ClassHead`]: at most `rows` of `class`, each as its id and
/// its path, in the resolution ladder's order.
///
/// **A class is read as every read of a class reads it**: its bounded runs are
/// [`resolve::class_head_rows`], and a head of it is in [`resolve::ladder_order`].
pub(crate) fn compose_class_head(
    class: &TargetClass,
    rows: usize,
    all_admitting_one: bool,
) -> (String, Vec<Value>) {
    let single_run = all_admitting_one || class.target_segments() == 1;
    if class.is_rooted() {
        return resolve::class_head_rooted(class, rows, single_run);
    }
    if single_run {
        return resolve::class_head_single_run(class, rows);
    }
    let mut values = class.parameters();
    let limit = values.len() + 1;
    values.push(Value::Integer(
        i64::try_from(rows).expect("a row count fits i64"),
    ));
    (
        format!(
            "SELECT dr.id, dr.path {} {} LIMIT ?{limit}",
            resolve::class_head_rows(class, &format!("?{limit}")),
            resolve::ladder_order(class)
        ),
        values,
    )
}

/// [`FindStatement::ClassTotal`]: how many documents `class` holds.
pub(crate) fn compose_class_total(
    class: &TargetClass,
    all_admitting_one: bool,
) -> (String, Vec<Value>) {
    if all_admitting_one || class.target_segments() == 1 {
        return resolve::class_total_single_run(class);
    }
    (resolve::class_total(class), class.parameters())
}

/// One range of one suffix spelling's class, as
/// [`FindStatement::CandidateSuffixes`] reads it: the range's bounds in the key
/// comparison key space, how many segments the spelling spells, and the
/// spelling's exact keys — the lower bound of each of its ranges — which the
/// exact-path-first step reads ([`resolve::exact_first`]).
pub(crate) struct SpellingRange<'a> {
    pub(crate) lower: &'a str,
    pub(crate) upper: &'a str,
    pub(crate) segments: usize,
    pub(crate) exact_keys: &'a [&'a str],
}

/// [`FindStatement::CandidateSuffixes`]: for each of `ranges`, at most two
/// of the admitted documents in it, each as the range's index in `ranges`
/// and the document's id, in no order.
///
/// The ranges drive the statement — `CROSS JOIN` keeps them the outer loop.
/// Each range's class is read once, documents and files merged inside it,
/// and the at most two ids it keeps are gathered into one array the range's
/// row expands. Each admitting count opens one seek of the suffix comparison
/// key, cut at two documents in ladder order. The bounded heads are merged
/// and cut at two before their documents are emitted. A range costs at most
/// two members per admitting count, however large the class. Every class
/// range uses [`resolve::range_rows`], less the deeper members where a
/// document stands at one of the spelling's exact paths
/// ([`resolve::exact_first`]), an equality seek per exact key. Exact members
/// lead each run, so the cut at two keeps them.
pub(crate) fn compose_candidate_suffixes(
    ranges: ListedRanges,
    all_admitting_one: bool,
) -> (String, Vec<Value>) {
    let files = "json_array_length(json_extract(j.value, '$[3]')) = 1";
    let (class, exact_first) = if all_admitting_one {
        (
            resolve::range_rows_direct(
                SuffixKey::Comparison,
                (
                    "json_extract(j.value, '$[0]')",
                    "json_extract(j.value, '$[1]')",
                ),
                Some("2"),
                files,
            ),
            resolve::exact_first_single_run(
                "dr",
                SuffixKey::Comparison,
                "SELECT value FROM json_each(json_extract(j.value, '$[3]'))",
                files,
            ),
        )
    } else {
        (
            resolve::range_rows(
                SuffixKey::Comparison,
                (
                    "json_extract(j.value, '$[0]')",
                    "json_extract(j.value, '$[1]')",
                ),
                "json_extract(j.value, '$[2]')",
                Some("2"),
                files,
            ),
            resolve::exact_first(
                "dr",
                SuffixKey::Comparison,
                "SELECT value FROM json_each(json_extract(j.value, '$[3]'))",
                "json_extract(j.value, '$[2]')",
                files,
            ),
        )
    };
    (
        format!(
            "SELECT j.key, m.value FROM json_each(?1) AS j CROSS JOIN json_each((
                 SELECT json_group_array(dr.id) FROM ({class}) AS dr WHERE {exact_first}
             )) AS m"
        ),
        vec![Value::Text(ranges.into_text())],
    )
}

/// The ranges [`compose_candidate_suffixes`] reads, as the JSON list it binds:
/// each range `[lower, upper, segments, [exact keys]]`, in the text
/// [`canonical_json`] writes for the same list.
///
/// Written one range at a time rather than built as a [`FrontmatterValue`]
/// tree. The ranges are every spelling of every candidate a find page's links
/// name, so a tree of them, or the classes they are read from held all at
/// once beside it, would be the largest thing a page of rows that carry
/// links holds. The text is all that is kept.
pub(crate) struct ListedRanges {
    listed: String,
}

impl ListedRanges {
    /// A list holding no range.
    pub(crate) fn new() -> Self {
        ListedRanges {
            listed: String::from("["),
        }
    }

    /// `range` written at the end of the list, its index in the list the
    /// one the statement answers it by.
    pub(crate) fn push(&mut self, range: &SpellingRange<'_>) {
        let listed = &mut self.listed;
        if listed.len() > 1 {
            listed.push(',');
        }
        listed.push('[');
        write_string(range.lower, listed);
        listed.push(',');
        write_string(range.upper, listed);
        listed.push(',');
        listed.push_str(&range.segments.to_string());
        listed.push_str(",[");
        for (at, key) in range.exact_keys.iter().enumerate() {
            if at > 0 {
                listed.push(',');
            }
            write_string(key, listed);
        }
        listed.push_str("]]");
    }

    /// The list's text.
    fn into_text(mut self) -> String {
        self.listed.push(']');
        self.listed
    }
}

/// [`FindStatement::LinkTargets`]: for each link `links` names that names a
/// document, at most `head` of the documents it names, in the resolution
/// ladder's order, each as the link's id, the document's id and path, and how
/// many documents the link names.
///
/// **Each distinct key is read once**, however many of the links carry it:
/// `keyed` is the page's keys, each once, and `reached` the documents each
/// reaches — a suffix key's bounded head through [`resolve::link_key_rows`],
/// a path key's documents through [`resolve::link_key_path`] — so links
/// sharing a key share its read. Each key's total sums its admitted runs
/// separately from its bounded head. Each link's head merges its keys' heads
/// in the ladder's order: the probed key, then the path. Its total sums
/// their disjoint counts. A path key's rows share one comparison key, so
/// their original path spellings break ties, independently of filesystem
/// case behavior.
///
/// **A key's class is read once.** [`resolve::link_key_rows`] already merges
/// `documents` and `vault_files` under one cut, so a suffix key's class is
/// gathered into one JSON array of its rows (`json_group_array` inside the
/// `json_each` argument, which may name the key's row) and expanded; an outer
/// `UNION ALL` over the two tables would evaluate the class once per table.
/// The rows carry their own id, path and rung, so no table is joined back. A
/// path key reads each table's documents at its path, and no class.
///
/// **The exact path comes first** ([`resolve::exact_first`]): a class row is
/// exact where its suffix key is the key that reached it, and where any of a
/// link's rows is exact, the link keeps those alone, its total their count
/// ([`resolve::exact_count`]). Exact members lead each key's runs, so every
/// one its bounded head can hold is read. A path key's rows are none of them
/// exact, and a link holds path keys or suffix keys, never both.
pub(crate) fn compose_link_targets(
    links: &[i64],
    head: usize,
    all_admitting_one: bool,
) -> (String, Vec<Value>) {
    let key = SuffixKey::Comparison;
    let link_key = resolve::link_key_column(key);
    let (class, total, exact) = if all_admitting_one {
        (
            resolve::link_key_rows_direct(key, "keyed.key", Some("?2"), "keyed.files"),
            resolve::link_key_total_direct(key, "keyed.key", "keyed.files"),
            resolve::exact_count_single_run(key, "keyed.key", "keyed.files"),
        )
    } else {
        (
            resolve::link_key_rows(
                key,
                "keyed.key",
                "keyed.segments",
                Some("?2"),
                "keyed.files",
            ),
            resolve::link_key_total(key, "keyed.key", "keyed.segments", "keyed.files"),
            resolve::exact_count(key, "keyed.key", "keyed.segments", "keyed.files"),
        )
    };
    let ladder = resolve::ladder("reached.rung", "reached.path");
    let path_total = resolve::CANDIDATES
        .map(|candidates| {
            let table = candidates.table;
            let dp = candidates.alias("p");
            let path = resolve::link_key_path(&dp, key, "keyed.key");
            format!("(SELECT COUNT(*) FROM {table} AS {dp} WHERE {path})")
        })
        .join(" + ");
    let rung = key.column();
    let paths = resolve::CANDIDATES
        .map(|candidates| {
            let table = candidates.table;
            let dc = candidates.alias("c");
            let dp = candidates.alias("p");
            let path = resolve::link_key_path(&dp, key, "keyed.key");
            format!(
                "SELECT keyed.key, keyed.files, {dc}.id, {dc}.path, keyed.key, 0
         FROM keyed CROSS JOIN {table} AS {dc}
         WHERE keyed.segments IS NULL AND {dc}.id IN (
             SELECT {dp}.id FROM {table} AS {dp} WHERE {path} ORDER BY {dp}.path LIMIT ?2)"
            )
        })
        .join(" UNION ALL ");
    // A suffix key's merged class is read once into one array of its rows,
    // which the key's row expands; a path key reads no class.
    let reached = format!(
        "SELECT keyed.key, keyed.files, json_extract(m.value, '$[0]'),
                json_extract(m.value, '$[1]'), json_extract(m.value, '$[2]'),
                json_extract(m.value, '$[2]') = keyed.key
         FROM keyed CROSS JOIN json_each(CASE WHEN keyed.segments IS NOT NULL THEN (
             SELECT json_group_array(json_array(c.id, c.path, c.{rung})) FROM ({class}) AS c
         ) END) AS m
         UNION ALL {paths}"
    );
    (
        format!(
            "WITH page(link) AS (SELECT value FROM json_each(?1)),
             keyed(key, segments, files) AS MATERIALIZED (
                 SELECT DISTINCT lk.{link_key}, lk.segments,
                     lk.segments IS NULL OR NOT EXISTS (SELECT 1 FROM link_keys AS lx
                         WHERE lx.link = lk.link AND lx.key <> lk.key)
                 FROM page CROSS JOIN link_keys AS lk WHERE lk.link = page.link),
             totals(key, files, total, exact) AS MATERIALIZED (
                 SELECT keyed.key, keyed.files,
                     CASE WHEN keyed.segments IS NOT NULL THEN ({total})
                         ELSE ({path_total}) END,
                     CASE WHEN keyed.segments IS NOT NULL THEN ({exact}) ELSE 0 END
                 FROM keyed),
             reached(key, files, id, path, rung, exact) AS MATERIALIZED (
                 {reached}),
             linked(link, id, path, rung, exact, preferred) AS (
                 SELECT lr.link, reached.id, reached.path, reached.rung, reached.exact,
                        MAX(reached.exact) OVER (PARTITION BY lr.link)
                 FROM page CROSS JOIN link_keys AS lr CROSS JOIN reached
                 WHERE lr.link = page.link AND reached.key = lr.{link_key}
                   AND reached.files = (lr.segments IS NULL OR NOT EXISTS (
                       SELECT 1 FROM link_keys AS lx WHERE lx.link = lr.link AND lx.key <> lr.key))),
             ranked(link, id, path, place, total) AS (
                 SELECT reached.link, reached.id, reached.path,
                        ROW_NUMBER() OVER (PARTITION BY reached.link ORDER BY {ladder}),
                        (SELECT CASE WHEN SUM(t.exact) > 0 THEN SUM(t.exact) ELSE SUM(t.total) END
                         FROM link_keys AS lt CROSS JOIN totals AS t
                         WHERE lt.link = reached.link AND t.key = lt.{link_key}
                           AND t.files = (lt.segments IS NULL OR NOT EXISTS (
                               SELECT 1 FROM link_keys AS lx WHERE lx.link = lt.link AND lx.key <> lt.key)))
                 FROM linked AS reached WHERE reached.exact = reached.preferred)
             SELECT link, id, path, total FROM ranked WHERE place <= ?2
             ORDER BY link, place"
        ),
        vec![
            id_list(links),
            Value::Integer(i64::try_from(head).expect("a head fits i64")),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::{ListedRanges, SpellingRange};
    use crate::json::{FrontmatterValue, canonical_json};

    /// **The ranges are listed in the text the canonical writer writes.** The
    /// list is written one range at a time, and what it binds is the text a
    /// tree of the same ranges writes, escapes included.
    #[test]
    fn listed_ranges_are_the_canonical_json_of_the_same_list() {
        let ranges = [
            SpellingRange {
                lower: "hub/",
                upper: "hub0",
                segments: 1,
                exact_keys: &["hub/", "hub.md/"],
            },
            SpellingRange {
                lower: "a \"quoted\" \\ name\t/",
                upper: "a \"quoted\" \\ name\t0",
                segments: 2,
                exact_keys: &["\u{1}/"],
            },
            SpellingRange {
                lower: "été/",
                upper: "été0",
                segments: 12,
                exact_keys: &[],
            },
        ];
        let mut listed = ListedRanges::new();
        for range in &ranges {
            listed.push(range);
        }
        let tree = FrontmatterValue::Sequence(
            ranges
                .iter()
                .map(|range| {
                    FrontmatterValue::Sequence(vec![
                        FrontmatterValue::String(range.lower.to_string()),
                        FrontmatterValue::String(range.upper.to_string()),
                        FrontmatterValue::Int(range.segments as i64),
                        FrontmatterValue::Sequence(
                            range
                                .exact_keys
                                .iter()
                                .map(|key| FrontmatterValue::String((*key).to_string()))
                                .collect(),
                        ),
                    ])
                })
                .collect(),
        );
        assert_eq!(
            listed.into_text(),
            canonical_json(&tree).expect("a shallow list")
        );
        assert_eq!(ListedRanges::new().into_text(), "[]");
    }
}
