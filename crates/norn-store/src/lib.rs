#![forbid(unsafe_code)]
//! An SDK for talking to SQL.
//!
//! This crate is the first effect seam: it owns the store schema, the four
//! pillars — full text, findings, migrations and the field pillar — what the
//! database-side heal rung means for derived state, and the derivation
//! counters. **No other crate reaches the derived database**,
//! harness included — what a test or a gate needs from the substrate, it gets
//! through this API.
//!
//! It is `norn-db`'s first client. The connection, the pinned-scalar
//! mechanics, the DDL fingerprint, the store epoch and the database file's
//! lifecycle are that crate's; what is here is what the statements and the
//! rows mean.
//!
//! Its verbs translate cleanly to SQL and carry no business logic beyond how a
//! query is composed, save two exceptions. One is link health and the type of
//! the document a link names, judged in SQL and filed inside every changeset
//! ([`Request::apply_increment`]), save a from-zero build's, which judges every
//! stored link once after its facts have landed. The other is the similarity measure
//! ([`similarity`]): the stem fold, the padded trigram set, the Jaccard score,
//! its cutoff and the least shared count the cutoff implies, and the optimal
//! string alignment distance. The stem trigram index is written by it, and the
//! repair planner and `did_you_mean` score by it, so it lives in one module
//! beside the index, and the index and the score cannot disagree about what a
//! trigram is. The store takes **typed facts rather than documents**: parsing
//! is orchestration's job, so nothing here reads document text.
//!
//! # Where to start
//!
//! - [`Store`] — open, create or rebuild one derived store, and own its file.
//! - [`Store::begin_request`] — everything the store does happens inside a
//!   [`Request`], which is what makes derivation attributable. A request is an
//!   **attribution scope**: what it groups is the accounting, never the writes.
//! - [`Request::apply_increment`] — the write-through increment, and the store's
//!   one way in for document facts. **A changeset is the unit of atomicity**: it
//!   lands whole or not at all, and that entry point states the contract in
//!   full.
//! - [`Request::changed_documents_after`] and
//!   [`Request::changed_tombstones_after`] — the change feed, which is a
//!   generation-ordered query over current state rather than a retained log. A
//!   consumer pages it at its own rate, triages on the fingerprints it projects,
//!   and keeps [`Store::epoch`] beside its cursor: a position is meaningless in
//!   a database that was discarded and built again.
//! - [`Snapshot::find`] — the find builder: a request's conjunction and order
//!   compiled into index seeks on a read snapshot, answering a page of rows
//!   projected onto the columns it names, the cursor the next page continues,
//!   and the parts it could not apply. [`Snapshot::find_plans`] runs the same
//!   find and hands out the plan of every statement it ran, taken of the text
//!   and values it ran with, which is what its `EXPLAIN` bars are asserted
//!   through.
//! - [`Snapshot::count`] — the count builder: a request's conjunction,
//!   compiled as a find compiles it, and its grouping, answering a page of
//!   tallies, or a summary of each key alone, the cursor the next page
//!   continues, and the parts it could not
//!   apply. [`Snapshot::count_plans`] explains what it ran, as
//!   [`Snapshot::find_plans`] does for a find.
//! - [`Snapshot::validate`] — the validate builder: the findings standing
//!   under the active fingerprint, narrowed by kind, severity and a
//!   conjunction compiled as a find compiles it, answering a page of finding
//!   rows in `(kind, path, position, id)` order or one tally per kind and severity.
//!   [`Snapshot::validate_plans`] explains what it ran.
//! - [`Snapshot::describe`] — the describe builder: the vault's content model
//!   as a page of facets in `(kind, key)` order, the declared facets read off
//!   the pinned declaration and the observed field keys off the field
//!   pillar's presence index. [`Snapshot::describe_plans`] explains what it
//!   ran.
//! - [`Snapshot::search`] — the search builder's lexical floor: a plain-text
//!   query ranked by BM25 over the full-text pillar, narrowed by a
//!   conjunction compiled as a find compiles it, answering a page of hits in
//!   score order with the path breaking a tie, each carrying the row its
//!   columns name. [`Snapshot::search_plans`] explains what it ran.
//! - [`Snapshot::get`] — the get builder: one document named by a
//!   resolution target through the one resolver, answered as a find's row, as
//!   the section or block its anchor names — read through the document reader
//!   its caller hands it, since nothing here parses — or as one page of one
//!   nested collection, and refused where the target names several documents
//!   or none. A list of targets answers one result each, a target naming
//!   several documents or none in its own place. [`Snapshot::get_plans`]
//!   explains what it ran.
//! - [`Snapshot::held_links`] — the links one document holds, as derived,
//!   beside the content hash they were derived from, read by its path
//!   without its body. [`Snapshot::held_links_plans`] explains what it ran.
//! - [`Snapshot::similar_stems`] — the documents whose stems may reach the
//!   similarity cutoff against a query stem, retrieved through the stem
//!   trigram index's rarest query trigrams under a postings cap, with the
//!   counts a score is computed from, or too common past the cap.
//!   [`Snapshot::similar_stems_plans`] explains what it ran.
//! - [`Snapshot::tombstones_by_suffix`] — recorded deaths a wikilink suffix
//!   names, bounded to two for Layer 5C move-following;
//!   [`Snapshot::tombstone_at_path`] reads deaths at an exact path under the
//!   comparison key, bounded to two at a matching place, and
//!   [`Snapshot::live_holders`] reads at most two live documents holding a
//!   content hash. Their `*_plans` methods explain what ran.
//!   [`Snapshot::followed_tombstones`] is the one routine that turns a stored
//!   link into those reads, which repair and the death prune both run.
//! - [`Snapshot::documents_named`] — every document of one filename stem, which
//!   a plan's match set by stem is judged on.
//! - [`Request::death_prune_unit`] — one unit of the death prune.
//!   It keeps a death only while lane 2 has not read it, up to one
//!   unread death per live document, or while the move-following reads return
//!   it for a link that is broken now. A [`DeathPrunePass`] holds a pass's
//!   cursors between units, and [`Request::death_floor`] the highest
//!   generation any unit has removed, which [`StoreReading::death_floor`] and
//!   [`FeedRead::death_floor`] carry to lane 2.
//! - [`audit`] — one vault's audit history, in a database of its own that is
//!   never rebuilt and shares nothing with the rest of this crate.
//! - [`ddl`] — the store schema, designed whole, and its fingerprint.
//! - [`DocumentPath`] — the segment-aware path representation the suffix
//!   resolution ladder is indexed by.
//! - [`TargetClass`] — the one resolver: a target compiled for its root, over
//!   the normalized suffix key and less the
//!   places its schema's ambiguity-ignore set names.
//!
//! # The shapes the API is built out of
//!
//! **The fact types are the store's own, not the wire's.** The store↔host seam
//! is inside one process; a wire type belongs to the client/host seam, and
//! putting one here would make the vocabulary every surface renders answerable
//! to what a column happens to need. The host maps the text layer's output onto
//! these types, which is the same mapping it already performs to compose them.
//!
//! **Counters are per request and never process-global.** A request carries its
//! own set, so what one request derived is readable without subtracting two
//! readings of a shared number — which is what makes a zero-on-warm bar mean
//! anything once a second request exists.
//!
//! # What is deliberately not here yet
//!
//! - **Which documents a change reaches.** An increment applies the changeset it
//!   is handed; deciding what belongs in one — what the watcher's facts imply,
//!   what a plan's blast radius is — is orchestration's, and so is re-recording
//!   the findings the increment discarded by class.
//! - **Anything that reads a document.** One parser, and it is not this crate.

pub mod audit;
pub mod ddl;
pub mod similarity;

#[cfg(feature = "induced-failure")]
pub use norn_db::profiling;

mod anchor;
mod construction;
mod count;
mod counters;
mod death_prune;
mod describe;
pub mod early;
mod error;
mod facts;
#[cfg(feature = "induced-failure")]
mod faults;
mod feed;
mod fields;
mod find;
mod get;
mod hash;
mod health;
mod held_frontmatter;
mod held_links;
mod increment;
mod json;
mod link;
mod moved;
mod named;
mod path;
mod read;
mod read_budget;
pub use read_budget::{
    ReadBudget, ReadBudgetCensus, ReadBudgetPolicy, ReadGroup, ReadNeed, Retirement,
};
mod repair_advisory;
mod request;
mod resolve;
mod rule_set;
mod search;
#[cfg(feature = "induced-failure")]
#[doc(hidden)]
pub mod startup_audit;
mod store;
mod validate;
mod verification;
mod write_path;

pub use construction::{
    ConstructionFinish, ContentWrite, Step, StepGroup, StructureInput, TargetCandidate,
};
pub use count::{
    COUNT_RESULT_STATEMENTS, COUNT_STATEMENTS, CountPlan, CountResultStatement,
    CountRetentionPolicy, CountStatement, CountWork, Counted, DEFAULT_SUMMARY_GROUPS, GroupMember,
    STANDING_KEYS,
};
pub use counters::{DerivationCounters, SnapshotCounters, StorePerfCounters, perf_counters};
pub use death_prune::{
    DEATH_PRUNE_LEAST_ROWS, DEATH_PRUNE_STATEMENTS, DEATH_PRUNE_UNIT_REMOVALS,
    DEATH_PRUNE_UNIT_ROWS, DeathPruneMarks, DeathPrunePass, DeathPrunePhase, DeathPruneStatement,
    DeathPruneUnit, DeathPruneWork, ReadThrough,
};
pub use describe::{DESCRIBE_STATEMENTS, DescribePlan, DescribeStatement, DescribeWork, Described};
pub use error::StoreError;
pub use facts::{
    AnchorReadings, BlockFact, CANDIDATE_HEAD, CandidateFact, DerivationVersion, DocumentFacts,
    FeedDocument, FeedTombstone, FindingFacts, HeadingFact, IndexedTerm, Invalidation, LinkAnchor,
    LinkFact, LinkFamily, PillarReport, Provenance, SchemaPin, Span, StoredDocument, StoredFacts,
    StoredFinding, StoredLink, StoredLinkKey, StoredPathOrder, StoredRuleSet, StoredSuffixKeys,
    StoredTag, StoredTarget, StoredTombstone, TagFact, TagSource, TargetTypes, VaultSchemaPin,
};
#[cfg(feature = "induced-failure")]
pub use faults::induced_failure;
pub use feed::{FeedRead, FeedSource};
pub use fields::{
    ContentModel, FieldContainer, FieldDeclaration, FieldRow, FieldRows, FieldValueType, LinkKey,
    OffsetSpelling, TAG_CARRIER, TextPlace, TypedOrder,
};
pub use find::{
    BODY_ROW_CEILING, FIND_STATEMENTS, FindPlan, FindStatement, FindWork, Found,
    NESTED_ROW_CEILING, Nested, NestedRows, PageDirection,
};
pub use get::{
    ANSWER_BODY_CEILING, DocumentText, GET_STATEMENTS, GetPlan, GetStatement, GetWork, Gotten,
    HeldHeadings, NamedSection, SectionAt,
};
pub use hash::{selection_digest, value_head};
pub use health::resolution::{
    BeforeTargets, LinkChange, PathOverlay, PlanSide, ProbedLink, ResolutionWork, TargetNaming,
};
pub use health::run::ResolutionStatement;
pub use health::{KeySummaries, LinkSelection};
pub use held_frontmatter::{
    HELD_FRONTMATTER_STATEMENTS, HeldBlock, HeldFrontmatter, HeldFrontmatterPlan,
    HeldFrontmatterStatement,
};
pub use held_links::{HELD_LINKS_STATEMENTS, HeldLinks, HeldLinksPlan, HeldLinksStatement};
pub use increment::{
    CONTENT_FINDING_KIND, Change, DerivedFinding, IncrementOutcome, IncrementProvenance,
};
pub use json::{
    FrontmatterValue, MAX_FRONTMATTER_DEPTH, canonical_json, frontmatter_of_projection,
};
pub use link::{
    named_paths, query_leaf, relative_spelling, relative_wikilink_spelling, rooted_spelling,
    spelled_path, spelled_place, suffix_spelling,
};

pub use moved::{MOVED_STATEMENTS, MovedPlan, MovedStatement, MovedTombstone};
pub use named::{NamedDocument, NamedPlan};
pub use read::{
    DEFAULT_PAGE, FieldMatch, FieldOrder, FindingLink, IN_VALUES_CEILING, MATCHED_DRIVE_FACTOR,
    MERGED_SOURCE_VALUES, MatchedColumn, NULL_SKIP_CEILING, PageRefusal, PartialText, READ_FILTERS,
    ReadBound, ReadFilter, ReadStatement, SimilarStems, SimilarStemsPlan, SimilarStemsWork,
    StemCandidate, StemMatches, TargetAmbiguity, page_limit,
};
pub use verification::{Verification, VerificationPoint, VerificationSource, VerificationStop};
// The open ceremony's own vocabulary, which is this crate's too: a store is
// one client of that ceremony, and the rung a disagreement names is the same
// rung whichever database met it.
pub use norn_db::{AtRest, ColumnRead, EmittedPlan, OpenOutcome, PlanStep, RebuildReason};
pub use path::{
    ClassKey, DirectoryPrefix, DocumentPath, PathKey, RENDERED_MARKER, SuffixKey, SuffixProbe,
    comparison_key, rendered_folder_name, suffix_probe,
};
pub use request::{
    DiscardScope, ExplainedStatement, FINDING_ID_CHUNK, FeedCursor, FindingCursor, InventoryEntry,
    MAX_PAGE, POINT_READS, ReloadDocument, ReloadJudgment, Request, RuleSetCursor, STATEMENTS,
    SchemaReloadError, SchemaReloadOutcome, SchemaReloadPin, SchemaReloadPlan, SubjectScope,
};
pub use resolve::{AmbiguityIgnore, TargetClass};
pub use search::{
    Candidate, Candidates, FeedRows, Held, HitRows, LexicalQuery, SEARCH_STATEMENTS, SearchPlan,
    SearchStatement, SearchWork, Searched,
};
pub use store::{
    ConnectionTurn, ReaderMint, RecordedStoreSchema, SNAPSHOT_ESTABLISHMENT_STATEMENTS, Snapshot,
    SnapshotReader, Store, StoreMode, StoreReading,
};
pub use validate::{
    RepairBatch, RepairSelection, VALIDATE_STATEMENTS, ValidatePlan, ValidateStatement,
    ValidateWork, Validated, Validation,
};
pub use write_path::{WRITE_STATEMENTS, WriteStatement};

pub use repair_advisory::{
    REPAIR_ADVISORY_STATEMENTS, RepairAdvisoryPlan, RepairAdvisoryStatement, RepairFieldTally,
    RepairKeyRead, RepairSpellingTally,
};
