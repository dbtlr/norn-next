//! What every read builder shares: the refusal a builder answers with instead
//! of a page, the statements a read runs and records, the reading a cursor is
//! judged against, the one path order every answer stands in, the one
//! compilation of a conjunction, the filters it spells, the advisories its
//! applied parts earn, the one walk of the keys documents carry, and the one
//! keyset page a builder reads section after section.
//!
//! A read builder is inherent methods on [`Snapshot`], so every statement it
//! runs reads the one instant the snapshot was established at and is counted
//! on the snapshot's own statement counter. **A builder states only what is
//! its own**: the statements it names, the sections a page of it reads and in
//! which order, and what a row of it is. Everything else is here, so two
//! builders never grow two answers to one question — a part of a conjunction
//! means one thing to every verb, a cursor's reading is judged one way, and a
//! page stops, and says a next page exists, one way.
//!
//! **A builder's plans are of the statements it ran.** Every statement a read
//! runs goes through [`Snapshot::run_statement`], which records the
//! statement's name, its filters, its text and its bound values in the order
//! it ran them, and prepares the text it recorded; [`Snapshot::explained`]
//! explains that record, so a plan is never of a second spelling of a
//! statement, and a section a page never reached is never explained.

mod advisory;
mod answer_order;
mod conjunction;
mod day;
mod drive;
mod filter;
mod finding;
mod glob;
mod keys;
mod naming;
mod page;
pub(crate) use page::KeysetPage;
mod reading;
mod run;
mod stems;
mod suggest;
pub use stems::{SimilarStems, SimilarStemsPlan, SimilarStemsWork, StemCandidate, StemMatches};

use norn_wire::{
    AnswerShape, CandidateHead, CollectionSelector, Cursor, CursorOrderChanged, Direction,
    GroupKey, Hint, MAX_SECTIONS, MAX_TARGETS, OrderPair, PagedRows, RequestPart, ResolutionTarget,
    Rung, RungSet, Sort, SortKey,
};

use crate::count::CountStatement;
use crate::describe::DescribeStatement;
use crate::error::StoreError;
use crate::find::FindStatement;
use crate::get::GetStatement;
use crate::request::MAX_PAGE;
use crate::search::SearchStatement;
#[cfg(doc)]
use crate::store::Snapshot;
use crate::validate::ValidateStatement;

pub(crate) use advisory::{Compared, DateComparison};
pub(crate) use answer_order::{AnswerSeek, Term, answer_ordering, answer_place, answer_range};
pub(crate) use conjunction::{Conjunction, KeyPlace, Part, Report, ResolvesPart, predicate_key};
pub use drive::MATCHED_DRIVE_FACTOR;
pub(crate) use drive::{Driver, Paged, Settled};
pub(crate) use filter::{
    Binder, Filter, PathPart, Reach, fields_known, fields_known_on, listed, shows_held,
};
pub use filter::{MERGED_SOURCE_VALUES, NULL_SKIP_CEILING, READ_FILTERS, ReadFilter};
pub use finding::FindingLink;
pub(crate) use finding::{
    FINDING_LINK_COLUMNS, FINDING_ROW_COLUMNS, FindingBase, cursor_position, finding_base,
    linked_finding_base, projected_findings,
};
pub(crate) use keys::key_walk;
pub(crate) use naming::{Naming, SuffixSpellings, wire_path};
pub(crate) use run::{Lookups, Ran, StatementFailure, Stepped, StreamFailure};

/// Register every function a read builder's statements call on a read
/// connection.
pub(crate) fn register_functions(
    connection: &norn_db::rusqlite::Connection,
) -> Result<(), StoreError> {
    glob::register_functions(connection)?;
    day::register_function(connection)
}

/// How many rows a page holds when a request names no bound.
///
/// The store's default. A handler may narrow it by naming a bound of its own;
/// a bound outside `1..=`[`MAX_PAGE`] is refused
/// ([`PageRefusal::OutOfBound`]), never clamped.
pub const DEFAULT_PAGE: usize = 100;

/// The most values one membership part may name.
///
/// Every value is bound into the part's one statement, so the ceiling is what
/// bounds that statement's text and its parameters. A part naming more is
/// refused ([`PageRefusal::OutOfBound`]), and one naming none
/// ([`PageRefusal::EmptyMembership`]).
pub const IN_VALUES_CEILING: usize = 256;

/// A count a request names that the store holds to a range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReadBound {
    /// The rows a page holds: `1..=`[`MAX_PAGE`].
    PageRows,
    /// The values the membership part on `key` names: at most
    /// [`IN_VALUES_CEILING`]. A part naming none is refused as
    /// [`PageRefusal::EmptyMembership`].
    MembershipValues { key: String },
    /// The groups a count summary answers in all, `limit` of each of its
    /// `keys` distinct keys: `1..=`[`MAX_PAGE`], so a summary holds no more
    /// groups than a page of tallies does. One naming no key is refused as
    /// [`PageRefusal::EmptySummary`].
    SummaryGroups { keys: usize, limit: usize },
    /// The targets a get lists: `1..=`[`MAX_TARGETS`].
    Targets,
    /// The sections a get names: at most [`MAX_SECTIONS`].
    Sections,
}

impl ReadBound {
    /// The most the count may be.
    pub const fn ceiling(&self) -> usize {
        match self {
            ReadBound::PageRows | ReadBound::SummaryGroups { .. } => MAX_PAGE,
            ReadBound::MembershipValues { .. } => IN_VALUES_CEILING,
            ReadBound::Targets => MAX_TARGETS,
            ReadBound::Sections => MAX_SECTIONS,
        }
    }
}

/// Which of a field's two orders a sort or a bound compares under.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldOrder {
    /// The canonical text's bytewise order.
    Raw,
    /// The declared type's order, over the typed sort key the schema pinned.
    Typed,
}

impl FieldOrder {
    /// The column this order compares.
    pub(crate) fn column(self) -> &'static str {
        match self {
            FieldOrder::Raw => "raw",
            FieldOrder::Typed => "typed",
        }
    }

    /// The column marking a document's least value under this order.
    pub(crate) fn marker(self) -> &'static str {
        match self {
            FieldOrder::Raw => "least_raw",
            FieldOrder::Typed => "least_typed",
        }
    }
}

/// The text a partial match compares: a value's own, or a link's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartialText {
    /// The canonical text, as written, whatever type the key is declared.
    Written,
    /// The comparison key of a value under a key declared `link`, which drops
    /// its display text; a value that is no link has none, and never matches.
    Link,
}

impl PartialText {
    /// Every text a partial match compares: the forms its bar probes.
    pub const ALL: [PartialText; 2] = [PartialText::Written, PartialText::Link];

    /// The column holding this text.
    pub(crate) fn column(self) -> &'static str {
        match self {
            PartialText::Written => "raw",
            PartialText::Link => "folded",
        }
    }
}

/// How an equality, an inequality or a membership part reads a key's values:
/// the column it compares a value in, and whether the key's declared shape
/// decides which of the values the key holds are its values.
///
/// **One reading, the schema rules' selectors'.** A tag key compares under
/// the tag fold, a link key by the link with its alias dropped, a key with a
/// typed order by its typed value, and any other key as written; and a value
/// standing in a container the key's declared shape does not name — a list
/// under a key declared single, one value under a key declared a list, a map
/// under either — is no value of the key's, as a value failing its declared
/// type has no typed value to compare.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldMatch {
    /// The column a value is compared in.
    pub column: MatchedColumn,
    /// Whether the key declares a shape, so a value counts only where its
    /// key's presence row names the container that shape holds.
    pub shaped: bool,
}

/// The column an equality, an inequality or a membership part compares a
/// value in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MatchedColumn {
    /// The canonical text, as written.
    Raw,
    /// The declared type's typed sort key.
    Typed,
    /// What a folding key's value is compared by: the tag a tag key's value
    /// names under the tag fold, its `#` marker dropped, or the link a link
    /// key's value is, its alias dropped. Where the key's declaration also
    /// carries a typed order — the tag carrier declared with one — a value
    /// counts only where it reads as that type too.
    Folded,
}

impl FieldMatch {
    /// The reading of a key with no typed order, no tag fold and no declared
    /// shape: its raw text, as written.
    pub const RAW: FieldMatch = FieldMatch {
        column: MatchedColumn::Raw,
        shaped: false,
    };

    /// Every reading a part can take, unshaped then shaped, each column in
    /// declaration order: the forms an equality part's bar probes.
    pub const ALL: [FieldMatch; 6] = [
        FieldMatch::RAW,
        FieldMatch {
            column: MatchedColumn::Typed,
            shaped: false,
        },
        FieldMatch {
            column: MatchedColumn::Folded,
            shaped: false,
        },
        FieldMatch {
            column: MatchedColumn::Raw,
            shaped: true,
        },
        FieldMatch {
            column: MatchedColumn::Typed,
            shaped: true,
        },
        FieldMatch {
            column: MatchedColumn::Folded,
            shaped: true,
        },
    ];

    /// The column this reading compares.
    pub(crate) fn column(self) -> &'static str {
        match self.column {
            MatchedColumn::Raw => "raw",
            MatchedColumn::Typed => "typed",
            MatchedColumn::Folded => "folded",
        }
    }
}

/// A statement a read builder ran, named by the builder that names it.
///
/// A read compiles its conjunction through probes the find builder names, and
/// reads finding rows and hydrates document rows through statements the find
/// builder names, so a count, a validate, a
/// describe, a search and a get run find's statements beside their own; the
/// record of what a read ran holds any of them, and each builder's enumeration
/// stays its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadStatement {
    /// A bounded cap+1 probe of one query trigram's postings.
    StemRarity,
    /// The selected trigram's postings, joined to document paths.
    StemPostings,
    /// A statement the repair advisory field reads name.
    RepairAdvisory(crate::RepairAdvisoryStatement),
    /// One tied candidate's document id at its exact indexed path.
    CandidateDocument,
    /// A statement [`FindStatement`] names.
    Find(FindStatement),
    /// A statement [`CountStatement`] names.
    Count(CountStatement),
    /// A statement on the disposable retained-tally relation.
    CountResult(crate::count::CountResultStatement),
    /// A statement [`ValidateStatement`] names.
    Validate(ValidateStatement),
    /// A statement [`DescribeStatement`] names.
    Describe(DescribeStatement),
    /// A statement [`SearchStatement`] names.
    Search(SearchStatement),
    /// A statement [`GetStatement`] names.
    Get(GetStatement),
    /// A statement [`crate::ResolutionStatement`] names: one the resolution
    /// change set runs on a snapshot, shared with the changeset's link-health
    /// re-decision.
    Resolution(crate::ResolutionStatement),
    /// A statement [`crate::HeldLinksStatement`] names: the links one
    /// document holds, read without its body.
    HeldLinks(crate::HeldLinksStatement),
    /// A statement [`crate::MovedStatement`] names for move-following.
    Moved(crate::MovedStatement),
    /// A statement [`crate::HeldFrontmatterStatement`] names: the frontmatter
    /// one document holds, read without its body.
    HeldFrontmatter(crate::HeldFrontmatterStatement),
    /// The documents one filename stem names, sought by their suffix key.
    DocumentsNamed,
}

impl From<SearchStatement> for ReadStatement {
    fn from(statement: SearchStatement) -> Self {
        ReadStatement::Search(statement)
    }
}

impl From<DescribeStatement> for ReadStatement {
    fn from(statement: DescribeStatement) -> Self {
        ReadStatement::Describe(statement)
    }
}

impl From<GetStatement> for ReadStatement {
    fn from(statement: GetStatement) -> Self {
        ReadStatement::Get(statement)
    }
}

impl From<ValidateStatement> for ReadStatement {
    fn from(statement: ValidateStatement) -> Self {
        ReadStatement::Validate(statement)
    }
}

impl From<FindStatement> for ReadStatement {
    fn from(statement: FindStatement) -> Self {
        ReadStatement::Find(statement)
    }
}

impl From<CountStatement> for ReadStatement {
    fn from(statement: CountStatement) -> Self {
        ReadStatement::Count(statement)
    }
}

/// A target that names more than one document, as a refusal carries it.
///
/// The same bounded head and the same hint a finding over the class carries,
/// so a refusal and a finding say one thing. It maps one-to-one, field for
/// field, onto the wire's `vault/ambiguous-target` detail
/// ([`norn_wire::ErrorDetail::AmbiguousTarget`]); the store keeps its own
/// type because a refusal is typed by what it refuses and the wire detail is
/// one variant of every detail an error carries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetAmbiguity {
    /// The target as the request named it, anchor included.
    pub target: ResolutionTarget,
    /// The first of the documents it names in the resolution ladder's order,
    /// at most [`crate::CANDIDATE_HEAD`], each named by its minimal
    /// disambiguating suffix, with how many there were.
    pub head: CandidateHead,
    /// The target whose `find` resolves every one of them: the target's
    /// address, anchor left off.
    pub hint: Hint,
}

/// Why a read builder answered no page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PageRefusal {
    /// The retained count result is gone or its absolute lifetime ended.
    CountCursorExpired,
    /// Result coordination is occupied; retry the same request.
    CountResultBusy,
    /// SQLite cannot distinguish its allocated-page cap from filesystem exhaustion.
    CountResultStorageFull,
    /// Retained results cannot admit another population within their bounds.
    CountResultCapacity { retry_after_millis: Option<u64> },
    /// An explicit disk quota cannot hold this result even without other results.
    CountResultTooLarge { max_bytes: u64 },
    /// Disposable result storage failed; the source store is not damaged.
    CountResultFailed { message: String },
    /// A value a comparing part names — an equality, an inequality, a
    /// membership or a `before`/`after` bound — on a key declared with a typed
    /// order does not read as that type, so it names no place in the key's
    /// order; or a partial match names no text, or on a key declared `link` one
    /// that stands in no link.
    UnreadableBound { key: String, value: String },
    /// The declaration the request was compiled under was read from a schema
    /// other than the one the snapshot pins, so its typed orders are not the
    /// ones the typed column holds, and the facets it declares are not the
    /// pinned schema's. Each fingerprint is `None` for no schema.
    DeclarationNotPinned {
        declared_under: Option<String>,
        pinned: Option<String>,
    },
    /// The cursor is not a position in the order the request reads: it was
    /// minted under a schema fingerprint the snapshot no longer reads, or in
    /// another order than the request's.
    OrderChanged(CursorOrderChanged),
    /// The cursor names no position among the rows the request pages.
    /// `cursor` is the rows its key names a position among, and `paged` the
    /// rows the request pages. The two differ where the cursor is another
    /// kind of row's, or another collection of a document's; they are equal
    /// where the cursor's key is the paged rows' kind and names no position
    /// among them: a tally's of another width than its own grouping or with a
    /// member naming no place in its key's order, a path order's carrying a
    /// sort value, a hit's, a facet's, a finding's or an ordinal's carrying a
    /// schema fingerprint, which no page of those rows mints, or one whose
    /// position is past what the store counts.
    CursorNotTaken { cursor: PagedRows, paged: PagedRows },
    /// The cursor continues a count grouped by the keys `minted`, in that
    /// order, and the request groups by `asked`: its tuple is a position among
    /// the other grouping's tallies, so a page read from it would leave groups
    /// out.
    CursorOtherGrouping {
        minted: Vec<GroupKey>,
        asked: Vec<GroupKey>,
    },
    /// The cursor continues a page of one collection of the document at
    /// `minted`, and the request pages the same collection, whose rows are
    /// `paged`, of the document at `asked`.
    CursorOtherDocument {
        paged: PagedRows,
        minted: String,
        asked: String,
    },
    /// The request answers a summary and carries a cursor. A summary is one
    /// answer and is not paged, so no cursor names a position it continues
    /// from.
    SummaryNotPaged,
    /// The request answers a count's summary and names no key to break the
    /// matches down by. The total alone is the count grouped by nothing.
    EmptySummary,
    /// A membership part on `key` names no value, so no document can satisfy
    /// it. The wire refuses one on read; this is the refusal of one built
    /// in-process.
    EmptyMembership { key: String },
    /// A count the request names is outside the range `bound` holds it to:
    /// `given` rows for a page, `given` values for the membership part on the
    /// key the bound names, `given` groups over a summary's keys, or `given`
    /// targets or sections of a get.
    OutOfBound { bound: ReadBound, given: usize },
    /// The request carries a part this build of the store does not know:
    /// `part` is [`RequestPart::Unknown`], naming it in words.
    UnknownPart { part: RequestPart },
    /// The target names more than one document.
    AmbiguousTarget(Box<TargetAmbiguity>),
    /// The target names no document.
    UnknownTarget { target: ResolutionTarget },
    /// The request selects the findings citing `rule`, and the declaration it
    /// was compiled under declares no rule of that name: no finding can cite
    /// it, and an empty answer would say it holds everywhere.
    UnknownRule { rule: String },
    /// The request selects the findings about the frontmatter field `field`,
    /// and it is outside the field universe: the declaration names it nowhere
    /// and no document carries it. No finding is about it, and an empty answer
    /// would say it is clean. `did_you_mean` holds the known fields near it.
    UnknownField {
        field: String,
        did_you_mean: Vec<String>,
    },
    /// The request selects the findings about a link written to `target`, and
    /// that text names no link.
    UnreadableTarget { target: String },
    /// The request carries `part`, which the answer it asks for — `answer` —
    /// does not take: an anchor or a column on a collection page, a column on
    /// a section or a block, a cursor or a limit on anything but a collection
    /// page, a collection beside a list of targets, or `sections` beside an
    /// anchored target or a collection.
    PartNotTaken {
        part: RequestPart,
        answer: AnswerShape,
    },
    /// The store refused a statement: its file, its driver or its environment
    /// refused, and the error is the store's own account. A
    /// [`StoreError::Damaged`] is the store's derived data being damaged, which
    /// the host answers as an entry untrusted while it discards and rebuilds
    /// that data; every other store error is filed as a failed read.
    Store(StoreError),
}

impl std::fmt::Display for PageRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PageRefusal::CountResultBusy => formatter.write_str("grouped-count results are busy; retry the request"),
            PageRefusal::CountCursorExpired => formatter.write_str("the grouped-count cursor expired; restart the count"),
            PageRefusal::CountResultCapacity { .. } => formatter.write_str("grouped-count result capacity is occupied; retry this continuation after capacity becomes available"),
            PageRefusal::CountResultTooLarge { max_bytes } => write!(formatter, "grouped-count result exceeds its configured {max_bytes}-byte quota; increase the quota rather than restarting"),
            PageRefusal::CountResultStorageFull => write!(formatter, "temporary count storage is full; free filesystem space or adjust any configured retention quota, then retry this continuation"),
            PageRefusal::CountResultFailed { message } => write!(formatter, "the grouped-count result failed: {message}; check temporary storage and process resource availability, then retry this continuation"),
            PageRefusal::UnreadableBound { key, value } => write!(
                formatter,
                "`{value}` does not read as the type `{key}` is declared with"
            ),
            PageRefusal::DeclarationNotPinned {
                declared_under,
                pinned,
            } => write!(
                formatter,
                "the declaration was read from {}, and the snapshot pins {}",
                schema_named(declared_under.as_deref()),
                schema_named(pinned.as_deref())
            ),
            PageRefusal::OrderChanged(changed) => order_change_told(changed, formatter),
            PageRefusal::CursorNotTaken { cursor, paged } if cursor == paged => write!(
                formatter,
                "the cursor names no position among {} the request pages",
                rows_named(*paged)
            ),
            PageRefusal::CursorNotTaken { cursor, paged } => write!(
                formatter,
                "the cursor names a position among {}, and the request pages {}",
                rows_named(*cursor),
                rows_named(*paged)
            ),
            PageRefusal::CursorOtherGrouping { minted, asked } => write!(
                formatter,
                "the cursor continues a count grouped by {}, and the request groups by {}; {RESTART}",
                grouping_named(minted),
                grouping_named(asked)
            ),
            PageRefusal::CursorOtherDocument { minted, asked, .. } => write!(
                formatter,
                "the cursor continues a page of `{minted}`, and the request pages `{asked}`; {RESTART}"
            ),
            PageRefusal::SummaryNotPaged => {
                formatter.write_str("a summary is not paged, so it continues no cursor")
            }
            PageRefusal::EmptySummary => formatter.write_str(
                "a count summary breaks the matches down by the fields it names, and none was \
                 named; name fields to group by, or count without a summary for the total alone",
            ),
            PageRefusal::EmptyMembership { key } => {
                write!(formatter, "the membership part on `{key}` names no value")
            }
            PageRefusal::OutOfBound { bound, given } => match bound {
                ReadBound::PageRows => write!(
                    formatter,
                    "a page holds 1 to {} rows, and {given} were asked for",
                    bound.ceiling()
                ),
                ReadBound::MembershipValues { key } => write!(
                    formatter,
                    "a membership part names at most {} values, and the part on `{key}` named {given}",
                    bound.ceiling()
                ),
                ReadBound::SummaryGroups { limit: 0, .. } => formatter
                    .write_str("a count summary shows at least 1 group of each key, and 0 were asked for"),
                ReadBound::SummaryGroups { keys, limit } => write!(
                    formatter,
                    "a count summary shows at most {} groups in all, and {limit} of each of {keys} \
                     keys is {given}; ask for fewer groups or name fewer keys",
                    bound.ceiling()
                ),
                ReadBound::Targets => write!(
                    formatter,
                    "a get lists 1 to {} targets, and {given} were named",
                    bound.ceiling()
                ),
                ReadBound::Sections => write!(
                    formatter,
                    "a get names at most {} sections, and {given} were named",
                    bound.ceiling()
                ),
            },
            PageRefusal::UnknownPart { part } => {
                write!(formatter, "this store does not know {}", part_named(part))
            }
            PageRefusal::AmbiguousTarget(ambiguity) => write!(
                formatter,
                "`{}` names {} documents, and this read answers about one",
                ambiguity.target,
                ambiguity.head.total()
            ),
            PageRefusal::UnknownTarget { target } => {
                write!(formatter, "`{target}` names no document")
            }
            PageRefusal::UnknownRule { rule } => {
                write!(formatter, "the vault's schema declares no rule `{rule}`")
            }
            PageRefusal::UnknownField {
                field,
                did_you_mean,
            } => {
                write!(
                    formatter,
                    "the vault knows no field `{field}`: its schema does not name it and no \
                     document carries it"
                )?;
                match did_you_mean.as_slice() {
                    [] => Ok(()),
                    near => write!(formatter, "; did you mean `{}`?", near.join("` or `")),
                }
            }
            PageRefusal::UnreadableTarget { target } => write!(
                formatter,
                "`{target}` names no link; write a target as `note`, `note#Heading` or \
                 `[[note]]`"
            ),
            PageRefusal::PartNotTaken { part, answer } => write!(
                formatter,
                "{} takes no {}",
                answer_named(*answer),
                part_noun(part)
            ),
            PageRefusal::Store(problem) => problem.fmt(formatter),
        }
    }
}

impl std::error::Error for PageRefusal {}

impl PageRefusal {
    /// The refusal of `cursor` on a request paging `paged`: the rows its key
    /// names a position among, and the rows the request pages.
    pub(crate) const fn cursor_not_taken(cursor: &Cursor, paged: PagedRows) -> Self {
        PageRefusal::CursorNotTaken {
            cursor: cursor.key().rows(),
            paged,
        }
    }
}

/// How a caller goes on from a cursor another request minted.
const RESTART: &str = "retry without the cursor to start again at the first page";

/// An ordered grouping as a refusal names it. A field is told from the tags,
/// whatever it is called.
fn grouping_named(by: &[GroupKey]) -> String {
    let keys: Vec<String> = by
        .iter()
        .map(|key| match key {
            GroupKey::Field { key, .. } => format!("the field `{key}`"),
            GroupKey::Tag { .. } => "tags".to_string(),
            _ => "another key".to_string(),
        })
        .collect();
    if keys.is_empty() {
        "nothing".to_string()
    } else {
        keys.join(", then ")
    }
}

/// Rows as a refusal names them, in the plural.
fn rows_named(rows: PagedRows) -> String {
    match rows {
        PagedRows::Document => "documents".to_string(),
        PagedRows::Hit => "hits".to_string(),
        PagedRows::Tally => "tallies".to_string(),
        PagedRows::Finding => "findings".to_string(),
        PagedRows::DocumentFinding => "one document's findings".to_string(),
        PagedRows::Facet => "facets".to_string(),
        PagedRows::RepairDocument => "a repair's documents".to_string(),
        PagedRows::AuditEntry => "an audit history's entries".to_string(),
        PagedRows::Collection { of } => format!("a document's {}", collection_named(of)),
        _ => "rows".to_string(),
    }
}

/// A part of a request as a refusal names it on its own: with its article,
/// `an anchor`, or in the words a part this build does not know is named in.
fn part_named(part: &RequestPart) -> &str {
    match part {
        RequestPart::Anchor => "an anchor",
        RequestPart::Column => "a column",
        RequestPart::Cursor => "a cursor",
        RequestPart::Limit => "a limit",
        RequestPart::Collection => "a collection",
        RequestPart::Section => "a named section",
        RequestPart::Unknown { name, .. } => name,
        _ => "a part",
    }
}

/// A part of a request as a refusal that negates it names it: the noun
/// alone, `a section takes no anchor`.
fn part_noun(part: &RequestPart) -> &str {
    match part {
        RequestPart::Anchor => "anchor",
        RequestPart::Column => "column",
        RequestPart::Cursor => "cursor",
        RequestPart::Limit => "limit",
        RequestPart::Collection => "collection",
        RequestPart::Section => "named section",
        RequestPart::Unknown { name, .. } => name,
        _ => "part",
    }
}

/// An answer shape as a refusal names it, with its article.
fn answer_named(answer: AnswerShape) -> &'static str {
    match answer {
        AnswerShape::CollectionPage => "a collection page",
        AnswerShape::Record => "a record",
        AnswerShape::Section => "a section",
        AnswerShape::Block => "a block",
        AnswerShape::Summary => "a summary",
        AnswerShape::Source => "a whole document",
        AnswerShape::Targets => "a list of targets",
        _ => "this answer",
    }
}

/// A collection as a refusal names it.
fn collection_named(selector: CollectionSelector) -> &'static str {
    match selector {
        CollectionSelector::Links => "links",
        CollectionSelector::Headings => "headings",
        CollectionSelector::Blocks => "block identifiers",
        CollectionSelector::Tags => "tags",
        CollectionSelector::Findings => "findings",
        _ => "collection",
    }
}

/// An order change as a refusal tells it: the two document orders or the two
/// ladders where they differ, else the two fingerprints, which differ wherever
/// the orders do not.
fn order_change_told(
    changed: &CursorOrderChanged,
    formatter: &mut std::fmt::Formatter<'_>,
) -> std::fmt::Result {
    match changed.orders.as_deref() {
        Some(OrderPair::Document {
            cursor, request, ..
        }) if cursor != request => write!(
            formatter,
            "the cursor was minted in {}, and the request reads {}",
            order_named(cursor),
            order_named(request)
        ),
        Some(OrderPair::Hit {
            cursor, request, ..
        }) if cursor != request => write!(
            formatter,
            "the cursor was ranked by {}, and the request ranks by {}",
            ladder_named(cursor),
            ladder_named(request)
        ),
        _ => write!(
            formatter,
            "the cursor was minted in an order under {}, and the request reads one under {}",
            schema_named(changed.minted_under.as_deref()),
            schema_named(changed.current.as_deref())
        ),
    }
}

/// A document order as a refusal names it: the quoted key or "the path", then
/// the direction.
fn order_named(order: &Sort) -> String {
    let key = match &order.key {
        SortKey::Field { key, .. } => format!("`{key}`"),
        SortKey::Path { .. } => "the path".to_string(),
        _ => "an order".to_string(),
    };
    let direction = match order.direction {
        Direction::Ascending => "ascending",
        Direction::Descending => "descending",
        _ => "in another direction",
    };
    format!("{key} {direction}")
}

/// A ladder as a refusal names it: its rungs in ladder order, as the wire
/// spells each.
fn ladder_named(ladder: &RungSet) -> String {
    let rungs: Vec<&str> = ladder
        .rungs()
        .iter()
        .map(|rung| match rung {
            Rung::Lexical => "lexical",
            Rung::Vector => "vector",
            Rung::Expansion => "expansion",
            Rung::Rerank => "rerank",
            _ => "another rung",
        })
        .collect();
    format!("the ladder [{}]", rungs.join(", "))
}

/// A schema fingerprint as a refusal names it: quoted, or "no schema".
fn schema_named(fingerprint: Option<&str>) -> String {
    fingerprint.map_or_else(
        || "no schema".to_string(),
        |named| format!("the schema `{named}`"),
    )
}

impl From<StoreError> for PageRefusal {
    fn from(problem: StoreError) -> Self {
        PageRefusal::Store(problem)
    }
}

/// The page bound a request names, or [`DEFAULT_PAGE`] where it names none;
/// a bound outside `1..=`[`MAX_PAGE`] is refused.
pub fn page_limit(limit: Option<u32>) -> Result<usize, PageRefusal> {
    let Some(limit) = limit else {
        return Ok(DEFAULT_PAGE);
    };
    let given = usize::try_from(limit).unwrap_or(usize::MAX);
    if given == 0 || given > ReadBound::PageRows.ceiling() {
        return Err(PageRefusal::OutOfBound {
            bound: ReadBound::PageRows,
            given,
        });
    }
    Ok(given)
}
