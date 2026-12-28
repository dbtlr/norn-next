//! The store's own fact vocabulary — what a caller hands over, and what it
//! reads back.
//!
//! **These types are the store's, not the wire's.** The store↔host seam is
//! inside one process: a wire type crosses the client/host seam, and putting one
//! here would make the vocabulary that surfaces render answerable to what a
//! database column happens to need. The host maps the text layer's facts onto
//! these, which is the same mapping it already performs to compose them.
//!
//! Fields are plain and public. The crate is pre-1.0, so adding one is a cheap
//! breaking change a caller should see, and hiding them behind constructors
//! would buy nothing: there is no invariant between two fields of a fact that
//! the store does not check where it writes them.
//!
//! # Spans are positions in the whole file, and a fact carries no ordinal
//!
//! A span is a position in the whole file, frontmatter included: its byte
//! offset counts from the file's first byte and its line and column from the
//! file's first line. The stored body is the body alone, so
//! `documents.body_offset` is what a reader takes away from a span's byte
//! offset to index it.
//!
//! Order is the position in the slice. A fact carries no ordinal of its own
//! because the store assigns one from the slice index, which is exactly the
//! emission order the text layer contracts — and because two spellings of a
//! row's position could disagree. Field rows are the one exception: a field
//! row's ordinal is its place under its key rather than in a slice, and
//! [`crate::FieldRows::derive`] — the only thing that makes one — assigns it.
//!
//! # In and out are the same types, except where the projection is one-way
//!
//! The fact rows read back are the fact rows written, so a caller can compare
//! them and a re-derivation can be checked for having changed anything. The
//! document-level types differ in one place only: frontmatter goes in as a value
//! tree and comes back as the canonical JSON text it projected to, because that
//! projection does not run backwards. See [`crate::json`].

use std::collections::BTreeSet;

use norn_wire::{CaseFold, FindingKind, LinkAddressKind, Severity};

use crate::fields::{ContentModel, FieldRows};
use crate::json::FrontmatterValue;
use crate::path::{ClassKey, DocumentPath, PathKey};

/// A position in the whole file, frontmatter included: 1-based line and
/// column, 0-based byte offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub line: u64,
    pub column: u64,
    pub byte_offset: u64,
}

/// The written form a link was recognized from.
///
/// Plain rather than extensible: a third family arriving should break every
/// match that dispatches on this one, because a family whose resolution nobody
/// chose is the defect the closed set prevents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkFamily {
    Wikilink,
    Markdown,
}

impl LinkFamily {
    /// The whole vocabulary, which is what `links.family` is checked against.
    pub(crate) const ALL: &'static [LinkFamily] = &[LinkFamily::Wikilink, LinkFamily::Markdown];

    /// The family as `links.family` holds it.
    pub const fn as_str(self) -> &'static str {
        match self {
            LinkFamily::Wikilink => "wikilink",
            LinkFamily::Markdown => "markdown",
        }
    }

    /// The family as the wire names it.
    pub(crate) const fn wire(self) -> norn_wire::LinkFamily {
        match self {
            LinkFamily::Wikilink => norn_wire::LinkFamily::Wikilink,
            LinkFamily::Markdown => norn_wire::LinkFamily::Markdown,
        }
    }

    pub(crate) fn from_str(stored: &str) -> Option<Self> {
        match stored {
            "wikilink" => Some(LinkFamily::Wikilink),
            "markdown" => Some(LinkFamily::Markdown),
            _ => None,
        }
    }
}

/// Which home a tag was read from.
///
/// The two are read by different grammars — a body marker opens a run, a
/// frontmatter entry has to be a tag whole — so which one an author used is a
/// fact about the document rather than an implementation detail of the scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TagSource {
    Body,
    Frontmatter,
}

impl TagSource {
    /// The whole vocabulary, which is what `document_tags.source` is checked
    /// against.
    pub(crate) const ALL: &'static [TagSource] = &[TagSource::Body, TagSource::Frontmatter];

    /// The source as `document_tags.source` holds it.
    pub const fn as_str(self) -> &'static str {
        match self {
            TagSource::Body => "body",
            TagSource::Frontmatter => "frontmatter",
        }
    }

    pub(crate) fn from_str(stored: &str) -> Option<Self> {
        match stored {
            "body" => Some(TagSource::Body),
            "frontmatter" => Some(TagSource::Frontmatter),
            _ => None,
        }
    }
}

/// One link token, as syntax, beside the readings its heading anchor is
/// matched by.
///
/// There is no resolution field and no addressing mode: how this target
/// resolves derives from `protocol` and `family`, protocol first, in the one
/// place that derivation lives. The store derives the link's
/// [`LinkAddressKind`] from those at the write, through the wire's
/// [`norn_wire::LinkAddress::kind`], so it is read back ([`StoredLink`]) and
/// never handed over.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkFact {
    /// The top-level frontmatter field holding the link, and `None` for a body link.
    pub field: Option<String>,
    pub family: LinkFamily,
    /// A wikilink embed (`![[…]]`) or a Markdown image (`![alt](x)`). False for
    /// a plain Markdown link.
    pub embed: bool,
    /// The `protocol://` prefix, sentinel excluded. `None` is
    /// written-without-a-protocol, which is a distinct fact from any protocol.
    pub protocol: Option<String>,
    /// The target stem as written: no normalization, no percent-decoding, no
    /// default extension.
    pub target: String,
    pub title: Option<String>,
    /// The place inside the target the link names, and `None` where it names
    /// none: a link written with no fragment, or with an empty one — `note#`,
    /// `note#^` — which names no place.
    pub anchor: Option<LinkAnchor>,
    /// Where the token begins, and `None` for a frontmatter link with no
    /// position to report: one written in a value whose bytes are not its
    /// text, or in a block whose fields cannot be told apart.
    pub span: Option<Span>,
}

/// The place inside its target a link names.
///
/// Neither text is empty: an empty anchor names no place, so it is no
/// anchor ([`LinkFact::anchor`]), and a write refuses an empty one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkAnchor {
    /// A heading anchor after `#`, as the text layer records it, beside the
    /// readings it is matched by, which the host takes from the text layer's
    /// section resolver: this crate reads no text.
    Heading {
        written: String,
        readings: AnchorReadings,
    },
    /// A block reference after `#^`, as the text layer records it.
    Block { id: String },
}

/// The readings a heading anchor is matched by beside the anchor itself, first
/// match winning: its text and the one other heading text it may name, each
/// against a heading's [`HeadingFact::reading`], and then the anchor as
/// written against a heading's slug, exactly.
///
/// Whether any heading of a document matches an anchor under the first
/// reading that matches one is whether any heading matches it under one of
/// the three, so a stored anchor's existence in a document is one predicate
/// over these and the stored headings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnchorReadings {
    /// The anchor as a heading reading.
    pub text: String,
    /// The one other heading text the anchor may name, as a heading reading:
    /// the text past its `#` markers where it has such markers, and otherwise,
    /// for a wikilink whose anchor was cut at `\|`, the anchor with that
    /// backslash.
    pub marked: Option<String>,
}

/// One heading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HeadingFact {
    pub level: u8,
    /// The heading's text with inline markup flattened.
    pub text: String,
    /// The heading's text as an anchor's text is compared with it, which the
    /// host takes from the text layer's section resolver: this crate reads no
    /// text. A heading anchor's text and marked readings
    /// ([`AnchorReadings`]) match this.
    pub reading: String,
    /// The anchor form, document-order dedupe suffix included. A heading
    /// anchor as written matches this.
    pub slug: String,
    pub span: Span,
    /// Where the heading construct ends and the section body begins, as a byte
    /// offset in the whole file like [`HeadingFact::span`].
    pub body_offset: u64,
    /// Whether the heading sits inside a blockquote or a list item, which is
    /// what makes a section replace addressed at it unsafe.
    pub inside_container: bool,
}

/// One block-id definition — the target side of a `#^` reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockFact {
    pub block_id: String,
    /// `None` where the caller cannot name the definition's position.
    pub span: Option<Span>,
}

/// One `#tag`, recorded as written.
///
/// The store keeps the name's fold beside it (`norn_wire::fold_tag`), computed
/// at the write, and every comparison of two tags reads the fold.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagFact {
    /// The name without the marker, nesting included, case as written.
    pub name: String,
    pub source: TagSource,
    /// `None` for a frontmatter tag whose entry's bytes cannot be named as one
    /// span.
    pub span: Option<Span>,
}

/// What the rules selecting a document hold the notes its wikilinks in one
/// frontmatter field reach to: the constraint the host's rule judgment
/// concludes per field, which the store judges wherever it judges the links.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetTypes {
    /// The `type` names a note may have, compared exactly; empty where the
    /// rules share none, which allows no type.
    pub allowed: BTreeSet<String>,
    /// Every rule contributing to the constraint, by name; never empty.
    pub rules: BTreeSet<String>,
    /// The highest severity of those rules.
    pub severity: Severity,
}

/// Everything one document says, as the store takes it.
///
/// A document's frontmatter and field rows are read, never assigned: a
/// caller that could assign one could leave it disagreeing with the other.
///
/// ```compile_fail,E0616
/// use norn_store::{DocumentFacts, DocumentPath};
///
/// let mut facts = DocumentFacts::new(
///     DocumentPath::new("a.md").expect("a path"),
///     "hash",
///     "body",
///     4,
/// );
/// facts.frontmatter = None;
/// ```
///
/// ```compile_fail,E0616
/// use norn_store::{DocumentFacts, DocumentPath, FieldRows};
///
/// let mut facts = DocumentFacts::new(
///     DocumentPath::new("a.md").expect("a path"),
///     "hash",
///     "body",
///     4,
/// );
/// facts.fields = FieldRows::default();
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentFacts {
    pub path: DocumentPath,
    /// The hash the filesystem seam computed over the bytes it read. Only a
    /// content hash concludes "unchanged".
    pub content_hash: String,
    /// The size of the whole document those bytes came from — frontmatter block
    /// included.
    ///
    /// A document is its frontmatter block and then its body, and the body runs
    /// to the end of it, so this **is** `body_offset` plus the body's length.
    /// The three are checked against each other where a document is written, and
    /// a set of them that does not add up is refused: it describes no file.
    pub byte_length: u64,
    /// The document's body, frontmatter block excluded.
    pub body: String,
    /// Where `body` begins in the document: the offset between the whole file,
    /// whose positions every span here is, and `body`.
    pub body_offset: u64,
    /// The frontmatter value tree, or `None` where there is no projection to
    /// make — no block, or a block that did not parse. Private, and set with
    /// `fields` through [`DocumentFacts::with_frontmatter`] alone.
    frontmatter: Option<FrontmatterValue>,
    /// How many **frontmatter-scoped** diagnostics the parse raised, which is
    /// what discriminates the two things `frontmatter: None` can mean: zero is
    /// "there was no block", and nonzero is "there was a block and it did not
    /// read". A count over every diagnostic a parse raised could not tell those
    /// apart once one diagnostic came from anywhere else, so the caller counts
    /// the frontmatter ones — a text-layer diagnostic's code says whether the
    /// note it files names the block.
    pub frontmatter_diagnostic_count: u32,
    /// Links in the text layer's contracted emission order.
    pub links: Vec<LinkFact>,
    /// Headings in document order.
    pub headings: Vec<HeadingFact>,
    /// Block-id definitions in document order.
    pub blocks: Vec<BlockFact>,
    /// Tags in the order they were read, both homes.
    pub tags: Vec<TagFact>,
    /// What the notes the frontmatter `links` of each field reach are held to,
    /// by the field ([`LinkFact::field`]): the one thing here that is not what
    /// the document says, since the pinned schema's rules decide it. Empty
    /// where no rule selecting the document constrains a field it holds.
    pub target_types: std::collections::BTreeMap<String, TargetTypes>,
    /// Whether `headings`, `blocks`, body `links` (`field.is_none()`), and body
    /// `tags` (`TagSource::Body`) were derived deterministically from `body`
    /// under the store's `DERIVATION_VERSION` — and all prior readable rows in
    /// the store satisfy that same derivation contract (which `Store::open`
    /// enforces via `DERIVATION_VERSION` and construction enforces via
    /// `Step::Structure` before admitting `Change::Upsert`). When `true`, an
    /// in-place rewrite with an unchanged `body_hash` and non-empty body facts
    /// may preserve/shift stored body facts and skip redundant anchor probes
    /// and unchanged outgoing link re-decision. Defaults to `false` for
    /// manually constructed `DocumentFacts`.
    pub body_facts_derived: bool,
    /// The field rows `frontmatter` derives. Private, and set with
    /// `frontmatter` through [`DocumentFacts::with_frontmatter`] alone, so the
    /// rows a document carries are the rows its own frontmatter derives: no
    /// caller can hand over one without the other.
    fields: FieldRows,
    /// The fingerprint of the schema `fields` were derived under, or `None`
    /// where they were derived under no schema. Set with `fields`, and read by
    /// the increment, which refuses typed values derived under a schema the
    /// store does not pin.
    fields_schema: Option<String>,
}

impl DocumentFacts {
    /// A document with no derived facts at all: the row, its body, its size, and
    /// nothing else. The fact lists are then assigned by the caller, which keeps
    /// a document with none of them from having to name four empty vectors, and
    /// the frontmatter is set through [`DocumentFacts::with_frontmatter`].
    ///
    /// `byte_length` is taken rather than defaulted from `body`. The two are the
    /// same number only for a document with no frontmatter block, and a default
    /// that was right until the caller set `body_offset` is a default that
    /// reports the wrong document size for every document that has one.
    pub fn new(
        path: DocumentPath,
        content_hash: impl Into<String>,
        body: impl Into<String>,
        byte_length: u64,
    ) -> Self {
        DocumentFacts {
            path,
            content_hash: content_hash.into(),
            byte_length,
            body: body.into(),
            body_offset: 0,
            frontmatter: None,
            frontmatter_diagnostic_count: 0,
            links: Vec::new(),
            headings: Vec::new(),
            blocks: Vec::new(),
            tags: Vec::new(),
            target_types: std::collections::BTreeMap::new(),
            body_facts_derived: false,
            fields: FieldRows::default(),
            fields_schema: None,
        }
    }

    /// Mark that body-scoped facts (`headings`, `blocks`, body links, and body
    /// tags) were derived deterministically from `body`.
    pub fn with_body_facts_derived(mut self) -> Self {
        self.body_facts_derived = true;
        self
    }

    /// The same document with `frontmatter` as its value and the field rows it
    /// derives under `declared`.
    ///
    /// The one way the pair is set, so the rows are always the ones the value
    /// derives; the declaration decides only their typed half, and the facts
    /// keep the fingerprint of the schema it was read from beside them.
    pub fn with_frontmatter(
        mut self,
        frontmatter: Option<FrontmatterValue>,
        declared: &ContentModel,
    ) -> Self {
        self.fields = FieldRows::derive(&self.path, frontmatter.as_ref(), declared);
        self.fields_schema = declared.schema().map(str::to_string);
        self.frontmatter = frontmatter;
        self
    }

    /// The frontmatter value tree, or `None` where there is no projection to
    /// make.
    pub fn frontmatter(&self) -> Option<&FrontmatterValue> {
        self.frontmatter.as_ref()
    }

    /// The field rows the frontmatter derives, typed half included.
    pub fn fields(&self) -> &FieldRows {
        &self.fields
    }

    /// The fingerprint of the schema the field rows were derived under, or
    /// `None` where they were derived under no schema.
    pub fn fields_schema(&self) -> Option<&str> {
        self.fields_schema.as_deref()
    }
}

/// A document's row, as it stands.
///
/// The derived path forms are in `path`, which is the same type that produced
/// them, so a reader gets the suffix key and the stem without recomputing
/// either.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredDocument {
    pub path: DocumentPath,
    /// The hash of the bytes read, absent for a broken document.
    pub content_hash: Option<String>,
    /// The length of the bytes read, absent for a broken document.
    pub byte_length: Option<u64>,
    /// Where the body starts, absent for a broken document.
    pub body_offset: Option<u64>,
    /// The canonical JSON projection, or `None` where no projection exists.
    pub frontmatter: Option<String>,
    /// How many frontmatter-scoped diagnostics the parse raised. Zero beside a
    /// `None` projection is "no block" on a readable row; nonzero is "a block
    /// that did not read". A broken row carries zero.
    pub frontmatter_diagnostic_count: u32,
    /// The write generation this row was last derived at. Generations order;
    /// `derived_at` does not.
    pub generation: i64,
    /// Unix seconds, for a person reading a report.
    pub derived_at: i64,
}

/// The suffix and path keys one document row holds, and its admitting count, beside the path that has to produce them: what
/// [`crate::Request::suffix_keys_after`] pages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredSuffixKeys {
    pub path: DocumentPath,
    /// `documents.suffix_key`, which [`DocumentPath::suffix_key`] recomputes.
    pub suffix_key: String,
    /// `documents.path_key`, which [`DocumentPath::path_key`] recomputes.
    pub path_key: String,
    /// `documents.admitting_segments`, which
    /// [`crate::AmbiguityIgnore::admitting_segments`] recomputes under the
    /// declaration the row was derived under.
    pub admitting_segments: usize,
    /// `documents.validation_exempt`, which
    /// [`crate::ContentModel::exempts`] recomputes under the declaration the
    /// row was derived under.
    pub validation_exempt: bool,
}

/// The case behaviour a vault root was **proven** to have at the filesystem
/// seam, as the store carries it.
///
/// It records a rebuild input and selects the filesystem order a heal
/// merges against, the query path-glob fold and its indexed ranges. Paths
/// keep their vault spelling, and resolution never takes this fact as input.
///
/// Answer ordering is ASCII case folded with bytewise ties on every root,
/// independently of this filesystem fact. The store's `NOCASE` collation
/// and query glob's [`norn_wire::CaseFold::Ascii`] implement the filesystem
/// seam's ASCII fold for these mechanics alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredPathOrder {
    /// Preserve bytewise UTF-8 path order.
    Sensitive,
    /// Fold ASCII case — `A`–`Z` onto `a`–`z`, every other byte as itself —
    /// which is exactly SQLite's `NOCASE` collation and exactly the seam's
    /// fold. Order under it is made total by a bytewise tie-break, so two paths
    /// that fold together still page in one fixed order.
    AsciiCaseInsensitive,
}

impl StoredPathOrder {
    /// The spelling a store records the order its rows were derived under by.
    pub const fn as_str(self) -> &'static str {
        match self {
            StoredPathOrder::Sensitive => "case-sensitive",
            StoredPathOrder::AsciiCaseInsensitive => "ascii-case-insensitive",
        }
    }

    /// How a glob's literal letters compare with a path's under this order:
    /// as themselves where the root tells spellings apart, and with ASCII case
    /// folded where it folds them. Query path globs take their case here. Ambiguity-ignore globs use
    /// the resolution comparison key instead.
    pub const fn glob_case(self) -> CaseFold {
        match self {
            StoredPathOrder::Sensitive => CaseFold::Exact,
            StoredPathOrder::AsciiCaseInsensitive => CaseFold::Ascii,
        }
    }

    /// How a comparison of paths is spelled under this order: the store's
    /// default collation needs no spelling, and the root's ASCII fold is
    /// SQLite's `NOCASE`.
    pub(crate) const fn collation(self) -> &'static str {
        match self {
            StoredPathOrder::Sensitive => "",
            StoredPathOrder::AsciiCaseInsensitive => " COLLATE NOCASE",
        }
    }

    /// The order a recorded spelling names, or `None` for a spelling no build
    /// records.
    pub(crate) fn from_recorded(recorded: &str) -> Option<Self> {
        [
            StoredPathOrder::Sensitive,
            StoredPathOrder::AsciiCaseInsensitive,
        ]
        .into_iter()
        .find(|order| order.as_str() == recorded)
    }
}

/// The derivation a store's rows were written by, as the deriver names it.
///
/// **It is a rebuild input beside the DDL fingerprint and the path order.** A
/// store records the version it was created under, and an open under another
/// one rebuilds from zero ([`crate::Store::derivation_version`]): rows another
/// derivation wrote for the same input are not rows this one would write, and
/// no increment converges them, because an increment derives a file again only
/// when its bytes move.
///
/// The number is the deriver's and it is opaque here: this crate records it
/// and compares it, and knows nothing of what changed between two of them.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DerivationVersion(u32);

impl DerivationVersion {
    pub const fn new(version: u32) -> Self {
        DerivationVersion(version)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    /// The spelling a store records the version by: its decimal digits, with no
    /// leading zero.
    pub(crate) fn recorded(self) -> String {
        self.0.to_string()
    }
}

impl std::fmt::Display for DerivationVersion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

/// One key the link index holds a stored link under, as it reads back.
///
/// Derived at the write from the link and the path of the document holding
/// it, so it is not a fact a caller hands over: the `link_keys` table in
/// [`crate::ddl`] states what each key is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredLinkKey {
    /// The position of the link this is a key of among the document's links.
    pub link: u64,
    /// The normalized comparison key: a suffix address's segment-reversed
    /// prefix, or a complete vault path.
    pub key: String,
    /// How many segments a suffix address spells, and `None` beside a path.
    pub segments: Option<u64>,
    /// What the rules hold the note the link names to, as
    /// `link_target_types` holds it beside the key, and `None` for a link no
    /// rule constrains.
    pub target_types: Option<TargetTypes>,
}

/// One stored link row: the link as written and its address kind beside it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredLink {
    pub fact: LinkFact,
    /// How the link's target reaches documents, as stored beside it. Derived
    /// at the write from the link, so it is not a fact a caller hands over.
    pub address: LinkAddressKind,
}

/// One stored tag row: the tag as written and its fold beside it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredTag {
    pub fact: TagFact,
    /// The name under the tag fold (`norn_wire::fold_tag`), as stored beside
    /// it. Derived at the write from the name, so it is not a fact a caller
    /// hands over.
    pub folded_name: String,
    /// The path of the document the tag stands in, copied beside it so the
    /// folded-name index holds a tag's documents in the answer's path order.
    /// Written from the document at the write, so it is not a fact a caller
    /// hands over either.
    pub path: String,
}

/// A document's row and every fact row derived from it, in ordinal order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredFacts {
    pub document: StoredDocument,
    /// The stored body, absent for a broken document and empty for an empty
    /// readable document.
    pub body: Option<String>,
    pub links: Vec<StoredLink>,
    /// The keys the link index holds the links under, in link order and then
    /// in key order.
    pub link_keys: Vec<StoredLinkKey>,
    pub headings: Vec<HeadingFact>,
    pub blocks: Vec<BlockFact>,
    pub tags: Vec<StoredTag>,
    /// The field rows, typed half included, in key order and then ordinal
    /// order.
    pub fields: FieldRows,
}

/// How a document's death was learned.
///
/// Provenance is on the tombstone because a vault losing documents to the wrong
/// provenance is otherwise invisible: a prune that should have been a refusal
/// looks exactly like a deletion somebody asked for.
///
/// **One death's provenance, not a changeset's.** The changeset carries its own
/// mark — [`crate::IncrementProvenance`] — saying where its post-state came
/// from, and a changeset carrying deaths carries both.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provenance {
    /// A full tree heal found the path absent.
    HealPrune,
    /// The watcher reported the path removed.
    WatcherRemoval,
    /// An applied plan deleted it.
    PlanDelete,
    /// The path is on disk and yields no facts the store can represent, so the
    /// row went and a finding says why.
    ///
    /// Distinct from every other provenance because the file is **present**.
    /// Recording such a death as a prune or a removal would say the path is
    /// gone from the vault, which is the wrong-provenance loss this column
    /// exists to make visible.
    Quarantine,
}

impl Provenance {
    /// The whole vocabulary, which is what `tombstones.provenance` is checked
    /// against.
    pub(crate) const ALL: &'static [Provenance] = &[
        Provenance::HealPrune,
        Provenance::WatcherRemoval,
        Provenance::PlanDelete,
        Provenance::Quarantine,
    ];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Provenance::HealPrune => "heal-prune",
            Provenance::WatcherRemoval => "watcher-removal",
            Provenance::PlanDelete => "plan-delete",
            Provenance::Quarantine => "quarantine",
        }
    }

    pub(crate) fn from_str(stored: &str) -> Option<Self> {
        match stored {
            "heal-prune" => Some(Provenance::HealPrune),
            "watcher-removal" => Some(Provenance::WatcherRemoval),
            "plan-delete" => Some(Provenance::PlanDelete),
            "quarantine" => Some(Provenance::Quarantine),
            _ => None,
        }
    }
}

/// A recorded death.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredTombstone {
    pub path: DocumentPath,
    /// The hash the document was last derived at, or `None` where the death was
    /// learned from a path nothing had derived.
    pub last_content_hash: Option<String>,
    pub provenance: Provenance,
    pub generation: i64,
    pub recorded_at: i64,
}

/// One live document row, as the change feed projects it.
///
/// **Fingerprints and a position, and nothing else.** The feed exists so a
/// lane-2 consumer can decide what to fetch without fetching anything: it reads
/// the hash of the part it derives from, compares it against the one it recorded
/// last time, and asks for the document only where the two differ. A projection
/// carrying the body would make every page cost what the fetch it exists to
/// avoid costs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeedDocument {
    pub path: DocumentPath,
    /// The write generation this row was last derived at, which is what orders
    /// it in the feed.
    pub generation: i64,
    /// The hash of the whole document. **Only a content hash concludes
    /// "unchanged"** about the document as a document. A broken document holds
    /// no hash.
    pub content_hash: Option<String>,
    /// The hash of the stored body, absent for a broken document. A consumer
    /// that derives from bodies retracts its held result where this is absent.
    pub body_hash: Option<String>,
    /// The hash of the stored frontmatter projection, and `None` exactly where
    /// there is no projection — no block, or a block that did not parse.
    pub frontmatter_projection_hash: Option<String>,
}

/// One recorded death, as the change feed projects it.
///
/// The other half of what a consumer has to see: a consumer reading the living
/// alone keeps deriving from a path that is gone. `last_content_hash` is what a
/// consumer matches its own recorded state against, and it is absent for the
/// same reason it is absent on the row — a death learned from a path already
/// absent has nothing left to hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeedTombstone {
    pub path: DocumentPath,
    /// The write generation the death was recorded at, which is what orders it
    /// in the feed.
    pub generation: i64,
    pub last_content_hash: Option<String>,
}

/// One resolution candidate in a finding's bounded head.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CandidateFact {
    pub path: DocumentPath,
    /// The minimal disambiguating suffix this candidate is named by.
    pub suffix: String,
}

/// A structured statement that vault state violates a rule or cannot be
/// resolved unambiguously.
///
/// The store records the wire vocabulary rather than defining it. Typed inputs
/// keep an ordinary write from minting a kind or severity that no surface can
/// advertise; the at-rest projection remains text and integrity verification
/// detects values outside either registry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FindingFacts {
    pub kind: FindingKind,
    pub severity: Severity,
    /// The path the finding is about, whether or not a document is stored there.
    pub path: DocumentPath,
    /// Every ambiguity class that maintains this finding. A suffix link
    /// records its own document-name classes and its candidates' naming
    /// classes. Findings unrelated to resolution carry no class key.
    ///
    /// A target ending in `.md` opens two disjoint classes, and either
    /// must reach its finding. Keys use the normalized comparison form so
    /// changeset maintenance can reach every recorded membership.
    pub class_keys: BTreeSet<ClassKey>,
    /// Every exact vault path this finding is maintained by: the paths a
    /// path-addressed link spells, including both optional `.md` paths of
    /// a rooted name, and empty for a finding about no such link.
    ///
    /// The other key space from [`FindingFacts::class_keys`]: a change reaches
    /// a finding here by writing or killing a path with the same complete
    /// comparison key, never merely by sharing a suffix class.
    pub path_keys: BTreeSet<PathKey>,
    /// What the finding is about **inside** its subject, as written, and
    /// `None` where the subject is the whole of what it is about.
    ///
    /// **Not always a path.** A resolution finding carries the resolution
    /// target it could not resolve, which is a document reference; a finding
    /// about one named thing on a document that derived whole carries that
    /// thing's own name — a tag, a field key. The column is text a reader
    /// filters a class by, and nothing reads it as a path: the class-scoped
    /// maintenance a resolution finding needs is keyed by
    /// [`FindingFacts::class_keys`], which its producer computes from the probe
    /// it read, and the candidate head is [`CandidateFact`] rows carrying their
    /// own validated paths.
    pub target: Option<String>,
    pub span: Option<Span>,
    /// The ordinal of the link the finding is about in the document at
    /// [`FindingFacts::path`], and `None` for a finding about the document
    /// itself. A path's findings stand in this order, a finding about the
    /// document ahead of every finding about one of its links. A link holds at
    /// most one finding about its health and one about its note's type under
    /// one schema fingerprint, so a second about either is refused where it is
    /// written.
    ///
    /// The findings the store judges about a link carry it; every finding the
    /// host files is about its document and carries `None`.
    pub ordinal: Option<u64>,
    /// The candidates, in deterministic resolution-ladder order, bounded at
    /// [`CANDIDATE_HEAD`].
    pub candidates: Vec<CandidateFact>,
    /// How many candidates there were, which is what makes the head a head. It
    /// cannot be smaller than the head it heads, and a value that is is refused
    /// beside the bound itself.
    pub candidates_total: u64,
    pub message: String,
    /// Anything further, as text the caller has already projected. It travels in
    /// only: nothing reads it back as a typed shape.
    pub detail: Option<String>,
    /// The names of the schema rules the finding cites: every rule
    /// contributing to the constraint it breaches, and empty for a finding
    /// that cites none.
    ///
    /// Rule judgment in derivation fills both this and
    /// [`FindingFacts::value`], and so does the store's judgment of a link's
    /// target type; every other producer files them empty.
    ///
    /// **Held as a set, once per schema fingerprint.** The write files the
    /// names under the one rule set of that fingerprint holding exactly them,
    /// making it where none does, and the finding row carries the set's
    /// identity alone; one `finding_rules` row per name is what a validate
    /// selecting by rule seeks. So the finding row's bytes do not grow with
    /// the rules it cites.
    pub rules: BTreeSet<String>,
    /// The offending value the finding judged, whole: a scalar or one list
    /// element as the document writes it — the text its field row holds — or,
    /// for a list or a map, its canonical JSON. `None` for a finding about no
    /// value. A conflict between rules over a field the document holds carries
    /// that whole value; one over an absent field, or over where a document
    /// may stand, carries none. **A null is no value**: a forbidden or
    /// conflicted field holding null carries none either.
    ///
    /// The write keeps its head, its length and its hash
    /// ([`norn_wire::ValueHead`]), never the whole, so a finding's bytes at
    /// rest do not grow with the value.
    pub value: Option<String>,
    /// The link a wrong target type is about and the head of the types its
    /// rules allow, and `None` for every other finding. The store alone files
    /// one.
    pub target_type: Option<norn_wire::WrongTargetType>,
}

/// A finding's candidate list is a **bounded head**: the first five in
/// deterministic order, and a total.
///
/// The bound holds at rest exactly as it holds on the wire, and it is the
/// wire's number rather than a second one written here: a payload bounded
/// only at the rendering step is a payload the second consumer emits
/// unbounded, and two spellings of the bound could disagree.
pub const CANDIDATE_HEAD: usize = norn_wire::CANDIDATE_HEAD;

/// A finding as it stands, with the head of its candidates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredFinding {
    pub kind: String,
    pub severity: String,
    pub path: DocumentPath,
    /// Every ambiguity class the finding is in, and empty for a finding that is
    /// not about resolution. Any one of them reaches it.
    pub class_keys: BTreeSet<ClassKey>,
    /// Every exact vault path the finding is maintained by, and empty for a
    /// finding about no path-addressed link. Any one of them reaches it.
    pub path_keys: BTreeSet<PathKey>,
    pub target: Option<String>,
    pub span: Option<Span>,
    /// The ordinal of the link the finding is about, and `None` for a finding
    /// about the document at its path.
    pub ordinal: Option<u64>,
    pub candidates: Vec<CandidateFact>,
    pub candidates_total: u64,
    pub message: String,
    pub detail: Option<String>,
    /// The names of the rules the finding cites: the names of the rule set its
    /// row cites, read off the set's spelling — the rules every verb reports
    /// it citing — and empty for a finding citing none. `finding_rules`, the
    /// copy a validate selecting by rule seeks, is not what this reads; the
    /// store's verification holds the two equal.
    pub rules: BTreeSet<String>,
    /// The head of the offending value the finding judged, and `None` for a
    /// finding about no value.
    pub value: Option<norn_wire::ValueHead>,
    /// The link and the allowed types of a wrong target type, and `None` for
    /// every other finding.
    pub target_type: Option<norn_wire::WrongTargetType>,
    /// The vault-schema fingerprint this finding was derived under, which is
    /// what a schema edit invalidates it by.
    pub vault_schema_fingerprint: String,
    /// The generation a repair plan cites when it was planned against this
    /// finding.
    pub generation: i64,
}

/// A rule set as it stands: the fingerprint it is held under and the names of
/// its rules, in byte order, each once.
///
/// A set stands exactly as long as a finding cites it, so a store holds the
/// sets its findings cite and no other; its row identifier is where it
/// landed and is not carried.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct StoredRuleSet {
    pub vault_schema_fingerprint: String,
    pub rules: Vec<String>,
}

/// One term the full-text index holds, as the index itself reports it.
///
/// The counts are the index's own: how many documents hold the term, and how
/// many times it occurs across them. Neither is a row identifier, so two
/// databases that indexed the same bodies report the same terms whatever order
/// their documents were written in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IndexedTerm {
    pub term: String,
    pub documents: u64,
    pub occurrences: u64,
}

/// The pinned vault-schema projection.
///
/// Derived state: the file the bytes came from is the sole authority, and this
/// answers which schema derived state was derived under rather than what the
/// schema says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultSchemaPin {
    pub bytes: Vec<u8>,
    pub fingerprint: String,
    pub generation: i64,
}

/// What a maintenance act discarded.
///
/// Three acts report one: a schema pin, a subject discard a caller asked for,
/// and a changeset, over every axis its findings maintenance discards along.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Invalidation {
    /// Findings the act removed — derived under a different vault schema, or
    /// about a subject, in a class or keyed by a path being re-derived.
    /// Parse-fact rows carry no schema key, no class and no path key, so none
    /// of them is ever counted here.
    pub findings_discarded: u64,
    /// Field values whose typed sort key, or whose fold under a key declared
    /// `tags`, the act cleared, because it was derived under a different vault
    /// schema. Only a schema pin clears one; the row and its raw text stay.
    pub typed_values_discarded: u64,
}

/// What pinning a vault schema did.
///
/// The pin and the discard the new schema key implies are **one act**. Two
/// transactions would leave a generation in which the pinned key says a set of
/// findings is dead and the findings are still readable, and no caller can close
/// that window from outside.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaPin {
    /// The generation the pin happened at, or the generation the standing pin was
    /// taken at where the schema had not moved and nothing was written.
    pub generation: i64,
    /// Whether this call wrote a pin at all. A schema whose bytes and
    /// fingerprint already match what is pinned is not a schema change, so it
    /// takes no generation and derives nothing.
    pub repinned: bool,
    /// The derived state the new schema key invalidated.
    pub invalidated: Invalidation,
}

/// How much each pillar is holding.
///
/// A structural reading for a maintenance report, not a query surface: it
/// answers *how much is at rest* and never *which rows*.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PillarReport {
    pub documents: u64,
    pub tombstones: u64,
    pub findings: u64,
    pub finding_candidates: u64,
    /// Rows in the migration ledger. Zero through the pre-release build, where
    /// a store schema change is a rebuild rather than a migration.
    pub migrations_applied: u64,
}

/// A heal's row: a document with content facts, or a name-only vault file.
/// The two kinds page together in the root's order, while document readers
/// retain their own table and never see a file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredTarget {
    pub path: DocumentPath,
    pub document: Option<StoredDocument>,
    pub generation: i64,
}
