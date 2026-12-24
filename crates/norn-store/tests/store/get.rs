//! The get builder: which document a target names under each path order, the
//! record it answers through a find's hydration, the section and the block an
//! anchor names through the document reader, the pages of one collection, and
//! the plan and work bars every statement it emits is judged by.
//!
//! Every store here is opened under the path order a case names, so a case
//! proves the same thing on a case-sensitive host as on a folding one.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::Arc;

use norn_store::{
    BODY_ROW_CEILING, BlockFact, CANDIDATE_HEAD, ContentModel, DocumentFacts, DocumentText,
    FindStatement, FindingFacts, GET_STATEMENTS, GetPlan, GetStatement, GetWork, Gotten,
    HeadingFact, LinkAnchor, LinkFact, LinkFamily, NESTED_ROW_CEILING, NamedSection, Nested,
    PageRefusal, ReadStatement, SectionAt, Snapshot, SnapshotReader, Store, StoreError,
    StoredPathOrder, TagFact, TagSource, TargetAmbiguity, Validation, induced_failure,
};
use norn_testkit::explain::{Access, PlanRow, QueryPlan};
use norn_text::{BodyScan, Heading, SectionAddress, SectionError, SourceSpan};
use norn_wire::{
    AnswerShape, Candidate, CollectionPage, CollectionSelector, Column, Content, Cursor, CursorKey,
    Direction, DocumentRow, FindParams, FindingKind, FindingRow, GetParams, GetReport, Hint,
    PagedRows, Pattern, Predicate, RequestPart, ResolutionTarget, Severity, Sort, SortKey,
    UnknownReason, Unsatisfied, ValidateParams, VaultAddress, VaultName,
};

use crate::common::known;
use crate::common::{Scratch, document, heading_anchor, planned_get_work, span, unread_block};
use crate::find::{failure_of, map, rows_of, string};

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

mod sections;
mod several;

// ---- fixtures ----

/// The fingerprint the suite's schema is pinned under.
const SCHEMA: &str = "get-schema";

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA).declare("status")
}

/// The declaration, keeping the places `globs` name out of every class.
fn ignoring(globs: &[&str]) -> ContentModel {
    globs.iter().fold(declared(), |declared, glob| {
        declared.declare_ambiguity_ignore(Pattern::parse(glob).expect("a glob"))
    })
}

/// The document reader this suite hands a get, mirroring the host's reader,
/// which is private to the host, across the test boundary: `norn-text`'s one
/// section resolver, taking the first heading an anchor matches, and its one
/// block reading.
pub(crate) struct Text;

impl DocumentText for Text {
    fn section(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        anchor: &str,
    ) -> Option<SectionAt> {
        let headings: Vec<Heading> = headings
            .iter()
            .map(|heading| text_heading(heading, body_offset))
            .collect();
        let span =
            norn_text::resolve_section(&headings, body, SectionAddress::first(anchor)).ok()?;
        Some(SectionAt {
            heading: span.heading,
            body: span.body_start..span.end,
        })
    }

    fn sections(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        names: &[String],
    ) -> Vec<NamedSection> {
        let headings: Vec<Heading> = headings
            .iter()
            .map(|heading| text_heading(heading, body_offset))
            .collect();
        names
            .iter()
            .map(|name| {
                match norn_text::resolve_section(&headings, body, SectionAddress::from(&**name)) {
                    Ok(span) => NamedSection::One(SectionAt {
                        heading: span.heading,
                        body: span.body_start..span.end,
                    }),
                    Err(SectionError::HeadingAmbiguous { count, .. }) => {
                        NamedSection::Ambiguous { total: count }
                    }
                    Err(_) => NamedSection::Missing,
                }
            })
            .collect()
    }

    fn blocks(&self, body: &str, body_offset: usize, markers: &[u64]) -> Vec<Range<usize>> {
        let scan = BodyScan::new(body);
        markers
            .iter()
            .map(|marker| usize::try_from(*marker).expect("an offset fits usize"))
            .map(|marker| scan.block_extent(marker - body_offset))
            .collect()
    }
}

fn text_heading(heading: &HeadingFact, body_offset: usize) -> Heading {
    let at = |value: u64| usize::try_from(value).expect("an offset fits usize");
    let in_body = |value: u64| at(value) - body_offset;
    Heading {
        level: heading.level,
        text: heading.text.clone(),
        slug: heading.slug.clone(),
        span: SourceSpan {
            line: at(heading.span.line),
            column: at(heading.span.column),
            byte_offset: in_body(heading.span.byte_offset),
        },
        body_offset: in_body(heading.body_offset),
        inside_container: heading.inside_container,
    }
}

/// A document whose headings and block definitions are the ones `norn-text`
/// reads out of `body` behind a frontmatter block, as a host derives them:
/// each span a position in the whole file, so the body is not where the file
/// starts.
fn parsed(at: &str, body: &str) -> DocumentFacts {
    let source = format!("---\ntitle: t\n---\n{body}");
    let read = norn_text::Document::parse(&source);
    assert_eq!(
        read.body(),
        body,
        "the fixture's frontmatter bounds its body"
    );
    let mut facts = document(at, &format!("hash-{at}"), body);
    facts.body_offset = read.body_start() as u64;
    facts.byte_length = source.len() as u64;
    let wide = |value: usize| value as u64;
    facts.headings = read
        .headings()
        .iter()
        .map(|heading| HeadingFact {
            level: heading.level,
            text: heading.text.clone(),
            reading: norn_text::heading_reading(&heading.text),
            slug: heading.slug.clone(),
            span: span(
                wide(heading.span.line),
                wide(heading.span.column),
                wide(heading.span.byte_offset),
            ),
            body_offset: wide(heading.body_offset),
            inside_container: heading.inside_container,
        })
        .collect();
    facts.blocks = read
        .block_ids()
        .iter()
        .map(|block| BlockFact {
            block_id: block.id.clone(),
            span: Some(span(
                wide(block.span.line),
                wide(block.span.column),
                wide(block.span.byte_offset),
            )),
        })
        .collect();
    facts
}

/// A store over a root proven to have one case behaviour, holding `documents`,
/// its schema pinned, and a read handle over it.
struct Vault {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

impl Vault {
    fn holding(label: &str, order: StoredPathOrder, documents: &[DocumentFacts]) -> Self {
        Self::holding_under(label, order, documents, &declared())
    }

    fn holding_under(
        label: &str,
        order: StoredPathOrder,
        documents: &[DocumentFacts],
        declared: &ContentModel,
    ) -> Self {
        let scratch = Scratch::new(label);
        let mut store = Store::open(scratch.database(), order, crate::common::DERIVATION)
            .expect("opening a store");
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the suite's schema");
        store
            .begin_request()
            .apply_increment(
                norn_store::IncrementProvenance::Derived,
                documents.iter().cloned().map(norn_store::Change::Upsert),
                &[],
                declared,
            )
            .expect("deriving under the reading's declaration");
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Vault {
            _scratch: scratch,
            store,
            reader,
        }
    }

    /// A vault holding a bodiless document at each of `paths`.
    fn at(label: &str, order: StoredPathOrder, paths: &[&str]) -> Self {
        let documents: Vec<DocumentFacts> = paths
            .iter()
            .map(|at| document(at, &format!("hash-{at}"), "a body\n"))
            .collect();
        Self::holding(label, order, &documents)
    }

    fn at_under(
        label: &str,
        order: StoredPathOrder,
        paths: &[&str],
        declared: &ContentModel,
    ) -> Self {
        let documents: Vec<_> = paths
            .iter()
            .map(|at| document(at, &format!("hash-{at}"), "a body\n"))
            .collect();
        Self::holding_under(label, order, &documents, declared)
    }

    fn snapshot(&self) -> Snapshot {
        let snapshot = self
            .reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot");
        assert_eq!(snapshot.path_order(), self.store.path_order());
        snapshot
    }

    fn get_under(&self, params: &GetParams, declared: &ContentModel) -> Gotten {
        self.snapshot()
            .get(params, declared, &Text)
            .unwrap_or_else(|refusal| panic!("a get of {params:?}: {refusal}"))
    }

    fn get(&self, params: &GetParams) -> Gotten {
        self.get_under(params, &declared())
    }

    fn refusal_under(&self, params: &GetParams, declared: &ContentModel) -> PageRefusal {
        self.snapshot()
            .get(params, declared, &Text)
            .expect_err("a refused get")
    }

    fn refusal(&self, params: &GetParams) -> PageRefusal {
        self.refusal_under(params, &declared())
    }

    fn plans(&self, params: &GetParams) -> Vec<GetPlan> {
        self.snapshot()
            .get_plans(params, &declared(), &Text)
            .unwrap_or_else(|refusal| panic!("the plans of {params:?}: {refusal}"))
    }

    /// The row a find of the document at `at` answers, projecting `columns`.
    fn found(&self, at: &str, columns: Vec<Column>) -> DocumentRow {
        let params = FindParams::new(address())
            .with_predicates([Predicate::path(at)])
            .with_columns(columns);
        let mut found = self
            .snapshot()
            .find(&params, &declared())
            .expect("a find")
            .rows;
        assert_eq!(found.len(), 1, "a find of `{at}`");
        found.remove(0)
    }

    /// Stand `finding` at rest. The suite's findings are about links and
    /// filed under link-health kinds, which are the store's own to file, so
    /// they stand through the fenced door.
    fn stand(&mut self, finding: &FindingFacts) {
        induced_failure::record_finding_out_of_band(&mut self.store, finding)
            .expect("recording a finding");
    }

    fn drop_index(&mut self, index: &str) {
        induced_failure::execute_out_of_band(&mut self.store, &format!("DROP INDEX {index}"))
            .unwrap_or_else(|problem| panic!("dropping {index}: {problem}"));
    }
}

fn address() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

fn target(text: &str) -> ResolutionTarget {
    ResolutionTarget::new(text).expect("a target")
}

fn getting(text: &str) -> GetParams {
    GetParams::new(address(), target(text))
}

/// The record a get answered.
fn record(gotten: &Gotten) -> &DocumentRow {
    match &gotten.report {
        GetReport::Record { document, .. } => document,
        other => panic!("a get answered {other:?}, not a record"),
    }
}

/// The path of the one document a get of `text` names.
fn named(vault: &Vault, text: &str) -> String {
    record(&vault.get(&getting(text).with_columns([Column::path()])))
        .path
        .as_str()
        .to_string()
}

// ---- which document a target names ----

/// Unique, rooted, exact-path-first, and unknown targets under either path order.
#[test]
fn target_resolution_unique_rooted_and_unknown_under_both_orders() {
    for order in [Sensitive, Folding] {
        let vault = Vault::at(
            &format!("get-resolution-{order:?}"),
            order,
            &[
                "notes/glossary.md",
                "notes/other.md",
                "docs/index.md",
                "a/x.md",
                "deep/a/x.md",
                "other/a/x.md",
                "b/y.md",
                "c/b/y.md",
                "notes/a.md",
            ],
        );
        for spelled in ["glossary", "notes/glossary", "notes/glossary.md"] {
            assert_eq!(named(&vault, spelled), "notes/glossary.md", "{order:?}");
        }
        let folded = getting("Notes/GLOSSARY").with_columns([Column::path()]);
        assert_eq!(
            record(&vault.get(&folded)).path.as_str(),
            "notes/glossary.md"
        );
        for spelled in ["/a/x", "/a/x.md", "/A/X", "/deep/../a/./x", "a/x"] {
            assert_eq!(named(&vault, spelled), "a/x.md", "{order:?} `{spelled}`");
        }
        assert_eq!(named(&vault, "/deep/a/x"), "deep/a/x.md");
        assert!(matches!(
            vault.refusal(&getting("y")),
            PageRefusal::AmbiguousTarget(_)
        ));
        assert_eq!(named(&vault, "b/y"), "b/y.md");
        assert_eq!(named(&vault, "/c/b/y"), "c/b/y.md");

        for spelled in [
            "missing",
            "other/a",
            "../a",
            "./notes/a",
            "../notes/a",
            "/a",
            "/../notes/a",
            "/notes/",
            "missing#Heading",
        ] {
            assert_eq!(
                vault.refusal(&getting(spelled)),
                PageRefusal::UnknownTarget {
                    target: target(spelled)
                },
                "{order:?}"
            );
        }
    }
}

/// Ambiguous targets (bounded head + hint, dotted `.md` stems, case variants,
/// get/find one-class agreement, and ambiguity-ignored places).
#[test]
fn ambiguous_targets_case_variants_find_agreement_and_ignored_places() {
    // Written last to first, so the head's order is the ladder's and not the
    // order the rows were written in.
    let paths: Vec<String> = (1..=7)
        .rev()
        .map(|at| format!("d{at}/glossary.md"))
        .collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    for order in [Sensitive, Folding] {
        let vault = Vault::at(&format!("get-ambiguous-{order:?}"), order, &paths);
        let PageRefusal::AmbiguousTarget(ambiguity) = vault.refusal(&getting("glossary#Terms"))
        else {
            panic!("an ambiguous target answered");
        };
        let TargetAmbiguity {
            target: named,
            head,
            hint,
        } = *ambiguity;
        assert_eq!(named, target("glossary#Terms"));
        assert_eq!(hint, Hint::resolves(target("glossary")));
        assert_eq!(head.total(), 7);
        let expected: Vec<Candidate> = (1..=5)
            .map(|at| {
                Candidate::new(
                    norn_wire::DocumentPath::new(format!("d{at}/glossary.md")).expect("a path"),
                    format!("d{at}/glossary"),
                )
            })
            .collect();
        assert_eq!(head.candidates(), expected.as_slice(), "{order:?}");
    }

    // Dotted `.md` target names both document-name classes.
    let dotted = Vault::at(
        "get-ambiguous-dotted",
        Sensitive,
        &["three/v1.md", "two/v1.md.md", "one/v1.md.md"],
    );
    let PageRefusal::AmbiguousTarget(ambiguity) = dotted.refusal(&getting("v1.md")) else {
        panic!("a dotted target naming three documents answered");
    };
    let head = ambiguity.head;
    let named_dotted: Vec<(&str, &str)> = head
        .candidates()
        .iter()
        .map(|candidate| (candidate.path.as_str(), candidate.suffix.as_str()))
        .collect();
    assert_eq!(
        named_dotted,
        [
            ("one/v1.md.md", "one/v1.md"),
            ("two/v1.md.md", "two/v1.md"),
            ("three/v1.md", "v1")
        ]
    );
    assert_eq!(head.total(), 3);

    // Case variants report one ambiguous class for every case spelling.
    let folding = Vault::at(
        "get-case-folding",
        Folding,
        &["a/Glossary.md", "b/glossary.md"],
    );
    for spelled in ["glossary", "Glossary", "GLOSSARY"] {
        let PageRefusal::AmbiguousTarget(ambiguity) = folding.refusal(&getting(spelled)) else {
            panic!("`{spelled}` answered one document on a folding root");
        };
        let named_variants: Vec<(&str, &str)> = ambiguity
            .head
            .candidates()
            .iter()
            .map(|candidate| (candidate.path.as_str(), candidate.suffix.as_str()))
            .collect();
        assert_eq!(
            named_variants,
            [
                ("a/Glossary.md", "a/Glossary"),
                ("b/glossary.md", "b/glossary")
            ]
        );
    }

    // Get and find read one class under ambiguity-ignore, and ignored places stay out
    // unless directly named.
    for (order, class) in [(Sensitive, 3), (Folding, 3)] {
        let archived = ignoring(&["archive/**"]);
        let vault = Vault::at_under(
            &format!("get-one-class-{order:?}"),
            order,
            &[
                "a/Glossary.md",
                "b/glossary.md",
                "c/glossary.md",
                "archive/glossary.md",
                "notes/other.md",
            ],
            &archived,
        );
        let found: Vec<String> = vault
            .snapshot()
            .find(
                &FindParams::new(address())
                    .with_predicates([Predicate::resolves(target("glossary"))]),
                &archived,
            )
            .expect("a find resolving the target")
            .rows
            .iter()
            .map(|row| row.path.as_str().to_string())
            .collect();
        let PageRefusal::AmbiguousTarget(ambiguity) =
            vault.refusal_under(&getting("glossary"), &archived)
        else {
            panic!("a target naming {class} documents answered");
        };
        assert_eq!(ambiguity.head.total(), found.len() as u64, "{order:?}");
        assert_eq!(found.len(), class, "{order:?}");
        let mut headed: Vec<String> = ambiguity
            .head
            .candidates()
            .iter()
            .map(|candidate| candidate.path.as_str().to_string())
            .collect();
        headed.sort();
        assert_eq!(headed, found, "{order:?}");

        let ignored = Vault::at_under(
            &format!("get-ignored-{order:?}"),
            order,
            &["archive/glossary.md", "notes/glossary.md"],
            &archived,
        );
        let path = |spelled: &str| {
            record(&ignored.get_under(&getting(spelled).with_columns([Column::path()]), &archived))
                .path
                .as_str()
                .to_string()
        };
        assert_eq!(path("glossary"), "notes/glossary.md");
        assert_eq!(path("archive/glossary"), "archive/glossary.md");
        let control = Vault::at(
            "get-unignored-control",
            order,
            &["archive/glossary.md", "notes/glossary.md"],
        );
        assert!(matches!(
            control.refusal(&getting("glossary")),
            PageRefusal::AmbiguousTarget(_)
        ));
    }
}

// ---- the record ----

/// The body the record fixture's document holds.
const RECORD_BODY: &str = "intro ^top\n\n## Terms\nterm body\n";

/// A vault whose `notes/a.md` carries a field, a body, headings, a block, tags
/// and two findings, beside two other documents.
fn record_vault(label: &str, order: StoredPathOrder, bulk: usize) -> Vault {
    let mut a = parsed("notes/a.md", RECORD_BODY)
        .with_frontmatter(Some(map(vec![("status", string("open"))])), &declared());
    a.tags = ["draft", "idea"]
        .iter()
        .map(|name| TagFact {
            name: (*name).to_string(),
            source: TagSource::Body,
            span: None,
        })
        .collect();
    let mut documents = vec![
        a,
        document("notes/b.md", "hash-b", "b body\n"),
        document("docs/c.md", "hash-c", "c body\n"),
    ];
    documents.extend((0..bulk).map(|at| {
        document(
            &format!("bulk/{at:04}.md"),
            &format!("hash-bulk-{at}"),
            "a body\n",
        )
    }));
    let mut vault = Vault::holding(label, order, &documents);
    for (kind, tag) in [
        (FindingKind::UndeclaredTag, "draft"),
        (FindingKind::UndeclaredTag, "idea"),
    ] {
        let mut finding = unread_block("notes/a.md");
        finding.kind = kind;
        finding.severity = Severity::Warning;
        finding.target = Some(tag.to_string());
        finding.message = format!("`{tag}` is not a declared tag");
        finding.detail = None;
        vault.stand(&finding);
    }
    vault
}

/// **A record projects each column as a find's row does, reports unknown
/// projected keys, and holds each collection and body to the row ceiling.**
#[test]
fn record_projection_ceilings_and_unknown_keys() {
    let vault = record_vault("get-record-columns", Sensitive, 0);
    for column in [
        Column::path(),
        Column::field("status"),
        Column::fields(),
        Column::body(),
        Column::tags(),
        Column::headings(),
        Column::blocks(),
        Column::links(),
        Column::findings(),
    ] {
        let gotten = vault.get(&getting("notes/a").with_columns([column.clone()]));
        assert!(gotten.unsatisfied.is_empty());
        assert_eq!(
            record(&gotten),
            &vault.found("notes/a.md", vec![column.clone()]),
            "{column:?}"
        );
    }
    let whole = vault.get(&getting("a"));
    let row = record(&whole);
    assert_eq!(
        row,
        &vault.found(
            "notes/a.md",
            vec![
                Column::fields(),
                Column::body(),
                Column::tags(),
                Column::headings(),
                Column::blocks(),
                Column::links(),
                Column::findings(),
            ]
        )
    );
    assert_eq!(
        row.findings
            .as_ref()
            .map(|findings| crate::common::known(findings).total),
        Some(2)
    );
    assert_eq!(row.tags.as_ref().map(known).map(|tags| tags.total), Some(2));
    assert_eq!(
        row.body
            .as_ref()
            .map(known)
            .map(|body| body.text().to_string()),
        Some(RECORD_BODY.to_string())
    );

    let unknown = vault.get(&getting("notes/a").with_columns([Column::field("statsu")]));
    assert!(
        matches!(
            unknown.unsatisfied.as_slice(),
            [Unsatisfied::UnknownProjectionKey { key, .. }] if key == "statsu"
        ),
        "{:?}",
        unknown.unsatisfied
    );

    // Whole record obeys BODY_ROW_CEILING and NESTED_ROW_CEILING.
    let body = "x".repeat(BODY_ROW_CEILING + 100);
    let mut long = document("long.md", "hash-long", &body);
    long.tags = (0..NESTED_ROW_CEILING + 44)
        .map(|at| TagFact {
            name: format!("tag-{at:04}"),
            source: TagSource::Body,
            span: None,
        })
        .collect();
    let long_vault = Vault::holding("get-record-ceiling", Sensitive, &[long]);
    let whole_long = long_vault.get(&getting("long"));
    let long_row = record(&whole_long);
    let tags = known(long_row.tags.as_ref().expect("the tags"));
    assert_eq!(tags.items.len(), NESTED_ROW_CEILING);
    assert_eq!(tags.total, (NESTED_ROW_CEILING + 44) as u64);
    let text = known(long_row.body.as_ref().expect("the body"));
    assert_eq!(text.text().len(), BODY_ROW_CEILING);
    assert_eq!(text.byte_length(), body.len() as u64);
}

/// A broken row reached through the ordinary changeset, either after a successful
/// derivation or before the store has read the document.
fn broken_vault(label: &str, previously_read: bool) -> Vault {
    let documents = if previously_read {
        vec![parsed("broken.md", "# Heading\n\nparagraph ^block\n")]
    } else {
        Vec::new()
    };
    let mut vault = Vault::holding(label, Sensitive, &documents);
    let mut finding = unread_block("broken.md");
    finding.kind = FindingKind::UnreadableDocument;
    finding.message = "`broken.md` could not be read".to_string();
    finding.detail = Some("Permission denied (os error 13)".to_string());
    vault
        .store
        .begin_request()
        .apply_increment(
            norn_store::IncrementProvenance::Derived,
            [norn_store::Change::Unreadable {
                path: crate::common::path("broken.md"),
            }],
            &[norn_store::DerivedFinding {
                facts: finding,
                replaces: None,
                bytes_hash: None,
            }],
            &declared(),
        )
        .expect("recording a broken document and its finding");
    vault
}

#[test]
fn broken_and_empty_documents_for_records_collections_anchors_and_loading() {
    for previously_read in [false, true] {
        let vault = broken_vault("get-broken-all", previously_read);

        // Whole record & projected body on a broken document.
        let gotten = vault.get(&getting("broken"));
        assert!(gotten.unsatisfied.is_empty(), "{:?}", gotten.unsatisfied);
        let row = record(&gotten);
        assert_eq!(row.path.as_str(), "broken.md");
        assert!(matches!(
            row.fields,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        assert!(matches!(
            row.body,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        assert!(matches!(
            row.links,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        assert!(matches!(
            row.headings,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        assert!(matches!(
            row.blocks,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        assert!(matches!(
            row.tags,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        let findings = row.findings.as_ref().expect("findings project normally");
        assert_eq!(crate::common::known(findings).total, 1);
        assert_eq!(crate::common::known(findings).items.len(), 1);
        assert_eq!(
            crate::common::known(findings).items[0].kind,
            FindingKind::UnreadableDocument
        );
        assert_eq!(
            crate::common::known(findings).items[0].severity,
            Severity::Error
        );
        assert_eq!(
            crate::common::known(findings).items[0].message,
            "`broken.md` could not be read"
        );
        assert_eq!(
            crate::common::known(findings).items[0].path.as_str(),
            "broken.md"
        );
        assert!(crate::common::known(findings).items[0].target.is_none());
        assert!(crate::common::known(findings).items[0].span.is_none());

        let projected = vault.get(&getting("broken").with_columns([Column::body()]));
        assert!(
            projected.unsatisfied.is_empty(),
            "{:?}",
            projected.unsatisfied
        );
        let proj_row = record(&projected);
        assert!(matches!(
            proj_row.body,
            Some(Content::Unknown {
                reason: UnknownReason::Unreadable,
                ..
            })
        ));
        assert!(proj_row.fields.is_none());
        assert!(proj_row.links.is_none());
        assert!(proj_row.headings.is_none());
        assert!(proj_row.blocks.is_none());
        assert!(proj_row.tags.is_none());
        assert!(proj_row.findings.is_none());

        // Collections on a broken document: findings page normally, others unknown.
        for selector in SELECTORS {
            let gotten = vault.get(&getting("broken").with_collection(selector).with_limit(1));
            assert!(
                gotten.unsatisfied.is_empty(),
                "{selector:?}: {:?}",
                gotten.unsatisfied
            );
            let json = serde_json::to_value(&gotten.report).expect("a get report");
            assert_eq!(json["path"], "broken.md");
            if selector == CollectionSelector::Findings {
                assert_eq!(json["page"]["page"]["state"], "known");
                assert_eq!(
                    json["page"]["page"]["value"]["rows"][0]["kind"],
                    "document/unreadable"
                );
                assert_eq!(
                    json["page"]["page"]["value"]["rows"]
                        .as_array()
                        .unwrap()
                        .len(),
                    1
                );
                assert!(json["page"]["page"]["value"]["next"].is_null());
            } else {
                assert_eq!(
                    json["page"]["page"],
                    serde_json::json!({"state":"unknown", "reason":"unreadable"}),
                    "{selector:?}"
                );
                let continued = vault.get(&getting("broken").with_collection(selector).with_after(
                    Cursor::new(
                        gotten.snapshot,
                        CursorKey::ordinal("broken.md", selector, 99),
                    ),
                ));
                assert!(continued.unsatisfied.is_empty());
                assert_eq!(
                    serde_json::to_value(&continued.report).unwrap()["page"]["page"],
                    serde_json::json!({"state":"unknown", "reason":"unreadable"}),
                    "continued {selector:?}"
                );
            }
        }

        // Section and block anchors on a broken document are unknown without missing_section/block.
        for anchor in ["Heading", "missing", "^block", "^missing"] {
            let gotten = vault.get(&getting(&format!("broken#{anchor}")));
            assert!(
                gotten.unsatisfied.is_empty(),
                "{anchor}: {:?}",
                gotten.unsatisfied
            );
            match gotten.report {
                GetReport::Section {
                    path,
                    heading,
                    body,
                    ..
                } if !anchor.starts_with('^') => {
                    assert_eq!(path.as_str(), "broken.md");
                    assert!(matches!(
                        heading,
                        Content::Unknown {
                            reason: UnknownReason::Unreadable,
                            ..
                        }
                    ));
                    assert!(matches!(
                        body,
                        Content::Unknown {
                            reason: UnknownReason::Unreadable,
                            ..
                        }
                    ));
                }
                GetReport::Block {
                    path, block, body, ..
                } if anchor.starts_with('^') => {
                    assert_eq!(path.as_str(), "broken.md");
                    assert!(matches!(
                        block,
                        Content::Unknown {
                            reason: UnknownReason::Unreadable,
                            ..
                        }
                    ));
                    assert!(matches!(
                        body,
                        Content::Unknown {
                            reason: UnknownReason::Unreadable,
                            ..
                        }
                    ));
                }
                other => panic!("`{anchor}` answered the wrong Get shape: {other:?}"),
            }
        }

        // A broken document keeps its findings while relations are loading.
        for params in [
            getting("broken"),
            getting("broken").with_columns([Column::findings()]),
            getting("broken").with_columns([Column::path(), Column::findings()]),
            getting("broken").with_collection(CollectionSelector::Findings),
        ] {
            let loading = vault
                .snapshot()
                .relations_loading()
                .get(&params, &declared(), &Text)
                .unwrap();
            assert_eq!(loading.report, vault.get(&params).report);
        }
    }

    // Empty readable document answers known empty pages for all non-finding collections.
    let empty_vault = Vault::holding(
        "get-empty-collections",
        Sensitive,
        &[parsed("empty.md", "")],
    );
    for selector in SELECTORS
        .into_iter()
        .filter(|selector| *selector != CollectionSelector::Findings)
    {
        let gotten = empty_vault.get(&getting("empty").with_collection(selector));
        assert!(gotten.unsatisfied.is_empty());
        assert_eq!(
            serde_json::to_value(gotten.report).unwrap()["page"]["page"],
            serde_json::json!({"state":"known", "value":{"rows":[], "next":null, "moved":[]}}),
            "{selector:?}"
        );
    }
}

// ---- sections and blocks ----

/// The body the section fixture's document holds.
const SECTIONS: &str = "intro\n\n# Guide\n\nguide text\n\n## Design  Notes\n\ndesign body\n\
### Deep Dive\ndeep body\n\n## Design Notes\n\nsecond design\n\n> ### Quoted\n> quoted body\n\n\
## Last\nlast body\n";

/// The section a get of `text` answers: its heading's text, level and slug,
/// and its body.
fn section(vault: &Vault, text: &str) -> (String, u8, String, String) {
    let gotten = vault.get(&getting(text));
    assert!(gotten.unsatisfied.is_empty(), "{:?}", gotten.unsatisfied);
    match gotten.report {
        GetReport::Section { heading, body, .. } => {
            let heading = known(&heading);
            (
                heading.text.clone(),
                heading.level,
                heading.slug.clone(),
                known(&body).text().to_string(),
            )
        }
        other => panic!("`{text}` answered {other:?}, not a section"),
    }
}

/// **Heading anchors match folded text or slug under either order, literal
/// anchors and chains and empty anchors follow link rulings, lone CR bytes stay
/// verbatim, and container prefixes belong to the following section.**
#[test]
fn heading_anchors_chains_empty_anchors_cr_and_containers() {
    for order in [Sensitive, Folding] {
        let vault = Vault::holding(
            &format!("get-sections-{order:?}"),
            order,
            &[parsed("notes/guide.md", SECTIONS)],
        );
        assert_eq!(
            section(&vault, "guide#  design   NOTES "),
            (
                "Design  Notes".to_string(),
                2,
                "design--notes".to_string(),
                "\ndesign body\n### Deep Dive\ndeep body\n\n".to_string()
            ),
            "{order:?}"
        );
        assert_eq!(
            section(&vault, "guide#Deep Dive").3,
            "deep body\n\n",
            "a section ends at a heading above its level"
        );
        assert_eq!(
            section(&vault, "guide#design-notes"),
            (
                "Design Notes".to_string(),
                2,
                "design-notes".to_string(),
                "\nsecond design\n\n> ### Quoted\n> quoted body\n\n".to_string()
            ),
            "a slug answers the heading it is the slug of"
        );
        assert_eq!(section(&vault, "guide#quoted").3, "> quoted body\n\n");
        assert_eq!(section(&vault, "guide#Last").3, "last body\n");
        assert!(
            section(&vault, "guide#GUIDE").3.ends_with("last body\n"),
            "the only first-level section runs to the end of the body"
        );

        let missing = vault.get(&getting("guide#Nope"));
        assert_eq!(
            missing.report,
            GetReport::record(
                DocumentRow::new(norn_wire::DocumentPath::new("notes/guide.md").expect("a path")),
                []
            )
        );
        assert_eq!(missing.unsatisfied, [Unsatisfied::missing_section("Nope")]);
    }

    // Literal anchors, heading chains, empty anchors, lone CR, and container endings.
    let anchor_body =
        "# Top\n\ntop\n\n## 100%\n\npercent\n\n## 100%25\n\nencoded\n\n## Sub\n\nsub\n\npara ^p1\n";
    let cr_body = "intro\r\r## A\ra body\r\r## B\rb body\r";
    let container_body = "## A\ntext\n> ## Q\nquoted\n\nafter\n## B\nb\n";
    let listed_body = "## A\ntext\n- # L\n  item\n## B\nb\n";
    let vault = Vault::holding(
        "get-anchor-edges",
        Sensitive,
        &[
            parsed("notes/r.md", anchor_body),
            parsed("cr.md", cr_body),
            parsed("c.md", container_body),
            parsed("l.md", listed_body),
        ],
    );
    assert_eq!(section(&vault, "r#100%25").0, "100%25");
    assert_eq!(section(&vault, "r#Top#Sub").0, "Sub");
    let bare = vault.get(&getting("r"));
    for empty in ["r#", "r#^"] {
        let gotten = vault.get(&getting(empty));
        assert!(
            gotten.unsatisfied.is_empty(),
            "`{empty}`: {:?}",
            gotten.unsatisfied
        );
        assert_eq!(
            gotten.report, bare.report,
            "`{empty}` answered another report"
        );
        let page = getting(empty)
            .with_collection(CollectionSelector::Headings)
            .with_limit(2);
        vault.get(&page);
    }
    assert_eq!(section(&vault, "cr#a").3, "a body\r\r");
    assert_eq!(section(&vault, "cr#b").3, "b body\r");
    assert_eq!(section(&vault, "c#A").3, "text\n");
    assert_eq!(section(&vault, "l#A").3, "text\n");
}

/// How many headings each crowd document of [`crowded_sections`] carries.
const CROWD_HEADINGS: usize = 12;

/// A vault holding the section fixture's document at `notes/guide.md` beside
/// `crowd` documents at `crowd/`, each carrying [`CROWD_HEADINGS`] headings,
/// among them headings whose text the fixture's anchors name.
fn crowded_sections(label: &str, order: StoredPathOrder, crowd: usize) -> Vault {
    let body = crowd_body();
    let mut documents = vec![parsed("notes/guide.md", SECTIONS)];
    documents.extend((0..crowd).map(|at| parsed(&format!("crowd/{at:04}.md"), &body)));
    Vault::holding(label, order, &documents)
}

/// The body each crowd document of [`crowded_sections`] holds.
fn crowd_body() -> String {
    ["Design Notes", "Last", "Nope"]
        .into_iter()
        .map(str::to_string)
        .chain((3..CROWD_HEADINGS).map(|at| format!("Topic {at}")))
        .map(|text| format!("## {text}\n{text} body\n\n"))
        .collect()
}

/// The suite's document reader, keeping every run of headings a get hands
/// its section lookup, one run per call, and how many block markers each call
/// for blocks was handed.
#[derive(Default)]
struct Recording {
    handed: RefCell<Vec<Vec<HeadingFact>>>,
    named: RefCell<Vec<Vec<String>>>,
    markers: RefCell<Vec<usize>>,
}

impl DocumentText for Recording {
    fn section(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        anchor: &str,
    ) -> Option<SectionAt> {
        self.handed.borrow_mut().push(headings.to_vec());
        Text.section(headings, body, body_offset, anchor)
    }

    fn sections(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        names: &[String],
    ) -> Vec<NamedSection> {
        self.handed.borrow_mut().push(headings.to_vec());
        self.named.borrow_mut().push(names.to_vec());
        Text.sections(headings, body, body_offset, names)
    }

    fn blocks(&self, body: &str, body_offset: usize, markers: &[u64]) -> Vec<Range<usize>> {
        self.markers.borrow_mut().push(markers.len());
        Text.blocks(body, body_offset, markers)
    }
}

impl Vault {
    /// A get of `params` read through a [`Recording`] reader, and the runs
    /// of headings the get handed it.
    fn get_recorded(&self, params: &GetParams) -> (Gotten, Vec<Vec<HeadingFact>>) {
        let reader = Recording::default();
        let gotten = self
            .snapshot()
            .get(params, &declared(), &reader)
            .unwrap_or_else(|refusal| panic!("a get of {params:?}: {refusal}"));
        (gotten, reader.handed.into_inner())
    }
}

/// **A heading anchor is matched in memory under its counter ceiling**: a
/// section lookup hands the document reader the named document's headings,
/// each once, in one call, and no heading of another document, and the get's
/// work counts every heading row the reader was handed. So the heading rows
/// the in-memory match runs over are exactly that document's headings, whether
/// the anchor names a heading by its text or its slug or names none, however
/// many documents the vault holds beside it, and however many of their
/// headings carry the anchor's text. The plans of the lookup count the rows
/// the lookup counts.
///
/// Controls: the counter follows the document named, reading a crowd
/// document's headings where the anchor names one; a get that looks up no
/// section, a record or a page of the headings collection, hands the reader
/// nothing and counts no heading row.
#[test]
fn a_heading_anchor_is_matched_in_memory_under_its_counter_ceiling() {
    let guide = parsed("notes/guide.md", SECTIONS).headings;
    assert!(
        guide.len() > 1,
        "the fixture's document carries several headings"
    );
    for order in [Sensitive, Folding] {
        let few = crowded_sections(&format!("get-anchor-few-{order:?}"), order, 1);
        let many = crowded_sections(&format!("get-anchor-many-{order:?}"), order, 20);
        let crowd = parsed("crowd/0000.md", &crowd_body()).headings;
        assert_eq!(crowd.len(), CROWD_HEADINGS);
        for (anchor, own) in [
            ("guide#design notes", &guide),
            ("guide#design-notes", &guide),
            ("guide#Nope", &guide),
            ("crowd/0000#Topic 7", &crowd),
        ] {
            let params = getting(anchor);
            for (vault, vault_is) in [(&few, "beside one"), (&many, "beside twenty")] {
                let (gotten, handed) = vault.get_recorded(&params);
                assert_eq!(
                    handed.iter().map(Vec::len).collect::<Vec<_>>(),
                    [own.len()],
                    "`{anchor}` {vault_is} under {order:?}: the heading rows handed the reader, \
                     call by call, held to the ceiling of its document's headings"
                );
                assert_eq!(
                    handed,
                    std::slice::from_ref(own),
                    "`{anchor}` {vault_is} under {order:?} hands the reader its document's \
                     headings, each once, in one call"
                );
                assert_eq!(
                    gotten.work.anchor_headings,
                    own.len() as u64,
                    "`{anchor}` {vault_is} under {order:?} counts every heading row the reader \
                     was handed"
                );
                assert_eq!(
                    planned_work(vault, &params),
                    gotten.work,
                    "`{anchor}` {vault_is}"
                );
            }
        }
        for params in [
            getting("guide"),
            getting("guide")
                .with_collection(CollectionSelector::Headings)
                .with_limit(2),
        ] {
            let (gotten, handed) = many.get_recorded(&params);
            assert!(handed.is_empty(), "{params:?} handed the reader {handed:?}");
            assert_eq!(gotten.work.anchor_headings, 0, "{params:?}");
        }
    }
}

/// **Block anchors answer leaf or fenced blocks or report missing, and section
/// and block cuts account for frontmatter offsets (refusing offsets inside
/// frontmatter as damage).**
#[test]
fn block_anchors_and_frontmatter_offsets_including_damage() {
    let block_body = "para one\npara two ^p1\n\n- item ^i1\n- other\n\n```\ncode\n```\n^c1\n";
    let framed_body = "# One
first ^b1

## Two
second
";
    let framed = parsed("notes/framed.md", framed_body);
    assert!(
        framed.body_offset > 0,
        "the fixture has a frontmatter block"
    );
    assert_eq!(
        framed.headings[0].span.byte_offset, framed.body_offset,
        "a heading is stored at its position in the whole file"
    );
    let vault = Vault::holding(
        "get-blocks-and-framed",
        Sensitive,
        &[parsed("notes/b.md", block_body), framed.clone()],
    );
    for (anchor, held) in [
        ("p1", "para one\npara two ^p1"),
        ("i1", "item ^i1"),
        ("c1", "```\ncode\n```"),
    ] {
        let gotten = vault.get(&getting(&format!("b#^{anchor}")));
        let GetReport::Block { block, body, .. } = gotten.report else {
            panic!("`^{anchor}` answered no block");
        };
        assert_eq!(known(&block).id, anchor);
        assert_eq!(known(&body).text(), held, "^{anchor}");
        assert!(known(&block).span.is_some());
    }
    let missing = vault.get(&getting("b#^zz"));
    assert_eq!(
        missing.report,
        GetReport::record(
            DocumentRow::new(norn_wire::DocumentPath::new("notes/b.md").expect("a path")),
            []
        )
    );
    assert_eq!(missing.unsatisfied, [Unsatisfied::missing_block("zz")]);

    assert_eq!(section(&vault, "framed#Two").3, "second\n");
    let gotten = vault.get(&getting("framed#^b1"));
    let GetReport::Block { body, .. } = gotten.report else {
        panic!("`^b1` answered no block");
    };
    assert_eq!(known(&body).text(), "first ^b1");

    // A heading and a block marker each stored inside the frontmatter block.
    let mut heading_in_block = framed.clone();
    heading_in_block.headings[0].span.byte_offset = 1;
    let mut marker_in_block = framed;
    marker_in_block.blocks[0].span = Some(span(1, 1, 1));
    for (damaged, anchor) in [
        (heading_in_block, "framed#One"),
        (marker_in_block, "framed#^b1"),
    ] {
        let damaged_vault = Vault::holding("get-framed-damage", Sensitive, &[damaged]);
        let PageRefusal::Store(StoreError::Damaged { .. }) =
            damaged_vault.refusal(&getting(anchor))
        else {
            panic!("`{anchor}` was not refused as damage");
        };
    }
}

// ---- collection pages ----

/// How many rows each collection the paging fixture's document holds.
const HELD: usize = 5;

/// A vault whose `paged.md` holds [`HELD`] rows of every collection, beside
/// two documents the target `twin` names and `bulk` more documents.
fn paged_vault(label: &str, bulk: usize) -> Vault {
    paged_vault_under(label, bulk, Sensitive)
}

/// [`paged_vault`] over a root proven to have `order`'s case behaviour.
fn paged_vault_under(label: &str, bulk: usize, order: StoredPathOrder) -> Vault {
    let body: String = (0..HELD)
        .map(|at| format!("## Heading {at}\npara {at} ^b{at}\n\n"))
        .collect();
    let mut paged = parsed("paged.md", &body);
    paged.links = (0..HELD)
        .map(|at| LinkFact {
            field: None,
            family: if at % 2 == 0 {
                LinkFamily::Wikilink
            } else {
                LinkFamily::Markdown
            },
            embed: false,
            protocol: None,
            // A wikilink names its target by stem, and a Markdown link by
            // its path.
            target: if at % 2 == 0 {
                format!("target-{at}")
            } else {
                format!("targets/target-{at}.md")
            },
            title: None,
            anchor: match at {
                1 => heading_anchor("Heading"),
                2 => Some(LinkAnchor::Block {
                    id: "b0".to_string(),
                }),
                _ => None,
            },
            span: Some(span(1, 1, at as u64)),
        })
        .collect();
    paged.tags = (0..HELD)
        .map(|at| TagFact {
            name: format!("tag-{at}"),
            source: TagSource::Body,
            span: None,
        })
        .collect();
    let mut documents = vec![
        paged,
        document("other.md", "hash-other", "o\n"),
        document("a/twin.md", "hash-twin-a", "a\n"),
        document("b/twin.md", "hash-twin-b", "b\n"),
    ];
    // Each link names a document holding the place its anchor names, so the
    // store files no link-health finding and the findings `paged.md` holds
    // are the ones stood below.
    documents.extend((0..HELD).map(|at| {
        parsed(
            &format!("targets/target-{at}.md"),
            "# Heading\n\npara ^b0\n",
        )
    }));
    documents.extend((0..bulk).map(|at| {
        document(
            &format!("bulk/{at:04}.md"),
            &format!("hash-bulk-{at}"),
            "a body\n",
        )
    }));
    let mut vault = Vault::holding(label, order, &documents);
    for at in 0..HELD {
        let mut finding = unread_block("paged.md");
        finding.kind = if at % 2 == 0 {
            FindingKind::UndeclaredTag
        } else {
            FindingKind::FrontmatterUnreadable
        };
        finding.target = Some(format!("finding-{at}"));
        vault.stand(&finding);
    }
    let mut elsewhere = unread_block("other.md");
    elsewhere.target = Some("elsewhere".to_string());
    vault.stand(&elsewhere);
    vault
}

/// Every collection a get pages.
const SELECTORS: [CollectionSelector; 5] = [
    CollectionSelector::Links,
    CollectionSelector::Headings,
    CollectionSelector::Blocks,
    CollectionSelector::Tags,
    CollectionSelector::Findings,
];

/// A page's rows, each as it reads, and the cursor the next page continues.
fn page_of(report: &GetReport) -> (Vec<String>, Option<Cursor>) {
    fn read<T: std::fmt::Debug>(rows: &[T]) -> Vec<String> {
        rows.iter().map(|row| format!("{row:?}")).collect()
    }
    let GetReport::Collection { page, .. } = report else {
        panic!("a get answered {report:?}, not a collection page");
    };
    match page {
        CollectionPage::Links { page, .. } => (read(&known(page).rows), known(page).next.clone()),
        CollectionPage::Headings { page, .. } => {
            (read(&known(page).rows), known(page).next.clone())
        }
        CollectionPage::Blocks { page, .. } => (read(&known(page).rows), known(page).next.clone()),
        CollectionPage::Tags { page, .. } => (read(&known(page).rows), known(page).next.clone()),
        CollectionPage::Findings { page, .. } => (
            read(&crate::common::known(page).rows),
            crate::common::known(page).next.clone(),
        ),
        other => panic!("a page of no collection this suite knows: {other:?}"),
    }
}

/// A finding about the link at `ordinal` in the document at `at`: `target`
/// names it, and `kind` files it.
fn about_link(at: &str, kind: FindingKind, ordinal: u64, target: &str) -> FindingFacts {
    let mut finding = unread_block(at);
    finding.kind = kind;
    finding.severity = Severity::Warning;
    finding.ordinal = Some(ordinal);
    finding.target = Some(target.to_string());
    finding
}

/// A finding about the document at `at` itself, filed under `kind` and named
/// by `target`.
fn about_document(at: &str, kind: FindingKind, target: &str) -> FindingFacts {
    let mut finding = unread_block(at);
    finding.kind = kind;
    finding.severity = Severity::Warning;
    finding.target = Some(target.to_string());
    finding
}

/// The targets of `rows`, in their order.
fn targets(rows: &[FindingRow]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            row.target
                .clone()
                .expect("every finding here names a target")
        })
        .collect()
}

/// **A path's findings follow link position (not filing order), document
/// findings precede link 0 on every verb and page bound, and a find's findings
/// column cuts its head in link order.**
#[test]
fn findings_ordering_by_link_position_and_document_precedence() {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::at("get-link-position", order, &["linked.md"]);
        for finding in [
            about_link("linked.md", FindingKind::Broken, 2, "second"),
            about_document("linked.md", FindingKind::Broken, "document"),
            about_link("linked.md", FindingKind::Broken, 1, "first"),
            about_document("linked.md", FindingKind::UndeclaredTag, "tag"),
        ] {
            vault.stand(&finding);
        }
        let per_path = ["tag", "document", "first", "second"];

        let findings = getting("linked").with_collection(CollectionSelector::Findings);
        let page = |vault: &Vault, params: &GetParams| {
            let gotten = vault.get(params);
            let GetReport::Collection {
                page: CollectionPage::Findings { page, .. },
                ..
            } = gotten.report
            else {
                panic!("a get of the findings answered {:?}", gotten.report);
            };
            (
                crate::common::known(&page).rows.clone(),
                crate::common::known(&page).next.clone(),
            )
        };
        assert_eq!(
            targets(&page(&vault, &findings).0),
            per_path,
            "a get's page under {order:?}"
        );
        let drained_one = drain(1, |after| {
            let mut params = findings.clone().with_limit(1);
            if let Some(cursor) = after {
                params = params.with_after(cursor);
            }
            page(&vault, &params)
        });
        assert_eq!(
            targets(&drained_one),
            per_path,
            "a get drained one at a time under {order:?}"
        );

        let column = vault
            .found("linked.md", vec![Column::findings()])
            .findings
            .expect("the findings column");
        assert_eq!(
            targets(&crate::common::known(&column).items),
            per_path,
            "a find's column under {order:?}"
        );

        let validated = vault
            .snapshot()
            .validate(
                &ValidateParams::new(address()).with_kinds([FindingKind::Broken]),
                &declared(),
            )
            .expect("a validate");
        let Validation::Findings { rows, .. } = validated.answer else {
            panic!("a validate of one kind answered a summary");
        };
        assert_eq!(
            targets(&rows),
            ["document", "first", "second"],
            "a validate of one kind under {order:?}"
        );

        // Document findings stand ahead of link 0 at every page bound.
        let mut prec = Vault::at("get-document-before-link", order, &["linked.md"]);
        for finding in [
            about_link("linked.md", FindingKind::Broken, 0, "link-0"),
            about_document("linked.md", FindingKind::Broken, "document-broken"),
            about_document("linked.md", FindingKind::MissingHeading, "document-anchor"),
        ] {
            prec.stand(&finding);
        }
        let prec_per_path = ["document-broken", "document-anchor", "link-0"];
        let validating = ValidateParams::new(address())
            .with_kinds([FindingKind::Broken, FindingKind::MissingHeading]);
        let validate_page = |params: &ValidateParams| {
            let validated = prec
                .snapshot()
                .validate(params, &declared())
                .expect("a validate");
            let Validation::Findings { rows, next, .. } = validated.answer else {
                panic!("a validate of two kinds answered a summary");
            };
            (rows, next)
        };
        for limit in [1, 2, 3] {
            let drained_get = drain(limit, |after| {
                let mut params = findings.clone().with_limit(limit);
                if let Some(cursor) = after {
                    params = params.with_after(cursor);
                }
                page(&prec, &params)
            });
            assert_eq!(
                targets(&drained_get),
                prec_per_path,
                "a get drained {limit} at a time under {order:?}"
            );
            let drained_validate = drain(limit, |after| {
                let mut params = validating.clone().with_limit(limit);
                if let Some(cursor) = after {
                    params = params.with_after(cursor);
                }
                validate_page(&params)
            });
            assert_eq!(
                targets(&drained_validate),
                ["document-broken", "link-0", "document-anchor"],
                "a validate drained {limit} at a time under {order:?}"
            );
        }
        let prec_column = prec
            .found("linked.md", vec![Column::findings()])
            .findings
            .expect("the findings column");
        assert_eq!(
            targets(&crate::common::known(&prec_column).items),
            prec_per_path,
            "a find's column under {order:?}"
        );
    }

    // Find's findings column cuts its head in link order at NESTED_ROW_CEILING.
    let mut vault = Vault::at("get-column-head", Sensitive, &["linked.md"]);
    for at in 1..=NESTED_ROW_CEILING as u64 {
        vault.stand(&about_link(
            "linked.md",
            FindingKind::Broken,
            at,
            &format!("link-{at:03}"),
        ));
    }
    vault.stand(&about_link("linked.md", FindingKind::Broken, 0, "link-000"));
    let column = vault
        .found("linked.md", vec![Column::findings()])
        .findings
        .expect("the findings column");
    assert_eq!(
        crate::common::known(&column).total,
        NESTED_ROW_CEILING as u64 + 1
    );
    let expected: Vec<String> = (0..NESTED_ROW_CEILING)
        .map(|at| format!("link-{at:03}"))
        .collect();
    assert_eq!(targets(&crate::common::known(&column).items), expected);
}

/// Every row a paged read answers, `limit` at a time: `page` reads the page
/// after the cursor it is handed, and the drain ends at the page naming no
/// next.
fn drain(
    limit: u32,
    mut page: impl FnMut(Option<Cursor>) -> (Vec<FindingRow>, Option<Cursor>),
) -> Vec<FindingRow> {
    let mut drained = Vec::new();
    let mut after = None;
    loop {
        let (rows, next) = page(after.take());
        assert!(rows.len() <= limit as usize, "a page past its bound");
        drained.extend(rows);
        match next {
            Some(next) => after = Some(next),
            None => return drained,
        }
        assert!(drained.len() < 100, "the drain does not end");
    }
}

/// **Every collection pages identically at limits 1/2/3, rejects wrong/overflow/
/// fingerprinted cursors and disallowed parts, and answers an empty page past
/// a collection's end.**
#[test]
fn collection_paging_ordinal_cursors_refusals_and_invalid_parts() {
    let vault = paged_vault("get-collections-and-cursors", 0);

    // Paging at 1, 2, 3 matches the whole page for every collection.
    for selector in SELECTORS {
        let whole = vault.get(&getting("paged").with_collection(selector));
        let GetReport::Collection { page, .. } = &whole.report else {
            panic!("{selector:?} answered no page");
        };
        assert_eq!(page.selector(), selector);
        let (rows, next) = page_of(&whole.report);
        assert_eq!(rows.len(), HELD, "{selector:?}");
        assert!(next.is_none());
        for limit in 1..=3u32 {
            let mut drained: Vec<String> = Vec::new();
            let mut after: Option<Cursor> = None;
            loop {
                let mut params = getting("paged").with_collection(selector).with_limit(limit);
                if let Some(cursor) = after.take() {
                    params = params.with_after(cursor);
                }
                let (read, next) = page_of(&vault.get(&params).report);
                assert!(read.len() <= limit as usize, "{selector:?} at {limit}");
                drained.extend(read);
                match next {
                    Some(cursor) => after = Some(cursor),
                    None => break,
                }
                assert!(drained.len() <= HELD, "{selector:?} at {limit} ran past");
            }
            assert_eq!(drained, rows, "{selector:?} at {limit}");
        }
    }

    // Wrong-collection, wrong-row-type, and validate-cursor refusals.
    let first = |selector| {
        page_of(
            &vault
                .get(&getting("paged").with_collection(selector).with_limit(1))
                .report,
        )
        .1
        .expect("a next page")
    };
    let headings_cursor = first(CollectionSelector::Headings);
    let finding_cursor = first(CollectionSelector::Findings);
    let tags_cursor = first(CollectionSelector::Tags);
    let snapshot = headings_cursor.snapshot().clone();
    let collection = |of| PagedRows::Collection { of };
    for (selector, cursor, minted, paged) in [
        (
            CollectionSelector::Blocks,
            &headings_cursor,
            collection(CollectionSelector::Headings),
            collection(CollectionSelector::Blocks),
        ),
        (
            CollectionSelector::Tags,
            &headings_cursor,
            collection(CollectionSelector::Headings),
            collection(CollectionSelector::Tags),
        ),
        (
            CollectionSelector::Findings,
            &headings_cursor,
            collection(CollectionSelector::Headings),
            PagedRows::DocumentFinding,
        ),
        (
            CollectionSelector::Tags,
            &finding_cursor,
            PagedRows::DocumentFinding,
            collection(CollectionSelector::Tags),
        ),
        (
            CollectionSelector::Headings,
            &tags_cursor,
            collection(CollectionSelector::Tags),
            collection(CollectionSelector::Headings),
        ),
    ] {
        assert_eq!(
            vault.refusal(
                &getting("paged")
                    .with_collection(selector)
                    .with_after(cursor.clone())
            ),
            PageRefusal::CursorNotTaken {
                cursor: minted,
                paged
            },
            "{selector:?}"
        );
    }
    let validated = match vault
        .snapshot()
        .validate(
            &ValidateParams::new(address())
                .with_predicates([Predicate::path("paged.md")])
                .with_limit(1),
            &declared(),
        )
        .expect("a validate")
        .answer
    {
        Validation::Findings { next, .. } => next.expect("a next page of findings"),
        Validation::Summary { .. } => panic!("a page of findings answered a summary"),
    };
    assert!(
        matches!(validated.key(), CursorKey::Finding { path, .. } if path == "paged.md"),
        "a validate's cursor names a finding at the document's path: {:?}",
        validated.key()
    );
    for (selector, cursor, minted, paged) in [
        (
            CollectionSelector::Findings,
            validated,
            PagedRows::Finding,
            PagedRows::DocumentFinding,
        ),
        (
            CollectionSelector::Findings,
            Cursor::new(
                snapshot.clone(),
                CursorKey::ordinal("paged.md", CollectionSelector::Findings, 1),
            ),
            collection(CollectionSelector::Findings),
            PagedRows::DocumentFinding,
        ),
        (
            CollectionSelector::Tags,
            Cursor::new(
                snapshot.clone(),
                CursorKey::document(
                    Sort::new(SortKey::path(), Direction::Ascending),
                    None,
                    "paged.md",
                ),
            ),
            PagedRows::Document,
            collection(CollectionSelector::Tags),
        ),
    ] {
        assert_eq!(
            vault.refusal(
                &getting("paged")
                    .with_collection(selector)
                    .with_after(cursor)
            ),
            PageRefusal::CursorNotTaken {
                cursor: minted,
                paged
            },
            "{selector:?}"
        );
    }
    assert_eq!(
        PageRefusal::CursorNotTaken {
            cursor: collection(CollectionSelector::Headings),
            paged: PagedRows::DocumentFinding,
        }
        .to_string(),
        "the cursor names a position among a document's headings, and the request pages one \
         document's findings"
    );

    // Cursor past i64::MAX is refused as not taken.
    let past = u64::try_from(i64::MAX).expect("a positive bound") + 1;
    let headings_paged = collection(CollectionSelector::Headings);
    for (selector, key, paged) in [
        (
            CollectionSelector::Headings,
            CursorKey::ordinal("paged.md", CollectionSelector::Headings, past),
            headings_paged,
        ),
        (
            CollectionSelector::Findings,
            CursorKey::document_finding("paged.md", None, FindingKind::UndeclaredTag, past),
            PagedRows::DocumentFinding,
        ),
        (
            CollectionSelector::Findings,
            CursorKey::document_finding("paged.md", Some(past), FindingKind::UndeclaredTag, 1),
            PagedRows::DocumentFinding,
        ),
    ] {
        assert_eq!(
            vault.refusal(
                &getting("paged")
                    .with_collection(selector)
                    .with_after(Cursor::new(snapshot.clone(), key))
            ),
            PageRefusal::CursorNotTaken {
                cursor: paged,
                paged
            },
            "{selector:?}"
        );
    }

    // Collection cursor carrying a schema fingerprint is refused as not taken.
    let forged = norn_wire::Snapshot::new(
        snapshot.epoch.clone(),
        snapshot.generation,
        Some(SCHEMA.to_string()),
        None,
    );
    for (selector, key, paged) in [
        (
            CollectionSelector::Headings,
            CursorKey::ordinal("paged.md", CollectionSelector::Headings, 1),
            headings_paged,
        ),
        (
            CollectionSelector::Findings,
            CursorKey::document_finding("paged.md", None, FindingKind::UndeclaredTag, 1),
            PagedRows::DocumentFinding,
        ),
    ] {
        let refusal = vault.refusal(
            &getting("paged")
                .with_collection(selector)
                .with_after(Cursor::new(forged.clone(), key)),
        );
        assert_eq!(
            refusal,
            PageRefusal::CursorNotTaken {
                cursor: paged,
                paged
            },
            "{selector:?}"
        );
        if paged == headings_paged {
            assert_eq!(
                refusal.to_string(),
                "the cursor names no position among a document's headings the request pages"
            );
        }
    }

    // Disallowed parts for each answer shape.
    for (params, part, answer, told) in [
        (
            getting("paged#Heading 0").with_collection(CollectionSelector::Tags),
            RequestPart::Anchor,
            AnswerShape::CollectionPage,
            "a collection page takes no anchor",
        ),
        (
            getting("paged")
                .with_collection(CollectionSelector::Tags)
                .with_columns([Column::body()]),
            RequestPart::Column,
            AnswerShape::CollectionPage,
            "a collection page takes no column",
        ),
        (
            getting("paged#Heading 0").with_columns([Column::body()]),
            RequestPart::Column,
            AnswerShape::Section,
            "a section takes no column",
        ),
        (
            getting("paged#^b0").with_columns([Column::body()]),
            RequestPart::Column,
            AnswerShape::Block,
            "a block takes no column",
        ),
        (
            getting("paged").with_after(tags_cursor.clone()),
            RequestPart::Cursor,
            AnswerShape::Record,
            "a record takes no cursor",
        ),
        (
            getting("paged#Heading 0").with_after(tags_cursor.clone()),
            RequestPart::Cursor,
            AnswerShape::Section,
            "a section takes no cursor",
        ),
        (
            getting("paged#^b0")
                .with_after(tags_cursor)
                .with_columns([Column::body()]),
            RequestPart::Cursor,
            AnswerShape::Block,
            "a block takes no cursor",
        ),
        (
            getting("paged").with_limit(2),
            RequestPart::Limit,
            AnswerShape::Record,
            "a record takes no limit",
        ),
        (
            getting("paged#Heading 0").with_limit(1),
            RequestPart::Limit,
            AnswerShape::Section,
            "a section takes no limit",
        ),
        (
            getting("paged#^b0").with_limit(1),
            RequestPart::Limit,
            AnswerShape::Block,
            "a block takes no limit",
        ),
    ] {
        let refusal = vault.refusal(&params);
        assert_eq!(
            refusal,
            PageRefusal::PartNotTaken { part, answer },
            "{params:?}"
        );
        assert_eq!(refusal.to_string(), told);
    }

    // An ordinal cursor past the end answers an empty page.
    let body: String = (0..HELD).map(|at| format!("## Heading {at}\n")).collect();
    let pos_vault = Vault::holding(
        "get-ordinal-position",
        Sensitive,
        &[parsed("one.md", &body)],
    );
    let texts = |gotten: &Gotten| -> Vec<String> {
        let GetReport::Collection {
            page: CollectionPage::Headings { page, .. },
            ..
        } = &gotten.report
        else {
            panic!("a headings page answered {:?}", gotten.report);
        };
        known(page)
            .rows
            .iter()
            .map(|row| row.text.clone())
            .collect()
    };
    let headings_req = |at: &str| getting(at).with_collection(CollectionSelector::Headings);
    let first_pos = pos_vault.get(&headings_req("one").with_limit(2));
    let (_, next_pos) = page_of(&first_pos.report);
    let pos_cursor = next_pos.expect("a next page");
    let beyond = pos_vault.get(&headings_req("one").with_after(Cursor::new(
        pos_cursor.snapshot().clone(),
        CursorKey::ordinal("one.md", CollectionSelector::Headings, 99),
    )));
    assert!(texts(&beyond).is_empty());
    assert!(page_of(&beyond.report).1.is_none());
}

/// A collection's cursor continues the document its page read, however the next
/// request spells it, and on another document is refused, saying how to start
/// again.
#[test]
fn a_collection_cursor_continues_only_the_document_it_was_minted_at() {
    let vault = paged_vault_under("get-cursor-document", 0, Folding);
    for selector in SELECTORS {
        let paging = |target: &str| getting(target).with_collection(selector);
        let (whole, _) = page_of(&vault.get(&paging("paged")).report);
        let (_, next) = page_of(&vault.get(&paging("paged").with_limit(1)).report);
        let cursor = next.expect("a next page");
        for spelling in ["paged", "paged.md", "PAGED"] {
            let rest = vault.get(&paging(spelling).with_after(cursor.clone()));
            assert_eq!(
                page_of(&rest.report).0,
                whole[1..],
                "{selector:?} of {spelling}"
            );
        }

        let another = paging("other").with_after(cursor);
        let refused = match vault.snapshot().get(&another, &declared(), &Text) {
            Ok(gotten) => panic!("{selector:?} continued to {:?}", gotten.report),
            Err(refused) => refused,
        };
        assert_eq!(
            refused.to_string(),
            "the cursor continues a page of `paged.md`, and the request pages `other.md`; retry \
             without the cursor to start again at the first page",
            "{selector:?}"
        );
    }
}

// ---- the work bar ----

/// **A get's work follows its document and page, not the vault, resolves its
/// target and reads its document once, and reports every count by name.**
#[test]
fn a_gets_work_follows_its_document_not_the_vault() {
    let small = paged_vault("get-work-small", 0);
    let large = paged_vault("get-work-large", 120);
    let shapes = [
        getting("paged"),
        getting("paged").with_columns([Column::field("status"), Column::tags()]),
        getting("paged").with_columns([Column::body(), Column::links(), Column::findings()]),
        getting("paged#Heading 3"),
        getting("paged#Nope"),
        getting("paged#^b2"),
        getting("paged")
            .with_collection(CollectionSelector::Headings)
            .with_limit(2),
        getting("paged")
            .with_collection(CollectionSelector::Findings)
            .with_limit(2),
        getting("paged")
            .with_collection(CollectionSelector::Links)
            .with_limit(2),
    ];
    for params in &shapes {
        let (at_small, at_large) = (small.get(params).work, large.get(params).work);
        assert_eq!(at_small, at_large, "{params:?}");
        assert!(at_small.statements > 0);
        let plans = small.plans(params);
        assert_eq!(planned_get_work(&plans), at_small, "{params:?}");
        // Resolves its target once and runs no statement twice.
        let ran: Vec<ReadStatement> = plans.iter().map(|plan| plan.statement).collect();
        let resolved = ran
            .iter()
            .filter(|statement| **statement == ReadStatement::Find(FindStatement::ClassHead))
            .count();
        assert_eq!(
            resolved, 1,
            "{params:?} resolved its target {resolved} times: {ran:?}"
        );
        let distinct: std::collections::BTreeSet<String> = ran
            .iter()
            .map(|statement| format!("{statement:?}"))
            .collect();
        assert_eq!(
            distinct.len(),
            ran.len(),
            "{params:?} ran a statement twice: {ran:?}"
        );
    }
    let ambiguous = getting("twin#Heading");
    assert!(matches!(
        small.refusal(&ambiguous),
        PageRefusal::AmbiguousTarget(_)
    ));
    let at_small = planned_work(&small, &ambiguous);
    assert_eq!(at_small, planned_work(&large, &ambiguous));
    assert!(at_small.statements > 0 && at_small.vm_steps > 0);

    let paging = FindParams::new(address()).with_limit(500);
    let work = |vault: &Vault| {
        vault
            .snapshot()
            .find(&paging, &declared())
            .expect("a find")
            .work
            .page_vm_steps
    };
    assert!(work(&large) > work(&small));

    // GetWork readings by name.
    let sample = GetWork {
        statements: 1,
        full_scan_steps: 2,
        sorts: 3,
        vm_steps: 4,
        anchor_headings: 5,
        link_candidates_read: 6,
    };
    assert_eq!(
        sample.readings().collect::<Vec<_>>(),
        vec![
            ("get_statements", 1),
            ("get_full_scan_steps", 2),
            ("get_sorts", 3),
            ("get_vm_steps", 4),
            ("get_anchor_headings", 5),
            ("get_link_candidates_read", 6),
        ]
    );
}

/// The work the statements a get of `params` ran counted, summed, read off
/// its plans.
fn planned_work(vault: &Vault, params: &GetParams) -> GetWork {
    planned_get_work(&vault.plans(params))
}

// ---- the plan bars ----

/// The plan the store reported for one statement, in the harness's shape.
fn plan(emitted: &GetPlan) -> QueryPlan {
    QueryPlan::new(
        emitted.plan.sql.clone(),
        emitted
            .plan
            .steps
            .iter()
            .map(|step| PlanRow::new(step.id, step.parent, step.detail.clone()))
            .collect(),
    )
}

/// Every plan `plans` holds for `statement`, in the order the get ran them.
fn plans_of(plans: &[GetPlan], statement: GetStatement) -> Vec<QueryPlan> {
    let matching: Vec<QueryPlan> = plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Get(statement))
        .map(plan)
        .collect();
    assert!(
        !matching.is_empty(),
        "the get runs no {statement:?}: {plans:?}"
    );
    matching
}

/// `plan` with every row's detail rewritten by `edit`.
fn rewritten(plan: &QueryPlan, edit: impl Fn(&str) -> String) -> QueryPlan {
    QueryPlan::new(
        plan.sql(),
        plan.rows()
            .iter()
            .map(|row| PlanRow::new(row.id, row.parent, edit(&row.detail)))
            .collect(),
    )
}

/// Which test bars each statement the builder names. Exhaustive, so a
/// statement added to [`GetStatement`] does not compile until its author names
/// the bar.
fn statement_barred_by(statement: GetStatement) -> &'static str {
    match statement {
        GetStatement::DocumentHeadings
        | GetStatement::BlockDefinition
        | GetStatement::DocumentBody => "a_section_and_a_block_are_read_within_one_document",
        GetStatement::CollectionPage(_) | GetStatement::FindingPage => {
            "a_collection_page_seeks_the_document_from_its_cursor"
        }
    }
}

/// **Every statement the get builder names carries a bar**: the enumeration's
/// slots are each claimed once, and every statement names the bar that judges
/// it.
#[test]
fn the_get_bars_cover_every_statement() {
    let mut slots: Vec<usize> = GetStatement::all()
        .into_iter()
        .map(GetStatement::slot)
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, (0..GET_STATEMENTS).collect::<Vec<usize>>());
    for (slot, statement) in GetStatement::all().into_iter().enumerate() {
        assert_eq!(statement.slot(), slot, "{statement:?} claims another slot");
        assert!(!statement_barred_by(statement).is_empty());
    }
}

/// Every plan `plans` holds for the find statement `statement`, which a get
/// runs to resolve its target as every read resolves one.
fn find_plans_of(plans: &[GetPlan], statement: FindStatement) -> Vec<QueryPlan> {
    let matching: Vec<QueryPlan> = plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Find(statement))
        .map(plan)
        .collect();
    assert!(
        !matching.is_empty(),
        "the get runs no {statement:?}: {plans:?}"
    );
    matching
}

/// Judge a read of a class: a search of `documents` through `index`, the key
/// the root probes, bounded on both sides, and nothing read end to end.
fn judge_class(plan: &QueryPlan, index: &str, key: &str) {
    plan.assert_no_full_scan();
    let rows = rows_of(plan, "dl");
    rows.assert_searches_through("documents", Access::Index(index));
    rows.assert_search_constraint(
        "documents",
        &format!("(admitting_segments=? AND {key}>? AND {key}<?)"),
    );
}

/// **A get's class is read through the suffix key the root probes**: the
/// head, the total and each candidate's suffix probe a get's target runs —
/// the find builder's class statements, which every resolution of a target
/// runs — are each a seek of `documents_admitted_suffix_key` on both roots,
/// bounded on both sides by the target's normalized range.
///
/// Controls: a head read end to end fails; the probed index dropped, the head
/// reads something else, and fails.
#[test]
fn a_get_seeks_the_same_suffix_comparison_index_on_every_root() {
    let paths: Vec<String> = (1..=7).map(|at| format!("d{at}/glossary.md")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    for (order, index, key) in [
        (Sensitive, "documents_admitted_suffix_key", "suffix_key"),
        (Folding, "documents_admitted_suffix_key", "suffix_key"),
    ] {
        let mut vault = Vault::at(&format!("get-class-plan-{order:?}"), order, &paths);
        let plans = vault.plans(&getting("glossary"));
        for statement in [
            FindStatement::ClassHead,
            FindStatement::ClassTotal,
            FindStatement::CandidateSuffixes,
        ] {
            for plan in find_plans_of(&plans, statement) {
                judge_class(&plan, index, key);
            }
        }
        let head = find_plans_of(&plans, FindStatement::ClassHead).remove(0);
        let walked = rewritten(&head, |detail| {
            if detail.starts_with("SEARCH dl ") {
                "SCAN dl".to_string()
            } else {
                detail.to_string()
            }
        });
        failure_of("a head read end to end", || {
            judge_class(&walked, index, key)
        });
        vault.drop_index(index);
        let unindexed = find_plans_of(&vault.plans(&getting("glossary")), FindStatement::ClassHead);
        failure_of(&format!("{index} dropped"), || {
            judge_class(&unindexed[0], index, key)
        });
    }
}

/// **A section and a block are read within one document**: its headings are
/// one seek of `headings_document_ordinal` at the document, a block's
/// definition one seek of `blocks_document_ordinal` at it, and its body one
/// read by row id.
///
/// Controls: each index dropped, the lookup it served reads something else
/// and fails; the body read end to end fails.
#[test]
fn a_section_and_a_block_are_read_within_one_document() {
    let mut vault = paged_vault("get-within-plan", 0);
    let section = vault.plans(&getting("paged#heading 2"));
    let block = vault.plans(&getting("paged#^b2"));
    let judge_headings = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        let rows = rows_of(plan, "headings");
        rows.assert_searches_through("headings", Access::Index("headings_document_ordinal"));
        rows.assert_search_constraint("headings", "(document=?)");
    };
    let judge_block = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        plan.assert_no_temp_btree();
        let rows = rows_of(plan, "b");
        rows.assert_searches_through("blocks", Access::Index("blocks_document_ordinal"));
        rows.assert_search_constraint("blocks", "(document=?)");
    };
    let judge_body = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        let rows = rows_of(plan, "d");
        rows.assert_searches_through("documents", Access::RowId);
        rows.assert_search_constraint("documents", "(rowid=?)");
    };
    let headings = plans_of(&section, GetStatement::DocumentHeadings).remove(0);
    judge_headings(&headings);
    for plans in [&section, &block] {
        judge_body(&plans_of(plans, GetStatement::DocumentBody)[0]);
    }
    let definition = plans_of(&block, GetStatement::BlockDefinition).remove(0);
    judge_block(&definition);

    let body = plans_of(&section, GetStatement::DocumentBody).remove(0);
    let walked = rewritten(&body, |detail| {
        if detail.starts_with("SEARCH d ") {
            "SCAN d".to_string()
        } else {
            detail.to_string()
        }
    });
    failure_of("a body read end to end", || judge_body(&walked));
    vault.drop_index("headings_document_ordinal");
    vault.drop_index("blocks_document_ordinal");
    let section = vault.plans(&getting("paged#heading 2"));
    let block = vault.plans(&getting("paged#^b2"));
    failure_of("headings_document_ordinal dropped", || {
        judge_headings(&plans_of(&section, GetStatement::DocumentHeadings)[0])
    });
    failure_of("blocks_document_ordinal dropped", || {
        judge_block(&plans_of(&block, GetStatement::BlockDefinition)[0])
    });
}

/// **A collection page seeks the document from its cursor**: a collection
/// paged by ordinal is one seek of its table's `(document, ordinal)` index
/// bounded below by the ordinal the page continues after, and the findings
/// are one seek of `findings_path` at the document's path and the active
/// fingerprint, bounded below by the position, the kind and the id the page
/// continues after.
/// Either hands its rows back in page order, so nothing sorts, on either root.
///
/// Controls: a continuation's plan with its position taken out of the seek
/// fails; each index dropped, the page reads something else and fails.
#[test]
fn a_collection_page_seeks_the_document_from_its_cursor() {
    for order in [Sensitive, Folding] {
        judge_collection_pages(paged_vault_under("get-page-plan", 0, order));
    }
}

/// [`a_collection_page_seeks_the_document_from_its_cursor`] on one vault.
fn judge_collection_pages(mut vault: Vault) {
    let continued = |vault: &Vault, selector| {
        let (_, next) = page_of(
            &vault
                .get(&getting("paged").with_collection(selector).with_limit(1))
                .report,
        );
        let next = next.expect("a next page");
        vault.plans(
            &getting("paged")
                .with_collection(selector)
                .with_limit(2)
                .with_after(next),
        )
    };
    let judge_ordinal = |plan: &QueryPlan, table: &str| {
        plan.assert_no_full_scan();
        plan.assert_no_temp_btree();
        let rows = rows_of(plan, "n");
        rows.assert_searches_through(table, Access::Index(&format!("{table}_document_ordinal")));
        rows.assert_search_constraint(table, "(document=? AND ordinal>?)");
    };
    let findings_seek = "(path=? AND vault_schema_fingerprint=? AND (position,kind,rowid)>(?,?,?))";
    let judge_findings = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        plan.assert_no_temp_btree();
        let rows = rows_of(plan, "f");
        rows.assert_searches_through("findings", Access::Index("findings_path"));
        rows.assert_search_constraint("findings", findings_seek);
    };
    let mut ordinal_pages = Vec::new();
    for (selector, collection) in [
        (CollectionSelector::Links, Nested::Links),
        (CollectionSelector::Headings, Nested::Headings),
        (CollectionSelector::Blocks, Nested::Blocks),
        (CollectionSelector::Tags, Nested::Tags),
    ] {
        let page = plans_of(
            &continued(&vault, selector),
            GetStatement::CollectionPage(collection),
        )
        .remove(0);
        judge_ordinal(&page, collection.table());
        ordinal_pages.push((collection, page));
    }
    let findings = plans_of(
        &continued(&vault, CollectionSelector::Findings),
        GetStatement::FindingPage,
    )
    .remove(0);
    judge_findings(&findings);

    let (collection, page) = &ordinal_pages[1];
    let unbounded = rewritten(page, |detail| detail.replace(" AND ordinal>?", ""));
    failure_of("a continuation that seeks from no ordinal", || {
        judge_ordinal(&unbounded, collection.table())
    });
    let unpositioned = rewritten(&findings, |detail| {
        detail.replace(" AND (position,kind,rowid)>(?,?,?)", "")
    });
    failure_of("a findings continuation that seeks from no finding", || {
        judge_findings(&unpositioned)
    });
    vault.drop_index("links_document_ordinal");
    vault.drop_index("findings_path");
    let links = plans_of(
        &continued(&vault, CollectionSelector::Links),
        GetStatement::CollectionPage(Nested::Links),
    );
    failure_of("links_document_ordinal dropped", || {
        judge_ordinal(&links[0], "links")
    });
    let findings = plans_of(
        &continued(&vault, CollectionSelector::Findings),
        GetStatement::FindingPage,
    );
    failure_of("findings_path dropped", || judge_findings(&findings[0]));
}

/// Class reads and filled-head class totals pay only for admitted members,
/// without stepping ignored namesakes under either path order.
#[test]
fn class_reads_and_filled_totals_seek_admitted_members_without_stepping_ignored_namesakes() {
    fn measure_admitted(order: StoredPathOrder, ignored: usize) -> [u64; 6] {
        let declared = ignoring(&["archive/**"]);
        let mut measured = [0; 6];
        for admitted in [1, 2] {
            let scratch = Scratch::new("admitted-class-work");
            let mut store = scratch.open_under(order);
            store
                .begin_request()
                .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
                .unwrap();
            let mut documents: Vec<_> = (0..ignored)
                .map(|n| crate::health::derived(&format!("archive/a{n:04}/index.md"), "ignored\n"))
                .collect();
            documents.push(crate::health::derived("zz/index.md", "admitted\n"));
            if admitted == 2 {
                documents.push(crate::health::derived("yy/index.md", "admitted\n"));
            }
            documents.push(crate::health::derived(
                "holder.md",
                "[[index]]\n[[zz/index]]\n",
            ));
            store
                .begin_request()
                .apply_increment(
                    norn_store::IncrementProvenance::Derived,
                    documents.into_iter().map(norn_store::Change::Upsert),
                    &[],
                    &declared,
                )
                .unwrap();
            let reader = Arc::new(store.open_reader().reader.unwrap());
            let vault = Vault {
                _scratch: scratch,
                store,
                reader,
            };
            let snapshot = vault.snapshot();
            let first = FindParams::new(address())
                .with_predicates([Predicate::path("archive/**")])
                .with_limit(500);
            let mut page = first.clone();
            let mut held = 0;
            loop {
                let found = snapshot.find(&page, &declared).unwrap();
                held += found.rows.len();
                match found.next {
                    Some(next) => page = first.clone().with_after(next),
                    None => break,
                }
            }
            assert_eq!(
                held, ignored,
                "the moved fixture lost its ignored namesakes"
            );
            let before = snapshot.counters().vm_steps();
            let plans = snapshot
                .get_plans(
                    &getting("index").with_columns([Column::path()]),
                    &declared,
                    &Text,
                )
                .unwrap();
            assert!(!plans.is_empty());
            measured[admitted - 1] = snapshot.counters().vm_steps() - before;
            if admitted == 2 {
                for (slot, params) in [
                    FindParams::new(address())
                        .with_predicates([Predicate::resolves(target("index"))]),
                    FindParams::new(address())
                        .with_predicates([Predicate::links_to(target("zz/index"))]),
                    FindParams::new(address())
                        .with_predicates([Predicate::path("holder.md")])
                        .with_columns([Column::links()]),
                ]
                .into_iter()
                .enumerate()
                {
                    let before = snapshot.counters().vm_steps();
                    let found = snapshot.find(&params, &declared).unwrap();
                    assert!(
                        !found.rows.is_empty(),
                        "the measured find returned nothing: {params:?}"
                    );
                    measured[slot + 2] = snapshot.counters().vm_steps() - before;
                }
                drop(snapshot);
                let mut vault = vault;
                let mut request = vault.store.begin_request();
                request
                    .apply_increment(
                        norn_store::IncrementProvenance::Derived,
                        [norn_store::Change::Upsert(crate::health::derived(
                            "zz/index.md",
                            "changed\n",
                        ))],
                        &[],
                        &declared,
                    )
                    .unwrap();
                measured[5] = request.read_steps();
            }
        }
        measured
    }
    let readings =
        [Sensitive, Folding].map(|order| (order, [20, 250].map(|n| measure_admitted(order, n))));
    for (order, steps) in &readings {
        eprintln!("admitted class VM steps {order:?}, n=20/250: {steps:?}");
    }
    for (order, [small, large]) in readings {
        for (slot, name) in [
            "get index (one admitted)",
            "get index (two admitted)",
            "find resolves index",
            "find links_to zz/index",
            "holder links column",
            "ambiguous index changeset",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                small[slot] > 0,
                "{name} recorded no VM steps under {order:?}, so the bar measures nothing"
            );
            assert_eq!(
                small[slot], large[slot],
                "{name} VM steps grew with ignored namesakes under {order:?}"
            );
        }
    }

    // Filled head (`CANDIDATE_HEAD + 1` admitted) runs `ClassTotal` and link-health totals.
    const ADMITTED: usize = CANDIDATE_HEAD + 1;
    fn measure_filled(order: StoredPathOrder, ignored: usize) -> [u64; 4] {
        let declared = ignoring(&["archive/**"]);
        let scratch = Scratch::new("filled-class-totals");
        let mut store = scratch.open_under(order);
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .unwrap();
        let mut documents: Vec<_> = (0..ignored)
            .map(|n| crate::health::derived(&format!("archive/a{n:04}/index.md"), "ignored\n"))
            .collect();
        documents.extend(
            (0..ADMITTED).map(|n| crate::health::derived(&format!("yy{n}/index.md"), "admitted\n")),
        );
        documents.push(crate::health::derived("holder.md", "[[index]]\n"));
        store
            .begin_request()
            .apply_increment(
                norn_store::IncrementProvenance::Derived,
                documents.into_iter().map(norn_store::Change::Upsert),
                &[],
                &declared,
            )
            .unwrap();
        let reader = Arc::new(store.open_reader().reader.unwrap());
        let vault = Vault {
            _scratch: scratch,
            store,
            reader,
        };
        let snapshot = vault.snapshot();
        let mut measured = [0; 4];

        let get = getting("index").with_columns([Column::path()]);
        let before = snapshot.counters().vm_steps();
        let plans = snapshot.get_plans(&get, &declared, &Text).unwrap();
        measured[0] = snapshot.counters().vm_steps() - before;
        let ran: Vec<_> = plans.iter().map(|plan| plan.statement).collect();
        assert!(
            ran.contains(&ReadStatement::Find(FindStatement::ClassTotal)),
            "the get did not run the class total, so the bar measures none of it: {ran:?}"
        );

        let linking =
            FindParams::new(address()).with_predicates([Predicate::links_to(target("index"))]);
        let before = snapshot.counters().vm_steps();
        let plans = snapshot.find_plans(&linking, &declared).unwrap();
        measured[1] = snapshot.counters().vm_steps() - before;
        let ran: Vec<_> = plans.iter().map(|plan| plan.statement).collect();
        assert!(
            ran.contains(&ReadStatement::Find(FindStatement::ClassTotal)),
            "the links-to find did not run the class total: {ran:?}"
        );

        let holder = FindParams::new(address())
            .with_predicates([Predicate::path("holder.md")])
            .with_columns([Column::links()]);
        let before = snapshot.counters().vm_steps();
        let found = snapshot.find(&holder, &declared).unwrap();
        measured[2] = snapshot.counters().vm_steps() - before;
        let links = known(found.rows[0].links.as_ref().expect("a links column"));
        assert_eq!(
            links.items[0]
                .targets
                .as_ref()
                .expect("known targets")
                .total(),
            ADMITTED as u64,
            "the holder's link did not count the class's admitted members"
        );

        drop(snapshot);
        let mut vault = vault;
        let mut request = vault.store.begin_request();
        request
            .apply_increment(
                norn_store::IncrementProvenance::Derived,
                [norn_store::Change::Upsert(crate::health::derived(
                    "yy0/index.md",
                    "changed\n",
                ))],
                &[],
                &declared,
            )
            .unwrap();
        measured[3] = request.read_steps();
        let filed: Vec<u64> = request
            .stored_findings(&crate::common::path("holder.md"))
            .unwrap()
            .into_iter()
            .filter(|finding| finding.kind.starts_with("link/"))
            .map(|finding| finding.candidates_total)
            .collect();
        assert_eq!(
            filed,
            [ADMITTED as u64],
            "the changeset did not file the link's total over a filled head"
        );
        measured
    }

    let filled_readings =
        [Sensitive, Folding].map(|order| (order, [20, 250].map(|n| measure_filled(order, n))));
    for (order, steps) in &filled_readings {
        eprintln!("filled class VM steps {order:?}, n=20/250: {steps:?}");
    }
    for (order, [small, large]) in filled_readings {
        for (slot, name) in [
            "get index (filled head)",
            "find links_to index (filled head)",
            "holder links column (filled head)",
            "ambiguous index changeset / link-health totals (filled head)",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                small[slot] > 0,
                "{name} recorded no VM steps under {order:?}, so the bar measures nothing"
            );
            assert_eq!(
                small[slot], large[slot],
                "{name} VM steps grew with ignored namesakes under {order:?}"
            );
        }
    }
}

#[test]
fn a_relations_loading_get_withholds_only_resolution_and_findings() {
    let mut source = parsed("notes/a.md", &format!("{RECORD_BODY}[[b]] [[missing]]\n"));
    source.links = ["b", "missing"]
        .into_iter()
        .map(|target| LinkFact {
            field: None,
            family: LinkFamily::Wikilink,
            embed: false,
            protocol: None,
            target: target.to_string(),
            title: None,
            anchor: None,
            span: None,
        })
        .collect();
    let vault = Vault::holding(
        "relations-loading-get",
        Sensitive,
        &[source, parsed("notes/b.md", "target\n")],
    );
    let params = getting("notes/a");
    let ready = vault.get(&params);
    let loading = vault
        .snapshot()
        .relations_loading()
        .get(&params, &declared(), &Text)
        .unwrap();
    let mut expected = serde_json::to_value(&ready.report).unwrap();
    expected["document"]["findings"] = serde_json::json!({"state":"unknown","reason":"loading"});
    assert_eq!(
        expected["document"]["links"]["value"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for link in expected["document"]["links"]["value"]["items"]
        .as_array_mut()
        .unwrap()
    {
        link["health"] = serde_json::json!("loading");
        link["targets"] = serde_json::Value::Null;
    }
    expected["rule_sets"] = serde_json::json!([]);
    assert_eq!(serde_json::to_value(&loading.report).unwrap(), expected);
    for selector in SELECTORS {
        let params = getting("notes/a").with_collection(selector).with_limit(1);
        let loading = vault
            .snapshot()
            .relations_loading()
            .get(&params, &declared(), &Text)
            .unwrap();
        let ready = vault.get(&params);
        let mut expected = serde_json::to_value(&ready.report).unwrap();
        if selector == CollectionSelector::Findings {
            expected["page"]["page"] = serde_json::json!({"state":"unknown","reason":"loading"});
            expected["page"]["rule_sets"] = serde_json::json!([]);
        } else if selector == CollectionSelector::Links {
            for link in expected["page"]["page"]["value"]["rows"]
                .as_array_mut()
                .unwrap()
            {
                link["health"] = serde_json::json!("loading");
                link["targets"] = serde_json::Value::Null;
            }
        }
        assert_eq!(serde_json::to_value(&loading.report).unwrap(), expected);
    }
    for target in ["notes/a#Terms", "notes/a#^top"] {
        let params = getting(target);
        let loading = vault
            .snapshot()
            .relations_loading()
            .get(&params, &declared(), &Text)
            .unwrap();
        assert_eq!(loading.report, vault.get(&params).report);
    }
}

/// **A document's name alone is a get's own resolution of its target**: the
/// same document, the same refusals, one class read, and work that follows
/// the target rather than the vault.
#[test]
fn a_document_is_named_as_a_get_names_it_and_nothing_else_is_read() {
    let small = paged_vault("named-small", 0);
    let large = paged_vault("named-large", 120);
    let naming = |vault: &Vault, text: &str| {
        vault
            .snapshot()
            .document_named(&target(text), &declared())
            .map(|(path, work)| (path.as_str().to_owned(), work))
    };
    for text in ["paged", "paged.md", "/paged.md", "paged#Heading 3"] {
        let (path, work) = naming(&small, text).expect("one document");
        assert_eq!(path, "paged.md", "{text}");
        assert_eq!(naming(&large, text).expect("one document").1, work);
        assert!(work.statements > 0);
        assert!(
            work.statements < small.get(&getting("paged")).work.statements,
            "naming a document read more than its name"
        );
    }
    for text in ["twin", "no-such-document", "../paged"] {
        assert_eq!(
            naming(&small, text)
                .expect_err("a refused target")
                .to_string(),
            small.refusal(&getting(text)).to_string(),
            "{text}"
        );
    }
}

/// **A get of one target runs these statements, in this order, and no
/// other**, so naming several targets costs a get of one nothing.
#[test]
fn one_target_runs_exactly_its_own_statements() {
    let vault = paged_vault("get-one-statements", 0);
    let ran = |params: &GetParams| -> Vec<String> {
        vault
            .plans(params)
            .iter()
            .map(|plan| format!("{:?}", plan.statement))
            .collect()
    };
    let class = "Find(ClassHead)";
    for (params, expected) in [
        (getting("paged").with_columns([Column::path()]), vec![class]),
        (
            getting("paged").with_columns([Column::field("status")]),
            vec![class, "Find(HydrateDocuments)"],
        ),
        (
            getting("paged#Heading 3"),
            vec![class, "Get(DocumentHeadings)", "Get(DocumentBody)"],
        ),
        (
            getting("paged#Nope"),
            vec![class, "Get(DocumentHeadings)", "Get(DocumentBody)"],
        ),
        (
            getting("paged#^b2"),
            vec![class, "Get(DocumentBody)", "Get(BlockDefinition)"],
        ),
    ] {
        assert_eq!(ran(&params), expected, "{params:?}");
    }
}
