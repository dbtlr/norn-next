//! `get`: one document addressed by a resolution target, or several, each
//! addressed by its own.
//!
//! **A page names its collection once.** The page's own `of` tag is what says
//! which collection was paged, and [`CollectionPage::selector`] is the one
//! derivation of the flat [`CollectionSelector`] a request names one by. A
//! second field beside the page would be a second spelling of one fact, free
//! to disagree with the tag under it.
//!
//! **A response carrying finding rows carries the rule sets they cite.** A
//! record's findings column and a page of findings each cite rule sets by
//! identity, and the report carries each set its rows cite once, beside them,
//! as `validate` does: an identity resolves only against the sets of the
//! response carrying it.
//!
//! **One `target` that names no one document is a refusal, not a report.** A
//! request of one `target` answers about one document, so a target that
//! resolves to more than one is `vault/ambiguous-target` and a target that
//! resolves to none is `vault/unknown-target`. Neither is a report shape: a
//! report saying "here are four documents" would make every consumer of a
//! single `get` write the branch the refusal already is.
//!
//! **A list of `targets` answers each in its own place.** Its report holds one
//! [`GetResult`] per target, in the request's order and with a repeated
//! target repeated, all read from one snapshot. A target that names no one
//! document is that target's own result, so one bad name costs none of the
//! others, and the answer reports it as an unsatisfied part. A list of one
//! answers in this shape too: the shape follows the key the request wrote,
//! never how many it named.
//!
//! **Named sections answer beside a record.** A request's `sections` names
//! headings to read in each note it answers as a record: the record carries
//! one [`SectionResult`] for each name, in the request's order and with a
//! repeated name repeated. Without `columns` the record's `document` is the
//! note's path alone. A request naming no section writes no key for them, in
//! the request or the answer.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::address::VaultAddress;
use crate::cursor::{Cursor, Page};
use crate::document::{
    BlockRow, BodyText, Column, Content, DocumentPath, DocumentRow, HeadingRow, LinkRow, TagRow,
};
use crate::finding_row::{CandidateHead, FindingRow, Hint};
use crate::plan::operation::written;
use crate::read::validate::RuleSet;
use crate::target::ResolutionTarget;

/// The most targets one `get` names in its `targets` list.
pub const MAX_TARGETS: usize = 100;

/// The most section names one `get` carries in `sections`.
pub const MAX_SECTIONS: usize = 20;

/// Which nested collection of one document a request pages.
///
/// Links, headings, block identifiers and tags are paged in document order by
/// each row's position in its collection, and their cursor names the
/// collection and the position. Findings are paged in the order of the links
/// they are about — the findings about the document first, then each link's
/// by the link's position — then by kind and id, and their cursor is a
/// document finding's.
///
/// On the wire a selector is the flat string itself: `"links"`,
/// `"headings"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CollectionSelector {
    /// The links the document carries.
    Links,
    /// The headings the document carries.
    Headings,
    /// The block identifiers the document defines.
    Blocks,
    /// The tags the document carries.
    Tags,
    /// The findings standing over the document.
    Findings,
}

/// One page of one nested collection.
///
/// On the wire a page is an object tagged `of`:
/// `{"of":"links","page":{"state":"known","value":{"rows":[…],"next":null,"moved":[]}}}`.
/// Content pages use `Content` to distinguish a known page, including an
/// empty page, from unknown content with a reason. A broken document answers
/// `{"state":"unknown","reason":"unreadable"}`. Findings remain known for broken documents and are unknown while relations load.
/// The `of` tag names the collection and its row type.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "of", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CollectionPage {
    /// A page of the document's links.
    #[non_exhaustive]
    Links {
        /// The page, or why the document's content is unknown.
        page: Content<Page<LinkRow>>,
    },
    /// A page of the document's headings.
    #[non_exhaustive]
    Headings {
        /// The page, or why the document's content is unknown.
        page: Content<Page<HeadingRow>>,
    },
    /// A page of the document's block identifiers.
    #[non_exhaustive]
    Blocks {
        /// The page, or why the document's content is unknown.
        page: Content<Page<BlockRow>>,
    },
    /// A page of the document's tags.
    #[non_exhaustive]
    Tags {
        /// The page, or why the document's content is unknown.
        page: Content<Page<TagRow>>,
    },
    /// A page of the findings standing over the document.
    #[non_exhaustive]
    Findings {
        /// The page.
        page: Content<Page<FindingRow>>,
        /// Every rule set the page's rows cite, each once, in the order of its
        /// identity; empty where no row cites one.
        rule_sets: Vec<RuleSet>,
    },
}

impl CollectionPage {
    /// A page of links.
    pub fn links(page: impl Into<Content<Page<LinkRow>>>) -> Self {
        CollectionPage::Links { page: page.into() }
    }

    /// A page of headings.
    pub fn headings(page: impl Into<Content<Page<HeadingRow>>>) -> Self {
        CollectionPage::Headings { page: page.into() }
    }

    /// A page of block identifiers.
    pub fn blocks(page: impl Into<Content<Page<BlockRow>>>) -> Self {
        CollectionPage::Blocks { page: page.into() }
    }

    /// A page of tags.
    pub fn tags(page: impl Into<Content<Page<TagRow>>>) -> Self {
        CollectionPage::Tags { page: page.into() }
    }

    /// A page of findings, with the rule sets its rows cite.
    pub fn findings(
        page: impl Into<Content<Page<FindingRow>>>,
        rule_sets: impl IntoIterator<Item = RuleSet>,
    ) -> Self {
        CollectionPage::Findings {
            page: page.into(),
            rule_sets: rule_sets.into_iter().collect(),
        }
    }

    /// Which collection this is a page of.
    ///
    /// The match carries no wildcard, so a page minted without a selector does
    /// not compile: [`CollectionSelector`] stays the flat value a request names
    /// a collection by, and this is the one place the two lists are held
    /// together.
    pub const fn selector(&self) -> CollectionSelector {
        match self {
            CollectionPage::Links { .. } => CollectionSelector::Links,
            CollectionPage::Headings { .. } => CollectionSelector::Headings,
            CollectionPage::Blocks { .. } => CollectionSelector::Blocks,
            CollectionPage::Tags { .. } => CollectionSelector::Tags,
            CollectionPage::Findings { .. } => CollectionSelector::Findings,
        }
    }
}

/// What `get` answers with.
///
/// On the wire a report is an object tagged `shape`, and which shape it takes
/// follows from what the request asked for: a whole record, the section a
/// heading anchor named, the block a block anchor named, one page of one
/// nested collection, or one result for each of the `targets` it listed.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
#[non_exhaustive]
pub enum GetReport {
    /// The document, projected onto the columns the request asked for, or
    /// whole under the per-row ceiling where it asked for none.
    #[non_exhaustive]
    Record {
        /// The document's row.
        document: DocumentRow,
        /// One entry for each of the request's `sections`, in its order;
        /// left out where it names none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sections: Vec<SectionResult>,
        /// Every rule set the row's findings column cites, each once, in the
        /// order of its identity; empty where it projects no findings or none
        /// cites a set.
        rule_sets: Vec<RuleSet>,
    },
    /// The section the target's heading anchor named.
    #[non_exhaustive]
    Section {
        /// The document the section is in.
        path: DocumentPath,
        /// The heading that opens it, or why it is unknown.
        heading: Content<HeadingRow>,
        /// The section body, from the heading to the start of the line
        /// holding the next one at its level or above, or why it is unknown.
        body: Content<BodyText>,
    },
    /// The block the target's block anchor named.
    #[non_exhaustive]
    Block {
        /// The document the block is in.
        path: DocumentPath,
        /// The block identifier and its position, or why they are unknown.
        block: Content<BlockRow>,
        /// The block body, or why it is unknown.
        body: Content<BodyText>,
    },
    /// One page of one nested collection.
    #[non_exhaustive]
    Collection {
        /// The document the collection is on.
        path: DocumentPath,
        /// The page, whose own tag names which collection was paged.
        page: CollectionPage,
    },
    /// One result for each of the request's `targets`.
    #[non_exhaustive]
    Targets {
        /// The results, one per target in the request's order, a target named
        /// twice answered twice.
        results: Vec<GetResult>,
        /// Every rule set the records' findings columns cite, each once, in
        /// the order of its identity.
        rule_sets: Vec<RuleSet>,
    },
}

/// What one of a request's `targets` answered with.
///
/// On the wire a result is an object tagged `result`, carrying the `target` as
/// the request named it beside what a `get` of it alone answers: the record's
/// `document`, whose `path` is the document the target named, or the section
/// or block with its `path`. A target naming no document is
/// `{"result":"missing","target":"gone"}`, and one naming several is
/// `"ambiguous"`, with the `head` and `hint` its own refusal carries. A
/// record carries `sections` where the request names any; a missing or
/// ambiguous target carries none.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
#[non_exhaustive]
pub enum GetResult {
    /// The document's record. Where the target's anchor names a section or a
    /// block the document does not carry, the record of its path alone.
    #[non_exhaustive]
    Record {
        /// The target the request named.
        target: ResolutionTarget,
        /// The document's row.
        document: DocumentRow,
        /// One entry for each of the request's `sections`, in its order;
        /// left out where it names none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sections: Vec<SectionResult>,
    },
    /// The section the target's heading anchor named.
    #[non_exhaustive]
    Section {
        /// The target the request named.
        target: ResolutionTarget,
        /// The document the section is in.
        path: DocumentPath,
        /// The heading that opens it, or why it is unknown.
        heading: Content<HeadingRow>,
        /// The section body, or why it is unknown.
        body: Content<BodyText>,
    },
    /// The block the target's block anchor named.
    #[non_exhaustive]
    Block {
        /// The target the request named.
        target: ResolutionTarget,
        /// The document the block is in.
        path: DocumentPath,
        /// The block identifier and its position, or why they are unknown.
        block: Content<BlockRow>,
        /// The block body, or why it is unknown.
        body: Content<BodyText>,
    },
    /// The target names no document.
    #[non_exhaustive]
    Missing {
        /// The target the request named.
        target: ResolutionTarget,
    },
    /// The target names more than one document.
    #[non_exhaustive]
    Ambiguous {
        /// The target the request named.
        target: ResolutionTarget,
        /// The documents it resolves to, in the resolution ladder's order,
        /// and how many there were.
        head: CandidateHead,
        /// What to ask to see the whole class.
        hint: Hint,
    },
}

/// What one of a request's `sections` named in one note.
///
/// On the wire an entry is an object tagged `result`, carrying the `section`
/// as the request named it: `"section"` with its `heading` and `body`,
/// `"missing"`, or `"ambiguous"` with how many headings match. A name matches
/// as the heading anchor of `note#Name` does, except that a `get` of
/// `note#Name` takes the first of several matching headings.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SectionResult {
    /// The one section the name matches.
    #[non_exhaustive]
    Section {
        /// The name the request asked for.
        section: String,
        /// The heading that opens it, or why it is unknown.
        heading: Content<HeadingRow>,
        /// The section body, as a `get` of `note#Name` answers it, or why it
        /// is unknown.
        body: Content<BodyText>,
    },
    /// No heading of the note matches the name.
    #[non_exhaustive]
    Missing {
        /// The name the request asked for.
        section: String,
    },
    /// Several headings of the note match the name.
    #[non_exhaustive]
    Ambiguous {
        /// The name the request asked for.
        section: String,
        /// How many headings match it.
        total: u64,
    },
}

impl SectionResult {
    /// `section` names the one section `heading` opens, holding `body`.
    pub fn section(
        section: impl Into<String>,
        heading: impl Into<Content<HeadingRow>>,
        body: impl Into<Content<BodyText>>,
    ) -> Self {
        SectionResult::Section {
            section: section.into(),
            heading: heading.into(),
            body: body.into(),
        }
    }

    /// No heading matches `section`.
    pub fn missing(section: impl Into<String>) -> Self {
        SectionResult::Missing {
            section: section.into(),
        }
    }

    /// `total` headings match `section`.
    pub fn ambiguous(section: impl Into<String>, total: u64) -> Self {
        SectionResult::Ambiguous {
            section: section.into(),
            total,
        }
    }
}

impl GetResult {
    /// `target` named the document whose row is `document`.
    pub const fn record(target: ResolutionTarget, document: DocumentRow) -> Self {
        GetResult::Record {
            target,
            document,
            sections: Vec::new(),
        }
    }

    /// A record result carrying `named` as its sections. Any other result
    /// carries none and is returned as it is.
    #[must_use]
    pub fn with_sections(mut self, named: impl IntoIterator<Item = SectionResult>) -> Self {
        if let GetResult::Record { sections, .. } = &mut self {
            *sections = named.into_iter().collect();
        }
        self
    }

    /// `target` named the section `heading` opens in the document at `path`.
    pub fn section(
        target: ResolutionTarget,
        path: DocumentPath,
        heading: impl Into<Content<HeadingRow>>,
        body: impl Into<Content<BodyText>>,
    ) -> Self {
        GetResult::Section {
            target,
            path,
            heading: heading.into(),
            body: body.into(),
        }
    }

    /// `target` named the `block` in the document at `path`.
    pub fn block(
        target: ResolutionTarget,
        path: DocumentPath,
        block: impl Into<Content<BlockRow>>,
        body: impl Into<Content<BodyText>>,
    ) -> Self {
        GetResult::Block {
            target,
            path,
            block: block.into(),
            body: body.into(),
        }
    }

    /// `target` names no document.
    pub const fn missing(target: ResolutionTarget) -> Self {
        GetResult::Missing { target }
    }

    /// `target` names the documents `head` heads, which `hint` enumerates.
    pub const fn ambiguous(target: ResolutionTarget, head: CandidateHead, hint: Hint) -> Self {
        GetResult::Ambiguous { target, head, hint }
    }
}

impl GetReport {
    /// The whole record `document`, with the rule sets its findings cite.
    pub fn record(document: DocumentRow, rule_sets: impl IntoIterator<Item = RuleSet>) -> Self {
        GetReport::Record {
            document,
            sections: Vec::new(),
            rule_sets: rule_sets.into_iter().collect(),
        }
    }

    /// A record report carrying `named` as its sections. Any other report
    /// carries none and is returned as it is.
    #[must_use]
    pub fn with_sections(mut self, named: impl IntoIterator<Item = SectionResult>) -> Self {
        if let GetReport::Record { sections, .. } = &mut self {
            *sections = named.into_iter().collect();
        }
        self
    }

    /// The section `heading` opens in the document at `path`, holding `body`.
    pub fn section(
        path: DocumentPath,
        heading: impl Into<Content<HeadingRow>>,
        body: impl Into<Content<BodyText>>,
    ) -> Self {
        GetReport::Section {
            path,
            heading: heading.into(),
            body: body.into(),
        }
    }

    /// The `block` in the document at `path`, holding `body`.
    pub fn block(
        path: DocumentPath,
        block: impl Into<Content<BlockRow>>,
        body: impl Into<Content<BodyText>>,
    ) -> Self {
        GetReport::Block {
            path,
            block: block.into(),
            body: body.into(),
        }
    }

    /// The `page` of one collection on the document at `path`.
    pub const fn collection(path: DocumentPath, page: CollectionPage) -> Self {
        GetReport::Collection { path, page }
    }

    /// The `results` of a request's `targets`, with the rule sets their
    /// records' findings cite.
    pub fn targets(
        results: impl IntoIterator<Item = GetResult>,
        rule_sets: impl IntoIterator<Item = RuleSet>,
    ) -> Self {
        GetReport::Targets {
            results: results.into_iter().collect(),
            rule_sets: rule_sets.into_iter().collect(),
        }
    }
}

/// What a `get` answers about: one target, or a list of them.
///
/// On the wire it is exactly one of two keys among the request's own:
/// `"target":"plan"`, or `"targets":["plan","budget#Q1"]`. The two answer in
/// different shapes, so a list of one is not the target alone.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GetTarget {
    /// The one document to answer about.
    One(ResolutionTarget),
    /// The documents to answer about, 1 to [`MAX_TARGETS`] of them, each in
    /// its own place. A list outside that bound is read and then refused by
    /// the store under `request/out-of-bound`.
    Several(Vec<ResolutionTarget>),
}

impl GetTarget {
    /// Every target named, in the request's order.
    pub fn as_slice(&self) -> &[ResolutionTarget] {
        match self {
            GetTarget::One(target) => std::slice::from_ref(target),
            GetTarget::Several(targets) => targets,
        }
    }

    /// What the two keys spell: exactly one of them written.
    fn from_keys(
        target: Option<ResolutionTarget>,
        targets: Option<Vec<ResolutionTarget>>,
    ) -> Result<Self, &'static str> {
        match (target, targets) {
            (Some(target), None) => Ok(GetTarget::One(target)),
            (None, Some(targets)) => Ok(GetTarget::Several(targets)),
            (Some(_), Some(_)) => Err("a `get` request names `target` or `targets`, not both"),
            (None, None) => Err("a `get` request names `target` or `targets`"),
        }
    }
}

impl Serialize for GetTarget {
    /// Written as its one key, so flattened among the request's keys it is
    /// that key beside them.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut keys = serializer.serialize_struct("GetTarget", 1)?;
        match self {
            GetTarget::One(target) => keys.serialize_field("target", target)?,
            GetTarget::Several(targets) => keys.serialize_field("targets", targets)?,
        }
        keys.end()
    }
}

impl JsonSchema for GetTarget {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("GetTarget")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::GetTarget")
    }

    /// The two keys, exactly one of them required.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut target = generator.subschema_for::<ResolutionTarget>();
        target.insert(
            "description".to_string(),
            "The document to answer about, and the place inside it where the target names one. Exactly one of `target` and `targets` is written."
                .into(),
        );
        let mut targets = generator.subschema_for::<Vec<ResolutionTarget>>();
        targets.insert(
            "description".to_string(),
            "Several documents to answer about from one snapshot, one result each in this order. Exactly one of `target` and `targets` is written."
                .into(),
        );
        targets.insert("minItems".to_string(), 1.into());
        targets.insert("maxItems".to_string(), MAX_TARGETS.into());
        json_schema!({
            "type": "object",
            "properties": { "target": target, "targets": targets },
            "oneOf": [
                { "required": ["target"] },
                { "required": ["targets"] },
            ],
        })
    }
}

/// What a `get` request carries.
#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct GetParams {
    /// The vault to answer from.
    pub vault: VaultAddress,
    /// The document or documents to answer about.
    #[serde(flatten)]
    pub target: GetTarget,
    /// The columns each record carries. Empty answers the whole record under
    /// the per-row ceiling, or the path alone where `sections` names any.
    pub columns: Vec<Column>,
    /// Headings to read by name in each note, at most 20, each
    /// answered beside the note's record in this order. Without `columns` the
    /// record is the path alone. Left out where empty. A request with them
    /// takes no anchored target and no `collection`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(length(max = MAX_SECTIONS), inner(length(min = 1)))]
    pub sections: Vec<String>,
    /// The one nested collection to page instead of answering a record.
    /// `null` answers a record, a section or a block. A list of `targets`
    /// takes none, and neither `limit` nor `after`.
    pub collection: Option<CollectionSelector>,
    /// How many rows of the paged collection at most. `null` leaves the
    /// ceiling to the host.
    pub limit: Option<u32>,
    /// Where to continue the paged collection from. `null` starts at its first
    /// row.
    pub after: Option<Cursor>,
}

impl GetParams {
    /// A `get` of `target` from `vault`, answering the whole record.
    pub const fn new(vault: VaultAddress, target: ResolutionTarget) -> Self {
        Self::of(vault, GetTarget::One(target))
    }

    /// A `get` of each of `targets` from `vault`, answering whole records.
    pub fn several(
        vault: VaultAddress,
        targets: impl IntoIterator<Item = ResolutionTarget>,
    ) -> Self {
        Self::of(vault, GetTarget::Several(targets.into_iter().collect()))
    }

    /// A `get` of what `target` names from `vault`, answering whole records.
    pub const fn of(vault: VaultAddress, target: GetTarget) -> Self {
        GetParams {
            vault,
            target,
            columns: Vec::new(),
            sections: Vec::new(),
            collection: None,
            limit: None,
            after: None,
        }
    }

    /// The request projecting `columns`.
    #[must_use]
    pub fn with_columns(mut self, columns: impl IntoIterator<Item = Column>) -> Self {
        self.columns = columns.into_iter().collect();
        self
    }

    /// The request reading the sections `names` in each note.
    #[must_use]
    pub fn with_sections<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.sections = names.into_iter().map(Into::into).collect();
        self
    }

    /// The request paging the `collection` instead of answering a record.
    #[must_use]
    pub const fn with_collection(mut self, collection: CollectionSelector) -> Self {
        self.collection = Some(collection);
        self
    }

    /// The request bounded at `limit` rows of the paged collection.
    #[must_use]
    pub const fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The request continuing from `after`.
    #[must_use]
    pub fn with_after(mut self, after: Cursor) -> Self {
        self.after = Some(after);
        self
    }
}

/// A `get` request as it arrives: every key it carries, what it answers about
/// as the two keys that may name it. A key it does not know is passed over, as
/// on every read.
#[derive(Deserialize)]
struct GetKeys {
    vault: VaultAddress,
    #[serde(default, deserialize_with = "written")]
    target: Option<ResolutionTarget>,
    #[serde(default, deserialize_with = "written")]
    targets: Option<Vec<ResolutionTarget>>,
    columns: Vec<Column>,
    #[serde(default, deserialize_with = "section_names")]
    sections: Vec<String>,
    collection: Option<CollectionSelector>,
    limit: Option<u32>,
    after: Option<Cursor>,
}

/// The `sections` a request writes, none of them empty. How many is the
/// store's refusal, typed, so the list is read whole.
fn section_names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let names = Vec::<String>::deserialize(deserializer)?;
    if names.iter().any(String::is_empty) {
        return Err(D::Error::custom("a `get` request names no empty section"));
    }
    Ok(names)
}

impl<'de> Deserialize<'de> for GetParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let GetKeys {
            vault,
            target,
            targets,
            columns,
            sections,
            collection,
            limit,
            after,
        } = GetKeys::deserialize(deserializer)?;
        Ok(GetParams {
            vault,
            target: GetTarget::from_keys(target, targets).map_err(D::Error::custom)?,
            columns,
            sections,
            collection,
            limit,
            after,
        })
    }
}
