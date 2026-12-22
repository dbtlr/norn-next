//! The find builder: a request's conjunction, order and page bound compiled
//! into statements a read snapshot runs.
//!
//! The builder is inherent methods on [`Snapshot`], so every statement it runs
//! reads the one instant the snapshot was established at and is counted on the
//! snapshot's own statement counter. It answers a page of document keys — the
//! row id, the path and the value the page is ordered by — in the order the
//! request states, and where the next page starts.
//!
//! # A page is sections, each a seek or a stated walk
//!
//! **A page with no filter reads its order index in page order**, so nothing
//! sorts: the path page and a field sort's valued section seek it and stop at
//! the page's bound, and a field sort's missing section walks it, as stated
//! below. **A path page a filter keeping its documents in the answer's path
//! order narrows drives from that filter's source** ([`crate::ReadFilter::is_path_ordered`]),
//! seeking its documents from where the page resumes, so it sorts nothing and
//! costs the documents it reads, unless a filter in another order keeps few
//! and fewer: the page is then driven from that filter's seek and sorts what
//! it matched. Every filter that does not drive tests each document at its
//! key. **Any other page a filter that keeps what it seeks narrows is driven
//! by the first such filter keeping few enough documents, or walks its order**
//! ([`crate::read`]'s driver choice): a filter keeping at most
//! a ceiling scaled by the page's rows and the vault drives it from its seek
//! and sorts the matched set, and where none does the page seeks its order
//! index and tests every filter at each document's key.
//!
//! **Paths stand in the answer's path order on every root**: the path folded
//! by ASCII case with the bytewise path as the tie-break, so the order is
//! total, whether the root tells spellings apart or folds them. A path order
//! is one section in it, on `documents_path_nocase`.
//!
//! A field order is two. The **valued** section reads the key's marker rows —
//! each document's least value under the order, one row per document — in
//! `(value, path)` order with the path in the answer's path order, on the
//! order's marker index where no filter drives the page, so a document whose
//! field holds a set appears once, at its least value. The **missing** section
//! reads the documents holding no value under the order — the key absent, every
//! value null, or, under the typed order, no value that reads as the declared
//! type — in the answer's path order. The missing section stands before the
//! valued one ascending and after it descending, which is where the wire says a
//! document missing the sort field goes. A page reads section after section
//! until it holds one row more than its bound, and the extra row is what says a
//! next page exists.
//!
//! **The missing section's walk is the price of ordering missing as `NULL`.**
//! The valued section is a seek of the marker index, and stops at the page's
//! bound. The missing section is a walk of `documents_path_nocase`, which
//! holds the answer's path order on every root, that probes each document's
//! marker row, so it passes every document carrying the key to
//! reach the next one that does not. An ascending first page reads the missing
//! section first, so where few or no documents miss the key it costs a walk
//! proportional to the documents that carry it. A drain pays that walk at most
//! twice: a page reads one row past its bound to learn a next page exists, and
//! the next page resumes from the row it kept, so the gap up to the look-ahead
//! row is walked again; a continuation past the missing section resumes in the
//! valued section and never walks it again.
//!
//! **Which order a field sort uses** is the typed one where the declaration
//! gives the key a typed order and the raw text's otherwise, on every page: the
//! order is the request's, and a continuation's cursor is judged against it.
//! **The declaration is the snapshot's.** It names the schema it was read from,
//! and a find whose declaration is not the one the snapshot pins is refused
//! ([`PageRefusal::DeclarationNotPinned`]), so a typed order is always the one
//! the typed column holds.
//!
//! **A part that compares values compares under the key's order.** Equality,
//! inequality, membership and a `before`/`after` bound on a key the declaration
//! gives a typed order compare the typed sort key of each value the request
//! names against the typed column, so `9` and `9.0` under a number are one
//! value to an equality part exactly as they are to the declared type's
//! comparison; a value that does not read as the type names no place in the
//! order and is refused. A key with no typed order compares raw text.
//!
//! **Equality, inequality and membership read a key's values as a schema
//! rule's selector reads them** ([`crate::FieldMatch`]). A tag key — the tag
//! carrier `tags`, declared or not, or a key declared `tags` — compares the
//! tag each value names under the tag fold, `#` marker optional on both
//! sides. And where the key declares a shape, a value standing in the other
//! container — a list under a key declared single, one value under a key
//! declared a list, a map under either — is no value of the key's, as a value
//! that does not read as its declared type has no typed value.
//!
//! # A filter is one seek, and a page drives from it
//!
//! Each part of the conjunction narrows every section by the rows one index
//! seek of its own reaches — [`ReadFilter`] names each and the index it
//! seeks — so a part costs the rows it matches, never the vault. A section a
//! part narrows reaches each document the part's seek handed it by the
//! document's key, and sorts them in the page's order: the order index is not
//! read at all. Inequality and absence are the exception
//! ([`ReadFilter::excludes`]): their seek reaches the documents a page must
//! not hold, so there is no seek of what they keep, and a section they alone
//! narrow seeks its order index as a section with no filter does and tests
//! each row against them.
//!
//! # A part that cannot be applied is reported, never dropped in silence
//!
//! **The report is a biconditional**: a part is reported in
//! [`Found::unsatisfied`] exactly where it cannot be applied as asked, and a
//! part that can be is never reported, even where it matches nothing.
//!
//! **A conjunction's part that cannot be applied empties the page.** A part
//! with no meaning narrows the answer to nothing, so a caller never receives
//! rows broader than it asked for, and the report is what keeps the empty page
//! from reading as a vault with nothing in it. A predicate key outside the
//! field universe is such a part. **An unknown sort or projected key is the
//! one exception**: it is reported, and the page is answered as the first
//! entry below states. Every other entry below empties the page.
//!
//! - **A key outside the field universe** — the keys the schema names, in a
//!   declaration or a rule, and the keys some document carries — is reported with the keys near it,
//!   by the one did-you-mean rule every read builder shares. An unknown sort
//!   key orders the page by path, ascending; an unknown projected key carries nothing under it; an
//!   unknown predicate key's part matches no document. Whether a key is known is a
//!   declaration lookup or one existence seek of the presence rows, and the
//!   universe itself is walked only where some key is unknown.
//! - **A path part** is read by [`norn_wire::Pattern`]'s grammar, and matches
//!   nothing by construction three ways. A glob that does not parse is
//!   malformed. A glob naming no path the store could hold — read with each
//!   wildcard as a letter, it is not a document path — is impossible. And a
//!   glob with no wildcard, at which no document stands but under which some
//!   do, is a **bare directory**: the grammar matches globs, so the part
//!   matches the directory's own path alone, and a directory is no document.
//!   A path with no wildcard at which nothing stands and under which nothing
//!   stands is none of these: it is a part that can be applied and matches no
//!   document, and it is answered as that — an empty page, not a report.
//! - **A resolution target that is not a suffix address** names no document.
//! - **A links-to target that names several documents or none** names no one
//!   document a link could reach: it is reported, beside the head of an
//!   ambiguous one, and the page is empty.
//! - **A match part whose query the full-text engine cannot parse** is
//!   malformed. Whether it parses is asked before the page runs, by one probe
//!   of the full-text index; a malformed query's part is reported with the
//!   engine's words, and the page is empty, as a malformed glob's is.
//! - **A match part whose query parses but holds no word** — every phrase a
//!   quoted run of punctuation, or alike — is a query the full-text index
//!   reads no token in, matching nothing by construction: it is reported the
//!   one rule a full-text query is read by ([`crate::search::words`]) finds
//!   unsatisfiable, the same report a search's own wordless query earns.
//!
//! A `links_to` part resolves its own target to one document through the one
//! resolver, then matches the documents holding a link whose resolution is
//! exactly that document, sought on the link index at the keys the document is
//! named by ([`ReadFilter::LinksTo`]): a link naming two or more documents is a
//! backlink of none of them.
//!
//! A `resolves` part enumerates the target's ambiguity class through
//! [`crate::resolve::TargetClass`], using the normalized comparison key and
//! the declaration's ambiguity-ignore set on every root. Only `.md` is optional.
//!
//! # A comparison that assumed an offset is advised
//!
//! **A find whose order or conjunction compared dates of both offset
//! spellings says so** in [`Found::advisories`], once per key and place, the
//! order before the predicates: a sort on a key with a dated order, and an
//! equality, inequality, membership or `before`/`after` part on one. The
//! advisory speaks for every value the key holds in the snapshot, not for the
//! page, and costs one probe per dated key the request compares, as
//! [`crate::read`]'s advisory module states. A page a part empties compared
//! no date and is advised of nothing.
//!
//! # A find is keys, then rows
//!
//! [`Snapshot::find`] is the whole request: it judges the wire cursor the
//! request continues, pages the keys, hydrates the rows the page found —
//! exactly those, never the one past the bound that says a next page exists —
//! and mints the cursor the next page continues. The rows carry only the
//! columns the request projected ([`hydrate`] states what each costs), and
//! [`Found::work`] says what the find read.
//!
//! **A find's plans are of the statements it ran.** A find runs every
//! statement through one site, which records the statement's shape, its
//! filters, its text and its bound values in the order it ran them, and
//! prepares the text it recorded. [`Snapshot::find_plans`] runs the same find
//! and explains that record, so a plan is never of a second spelling of a
//! statement, and a section a page never reached is never explained.
//!
//! **A cursor names the order it was minted in, and is judged against the
//! request's.** It names the sort key and direction the page was read in —
//! the path ascending where the request's sort key is outside the field
//! universe, since that is the order such a page reads. A page ordered by a
//! typed field is minted under the active schema fingerprint, and one ordered
//! any other way under none. A store with no schema pinned mints every cursor
//! under none: its declaration declares nothing, so no key has a typed order
//! there. A continuation whose cursor is not a position in the request's order
//! is refused with the wire's [`norn_wire::CursorOrderChanged`], naming both
//! orders and both fingerprints: a cursor naming another sort key or
//! direction — among them a path-order cursor minted while its request's key
//! was unknown, continued once the key is known — a typed order's cursor
//! minted under another fingerprint or under none, and a raw or path order's
//! minted under one. A path order's cursor carrying a sort value names no
//! position in any order, and is refused as a cursor naming no position among
//! the documents the request pages ([`PageRefusal::CursorNotTaken`]). A raw
//! continuation survives a re-pin that leaves its key untyped, since the raw
//! order has not moved.

mod hydrate;
mod statement;

use std::collections::BTreeSet;

use crate::read::projected_findings;
use norn_db::EmittedPlan;
use norn_wire::RuleSet;
use norn_wire::{
    AnswerAdvisory, Column, Cursor, CursorKey, Direction, DocumentRow, FindParams, FindReport,
    Moved, Page, PagedRows, Pattern, Predicate, RequestPart, Sort, SortKey, Unsatisfied,
};

use crate::error::{self, StoreError};
use crate::fields::ContentModel;
use crate::read::{
    Compared, DateComparison, Driver, FieldOrder, Filter, KeyPlace, Lookups, PageRefusal, Paged,
    Part, PathPart, Ran, Reach, ReadFilter, ReadStatement, Report, ResolvesPart, Settled,
    page_limit, predicate_key,
};
use crate::store::Snapshot;
use crate::validate::ValidateWork;

pub use hydrate::{BODY_ROW_CEILING, FindWork, NESTED_ROW_CEILING, NestedRows};
pub(crate) use hydrate::{
    block_row, bounded_body, heading_row, identified_link, tag_row, wire_block, wire_heading,
    wire_span,
};
pub(crate) use statement::{
    DocumentColumns, ListedRanges, SpellingRange, compose_bare_directory,
    compose_candidate_suffixes, compose_class_head, compose_class_total, compose_document_span,
    compose_documents, compose_finding_candidates, compose_finding_classes, compose_known_key,
    compose_link_targets, compose_match_probe, compose_offset_spellings, compose_tag_descendants,
    compose_universe, path_list, path_page_reach,
};
pub use statement::{FIND_STATEMENTS, FindStatement, Nested, PageDirection};
use statement::{Section, SectionStart, compose_page};

/// Where a page stopped, or where a continuation resumes: the value the row
/// was ordered by, and its path. The order it stands in is the request's.
///
/// `sort` is `None` for a row of a path order, and for a row of a field order's
/// missing section.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FindPosition {
    pub(crate) sort: Option<String>,
    pub(crate) path: String,
}

/// A key a page statement handed back, with the content hash its document was
/// indexed under.
#[derive(Clone, Debug)]
pub(crate) struct PagedKey {
    key: FoundKey,
    content_hash: Option<String>,
}

/// One document a page found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FoundKey {
    /// The document's row id, which is what a page's rows are hydrated by.
    document: i64,
    path: String,
    sort: Option<String>,
    // Pages already read the hash; a named Get still owes its content state.
    unreadable: Option<bool>,
}

impl FoundKey {
    /// The document at row id `document` and `path`, standing in no sorted
    /// order: a key a read hydrates the rows of, whatever order it paged them
    /// in.
    pub(crate) fn unsorted(document: i64, path: String) -> Self {
        FoundKey {
            document,
            path,
            sort: None,
            unreadable: None,
        }
    }

    /// The document's path.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Where a page that stopped at this document resumes.
    fn position(&self) -> FindPosition {
        FindPosition {
            sort: self.sort.clone(),
            path: self.path.clone(),
        }
    }

    /// The document's row id, which hydration reads the page's rows by.
    pub(crate) fn document(&self) -> i64 {
        self.document
    }
}

/// A page a find ran, and the keys of the documents its rows are of, in the
/// rows' order.
pub(crate) struct FoundPage {
    pub(crate) found: Found,
    pub(crate) keys: Vec<FoundKey>,
}

/// What [`Snapshot::find`] answers: a page of rows, where the next begins, and
/// what the request could not apply.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The documents, at most the page bound of them, in the request's order.
    pub rows: Vec<DocumentRow>,
    /// Every rule set the rows' findings column cites, each once, in the
    /// order of its identity.
    pub rule_sets: Vec<RuleSet>,
    /// Where the next page begins, and `None` where this page is the last.
    pub next: Option<Cursor>,
    /// What moved between the cursor this page continued and the snapshot it
    /// was answered from. Empty on a first page.
    pub moved: Vec<Moved>,
    /// The parts of the request that could not be applied as asked, in the
    /// order the request names them: the sort key, the conjunction's parts,
    /// then the projection's keys.
    pub unsatisfied: Vec<Unsatisfied>,
    /// What the parts that were applied assumed: a mixed-offset comparison,
    /// once per key and place, the order before the predicates.
    pub advisories: Vec<AnswerAdvisory>,
    /// The reading the page was answered from, as a cursor carries it: the
    /// schema fingerprint where the page ran in a typed order, and `None`
    /// where it ran in any other.
    pub snapshot: norn_wire::Snapshot,
    /// What the find read.
    pub work: FindWork,
    /// The content hash each row's document was indexed under, one per row
    /// and in row order, absent for a broken document: what the store took in
    /// when it last derived that document. **Store-internal, never on the wire**:
    /// [`Found::into_report`] drops it. A writer matching documents through a
    /// find compares it with the bytes it composes from, so a match resting
    /// on facts the store has not taken in yet is seen as such.
    pub content_hashes: Vec<Option<String>>,
}

impl Found {
    /// The unsatisfied parts, the advisories and the report a handler wraps
    /// in a [`norn_wire::VaultAnswer`].
    pub fn into_report(self) -> (Vec<Unsatisfied>, Vec<AnswerAdvisory>, FindReport) {
        (
            self.unsatisfied,
            self.advisories,
            FindReport::new(Page::new(self.rows, self.next, self.moved), self.rule_sets),
        )
    }
}

/// A statement a find ran, with the plan SQLite reported for the text and the
/// values it ran with.
#[derive(Clone, Debug)]
pub struct FindPlan {
    /// The statement, named by the builder that names it: a find statement,
    /// or the rule-sets read the findings column's rows cite.
    pub statement: ReadStatement,
    /// The filters the statement narrows by, in the request's order.
    pub filters: Vec<ReadFilter>,
    pub plan: EmittedPlan,
    /// Virtual-machine operations SQLite ran stepping the statement as the
    /// find ran it: the whole of what the statement did, whatever it did it
    /// on.
    pub vm_steps: u64,
}

/// The order a page runs in.
#[derive(Clone, Copy, Debug)]
enum PageOrder<'a> {
    Path(PageDirection),
    Field {
        key: &'a str,
        order: FieldOrder,
        direction: PageDirection,
    },
}

impl PageOrder<'_> {
    /// The field order a field sort runs in, and `None` for a path order.
    fn field_order(self) -> Option<FieldOrder> {
        match self {
            PageOrder::Path(_) => None,
            PageOrder::Field { order, .. } => Some(order),
        }
    }

    /// The order as a cursor names it: the key the page sorts by and the
    /// direction it runs. A page whose sort key is outside the field universe
    /// runs in the path order, and this names that order, not the request's.
    fn wire(self) -> Sort {
        let (key, direction) = match self {
            PageOrder::Path(direction) => (SortKey::path(), direction),
            PageOrder::Field { key, direction, .. } => (SortKey::field(key), direction),
        };
        let direction = match direction {
            PageDirection::Ascending => Direction::Ascending,
            PageDirection::Descending => Direction::Descending,
        };
        Sort::new(key, direction)
    }
}

/// A request compiled: its order, its filters, and the parts it could not
/// apply as asked.
struct Compiled<'a> {
    order: PageOrder<'a>,
    filters: Vec<Filter>,
    reports: Vec<Report>,
    /// Whether some part of the conjunction matches no document, which
    /// empties every section.
    matches_nothing: bool,
    /// The comparisons the order and the conjunction make over keys with a
    /// dated order: the order's first, then the parts' in request order, and
    /// none where a part matches nothing.
    comparisons: Vec<DateComparison>,
}

impl Compiled<'_> {
    fn filter_shapes(&self) -> Vec<ReadFilter> {
        self.filters.iter().map(|filter| filter.shape()).collect()
    }

    /// The field order a field sort runs in, and `None` for a path order.
    fn field_order(&self) -> Option<FieldOrder> {
        self.order.field_order()
    }
}

/// The columns a request projects, read once.
pub(crate) struct Projection<'a> {
    /// Every field the document carries: [`Column::Fields`].
    pub(crate) all_fields: bool,
    /// The keys [`Column::Field`] names, each once, in the order first named.
    pub(crate) keys: Vec<&'a str>,
    /// The body.
    pub(crate) body: bool,
    /// The nested collections named, each once, in [`Nested::ALL`]'s order.
    pub(crate) nested: Vec<Nested>,
    /// The findings standing over the document.
    pub(crate) findings: bool,
}

impl<'a> Projection<'a> {
    /// Every column a row can carry: every field, the body, each nested
    /// collection a find projects, and the findings.
    pub(crate) fn whole() -> Self {
        Projection {
            all_fields: true,
            keys: Vec::new(),
            body: true,
            nested: Nested::ALL.to_vec(),
            findings: true,
        }
    }

    /// What `columns` projects, or the refusal of a column this build of the
    /// store does not know.
    pub(crate) fn of(columns: &'a [Column]) -> Result<Self, PageRefusal> {
        let mut projection = Projection {
            all_fields: false,
            keys: Vec::new(),
            body: false,
            nested: Vec::new(),
            findings: false,
        };
        let mut nested = BTreeSet::new();
        for column in columns {
            match column {
                Column::Path {} => {}
                Column::Field { key, .. } => {
                    if !projection.keys.contains(&key.as_str()) {
                        projection.keys.push(key);
                    }
                }
                Column::Fields {} => projection.all_fields = true,
                Column::Body {} => projection.body = true,
                Column::Tags {} => {
                    nested.insert(0);
                }
                Column::Headings {} => {
                    nested.insert(1);
                }
                Column::Blocks {} => {
                    nested.insert(2);
                }
                Column::Links {} => {
                    nested.insert(3);
                }
                Column::Findings {} => projection.findings = true,
                _ => {
                    return Err(PageRefusal::UnknownPart {
                        part: RequestPart::unknown("a column"),
                    });
                }
            }
        }
        projection.nested = nested.into_iter().map(|slot| Nested::ALL[slot]).collect();
        Ok(projection)
    }

    /// Whether a row carries a field map at all.
    pub(crate) fn names_fields(&self) -> bool {
        self.all_fields || !self.keys.is_empty()
    }
}

impl Snapshot {
    /// One page of the documents `params` asks for, as rows carrying the
    /// columns it projects, in its order, continuing its cursor.
    ///
    /// `declared` is the vault's declaration, read from the schema the
    /// snapshot pins: it decides a field sort's order, how a bound is
    /// compared, and — beside the keys documents carry — which keys are known.
    /// The page holds `params.limit` rows, [`crate::DEFAULT_PAGE`] where it names
    /// none, and only those rows are hydrated.
    ///
    /// Refused: a page bound outside `1..=`[`crate::MAX_PAGE`]; a membership part
    /// naming no value or more than [`crate::IN_VALUES_CEILING`]; a declaration read
    /// from another schema than the snapshot pins; a cursor among rows that
    /// are not documents; a cursor that is not a position in the request's
    /// order, as the module states; a projected column or a part this build
    /// of the store does not know; and a bound that does not read as its key's
    /// declared type.
    pub fn find(&self, params: &FindParams, declared: &ContentModel) -> Result<Found, PageRefusal> {
        self.run_find(
            params,
            declared,
            ResolvesPart::Answered,
            &mut Lookups::default(),
        )
        .map(|paged| paged.found)
    }

    /// Whether a schema selector reaches a document, stopping at its first match.
    /// This uses find's comparisons and tests excluding globs at each reached document's key.
    pub fn first_match(
        &self,
        predicates: &[Predicate],
        exclude: &[Pattern],
        declared: &ContentModel,
    ) -> Result<(bool, ValidateWork), PageRefusal> {
        self.run_first_match(predicates, exclude, declared, false, &mut Vec::new())
    }

    /// Seek exact written member text through find while retaining the declared container.
    pub fn first_match_written(
        &self,
        key: &str,
        values: &[String],
        declared: &ContentModel,
    ) -> Result<(bool, ValidateWork), PageRefusal> {
        self.run_first_match(
            &[Predicate::in_any(key, values.iter().cloned())],
            &[],
            declared,
            true,
            &mut Vec::new(),
        )
    }

    /// Explain the exact written-member statements the first-match drive ran.
    pub fn first_match_written_plans(
        &self,
        key: &str,
        values: &[String],
        declared: &ContentModel,
    ) -> Result<Vec<FindPlan>, PageRefusal> {
        self.first_match_reading_plans(
            &[Predicate::in_any(key, values.iter().cloned())],
            &[],
            declared,
            true,
        )
    }

    /// The statements a selector's first-match read ran, explained with their bound values.
    pub fn first_match_plans(
        &self,
        predicates: &[Predicate],
        exclude: &[Pattern],
        declared: &ContentModel,
    ) -> Result<Vec<FindPlan>, PageRefusal> {
        self.first_match_reading_plans(predicates, exclude, declared, false)
    }

    fn first_match_reading_plans(
        &self,
        predicates: &[Predicate],
        exclude: &[Pattern],
        declared: &ContentModel,
        written: bool,
    ) -> Result<Vec<FindPlan>, PageRefusal> {
        let mut record = Vec::new();
        self.run_first_match(predicates, exclude, declared, written, &mut record)?;
        let mut stepped = record
            .iter()
            .map(|ran| ran.stepped.vm_steps)
            .collect::<Vec<_>>()
            .into_iter();
        Ok(self.explained(record, |statement, filters, plan| FindPlan {
            statement,
            filters,
            plan,
            vm_steps: stepped.next().unwrap_or_default(),
        })?)
    }

    /// Read one kept document through the same compiler and page drive as a find.
    fn run_first_match(
        &self,
        predicates: &[Predicate],
        exclude: &[Pattern],
        declared: &ContentModel,
        written: bool,
        record: &mut Vec<Ran>,
    ) -> Result<(bool, ValidateWork), PageRefusal> {
        let mut lookups = Lookups::default();
        let mut compiled = Compiled {
            order: PageOrder::Path(PageDirection::Ascending),
            filters: Vec::new(),
            reports: Vec::new(),
            matches_nothing: false,
            comparisons: Vec::new(),
        };
        for predicate in predicates {
            if let Some(key) = predicate_key(predicate)
                && !self.is_known(key, declared, &mut lookups)?
            {
                compiled.matches_nothing = true;
                break;
            }
            match self.compile_predicate_reading(predicate, declared, &mut lookups, written)? {
                Part::Filter(filter) => {
                    if !compiled.matches_nothing {
                        compiled.filters.push(filter);
                    }
                }
                Part::Empty => {
                    // Keep compiling remaining predicates so any invalid bound
                    // (such as `UnreadableBound`) still refuses regardless of
                    // predicate order, while still skipping page execution.
                    compiled.matches_nothing = true;
                }
                Part::MatchesNothing(_) => {
                    compiled.matches_nothing = true;
                    break;
                }
            }
        }
        compiled
            .filters
            .extend(exclude.iter().cloned().map(|pattern| {
                Filter::ExcludedPath(PathPart {
                    pattern,
                    order: self.path_order(),
                })
            }));
        let sections = if compiled.matches_nothing {
            Vec::new()
        } else {
            sections(compiled.order, None)
        };
        let parts: Vec<&Filter> = compiled.filters.iter().collect();
        let driven = self.drive_page(
            &FindPages {
                compiled: &compiled,
            },
            &parts,
            Some(false),
            1,
            sections,
            1,
            Settled::Unasked,
            &mut lookups,
        )?;
        let mut work = ValidateWork {
            statements: lookups.ran.len() as u64,
            rows_read: driven.rows.len() as u64,
            ..ValidateWork::default()
        };
        for ran in &lookups.ran {
            work.full_scan_steps += ran.stepped.full_scan_steps;
            work.sorts += ran.stepped.sorts;
            work.vm_steps += ran.stepped.vm_steps;
        }
        record.extend(lookups.ran);
        Ok((!driven.rows.is_empty(), work))
    }

    /// Every statement [`Snapshot::find`] runs for `params`, in the order it
    /// runs them, each with the plan SQLite reported for it and the
    /// operations it ran.
    ///
    /// This is the find itself: the same request, judged, compiled, paged and
    /// hydrated on this snapshot, its cursor `params.after` judged as the find
    /// judges it, refused where the find is refused, and each statement
    /// counted as it runs. The plans are then taken, on this snapshot's
    /// read-only connection, of the very text and values each statement ran
    /// with. A statement the find did not run is not listed: a section a page
    /// filled before reaching, a hydration of a page with no rows, and a
    /// collection's total where no head filled its ceiling. A statement that
    /// ran twice is listed twice. An explain is a report about a statement
    /// rather than a run of it, so it is not counted.
    pub fn find_plans(
        &self,
        params: &FindParams,
        declared: &ContentModel,
    ) -> Result<Vec<FindPlan>, PageRefusal> {
        let mut lookups = Lookups::default();
        self.run_find(params, declared, ResolvesPart::Answered, &mut lookups)?;
        let mut stepped = lookups
            .ran
            .iter()
            .map(|ran| ran.stepped.vm_steps)
            .collect::<Vec<_>>()
            .into_iter();
        Ok(
            self.explained(lookups.ran, |statement, filters, plan| FindPlan {
                statement,
                filters,
                plan,
                vm_steps: stepped.next().unwrap_or_default(),
            })?,
        )
    }

    /// The find [`Snapshot::find`] answers and [`Snapshot::find_plans`]
    /// explains, recording every statement it runs in `lookups`, with the keys
    /// of the page's documents beside it. `resolves` is how a `resolves` part
    /// of the conjunction is read: answered by a find, and not applicable to a
    /// search's candidates.
    pub(crate) fn run_find(
        &self,
        params: &FindParams,
        declared: &ContentModel,
        resolves: ResolvesPart,
        lookups: &mut Lookups,
    ) -> Result<FoundPage, PageRefusal> {
        let started = self.counters().statements_executed();
        let limit = page_limit(params.limit)?;
        let projection = Projection::of(&params.columns)?;
        let (compiled, resume, moved, fields) = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("read.find.plan");
            let mut compiled = self.compile(params, declared, resolves, lookups)?;
            let (resume, moved) = match &params.after {
                None => (None, Vec::new()),
                Some(cursor) => self.judge(cursor, compiled.order, lookups)?,
            };
            let fields =
                self.projected_keys(&projection, declared, lookups, &mut compiled.reports)?;
            (compiled, resume, moved, fields)
        };

        let mut work = FindWork::default();
        let (paged, next) = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("read.find.page");
            self.page_keys(&compiled, limit, resume.as_ref(), lookups, &mut work)?
        };
        let (keys, content_hashes): (Vec<FoundKey>, Vec<Option<String>>) = paged
            .into_iter()
            .map(|paged| (paged.key, paged.content_hash))
            .unzip();
        let order = compiled.field_order();
        let snapshot = self.reading_facts(order, lookups)?;
        let next = next.map(|at| {
            Cursor::new(
                snapshot.clone(),
                CursorKey::document(compiled.order.wire(), at.sort, at.path),
            )
        });
        let advisories = self.offset_advisories(&compiled.comparisons, lookups)?;
        let unsatisfied = self.resolve(compiled.reports, declared, lookups)?;
        let (rows, rule_sets) = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("read.find.hydrate");
            let rows =
                self.hydrate_rows(&keys, &projection, &fields, declared, lookups, &mut work)?;
            let rule_sets = self.rule_sets(&mut lookups.ran, projected_findings(&rows))?;
            (rows, rule_sets)
        };
        work.statements = self.counters().statements_executed() - started;
        Ok(FoundPage {
            found: Found {
                rows,
                rule_sets,
                next,
                moved,
                unsatisfied,
                advisories,
                snapshot,
                work,
                content_hashes,
            },
            keys,
        })
    }

    /// Judge the cursor a request continues against the request's `order` on
    /// this snapshot: where it resumes, and what moved since.
    ///
    /// **A cursor is refused wherever it is not a position in `order`.** It
    /// names the sort key and direction its page was read in, and one naming
    /// another than `order` is refused — the same key reversed, another key,
    /// and a path order a sort key outside the field universe fell back to,
    /// continued once that key is known. Its fingerprint is the order's: the
    /// active fingerprint for a typed order, and none for a raw or a path order
    /// — so a raw cursor continued in a typed order, a typed one continued in a
    /// raw order, and a typed one minted under a fingerprint the snapshot no
    /// longer reads are refused, each naming both fingerprints and both
    /// orders. A path order's cursor carries no sort value, so one carrying a
    /// value names no position among documents at all, and is refused before
    /// its order is judged. A field order's cursor carrying no sort value
    /// stands in its missing section.
    fn judge(
        &self,
        cursor: &Cursor,
        order: PageOrder<'_>,
        lookups: &mut Lookups,
    ) -> Result<(Option<FindPosition>, Vec<Moved>), PageRefusal> {
        let CursorKey::Document {
            order: cursor_order,
            sort,
            path,
            ..
        } = cursor.key()
        else {
            return Err(PageRefusal::cursor_not_taken(cursor, PagedRows::Document));
        };
        // A path order's position carries no sort value, so a cursor naming
        // the path order and carrying one is no position among documents.
        if matches!(cursor_order.key, SortKey::Path { .. }) && sort.is_some() {
            return Err(PageRefusal::cursor_not_taken(cursor, PagedRows::Document));
        }
        let request_order = order.wire();
        let misplaced = *cursor_order != request_order;
        let moved = self
            .judge_reading(cursor, order.field_order(), misplaced, lookups)
            .map_err(|refusal| match refusal {
                PageRefusal::OrderChanged(changed) => PageRefusal::OrderChanged(
                    changed.in_orders(cursor_order.clone(), request_order.clone()),
                ),
                refusal => refusal,
            })?;
        Ok((
            Some(FindPosition {
                sort: sort.clone(),
                path: path.clone(),
            }),
            moved,
        ))
    }

    /// The keys `projection` names that are known, in its order; each unknown
    /// one is reported at the end of `reports`.
    pub(crate) fn projected_keys<'p>(
        &self,
        projection: &Projection<'p>,
        declared: &ContentModel,
        lookups: &mut Lookups,
        reports: &mut Vec<Report>,
    ) -> Result<Vec<&'p str>, StoreError> {
        let mut known = Vec::new();
        for key in projection.keys.iter().copied() {
            if self.is_known(key, declared, lookups)? {
                known.push(key);
            } else {
                reports.push(Report::Unknown(KeyPlace::Projection, key.to_string()));
            }
        }
        Ok(known)
    }

    /// The rows of the documents `keys` name, in their order, carrying the
    /// columns `projection` names, `fields` being the keys of it that are
    /// known.
    ///
    /// Every read that answers document rows hydrates them here, so a row
    /// carries the same columns at the same cost whichever verb paged it. The
    /// findings column reads under the snapshot's active fingerprint, and the
    /// links column resolves under `declared`'s ambiguity-ignore set.
    pub(crate) fn hydrate_rows(
        &self,
        keys: &[FoundKey],
        projection: &Projection<'_>,
        fields: &[&str],
        declared: &ContentModel,
        lookups: &mut Lookups,
        work: &mut FindWork,
    ) -> Result<Vec<DocumentRow>, StoreError> {
        // A finding recorded under no schema is stamped with the empty
        // fingerprint.
        let findings_under = if projection.findings {
            Some(self.fingerprint(lookups)?.unwrap_or_default())
        } else {
            None
        };
        self.hydrate(
            keys,
            projection,
            fields,
            findings_under.as_deref(),
            declared.ambiguity_ignore(),
            work,
            &mut lookups.ran,
        )
    }

    /// The request's order and its conjunction, compiled under `declared`,
    /// which is refused where it was read from another schema than the
    /// snapshot pins.
    ///
    /// A field sort's order is the declaration's for its key: typed where the
    /// key is declared with a typed order, raw otherwise.
    fn compile<'a>(
        &self,
        params: &'a FindParams,
        declared: &ContentModel,
        resolves: ResolvesPart,
        lookups: &mut Lookups,
    ) -> Result<Compiled<'a>, PageRefusal> {
        self.declaration_pinned(declared, lookups)?;
        let mut reports = Vec::new();
        let order = match &params.sort {
            None => PageOrder::Path(PageDirection::Ascending),
            Some(sort) => {
                let direction = match sort.direction {
                    Direction::Ascending => PageDirection::Ascending,
                    Direction::Descending => PageDirection::Descending,
                    _ => {
                        return Err(PageRefusal::UnknownPart {
                            part: RequestPart::unknown("a sort direction"),
                        });
                    }
                };
                match &sort.key {
                    SortKey::Path {} => PageOrder::Path(direction),
                    SortKey::Field { key, .. } if !self.is_known(key, declared, lookups)? => {
                        reports.push(Report::Unknown(KeyPlace::Sort, key.clone()));
                        PageOrder::Path(PageDirection::Ascending)
                    }
                    SortKey::Field { key, .. } => PageOrder::Field {
                        key,
                        order: match declared.typed_order(key) {
                            Some(_) => FieldOrder::Typed,
                            None => FieldOrder::Raw,
                        },
                        direction,
                    },
                    _ => {
                        return Err(PageRefusal::UnknownPart {
                            part: RequestPart::unknown("a sort key"),
                        });
                    }
                }
            }
        };
        let conjunction =
            self.compile_conjunction(&params.predicates, resolves, declared, lookups)?;
        let sorted_date = match order {
            PageOrder::Field { key, .. } => {
                DateComparison::of_dated(key, Compared::Order, declared)
            }
            PageOrder::Path(_) => None,
        };
        let comparisons = conjunction.date_comparisons(sorted_date);
        reports.extend(conjunction.reports);
        Ok(Compiled {
            order,
            comparisons,
            filters: conjunction.filters,
            reports,
            matches_nothing: conjunction.matches_nothing,
        })
    }

    /// One page of keys: at most `limit`, and where the next page starts.
    ///
    /// `work` takes what the section statements cost: the keys they handed
    /// back — one past the bound where a next page exists — and what SQLite
    /// counted stepping them.
    fn page_keys(
        &self,
        compiled: &Compiled<'_>,
        limit: usize,
        at: Option<&FindPosition>,
        lookups: &mut Lookups,
        work: &mut FindWork,
    ) -> Result<(Vec<PagedKey>, Option<FindPosition>), StoreError> {
        let sections = if compiled.matches_nothing {
            Vec::new()
        } else {
            sections(compiled.order, at)
        };
        // A path page can be driven from a part's source the way it runs; a
        // field order's page cannot, whatever its parts.
        let descending = match compiled.order {
            PageOrder::Path(direction) => Some(direction == PageDirection::Descending),
            PageOrder::Field { .. } => None,
        };
        let parts: Vec<&Filter> = compiled.filters.iter().collect();
        let driven = self.drive_page(
            &FindPages { compiled },
            &parts,
            descending,
            limit + 1,
            sections,
            limit + 1,
            Settled::Unasked,
            lookups,
        )?;
        let page = driven.into_page(limit);
        work.keys_read = page.read;
        work.page_stepped(page.stepped);
        Ok((
            page.rows,
            page.next.as_ref().map(|paged| paged.key.position()),
        ))
    }

    /// The path of the document `offset` documents past `after` in the
    /// answer's path order, run `direction`'s way, or `None` where no more
    /// than `offset` stand past it: where a find's walk in that order ends a
    /// window — a path page's, and a field sort's missing section's, which
    /// walks every document in path order passing the ones that carry the
    /// key. A page of documents counts its window in its own rows.
    ///
    /// It is a [`FindStatement::PathPage`] narrowed by no part, read one
    /// document past an offset: a seek of `documents_path_nocase` past the
    /// place that costs the documents it passes, each an index row.
    pub(crate) fn window_end(
        &self,
        record: &mut Vec<Ran>,
        direction: PageDirection,
        after: Option<&str>,
        offset: usize,
    ) -> Result<Option<String>, StoreError> {
        let statement = FindStatement::PathPage(direction);
        let composed = compose_page(&Section {
            statement,
            key: None,
            start: SectionStart {
                sort: None,
                path: after,
            },
            filters: &[],
            driver: Driver::Walked,
            rows: 1,
            until: None,
            offset,
        });
        Ok(self
            .read_keys(record, Ran::new(statement, composed))?
            .into_iter()
            .next()
            .map(|paged| paged.key.path))
    }

    /// Run one page section.
    fn read_keys(&self, record: &mut Vec<Ran>, section: Ran) -> Result<Vec<PagedKey>, StoreError> {
        self.run_statement(record, section, |row| {
            Ok(PagedKey {
                key: FoundKey {
                    document: row.get(0)?,
                    path: row.get(1)?,
                    sort: row.get(2)?,
                    unreadable: Some(row.get::<_, Option<String>>(3)?.is_none()),
                },
                content_hash: row.get(3)?,
            })
        })
        .map_err(|problem| error::sql("reading a page of found documents", problem))
    }
}

/// The key a field order sorts by.
fn field_key<'a>(order: PageOrder<'a>) -> Option<&'a str> {
    match order {
        PageOrder::Path(_) => None,
        PageOrder::Field { key, .. } => Some(key),
    }
}

/// One section of a find's page, as the drive reads it: its statement and
/// where it resumes, the sort value and the path of the row it stopped after.
#[derive(Clone)]
struct FindSection {
    statement: FindStatement,
    sort: Option<String>,
    path: Option<String>,
}

impl FindSection {
    /// The section's statement, starting at its first row.
    fn first(statement: FindStatement) -> Self {
        FindSection {
            statement,
            sort: None,
            path: None,
        }
    }

    /// The section's statement, resumed past `at`.
    fn resumed(statement: FindStatement, at: &FindPosition) -> Self {
        FindSection {
            statement,
            sort: at.sort.clone(),
            path: Some(at.path.clone()),
        }
    }

    fn start(&self) -> SectionStart<'_> {
        SectionStart {
            sort: self.sort.as_deref(),
            path: self.path.as_deref(),
        }
    }
}

/// The sections a page reads from `at` on, in order, each with where it starts.
///
/// A position whose sort is `None` stands in a field order's missing section;
/// one carrying a sort stands in its valued section. A section after the one
/// the position stands in starts at its first row.
fn sections(order: PageOrder<'_>, at: Option<&FindPosition>) -> Vec<FindSection> {
    let start = |statement: FindStatement| match at {
        Some(at) => FindSection::resumed(statement, at),
        None => FindSection::first(statement),
    };
    match order {
        PageOrder::Path(direction) => vec![start(FindStatement::PathPage(direction))],
        PageOrder::Field {
            order, direction, ..
        } => {
            let valued = FindStatement::FieldValuePage(order, direction);
            let missing = FindStatement::FieldMissingPage(order, direction);
            let first = FindSection::first;
            let in_missing = at.is_some_and(|at| at.sort.is_none());
            match (direction, at) {
                (PageDirection::Ascending, None) => vec![first(missing), first(valued)],
                (PageDirection::Ascending, Some(_)) if in_missing => {
                    vec![start(missing), first(valued)]
                }
                (PageDirection::Ascending, Some(_)) => vec![start(valued)],
                (PageDirection::Descending, None) => vec![first(valued), first(missing)],
                (PageDirection::Descending, Some(_)) if in_missing => vec![start(missing)],
                (PageDirection::Descending, Some(_)) => vec![start(valued), first(missing)],
            }
        }
    }
}

/// A find's page sections as the drive reads them ([`Paged`]): each section
/// statement composed over the request's compiled parts, and a walk's window
/// the documents of the section's order narrowed by none — a path page's and a
/// missing section's the documents in the answer's path order
/// ([`Snapshot::window_end`]), and a valued section's its own statement.
struct FindPages<'c> {
    compiled: &'c Compiled<'c>,
}

impl FindPages<'_> {
    fn compose(
        &self,
        section: &FindSection,
        filters: &[Filter],
        driver: Driver,
        until: Option<&FindPosition>,
        rows: usize,
        offset: usize,
    ) -> (String, Vec<norn_db::rusqlite::types::Value>) {
        compose_page(&Section {
            statement: section.statement,
            key: field_key(self.compiled.order),
            start: section.start(),
            filters,
            driver,
            rows,
            until: until.map(|at| SectionStart {
                sort: at.sort.as_deref(),
                path: Some(at.path.as_str()),
            }),
            offset,
        })
    }
}

impl Paged for FindPages<'_> {
    type Section = FindSection;
    type Row = PagedKey;
    type Bound = FindPosition;

    fn read(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &FindSection,
        driver: Driver,
        until: Option<&FindPosition>,
        rows: usize,
    ) -> Result<Vec<PagedKey>, StoreError> {
        let composed = self.compose(section, &self.compiled.filters, driver, until, rows, 0);
        let read = Ran::new(section.statement, composed).narrowed_by(self.compiled.filter_shapes());
        snapshot.read_keys(record, read)
    }

    fn window(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &FindSection,
        offset: usize,
    ) -> Result<Option<FindPosition>, StoreError> {
        // A missing section walks every document in path order, passing the
        // ones that carry the key, so its window is the path page's: a walk
        // of documents, not of the ones missing the key.
        match section.statement {
            FindStatement::PathPage(direction) | FindStatement::FieldMissingPage(_, direction) => {
                let end =
                    snapshot.window_end(record, direction, section.path.as_deref(), offset)?;
                Ok(end.map(|path| FindPosition { sort: None, path }))
            }
            statement => {
                let composed = self.compose(section, &[], Driver::Walked, None, 1, offset);
                Ok(snapshot
                    .read_keys(record, Ran::new(statement, composed))?
                    .into_iter()
                    .next()
                    .map(|paged| paged.key.position()))
            }
        }
    }

    fn resumed(&self, section: &FindSection, bound: &FindPosition) -> FindSection {
        FindSection::resumed(section.statement, bound)
    }

    fn place(&self, row: &PagedKey) -> FindPosition {
        row.key.position()
    }

    fn reach(&self, section: &FindSection) -> Reach {
        let descending = matches!(
            section.statement,
            FindStatement::PathPage(PageDirection::Descending)
        );
        path_page_reach(
            section.path.as_deref(),
            self.compiled.filters.iter().filter_map(Filter::path_part),
            descending,
        )
    }
}
