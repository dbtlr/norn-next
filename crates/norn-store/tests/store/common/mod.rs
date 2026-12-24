//! Scratch stores, and the facts the suite writes into them.
//!
//! What this module holds is the temporary directory a store's file lives in for
//! the length of one test, and builders for the fact shapes the suite writes.
//! Reading and writing files beside a store belongs to the lifecycle suite, which
//! is the only one that judges the file, so those helpers live there.

use std::collections::BTreeSet;
use std::path::PathBuf;

use norn_store::{
    BlockFact, CandidateFact, Change, ClassKey, ContentModel, DerivationCounters, DocumentFacts,
    DocumentPath, EmittedPlan, FieldMatch, FieldOrder, FindingFacts, FrontmatterValue, GetPlan,
    GetWork, HeadingFact, IncrementOutcome, IncrementProvenance, LinkAnchor, LinkFact, LinkFamily,
    OffsetSpelling, PartialText, PathKey, Provenance, ReadFilter, Request, Span, Store,
    StoredFacts, StoredPathOrder, SuffixKey, TagFact, TagSource, TypedOrder, suffix_probe,
};
use norn_testkit::counters::CounterSnapshot;
use norn_testkit::explain::StatementReads;
use norn_testkit::scratch::Scratch as TestkitScratch;
use norn_wire::{
    FindParams, FindingKind, FindingSelector, Predicate, ResolutionTarget, Severity, VaultAddress,
    VaultName,
};

/// Require known content without treating an unreadable document as empty.
pub fn known<T>(content: &norn_wire::Content<T>) -> &T {
    match content {
        norn_wire::Content::Known { value, .. } => value,
        norn_wire::Content::Unknown { reason, .. } => {
            panic!("expected known document content, got unknown: {reason:?}")
        }
        _ => panic!("expected known document content, got an unsupported state"),
    }
}

/// The columns that hold a document's payload: what a document says, rather
/// than an index entry about it. `documents.body` is the body text and
/// `documents.frontmatter` the frontmatter as stored; `documents_fts.body` is
/// the full-text table's one column, which reads `documents.body` through the
/// table's external content. Reading any of them costs the bytes of the
/// documents read, and no index a set-valued answer reads is keyed by one.
/// The table's other columns are keys, hashes and lengths, whose width does
/// not follow the document's. The column FTS5 names after its table,
/// `documents_fts.documents_fts`, is not payload: it is the handle a `MATCH`
/// and a ranking function read the index through — its postings and each
/// document's token counts — and never the text the index is over.
pub const DOCUMENT_PAYLOAD: &[(&str, &str)] = &[
    ("documents", "body"),
    ("documents", "frontmatter"),
    ("documents_fts", "body"),
];

/// The columns `emitted` reads, in the harness's shape.
pub fn reads_of(emitted: &EmittedPlan) -> StatementReads {
    StatementReads::new(
        emitted.sql.clone(),
        emitted
            .reads
            .iter()
            .map(|read| (read.table.clone(), read.column.clone())),
    )
}

/// The work each of a get's `plans` counted, summed field by field: what the
/// get's own work reads where its plans sum to it.
pub fn planned_get_work(plans: &[GetPlan]) -> GetWork {
    plans.iter().fold(GetWork::default(), |sum, plan| GetWork {
        statements: sum.statements + plan.work.statements,
        full_scan_steps: sum.full_scan_steps + plan.work.full_scan_steps,
        sorts: sum.sorts + plan.work.sorts,
        vm_steps: sum.vm_steps + plan.work.vm_steps,
        anchor_headings: sum.anchor_headings + plan.work.anchor_headings,
        link_candidates_read: sum.link_candidates_read + plan.work.link_candidates_read,
    })
}

/// A snapshot of a request's reading, in the shape the harness compares.
pub fn snapshot(counters: &DerivationCounters) -> CounterSnapshot {
    counters.readings().collect()
}

/// The derivation version every store this suite opens is opened under. The
/// store records and compares it and reads nothing else into it, so one value
/// serves every case that is not about the version itself.
pub const DERIVATION: norn_store::DerivationVersion = norn_store::DerivationVersion::new(1);

/// A store's database under a directory that lasts one test.
///
/// The naming and the removal are [`norn_testkit::scratch::Scratch`]'s; what
/// this adds is where a store's file sits inside the tree and how one is
/// opened.
pub struct Scratch {
    root: TestkitScratch,
}

impl Scratch {
    pub fn new(label: &str) -> Self {
        Scratch {
            root: TestkitScratch::new(&format!("norn-store-{label}")),
        }
    }

    /// The path a store's database file sits at. Its parent does not exist, so
    /// that opening a store is what prepares it.
    pub fn database(&self) -> PathBuf {
        self.root.join("derived").join("store.sqlite3")
    }

    pub fn open(&self) -> Store {
        self.open_under(StoredPathOrder::Sensitive)
    }

    /// A store over a root proven to have `order`'s case behaviour, which
    /// every snapshot of it reads under.
    pub fn open_under(&self, order: StoredPathOrder) -> Store {
        Store::open(self.database(), order, crate::common::DERIVATION).expect("opening a store")
    }
}

/// The paths of the documents whose body the full-text index matches the FTS5
/// match `expression`, in the order a find pages them: a find narrowed by a
/// `matches` part alone, on a snapshot established now, under a declaration of
/// no schema — so `store` pins none.
///
/// This is how a case about the full-text pillar asks what the index answers:
/// through the read path every full-text match is answered by, rather than a
/// second spelling of it.
pub fn full_text_matches(store: &Store, expression: &str) -> Vec<String> {
    let reader = std::sync::Arc::new(
        store
            .open_reader()
            .reader
            .expect("a live store mints a reader"),
    );
    let snapshot = reader
        .try_take()
        .expect("a handle nothing is reading holds its connection")
        .establish()
        .expect("a snapshot");
    let found = snapshot
        .find(
            &FindParams::new(VaultAddress::name(
                VaultName::new("notes").expect("a vault name"),
            ))
            .with_predicates([Predicate::matches(expression)]),
            &ContentModel::none(),
        )
        .unwrap_or_else(|refusal| panic!("a find matching `{expression}`: {refusal}"));
    assert!(
        found.unsatisfied.is_empty(),
        "`{expression}` is no match the index reads: {:?}",
        found.unsatisfied
    );
    found
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

/// The declaration of the schema `request`'s store pins, declaring nothing,
/// or of no schema where it pins none: the declaration a changeset's link
/// health is judged under in a case that declares no ambiguity-ignore glob.
pub fn pinned_declaration(request: &Request<'_>) -> ContentModel {
    request
        .vault_schema_pin()
        .expect("reading the pinned schema")
        .map_or_else(ContentModel::none, |pin| {
            ContentModel::under(pin.fingerprint)
        })
}

/// Write one document as a changeset of its own.
///
/// The store's one way in for document facts is a changeset, so a case that is
/// not *about* changesets still applies one — this is that changeset, spelled
/// once. The mark is `Derived`, which is what a case about anything else is: a
/// host read the file and derived these facts from the bytes it read.
pub fn write_document(request: &mut Request<'_>, facts: &DocumentFacts) -> IncrementOutcome {
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(facts.clone())],
            &[],
            &pinned_declaration(request),
        )
        .expect("applying a document upsert")
}

/// Record one death as a changeset of its own.
pub fn record_death(
    request: &mut Request<'_>,
    at: &DocumentPath,
    provenance: Provenance,
) -> IncrementOutcome {
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Death {
                path: at.clone(),
                provenance,
            }],
            &[],
            &pinned_declaration(request),
        )
        .expect("applying a death")
}

/// Write several documents in one changeset, which is what a case that needs a
/// populated store rather than a sequence of writes wants.
pub fn write_documents(request: &mut Request<'_>, facts: &[DocumentFacts]) -> IncrementOutcome {
    request
        .apply_increment(
            IncrementProvenance::Derived,
            facts
                .iter()
                .cloned()
                .map(Change::Upsert)
                .collect::<Vec<_>>(),
            &[],
            &pinned_declaration(request),
        )
        .expect("applying a changeset")
}

/// How many pages of one a case may draw before the drain calls the cursor
/// stuck. Every case that drains is a handful of rows by construction, so a
/// bound well above any of them still catches a cursor that never advances
/// before a test hangs.
const RUNAWAY_PAGES: usize = 32;

/// Every path a scope holds, drained one page at a time at the smallest page
/// there is.
///
/// A page of one is what a keyset cursor is judged by: a cursor that does not
/// advance repeats a row forever, and a cursor that advances too far drops the
/// row after it. Both show up here and in no larger page. `page` reads one page
/// from the cursor it is handed, so a case supplies the reader and the scope and
/// this owns the paging.
pub fn drained(mut page: impl FnMut(Option<&DocumentPath>) -> Vec<DocumentPath>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut after: Option<DocumentPath> = None;
    loop {
        let read = page(after.as_ref());
        assert!(read.len() <= 1, "a page of one returned {}", read.len());
        let Some(next) = read.into_iter().next() else {
            return seen;
        };
        assert!(
            seen.len() < RUNAWAY_PAGES,
            "the cursor did not advance past {seen:?}"
        );
        seen.push(next.as_str().to_string());
        after = Some(next);
    }
}

/// A dated order enough to part the two offset spellings: a date is a
/// `YYYY-MM-DD` day, and a `Z` after it states an offset. `2026-03-04Z` and
/// `2026-03-04` are one place in the order, as a date reading them at offset
/// zero places them, and differ in the spelling each records.
pub fn dated_order() -> TypedOrder {
    TypedOrder::dated(|raw| {
        let (day, spelling) = match raw.strip_suffix('Z') {
            Some(day) => (day, OffsetSpelling::Stated),
            None => (raw, OffsetSpelling::Unstated),
        };
        let is_day = day.len() == 10
            && day.bytes().enumerate().all(|(at, byte)| {
                matches!(at, 4 | 7) == (byte == b'-') && (byte == b'-' || byte.is_ascii_digit())
            });
        is_day.then(|| (day.to_string(), spelling))
    })
}

/// A document path, or a panic naming what was wrong with it.
pub fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text)
        .unwrap_or_else(|problem| panic!("`{text}` is a document path: {problem}"))
}

/// A class key, or a panic naming what was wrong with it.
pub fn class(text: &str) -> ClassKey {
    ClassKey::new(text).unwrap_or_else(|problem| panic!("`{text}` is a class key: {problem}"))
}

/// A set of class keys, which is what a finding's membership is.
pub fn classes(texts: &[&str]) -> BTreeSet<ClassKey> {
    texts.iter().copied().map(class).collect()
}

pub fn span(line: u64, column: u64, byte_offset: u64) -> Span {
    Span {
        line,
        column,
        byte_offset,
    }
}

/// The links a stored document carries as written, without the address kinds
/// stored beside them.
pub fn written_links(stored: &StoredFacts) -> Vec<LinkFact> {
    stored.links.iter().map(|link| link.fact.clone()).collect()
}

/// The tags a stored document carries as written, without the folds stored
/// beside them.
pub fn written_tags(stored: &StoredFacts) -> Vec<TagFact> {
    stored.tags.iter().map(|tag| tag.fact.clone()).collect()
}

/// A heading anchor written `written`, beside the readings the text layer
/// gives it, as the host hands it over: `None` for an empty anchor, which
/// names no place.
pub fn heading_anchor(written: &str) -> Option<LinkAnchor> {
    norn_text::anchor_readings(written).map(|readings| LinkAnchor::Heading {
        written: written.to_string(),
        readings: norn_store::AnchorReadings {
            text: readings.text,
            marked: readings.marked,
        },
    })
}

/// A document with a body and nothing derived from it. Its body is the whole
/// document, so its size is the body's length.
pub fn document(text: &str, hash: &str, body: &str) -> DocumentFacts {
    DocumentFacts::new(path(text), hash, body, body.len() as u64)
}

/// The day the shared fixtures' day part asks for.
pub const DAY: &str = "2026-12-21";

/// The part keeping documents whose `day` is written on [`DAY`].
pub fn on_the_day() -> Predicate {
    Predicate::on("day", DAY.parse::<norn_wire::CalendarDay>().expect("a day"))
}

/// The tag `area` and one nested under it, so a part including the tags nested
/// under `area` reaches a document carrying both twice.
fn area_tags() -> Vec<TagFact> {
    ["area", "Area/Work"]
        .map(|name| TagFact {
            name: name.to_string(),
            source: TagSource::Body,
            span: None,
        })
        .to_vec()
}

/// A document every driving part in [`driving_parts`] can narrow to by a fact
/// no bulk document holds: `narrowed.md`, carrying the undeclared keys `noted`
/// and `day`, a time on [`DAY`], the word `interloper` in its body, a
/// wikilink to `a`, and the tags `area` and `Area/Work`.
pub fn narrowable() -> DocumentFacts {
    let mut facts = document("narrowed.md", "hash-narrowed", "the interloper\n").with_frontmatter(
        Some(FrontmatterValue::Map(vec![
            (
                "noted".to_string(),
                FrontmatterValue::String("yes".to_string()),
            ),
            (
                "day".to_string(),
                FrontmatterValue::String(format!("{DAY}T09:30:00+02:00")),
            ),
        ])),
        &ContentModel::none(),
    );
    facts.tags = area_tags();
    facts.links.push(LinkFact {
        field: None,
        family: LinkFamily::Wikilink,
        embed: false,
        protocol: None,
        target: "a".to_string(),
        title: None,
        anchor: None,
        span: Some(span(1, 1, 0)),
    });
    facts
}

/// Every filter shape that keeps what it seeks, each as a part admitting a
/// set of documents that is the same whatever number of bulk documents
/// stands under `bulk/` beside a fixture holding `a.md`, a `status` of
/// `open` and of `closed` and none sorting between `d` and `g`, and the tag
/// `draft`, together with [`narrowable`] and a [`violation`] standing over
/// it. A bulk document's `status` is `filed`, and it holds no link, no tag
/// `draft` and no word `interloper`.
///
/// [`ReadFilter::Resolves`] is absent: a count and a validate do not apply a
/// `resolves` part, so it drives neither. Each builder's work bar asserts the
/// table covers every other shape that keeps what it seeks, so a shape added
/// to the enumeration joins it.
pub fn driving_parts() -> Vec<(ReadFilter, Predicate)> {
    let target = |text: &str| ResolutionTarget::new(text).expect("a target");
    vec![
        (
            ReadFilter::Equal(FieldMatch::RAW),
            Predicate::equal_to("status", "open"),
        ),
        (
            ReadFilter::Member(FieldMatch::RAW),
            Predicate::in_any("status", ["open".to_string(), "closed".to_string()]),
        ),
        (ReadFilter::Present, Predicate::has("noted")),
        (
            ReadFilter::Before(FieldOrder::Raw),
            Predicate::before("status", "d"),
        ),
        (
            ReadFilter::After(FieldOrder::Raw),
            Predicate::after("status", "g"),
        ),
        (ReadFilter::FullText, Predicate::matches("interloper")),
        (
            ReadFilter::PathGlob(StoredPathOrder::Sensitive),
            Predicate::path("a*"),
        ),
        (ReadFilter::Tag, Predicate::tag("draft")),
        (
            ReadFilter::Finding,
            Predicate::has_finding(FindingKind::BodyBytesNotUtf8),
        ),
        (
            ReadFilter::LinksTo(SuffixKey::Comparison),
            Predicate::links_to(target("a")),
        ),
        (ReadFilter::OnDay, on_the_day()),
        (
            ReadFilter::StartsWith(PartialText::Written),
            Predicate::starts_with("noted", "ye"),
        ),
        (
            ReadFilter::EndsWith(PartialText::Written),
            Predicate::ends_with("noted", "es"),
        ),
        (
            ReadFilter::Contains(PartialText::Written),
            Predicate::contains("noted", "e"),
        ),
        (ReadFilter::TagTree, Predicate::tag("area")),
        (
            ReadFilter::AnyFinding,
            Predicate::has_finding(FindingSelector::MissingAnchor),
        ),
    ]
}

/// Assert `table` names every filter shape that keeps what it seeks but
/// [`ReadFilter::Resolves`], and each once.
pub fn assert_covers_every_driving_shape(table: &[(ReadFilter, Predicate)]) {
    let named: Vec<usize> = table.iter().map(|(shape, _)| shape.slot()).collect();
    let driving: Vec<usize> = ReadFilter::all()
        .into_iter()
        .filter(|shape| !shape.excludes() && !matches!(shape, ReadFilter::Resolves(_)))
        .map(ReadFilter::slot)
        .collect();
    assert_eq!(
        named, driving,
        "the table names other shapes than every one that keeps what it seeks"
    );
}

/// A document at `at` every part of [`drained_parts`] admits: a `status` list
/// holding `open` twice, the key `noted`, a `day` list holding two times on
/// [`DAY`], the tag `draft` written twice, in the body and in the
/// frontmatter, and the tag `area` beside `Area/Work`. So a part whose seek reaches a document
/// once per matching row reaches each of these twice.
pub fn matched_by_every_part(at: &str, declared: &ContentModel) -> DocumentFacts {
    let open = || FrontmatterValue::String("open".to_string());
    let mut facts = document(at, &format!("hash-{at}"), "a body\n").with_frontmatter(
        Some(FrontmatterValue::Map(vec![
            (
                "status".to_string(),
                FrontmatterValue::Sequence(vec![open(), open()]),
            ),
            (
                "noted".to_string(),
                FrontmatterValue::String("yes".to_string()),
            ),
            (
                "day".to_string(),
                FrontmatterValue::Sequence(vec![
                    FrontmatterValue::String(DAY.to_string()),
                    FrontmatterValue::String(format!("{DAY}T23:59:59Z")),
                ]),
            ),
        ])),
        declared,
    );
    for source in [TagSource::Body, TagSource::Frontmatter] {
        facts.tags.push(TagFact {
            name: "draft".to_string(),
            source,
            span: None,
        });
    }
    facts.tags.extend(area_tags());
    facts
}

/// Documents under `mixed/` that the parts of [`conjoined_parts`] admit
/// differently, and which of them stands its kind twice: `open.md` holds
/// `status: open` and nothing else, `tagged.md` the tag `draft` and `status:
/// closed`, `listed.md` and `mapped.md` both, with `noted` as a list and as a
/// map, `twice.md` both, and `plain.md` neither.
pub fn mixed_documents(declared: &ContentModel) -> (Vec<DocumentFacts>, &'static str) {
    let string = |text: &str| FrontmatterValue::String(text.to_string());
    let tagged = |mut facts: DocumentFacts| {
        facts.tags.push(TagFact {
            name: "draft".to_string(),
            source: TagSource::Body,
            span: None,
        });
        facts
    };
    let with = |at: &str, fields: Vec<(&str, FrontmatterValue)>| {
        document(at, &format!("hash-{at}"), "a body\n").with_frontmatter(
            Some(FrontmatterValue::Map(
                fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            )),
            declared,
        )
    };
    (
        vec![
            with("mixed/open.md", vec![("status", string("open"))]),
            tagged(with("mixed/tagged.md", vec![("status", string("closed"))])),
            tagged(with(
                "mixed/listed.md",
                vec![
                    ("status", string("open")),
                    ("noted", FrontmatterValue::Sequence(vec![string("yes")])),
                ],
            )),
            tagged(with(
                "mixed/mapped.md",
                vec![
                    ("status", string("open")),
                    (
                        "noted",
                        FrontmatterValue::Map(vec![("why".to_string(), string("yes"))]),
                    ),
                ],
            )),
            tagged(with("mixed/twice.md", vec![("status", string("open"))])),
            with("mixed/plain.md", vec![]),
        ],
        "mixed/twice.md",
    )
}

/// Every part a conjunction is judged under (NORN-390): each part of
/// [`drained_parts`] alone, a path part over a folder and one naming a single
/// bulk document, an inequality and an absence.
pub fn conjoined_parts(kind: FindingKind) -> Vec<Predicate> {
    let mut parts: Vec<Predicate> = drained_parts(kind)
        .into_iter()
        .filter(|(_, parts)| parts.len() == 1)
        .flat_map(|(_, parts)| parts)
        .collect();
    parts.extend([
        Predicate::path("mixed/**"),
        Predicate::path("bulk/0003.md"),
        Predicate::not_equal_to("status", "closed"),
        Predicate::missing("noted"),
    ]);
    parts
}

/// Every selection a drain by cursor is judged under (NORN-390), each
/// admitting every [`matched_by_every_part`] document, beside the shape of the
/// part that drives it: an equality, a membership, a tag alone and with the tags
/// nested under it, a presence, a
/// finding of `kind`, which the caller stands over each, a range, a
/// full-text match, a day, a prefix, a suffix and a substring, which keep their
/// documents in no page's order; an
/// equality beside a
/// tag, a full-text match and a range, each of which matches the documents
/// the equality does; and a tag beside an inequality that excludes none of
/// them.
pub fn drained_parts(kind: FindingKind) -> Vec<(ReadFilter, Vec<Predicate>)> {
    vec![
        (
            ReadFilter::Equal(FieldMatch::RAW),
            vec![Predicate::equal_to("status", "open")],
        ),
        (
            ReadFilter::Member(FieldMatch::RAW),
            vec![Predicate::in_any(
                "status",
                ["open".to_string(), "closed".to_string()],
            )],
        ),
        (ReadFilter::Tag, vec![Predicate::tag("draft")]),
        (ReadFilter::TagTree, vec![Predicate::tag("area")]),
        (ReadFilter::Present, vec![Predicate::has("noted")]),
        (ReadFilter::Finding, vec![Predicate::has_finding(kind)]),
        (
            ReadFilter::Before(FieldOrder::Raw),
            vec![Predicate::before("status", "p")],
        ),
        (ReadFilter::FullText, vec![Predicate::matches("body")]),
        (ReadFilter::OnDay, vec![on_the_day()]),
        (
            ReadFilter::StartsWith(PartialText::Written),
            vec![Predicate::starts_with("status", "op")],
        ),
        (
            ReadFilter::EndsWith(PartialText::Written),
            vec![Predicate::ends_with("status", "en")],
        ),
        (
            ReadFilter::Contains(PartialText::Written),
            vec![Predicate::contains("status", "pe")],
        ),
        (
            ReadFilter::Equal(FieldMatch::RAW),
            vec![
                Predicate::equal_to("status", "open"),
                Predicate::tag("draft"),
            ],
        ),
        (
            ReadFilter::Equal(FieldMatch::RAW),
            vec![
                Predicate::equal_to("status", "open"),
                Predicate::matches("body"),
            ],
        ),
        (
            ReadFilter::Equal(FieldMatch::RAW),
            vec![
                Predicate::equal_to("status", "open"),
                Predicate::before("status", "p"),
            ],
        ),
        (
            ReadFilter::Tag,
            vec![
                Predicate::tag("draft"),
                Predicate::not_equal_to("status", "closed"),
            ],
        ),
    ]
}

/// A document carrying one of every fact shape the store holds, including the
/// ones whose optional fields are absent.
pub fn document_with_every_fact(text: &str, hash: &str) -> DocumentFacts {
    let mut facts = document(
        text,
        hash,
        "the body of the document\n\nwith two paragraphs\n",
    );
    // A frontmatter block sits ahead of the body, so the document is longer than
    // its body by exactly the frame.
    facts.body_offset = 42;
    facts.byte_length = facts.body_offset + facts.body.len() as u64;
    facts.frontmatter_diagnostic_count = 1;
    facts = facts.with_frontmatter(
        Some(FrontmatterValue::Map(vec![
            (
                "title".to_string(),
                FrontmatterValue::String("Norn".to_string()),
            ),
            ("draft".to_string(), FrontmatterValue::Bool(false)),
        ])),
        &ContentModel::none(),
    );
    facts.links = vec![
        LinkFact {
            field: None,
            family: LinkFamily::Wikilink,
            embed: true,
            protocol: None,
            target: "glossary".to_string(),
            title: Some("The glossary".to_string()),
            anchor: heading_anchor("Glossary#Terms"),
            span: Some(span(1, 1, 0)),
        },
        LinkFact {
            field: None,
            family: LinkFamily::Markdown,
            embed: false,
            protocol: Some("https".to_string()),
            target: "example.com/docs".to_string(),
            title: Some(String::new()),
            anchor: Some(LinkAnchor::Block {
                id: "blk-1".to_string(),
            }),
            span: Some(span(3, 5, 30)),
        },
    ];
    facts.headings = vec![
        HeadingFact {
            level: 1,
            text: "Use norn".to_string(),
            reading: "use norn".to_string(),
            slug: "use-norn".to_string(),
            span: span(1, 1, 0),
            body_offset: 12,
            inside_container: false,
        },
        HeadingFact {
            level: 3,
            text: "Use norn".to_string(),
            reading: "use norn".to_string(),
            slug: "use-norn-1".to_string(),
            span: span(9, 3, 120),
            body_offset: 134,
            inside_container: true,
        },
    ];
    facts.blocks = vec![
        BlockFact {
            block_id: "blk-1".to_string(),
            span: Some(span(4, 20, 60)),
        },
        BlockFact {
            block_id: "blk-2".to_string(),
            span: None,
        },
    ];
    facts.tags = vec![
        TagFact {
            name: "area/Project".to_string(),
            source: TagSource::Body,
            span: Some(span(6, 4, 80)),
        },
        TagFact {
            name: "reference".to_string(),
            source: TagSource::Frontmatter,
            span: None,
        },
    ];
    facts
}

/// A `document/path-names-no-document` finding over `target`, in the one class
/// `class_key` names, with `candidates` as its bounded head out of `total`:
/// a kind outside link health that carries a class and a head.
pub fn path_names_no_document_in_class(
    at: &str,
    target: &str,
    class_key: &str,
    candidates: &[&str],
    total: u64,
) -> FindingFacts {
    let mut finding = path_names_no_document_for_target(at, target, candidates, total);
    finding.class_keys = classes(&[class_key]);
    finding
}

/// The same `document/path-names-no-document` finding with its classes taken
/// from the probe `target` opens, which is how a resolution reading mints
/// them: one class, or both document-name classes where `target` ends in `.md`.
pub fn path_names_no_document_for_target(
    at: &str,
    target: &str,
    candidates: &[&str],
    total: u64,
) -> FindingFacts {
    FindingFacts {
        kind: FindingKind::PathNamesNoDocument,
        severity: Severity::Warning,
        path: path(at),
        class_keys: suffix_probe(target)
            .unwrap_or_else(|problem| panic!("`{target}` is a suffix target: {problem}"))
            .class_keys(),
        path_keys: BTreeSet::new(),
        target: Some(target.to_string()),
        span: Some(span(2, 1, 10)),
        ordinal: None,
        candidates: candidates
            .iter()
            .map(|candidate| CandidateFact {
                path: path(candidate),
                suffix: candidate.to_string(),
            })
            .collect(),
        candidates_total: total,
        message: format!("`{target}` addresses {total} documents"),
        detail: None,
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    }
}

/// A finding about the document derived at its subject: no ambiguity class, and
/// a kind that stands beside a document row rather than in place of one.
pub fn unread_block(at: &str) -> FindingFacts {
    FindingFacts {
        kind: FindingKind::FrontmatterUnreadable,
        severity: Severity::Error,
        path: path(at),
        class_keys: BTreeSet::new(),
        path_keys: BTreeSet::new(),
        target: None,
        span: None,
        ordinal: None,
        candidates: Vec::new(),
        candidates_total: 0,
        message: format!("`{at}` derives without its frontmatter"),
        detail: Some("the block is not well-formed".to_string()),
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    }
}

/// A path key, or a panic naming what was wrong with it.
pub fn path_key(text: &str) -> PathKey {
    PathKey::new(text).unwrap_or_else(|problem| panic!("`{text}` is a path key: {problem}"))
}

/// A finding at `at` keyed by the exact paths `keys` and by no class — the
/// key shape a path-addressed link's finding takes — filed under a caller's
/// kind about the document, which is how a caller's door takes one: a
/// finding about a link, and a link-health kind, are the store's alone.
pub fn keyed_by_paths(at: &str, keys: &[&str]) -> FindingFacts {
    FindingFacts {
        kind: FindingKind::PathNamesNoDocument,
        severity: Severity::Warning,
        path: path(at),
        class_keys: BTreeSet::new(),
        path_keys: keys.iter().copied().map(path_key).collect(),
        target: keys.first().map(|key| key.to_string()),
        span: Some(span(1, 1, 0)),
        ordinal: None,
        candidates: Vec::new(),
        candidates_total: 0,
        message: format!("a path `{at}` names holds no document"),
        detail: None,
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    }
}

/// A finding with no ambiguity class — the shape a vault-schema violation takes.
pub fn violation(at: &str) -> FindingFacts {
    FindingFacts {
        kind: FindingKind::BodyBytesNotUtf8,
        severity: Severity::Error,
        path: path(at),
        class_keys: BTreeSet::new(),
        path_keys: BTreeSet::new(),
        target: None,
        span: None,
        ordinal: None,
        candidates: Vec::new(),
        candidates_total: 0,
        message: "the `status` field is required".to_string(),
        detail: Some(r#"{"field":"status"}"#.to_string()),
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    }
}

/// The class `target` names on the store `request` runs against, with no
/// place ignored.
pub fn class_named(request: &norn_store::Request<'_>, target: &str) -> norn_store::TargetClass {
    request
        .target_class(target, &norn_store::AmbiguityIgnore::none())
        .expect("a suffix target")
}
