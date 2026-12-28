//! Where a page stopped, and what has moved under it since.
//!
//! **A cursor is a typed envelope rendered as one opaque string.** The fields
//! are a wire type like any other — they derive their serialization and their
//! schema — and the wrapping is what makes the value opaque: URL-safe base64
//! of the canonical JSON of those fields. A client is handed the string,
//! passes it back unchanged, and branches on nothing inside it. That is the
//! whole of the contract, and it is why the shape may grow a field without a
//! client learning anything.
//!
//! **One position has one spelling, and the read path holds it to that.** The
//! fields are parsed and then re-encoded, and a string that is not byte for
//! byte that re-encoding names no position: a spelling that carries a field
//! the fields do not hold, writes them in another order, or leaves an optional
//! one out where its canonical form includes it is a string this crate never
//! minted. Retained-count metadata is omitted for legacy tuple envelopes, the
//! fingerprint of the query where none was recorded, and the day `today` was
//! read as for a request that did not say it. Canonicality is what makes the
//! opaque string comparable as a value rather than as a structure a reader
//! would have to normalize first.
//!
//! **Opaque is not encrypted, and it is not a promise of privacy.** Anyone may
//! decode one; what the rendering buys is that nobody *builds* one. A position
//! spelled by a client is a position no answer minted, and the parts a cursor
//! carries — the establishment it was taken under, the key its order stopped
//! at, the fingerprint of its query, where one was recorded, and the day its
//! request's `today` was read as, where it said `today` — are the parts a
//! continuation is judged against.
//!
//! **The key carries the order's parts, not an offset.** Paging by offset
//! re-reads rows under a moving corpus and skips or repeats them; a key is the
//! tuple the order sorts by, so the next page starts after the last row
//! whatever was written in between. One variant per paged row type, each
//! carrying its own total order, because two row types with one key shape
//! would be two orders sharing a spelling.
//!
//! **A cursor carries no filter, a fingerprint of them, and one day.** A
//! continuation repeats the request's filters itself. A cursor records a
//! fingerprint of the parts of its request that choose the rows
//! ([`Cursor::query`]), so a continuation sending other parts is refused
//! rather than answered from a place in another list. One that records none,
//! as an earlier build's did, is judged on its other parts alone. The word `today` in a filter means another day once
//! midnight passes, so a page answered for `today` records in its cursor the
//! day that was ([`Cursor::today`]), and a continuation asking for `today`
//! reads that day and no clock. The cursor of a request that did not say
//! `today` records none and is spelled as if there were no such part.
//!
//! **Movement is reported against the source being paged.** A retained count
//! continuation reads its original result and reports no movement relative to
//! `counted_at`; the outer answer reading reports current acquisition and trust.
//! Expired retained results refuse rather than silently re-aggregating. A tuple
//! continuation newly admitted to retention reports ordinary source movement.
//! A source continuation against a changed
//! establishment still answers: what moved rides back with the page so a
//! consumer can say how the ground shifted. Four rules decide a continuation,
//! read against the snapshot the cursor carries:
//!
//! - The epoch differs: the derived state was rebuilt under the vault, and
//!   `epoch` is reported.
//! - The epoch is the same and the generation differs *in either direction*:
//!   `generation` is reported. Writes landing after a cursor was minted move
//!   it forward; a generation that moved backwards inside one epoch is a
//!   database that is not the one the cursor named, and hiding that is worse
//!   than reporting it.
//! - The cursor carries a sidecar revision, and the snapshot's is absent or
//!   differs in the sidecar's epoch or in the revision within it:
//!   `sidecar_revision` is reported. The pair is the identity, because a
//!   sidecar rebuilt under a new epoch counts its revisions again from the
//!   start, so an equal revision under another sidecar epoch is another state.
//!   The sidecar's epoch is its own and not the store's: a store rebuilt under
//!   a sidecar that has not moved reports `epoch` alone.
//! - The cursor carries a schema fingerprint and the snapshot's is absent or
//!   different: the continuation is refused as an order that changed.
//!
//! The report is in one fixed order — epoch, generation, sidecar revision — so
//! a consumer reads it rather than sorting it.
//!
//! **A source continuation refuses a change of *order*.** The rows a key
//! names are in a sequence that no longer exists, so the page is refused
//! rather than answered from a position that means something else. A cursor
//! minted under no fingerprint was ordered rawly, and a raw order does not
//! change with the schema, so these rules never refuse such a cursor; an
//! answer that also judges a cursor against the order its request names
//! refuses it where that order is typed ([`CursorOrderChanged`]). A document
//! key names the sort key and direction its page was read in, so such an
//! answer refuses a document cursor continued in another key or direction
//! too: the fingerprint says which schema an order is taken under, and the key
//! says which order it is. A hit key names the ladder its page was ranked by,
//! and [`Cursor::ranked_continuation`] refuses a hit cursor continued under
//! another ladder: each ladder ranks on its own scale, so a score and a path
//! taken from one ranking name no position in another. Hits, facets, findings
//! and a collection's ordinals are in no schema's order and no page of them
//! mints a fingerprint, so an answer paging them refuses a cursor carrying one
//! as naming no position among its rows rather than as an order that changed.
//! A repair's documents stand with them: a batch walks them in path order, a
//! raw order of the paths that no schema changes, so a repair cursor is to be
//! minted under no fingerprint. These rules do not enforce that, since the
//! key carries none; what keeps a repair cursor from continuing another
//! answer is its own row type ([`PagedRows::RepairDocument`]).
//!
//! **Two asymmetries follow from those rules.** A cursor minted without a
//! sidecar revision and continued where a sidecar now answers reports nothing
//! about it: its position was taken without one, so there is no revision it
//! moved from. A typed cursor continued where no fingerprint stands refuses:
//! the sequence its key names a position in is a schema's, and an
//! establishment reading no schema is not walking that sequence.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::base64url;
use crate::calendar::CalendarDay;
use crate::finding::FindingKind;
use crate::read::count::{GroupEntry, GroupKey};
use crate::read::find::Sort;
use crate::read::get::CollectionSelector;
use crate::read::search::RungSet;

/// What a facet row is a facet of.
///
/// On the wire a kind is the flat string itself: `"declared_field"`,
/// `"path_rule"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FacetKind {
    /// A field the vault's schema declares.
    DeclaredField,
    /// A field the vault's documents carry, declared or not.
    ObservedField,
    /// A tag the vault's schema declares.
    DeclaredTag,
    /// A path rule the vault's schema states.
    PathRule,
    /// A pattern the vault's tag facet admits beyond its literal names.
    TagPattern,
    /// What the vault says about a tag its facet does not admit.
    UndeclaredTags,
    /// A named rule the vault's schema declares for making a document.
    CreationRule,
    /// Where the vault's schema says untyped capture lands.
    Inbox,
    /// A named rule the vault's schema states about the documents it selects.
    Rule,
    /// A folder that directly holds a Markdown document the vault includes,
    /// observed rather than declared.
    Folder,
}

impl FacetKind {
    /// Every kind the vocabulary holds, in declaration order. A kind's code
    /// is its name, not its place here, and the order a page reads kinds in
    /// is the byte order of those codes, so adding a kind changes no other
    /// kind's code.
    pub const ALL: [FacetKind; 10] = [
        FacetKind::DeclaredField,
        FacetKind::ObservedField,
        FacetKind::DeclaredTag,
        FacetKind::PathRule,
        FacetKind::TagPattern,
        FacetKind::UndeclaredTags,
        FacetKind::CreationRule,
        FacetKind::Inbox,
        FacetKind::Rule,
        FacetKind::Folder,
    ];

    /// Every kind, in the byte order of its code, which is the order a page
    /// of facets reads the kinds in: every facet of one kind before any of the
    /// next. It is the order a finding cursor reads its kinds in too, so every
    /// cursor that names a kind orders kinds one way.
    pub fn in_code_order() -> [FacetKind; 10] {
        let mut kinds = Self::ALL;
        kinds.sort_unstable_by_key(|kind| kind.as_str());
        kinds
    }

    /// The kind as the string it is on the wire.
    pub const fn as_str(&self) -> &'static str {
        match self {
            FacetKind::DeclaredField => "declared_field",
            FacetKind::ObservedField => "observed_field",
            FacetKind::DeclaredTag => "declared_tag",
            FacetKind::PathRule => "path_rule",
            FacetKind::TagPattern => "tag_pattern",
            FacetKind::UndeclaredTags => "undeclared_tags",
            FacetKind::CreationRule => "creation_rule",
            FacetKind::Inbox => "inbox",
            FacetKind::Rule => "rule",
            FacetKind::Folder => "folder",
        }
    }

    /// Whether a request naming no kind reports this one.
    ///
    /// Every kind is reported by default but the folder inventory, which is
    /// answered only where a request names it, so that an ordinary `describe`
    /// keeps its output and its cost: it neither reads nor pages folders.
    pub const fn reported_by_default(&self) -> bool {
        !matches!(self, FacetKind::Folder)
    }
}

/// A number that is no relevance score.
///
/// A score orders the ranked rows a cursor continues, so every value one holds
/// is a number two rows can be compared by. Infinity and a value that is not a
/// number are neither comparable nor spellable as JSON, and are refused here
/// instead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NonFiniteScore;

impl fmt::Display for NonFiniteScore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a relevance score is a finite number")
    }
}

impl std::error::Error for NonFiniteScore {}

/// A ranked hit's relevance, as the number the order sorts by.
///
/// On the wire a score is that number itself: `0.5`. It is finite: a score
/// that is infinite, or is not a number at all, has no spelling here and is
/// refused when one is built and when one is read alike.
#[derive(Clone, Copy, Debug, JsonSchema, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Score(f64);

// A score is finite by construction, so equality is reflexive and a score
// is as comparable as any value a plan can carry inside a cursor.
impl Eq for Score {}

impl Score {
    /// `score` as a relevance score, if it is finite.
    ///
    /// This is the read path as well as the constructor, so a score that
    /// crossed the seam is a score that parsed: there is no representation of
    /// a non-finite one on either side of it.
    pub fn new(score: f64) -> Result<Score, NonFiniteScore> {
        if score.is_finite() {
            Ok(Score(score))
        } else {
            Err(NonFiniteScore)
        }
    }

    /// The score as the number it is, which is finite by construction.
    pub const fn get(self) -> f64 {
        self.0
    }
}

impl fmt::Display for Score {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

impl<'de> Deserialize<'de> for Score {
    /// A score arrives as a number and is read back through the same grammar
    /// the constructor holds: a number that is not finite is no score, so it
    /// refuses the read rather than landing as a value nothing can order.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let score = f64::deserialize(deserializer)?;
        Score::new(score).map_err(D::Error::custom)
    }
}

/// Where one page of rows stopped, as the parts that row's order sorts by.
///
/// On the wire a key is an object tagged `row`:
/// `{"row":"document","order":{"key":{"by":"field","key":"due"},"direction":"ascending"},"sort":"2026-01-01","path":"notes/a.md"}`,
/// `{"row":"hit","ladder":["lexical"],"score":0.5,"path":"notes/a.md"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "row", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CursorKey {
    /// A document row: the order the page was read in, then the sort field's
    /// value, then the path.
    #[non_exhaustive]
    Document {
        /// The order the page was read in: the sort key and direction the
        /// answer ordered its rows by. That is the request's order, except
        /// where the answer read the rows in another one — a sort key the
        /// vault knows nothing of orders by path, ascending — and then it is
        /// the order the rows were actually read in. The value and the path
        /// are a position in this order and in no other.
        order: Sort,
        /// The sort field's value as its string sort key, and `null` for a
        /// document holding no value the order reads: the field is absent or
        /// null, or holds nothing usable, such as an empty list. Such a
        /// document orders before every document with a value under an
        /// ascending sort, and after every one of them under a descending one.
        sort: Option<String>,
        /// The document's path.
        path: String,
    },
    /// A ranked hit: the ladder the page was ranked by, then relevance
    /// descending, then the path.
    #[non_exhaustive]
    Hit {
        /// The rungs the answer ran, which is the ladder its selection resolved
        /// to. The score is on this ladder's scale, and the score and the path
        /// are a position in this ladder's ranking and in no other.
        ladder: RungSet,
        /// The hit's relevance score.
        score: Score,
        /// The document's path.
        path: String,
    },
    /// A tally row: the keys the page was grouped by, then the grouping tuple.
    #[non_exhaustive]
    Tally {
        /// The keys the page was grouped by, in the grouping's own order. The
        /// tuple is a position among the tallies of this grouping and of no
        /// other, so a count grouped by any other keys refuses the cursor.
        by: Vec<GroupKey>,
        /// The entries the row is grouped by, in the grouping's own order,
        /// spelled as the row spells them.
        group: Vec<GroupEntry>,
    },
    /// A finding row as a validate pages findings: the kind, in the byte
    /// order of its code, then the path, then the ordinal of the link the
    /// finding is about, then the finding's identifier.
    #[non_exhaustive]
    Finding {
        /// The kind the finding is filed under.
        kind: FindingKind,
        /// The path the finding stands at.
        path: String,
        /// The ordinal of the link the finding is about in the document at its
        /// path, and `null` for a finding about the document itself, which
        /// orders before every finding about one of its links.
        ordinal: Option<u64>,
        /// The finding's identifier, which orders the findings that share
        /// everything before it.
        id: u64,
    },
    /// A finding row as a get pages one document's findings: at the
    /// document's path, the ordinal of the link the finding is about, then the
    /// kind, in the byte order of its code, then the finding's identifier.
    #[non_exhaustive]
    DocumentFinding {
        /// The path of the document whose findings the page read.
        path: String,
        /// The ordinal of the link the finding is about in the document, and
        /// `null` for a finding about the document itself, which orders before
        /// every finding about one of its links.
        ordinal: Option<u64>,
        /// The kind the finding is filed under.
        kind: FindingKind,
        /// The finding's identifier, which orders the findings that share
        /// everything before it.
        id: u64,
    },
    // `norn-store` reads and mints this key in its repair batch read, which
    // `Host::repair` (Layer 5B, NORN-373) calls: it passes the key a batch
    // mints on as the continuation cursor of its plan's provenance.
    /// A repair's batch boundary: the path of the last document a batch
    /// covered. The next batch starts at the first document after it in path
    /// order. It is its own row type, so a finding cursor cannot continue a
    /// repair and a repair cursor cannot continue a validate.
    #[non_exhaustive]
    RepairDocument {
        /// The path of the last document the batch covered.
        path: String,
    },
    /// A facet row: the kind, in the byte order of its code, then the key in
    /// byte order.
    #[non_exhaustive]
    Facet {
        /// What the row is a facet of.
        kind: FacetKind,
        /// The facet's key.
        key: String,
    },
    /// A row of one nested collection of a document, paged by its position
    /// in that collection. The document and the collection are part of the
    /// key, because each collection is its own row type and its positions are
    /// its own order: a position among one document's headings names no place
    /// among its tags, or among another document's headings.
    #[non_exhaustive]
    Ordinal {
        /// The path of the document whose collection the page read.
        path: String,
        /// The collection the page read.
        of: CollectionSelector,
        /// The position the page stopped at.
        index: u64,
    },
    /// An entry of an audit history, newest first by its place in the
    /// history's order. The snapshot's epoch is the history.
    #[non_exhaustive]
    AuditEntry {
        /// A digest of what the page selected. The place is one in this
        /// selection and in no other.
        selection: String,
        /// The entry's place in the history's order.
        position: u64,
    },
}

impl CursorKey {
    /// A document row of a page read in `order`, stopped at `path`, whose
    /// sort field held `sort`.
    pub fn document(order: Sort, sort: Option<String>, path: impl Into<String>) -> Self {
        CursorKey::Document {
            order,
            sort,
            path: path.into(),
        }
    }

    /// A ranked hit of a page ranked by `ladder`, stopped at `path`, scored
    /// `score`.
    pub fn hit(ladder: RungSet, score: Score, path: impl Into<String>) -> Self {
        CursorKey::Hit {
            ladder,
            score,
            path: path.into(),
        }
    }

    /// A tally row of a page grouped by `by`, stopped at the grouping tuple
    /// `group`.
    pub fn tally(
        by: impl IntoIterator<Item = GroupKey>,
        group: impl IntoIterator<Item = GroupEntry>,
    ) -> Self {
        CursorKey::Tally {
            by: by.into_iter().collect(),
            group: group.into_iter().collect(),
        }
    }

    /// A finding row stopped at `id`, under `kind`, at `path`, about the link
    /// at `ordinal` or, where it is `None`, about the document.
    pub fn finding(
        kind: FindingKind,
        path: impl Into<String>,
        ordinal: Option<u64>,
        id: u64,
    ) -> Self {
        CursorKey::Finding {
            kind,
            path: path.into(),
            ordinal,
            id,
        }
    }

    /// A finding row of the document at `path`, stopped at `id`, under
    /// `kind`, about the link at `ordinal` or, where it is `None`, about the
    /// document.
    pub fn document_finding(
        path: impl Into<String>,
        ordinal: Option<u64>,
        kind: FindingKind,
        id: u64,
    ) -> Self {
        CursorKey::DocumentFinding {
            path: path.into(),
            ordinal,
            kind,
            id,
        }
    }

    // `norn-store`'s repair batch read mints this key when a batch ends with
    // documents remaining, and `Host::repair` (Layer 5B, NORN-373) hands it to
    // the caller as the plan's continuation cursor.
    /// A repair batch whose last document was the one at `path`.
    pub fn repair_document(path: impl Into<String>) -> Self {
        CursorKey::RepairDocument { path: path.into() }
    }

    /// A facet row stopped at `key`, under `kind`.
    pub fn facet(kind: FacetKind, key: impl Into<String>) -> Self {
        CursorKey::Facet {
            kind,
            key: key.into(),
        }
    }

    /// The nested collection `of` of the document at `path`, stopped at
    /// `index`.
    pub fn ordinal(path: impl Into<String>, of: CollectionSelector, index: u64) -> Self {
        CursorKey::Ordinal {
            path: path.into(),
            of,
            index,
        }
    }

    /// An audit entry stopped at `position`, in the selection whose digest is
    /// `selection`.
    pub fn audit_entry(selection: impl Into<String>, position: u64) -> Self {
        CursorKey::AuditEntry {
            selection: selection.into(),
            position,
        }
    }

    /// The rows this key names a position among.
    pub const fn rows(&self) -> PagedRows {
        match self {
            CursorKey::Document { .. } => PagedRows::Document,
            CursorKey::Hit { .. } => PagedRows::Hit,
            CursorKey::Tally { .. } => PagedRows::Tally,
            CursorKey::Finding { .. } => PagedRows::Finding,
            CursorKey::DocumentFinding { .. } => PagedRows::DocumentFinding,
            CursorKey::RepairDocument { .. } => PagedRows::RepairDocument,
            CursorKey::Facet { .. } => PagedRows::Facet,
            CursorKey::Ordinal { of, .. } => PagedRows::Collection { of: *of },
            CursorKey::AuditEntry { .. } => PagedRows::AuditEntry,
        }
    }
}

/// The rows a page is read over: the row a cursor names a position among, or
/// the rows a request pages.
///
/// On the wire it is an object tagged `row`, the tag a cursor key carries:
/// `{"row":"document"}`, `{"row":"collection","of":"links"}`. A get paging a
/// document's findings pages `{"row":"document_finding"}`, the rows a
/// document finding's cursor names a position among, and every other
/// collection by its position in it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "row", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PagedRows {
    /// Documents, as a find pages them.
    Document,
    /// Ranked hits, as a search pages them.
    Hit,
    /// Tallies, as a count pages them.
    Tally,
    /// Findings, as a validate pages them.
    Finding,
    /// One document's findings, as a get pages them.
    DocumentFinding,
    // `norn-store` pages these rows in its repair batch read, which
    // `Host::repair` (Layer 5B, NORN-373) calls, and the refusals name a
    // cursor of this row type.
    /// Documents, as a repair batches them.
    RepairDocument,
    /// Facets, as a describe pages them.
    Facet,
    /// One nested collection of a document, by position in it, as a get
    /// pages every collection but the findings.
    Collection {
        /// The collection.
        of: CollectionSelector,
    },
    /// Records and marks of an audit history, as an audit pages them.
    AuditEntry,
}

impl PagedRows {
    /// Whether the answer paging these rows filters them by a conjunction.
    const fn are_filtered(self) -> bool {
        match self {
            PagedRows::Document
            | PagedRows::Hit
            | PagedRows::Tally
            | PagedRows::Finding
            | PagedRows::RepairDocument => true,
            PagedRows::DocumentFinding
            | PagedRows::Facet
            | PagedRows::Collection { .. }
            | PagedRows::AuditEntry => false,
        }
    }
}

/// Which sidecar state an answer read: the sidecar's own epoch, and how many
/// commits the sidecar had made within that epoch.
///
/// On the wire an object of the two: `{"epoch":"sidecar-1","revision":4}`.
/// The pair, never the bare revision, is the identity: a sidecar rebuilt under
/// a new epoch counts its revisions again from the start, so a revision
/// compared across two epochs compares nothing.
///
/// The revision is the sidecar's own commit count and never the store
/// generation the sidecar has consumed up to: two answers at one store
/// generation may read a sidecar at two revisions, and one sidecar revision
/// may stand across many store generations. How far a sidecar trails the
/// store is a rung's freshness, not this.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct SidecarRevision {
    /// The sidecar's own epoch, which is not the store's.
    pub epoch: String,
    /// How many commits the sidecar had made within that epoch: its own
    /// count, and never the store generation it has consumed.
    pub revision: u64,
}

impl SidecarRevision {
    /// The sidecar state at `revision` within the sidecar epoch `epoch`.
    pub fn new(epoch: impl Into<String>, revision: u64) -> Self {
        SidecarRevision {
            epoch: epoch.into(),
            revision,
        }
    }
}

/// What a cursor was minted under, and what an establishment reads now.
///
/// On the wire a snapshot is a plain object: the database the answer came
/// from, how far its writes had got, the fingerprint of the schema the order
/// was taken under where one applies, and the sidecar revision a search was
/// answered against where one applies.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Snapshot {
    /// The database the answer was read from.
    pub epoch: String,
    /// The last write generation committed to that database when the answer
    /// was established.
    pub generation: u64,
    /// The fingerprint of the schema the order was taken under, and `null`
    /// where the order was raw.
    pub schema_fingerprint: Option<String>,
    /// The sidecar state the answer read, and `null` where the answer read no
    /// sidecar. A cursor carrying `null` reports nothing about a sidecar
    /// whatever its continuation reads.
    pub sidecar_revision: Option<SidecarRevision>,
}

impl Snapshot {
    /// The reading an answer was established under.
    pub fn new(
        epoch: impl Into<String>,
        generation: u64,
        schema_fingerprint: Option<String>,
        sidecar_revision: Option<SidecarRevision>,
    ) -> Self {
        Snapshot {
            epoch: epoch.into(),
            generation,
            schema_fingerprint,
            sidecar_revision,
        }
    }
}

/// What moved between a cursor being minted and its continuation being
/// answered.
///
/// On the wire a movement is the flat string itself: `"epoch"`,
/// `"generation"`, `"sidecar_revision"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Moved {
    /// The database is not the one the cursor was minted from: the derived
    /// state was rebuilt under it.
    Epoch,
    /// Writes landed in the same database after the cursor was minted, or the
    /// count they landed under is behind the one the cursor named.
    Generation,
    /// The cursor read a sidecar, and the answer reads it at another
    /// revision, under another sidecar epoch, or not at all. A sidecar the
    /// answer reads where the cursor read none is not reported: the cursor's
    /// position was taken without one, so there is no revision it moved from.
    SidecarRevision,
}

/// A continuation whose order no longer exists.
///
/// The cursor names a position in an order the request does not read: an
/// order taken under another schema's fingerprint, another sort key or
/// direction, or a ranking by another ladder. The sequence its key names a
/// position in is not the sequence the answer would walk, so the page is
/// refused rather than answered from a position that means something else.
///
/// The detail says which order was asked for and which one stands. The two
/// fingerprints name the schema each order is taken under: `minted_under` is
/// `null` for a cursor minted in an order no schema gives, and `current` where
/// the order that stands is raw. Where the cursor records the order its page
/// was read in, `orders` names that order and the request's, as one pair of
/// one row kind: a document cursor records the sort key and direction its page
/// was read in, and a hit cursor records the ladder its page was ranked by.
/// `orders` is `null` where the cursor records no such order.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct CursorOrderChanged {
    /// The fingerprint the cursor was minted under, and `null` where it was
    /// minted in an order no schema gives.
    pub minted_under: Option<String>,
    /// The fingerprint the establishment reads now, and `null` where the order
    /// that stands is raw.
    pub current: Option<String>,
    /// The order the cursor's page was read in and the order the request's
    /// page is read in, of the one row kind the cursor is a position among,
    /// and `null` where the cursor records no order.
    // Boxed so the refusal every continuation may return stays small; the
    // bytes are the pair's either way.
    pub orders: Option<Box<OrderPair>>,
}

impl CursorOrderChanged {
    /// An order that changed between `minted_under` and `current`.
    pub fn new(minted_under: impl Into<String>, current: Option<String>) -> Self {
        CursorOrderChanged {
            minted_under: Some(minted_under.into()),
            current,
            orders: None,
        }
    }

    /// An order that changed from one no schema gives to `current`.
    pub fn minted_raw(current: Option<String>) -> Self {
        CursorOrderChanged {
            minted_under: None,
            current,
            orders: None,
        }
    }

    /// This change, between a page of documents read in `cursor` and one the
    /// request reads in `request`. It replaces any pair already named.
    #[must_use]
    pub fn in_orders(self, cursor: Sort, request: Sort) -> Self {
        CursorOrderChanged {
            orders: Some(Box::new(OrderPair::Document { cursor, request })),
            ..self
        }
    }

    /// This change, between a page of hits ranked by `cursor` and one the
    /// request ranks by `request`. It replaces any pair already named.
    #[must_use]
    pub fn in_ladders(self, cursor: RungSet, request: RungSet) -> Self {
        CursorOrderChanged {
            orders: Some(Box::new(OrderPair::Hit { cursor, request })),
            ..self
        }
    }
}

/// The two orders a refused continuation stands between: the cursor's and the
/// request's, of one row kind.
///
/// On the wire an object tagged `row`, as the cursor key it is taken from is:
/// `{"row":"document","cursor":{"key":{"by":"path"},"direction":"ascending"},"request":{"key":{"by":"field","key":"due"},"direction":"descending"}}`,
/// `{"row":"hit","cursor":["lexical"],"request":["lexical","vector"]}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "row", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OrderPair {
    /// Two document orders.
    #[non_exhaustive]
    Document {
        /// The order the cursor's page was read in.
        cursor: Sort,
        /// The order the request's page is read in: the request's sort, or
        /// the path ascending where its sort key is outside the field
        /// universe.
        request: Sort,
    },
    /// Two ladders a page of hits is ranked by.
    #[non_exhaustive]
    Hit {
        /// The ladder the cursor's page was ranked by.
        cursor: RungSet,
        /// The ladder the request's page is ranked by: the one its selection
        /// resolved to when it was answered.
        request: RungSet,
    },
}

/// Where a hit cursor resumes the ranking it was minted in, and what moved
/// under it: what [`Cursor::ranked_continuation`] answers for a cursor it
/// continues. It is a judgment in process and never crosses the wire.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct HitResume<'a> {
    /// The score of the hit the page stopped after.
    pub score: Score,
    /// The path of the hit the page stopped after.
    pub path: &'a str,
    /// What moved between the cursor being minted and the reading it is
    /// continued against.
    pub moved: Vec<Moved>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
struct RetainedCount {
    id: String,
    binding: String,
}

/// Where a page stopped.
///
/// On the wire a cursor is one opaque string a client passes back unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cursor {
    snapshot: Snapshot,
    key: CursorKey,
    retained_count: Option<RetainedCount>,
    today: Option<CalendarDay>,
    query: Option<String>,
}

impl Cursor {
    /// The cursor a page minted at `key`, under the establishment `snapshot`
    /// it was answered from.
    pub const fn new(snapshot: Snapshot, key: CursorKey) -> Self {
        Cursor {
            snapshot,
            key,
            retained_count: None,
            today: None,
            query: None,
        }
    }

    /// This cursor, of a page whose request's choosing parts have the
    /// fingerprint `query`.
    #[must_use]
    pub fn with_query(mut self, query: impl Into<String>) -> Self {
        self.query = Some(query.into());
        self
    }

    /// The fingerprint of the parts that chose the rows of the page this
    /// cursor stopped, or `None` where it records none.
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// This cursor, of a page answered with `today` read as `day`.
    #[must_use]
    pub const fn with_today(mut self, day: CalendarDay) -> Self {
        self.today = Some(day);
        self
    }

    /// The day `today` was read as when this cursor's page was answered, or
    /// `None` where the request did not say `today`.
    pub const fn today(&self) -> Option<CalendarDay> {
        self.today
    }

    /// Continue an immutable count result, with its tuple position kept in the key.
    pub fn retained_count(
        snapshot: Snapshot,
        by: impl IntoIterator<Item = GroupKey>,
        group: impl IntoIterator<Item = GroupEntry>,
        id: impl Into<String>,
        binding: impl Into<String>,
    ) -> Self {
        Self {
            snapshot,
            key: CursorKey::tally(by, group),
            retained_count: Some(RetainedCount {
                id: id.into(),
                binding: binding.into(),
            }),
            today: None,
            query: None,
        }
    }

    /// The immutable result this count continuation reads, if one was admitted.
    pub fn retained_count_id(&self) -> Option<&str> {
        self.retained_count
            .as_ref()
            .map(|result| result.id.as_str())
    }

    /// The selection digest bound to a retained result.
    pub fn retained_count_binding(&self) -> Option<&str> {
        self.retained_count
            .as_ref()
            .map(|result| result.binding.as_str())
    }

    /// The tuple position, detached from a retained result when the request changes.
    pub fn without_retained_count(&self) -> Self {
        Cursor {
            retained_count: None,
            ..self.clone()
        }
    }

    /// The establishment this page was answered from, which is what a
    /// continuation is judged against.
    pub const fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Where the page stopped.
    pub const fn key(&self) -> &CursorKey {
        &self.key
    }

    /// What has moved between this cursor being minted and `now`, or the
    /// refusal that the order it names no longer exists.
    ///
    /// The four rules and the fixed report order are the module's own, stated
    /// once there rather than restated per caller.
    pub fn continuation(&self, now: &Snapshot) -> Result<Vec<Moved>, CursorOrderChanged> {
        if let Some(minted_under) = &self.snapshot.schema_fingerprint
            && now.schema_fingerprint.as_deref() != Some(minted_under.as_str())
        {
            return Err(CursorOrderChanged::new(
                minted_under,
                now.schema_fingerprint.clone(),
            ));
        }

        let epoch_moved = self.snapshot.epoch != now.epoch;
        let mut moved = Vec::new();
        if epoch_moved {
            moved.push(Moved::Epoch);
        } else if self.snapshot.generation != now.generation {
            moved.push(Moved::Generation);
        }
        if let Some(minted) = &self.snapshot.sidecar_revision
            && now.sidecar_revision.as_ref() != Some(minted)
        {
            moved.push(Moved::SidecarRevision);
        }
        Ok(moved)
    }

    /// Where this cursor resumes a page of hits ranked by `ladder` — the
    /// score and the path of the hit it stopped after — and what has moved
    /// between its minting and `now`, or the refusal that the order it names
    /// no longer exists; `None` where the cursor is no hit's, which names no
    /// position in any ranking.
    ///
    /// A hit cursor minted under another ladder is refused: its score and path
    /// are a position in that ladder's ranking, on that ladder's scale, and in
    /// no other. Every refusal of a hit cursor names both ladders, beside the
    /// two fingerprints.
    pub fn ranked_continuation(
        &self,
        now: &Snapshot,
        ladder: &RungSet,
    ) -> Option<Result<HitResume<'_>, CursorOrderChanged>> {
        let CursorKey::Hit {
            ladder: minted,
            score,
            path,
        } = &self.key
        else {
            return None;
        };
        let in_ladders =
            |changed: CursorOrderChanged| changed.in_ladders(minted.clone(), ladder.clone());
        if minted != ladder {
            let current = now.schema_fingerprint.clone();
            return Some(Err(in_ladders(match &self.snapshot.schema_fingerprint {
                Some(minted_under) => CursorOrderChanged::new(minted_under, current),
                None => CursorOrderChanged::minted_raw(current),
            })));
        }
        Some(
            self.continuation(now)
                .map(|moved| HitResume {
                    score: *score,
                    path,
                    moved,
                })
                .map_err(in_ladders),
        )
    }
}

/// The cursor's fields, which are what the opaque string is an encoding of:
/// the establishment the page was answered from, and the key it stopped at.
///
/// The wire shape stays a derive: the field names, the nesting of the
/// snapshot, the tag of the key and the treatment of an absent fingerprint are
/// all serde's reading of this struct, and the only thing written by hand is
/// the wrapping around it. The snapshot nests rather than flattening, so the
/// bytes carry the same pair the type does and the canonical encoding is one
/// derive's output rather than a merge of two.
#[derive(Deserialize, Serialize)]
struct CursorFields {
    snapshot: Snapshot,
    key: CursorKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained_count: Option<RetainedCount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    today: Option<CalendarDay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    query: Option<String>,
}

/// The characters a cursor is spelled in.
const CURSOR_PATTERN: &str = "^[A-Za-z0-9_-]+$";

/// What a string that is no position is told. The same sentence answers a
/// spelling that does not parse and a spelling that parses and is not the one
/// this crate mints: both name no position an answer handed out.
const NO_POSITION: &str = "the cursor names no position";

impl Serialize for Cursor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let fields = CursorFields {
            snapshot: self.snapshot.clone(),
            key: self.key.clone(),
            retained_count: self.retained_count.clone(),
            today: self.today,
            query: self.query.clone(),
        };
        let json = serde_json::to_vec(&fields).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&base64url::encode(&json))
    }
}

impl<'de> Deserialize<'de> for Cursor {
    /// A cursor arrives as the opaque string a page handed out, and is read
    /// back by decoding it, parsing the fields, and re-encoding them. A string
    /// that does not decode, that decodes to something these fields do not
    /// parse, or that is not byte for byte the re-encoding of what it parsed
    /// is not a position any answer minted, so it refuses the read.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        let bytes = base64url::decode(&text)
            .map_err(|error| D::Error::custom(format!("a cursor is one opaque string: {error}")))?;
        let fields: CursorFields = serde_json::from_slice(&bytes)
            .map_err(|error| D::Error::custom(format!("{NO_POSITION}: {error}")))?;
        let canonical = serde_json::to_vec(&fields).map_err(D::Error::custom)?;
        if canonical != bytes {
            return Err(D::Error::custom(format!(
                "{NO_POSITION}: one position has one spelling, and this is not it"
            )));
        }
        if fields.retained_count.is_some() && !matches!(fields.key, CursorKey::Tally { .. }) {
            return Err(D::Error::custom(NO_POSITION));
        }
        // Only an answer that filters documents reads `today`. A describe's
        // facets choose its rows, so its cursor records a query as theirs do.
        let rows = fields.key.rows();
        if (fields.today.is_some() && !rows.are_filtered())
            || (fields.query.is_some() && !rows.are_filtered() && rows != PagedRows::Facet)
        {
            return Err(D::Error::custom(NO_POSITION));
        }
        Ok(Cursor {
            snapshot: fields.snapshot,
            key: fields.key,
            retained_count: fields.retained_count,
            today: fields.today,
            query: fields.query,
        })
    }
}

impl JsonSchema for Cursor {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Cursor")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::Cursor")
    }

    /// One opaque string. The pattern is the alphabet it is spelled in, which
    /// is all a validator can say about it: what the string encodes is this
    /// crate's business and never a consumer's.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "Where a page stopped. Opaque: pass it back unchanged to continue, and read nothing out of it.",
            "pattern": CURSOR_PATTERN,
        })
    }
}

/// One page of rows, and where the next one begins.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(bound(serialize = "T: Serialize", deserialize = "T: DeserializeOwned"))]
#[non_exhaustive]
pub struct Page<T: JsonSchema + Serialize + DeserializeOwned> {
    /// The rows this page holds, in the order the request asked for.
    pub rows: Vec<T>,
    /// Where the next page begins, and `null` when this page is the last.
    pub next: Option<Cursor>,
    /// What moved between the cursor this page continued and the reading it
    /// was answered from. Empty when the continuation was exact, and empty on
    /// a first page, which continues nothing.
    pub moved: Vec<Moved>,
}

impl<T: JsonSchema + Serialize + DeserializeOwned> Page<T> {
    /// A page of `rows`, continuing at `next`, having moved by `moved`.
    pub fn new(rows: Vec<T>, next: Option<Cursor>, moved: Vec<Moved>) -> Self {
        Page { rows, next, moved }
    }
}
