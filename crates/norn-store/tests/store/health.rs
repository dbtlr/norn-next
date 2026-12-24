//! Link health: the findings the store judges about each link a set of
//! documents holds — broken, ambiguous, or missing the place its anchor names —
//! and the work and plan bars that judgment is held to.
//!
//! The documents here are derived from Markdown through the text layer, as the
//! host derives them, so a link, a heading and a block reach the store with the
//! readings a vault gives them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_store::{
    AnchorReadings, BlockFact, CANDIDATE_HEAD, Change, ClassKey, ContentModel, DocumentFacts,
    ExplainedStatement, FindingFacts, HeadingFact, IncrementProvenance, KeySummaries, LinkAnchor,
    LinkFact, LinkFamily, LinkSelection, PathKey, Request, Snapshot, SnapshotReader, Span, Store,
    StoreError, StoredPathOrder, SuffixKey, Validation, induced_failure,
};
use norn_testkit::explain::{Access, PlanRow, QueryPlan};
use norn_wire::{
    Column, FindParams, FindingKind, FindingRow, Hint, LinkHealth, LinkRow, Pattern, Predicate,
    ResolutionTarget, Severity, ValidateParams, VaultAddress, VaultName,
};

use crate::common::known;
use crate::common::{Scratch, path};
use crate::find::failure_of;

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

// ---- fixtures ----

/// The fingerprint the suite's schema is pinned under.
const SCHEMA: &str = "health-schema";

/// The declaration every judgment and read here is taken under: `archive/**`
/// kept out of every class a target that does not name it opens.
fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare_ambiguity_ignore(Pattern::parse("archive/**").expect("a glob"))
}

/// The document at `at` whose body is `body`, with the links, headings and
/// blocks the text layer reads out of it, mapped onto the store's facts as the
/// host maps them.
pub(crate) fn derived(at: &str, body: &str) -> DocumentFacts {
    let scan = norn_text::BodyScan::new(body);
    let mut facts = DocumentFacts::new(path(at), format!("hash-{at}"), body, body.len() as u64);
    let span = |value: norn_text::SourceSpan| Span {
        line: value.line as u64,
        column: value.column as u64,
        byte_offset: value.byte_offset as u64,
    };
    facts.links = scan
        .links()
        .into_iter()
        .map(|link| LinkFact {
            field: None,
            family: match link.family {
                norn_text::LinkFamily::Wikilink => LinkFamily::Wikilink,
                norn_text::LinkFamily::Markdown => LinkFamily::Markdown,
            },
            embed: link.embed,
            protocol: link.protocol,
            target: link.target,
            title: link.title,
            anchor: match (link.anchor, link.block_ref) {
                (Some(written), _) => {
                    norn_text::anchor_readings(&written).map(|readings| LinkAnchor::Heading {
                        written,
                        readings: AnchorReadings {
                            text: readings.text,
                            marked: readings.marked,
                        },
                    })
                }
                (None, Some(id)) => (!id.is_empty()).then_some(LinkAnchor::Block { id }),
                (None, None) => None,
            },
            span: link.span.map(span),
        })
        .collect();
    facts.headings = scan
        .headings()
        .iter()
        .map(|heading| HeadingFact {
            level: heading.level,
            text: heading.text.clone(),
            reading: norn_text::heading_reading(&heading.text),
            slug: heading.slug.clone(),
            span: span(heading.span),
            body_offset: heading.body_offset as u64,
            inside_container: heading.inside_container,
        })
        .collect();
    facts.blocks = scan
        .block_ids()
        .into_iter()
        .map(|block| BlockFact {
            block_id: block.id,
            span: None,
        })
        .collect();
    facts
}

/// A body holding each of `lines` as a paragraph of its own.
pub(crate) fn body_of(lines: &[&str]) -> String {
    lines.iter().map(|line| format!("{line}\n\n")).collect()
}

/// A store over a root proven to have one case behaviour, its schema pinned,
/// holding a set of documents, and a read handle over it.
struct Judging {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

impl Judging {
    fn new(label: &str, order: StoredPathOrder, documents: &[DocumentFacts]) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open_under(order);
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the suite's schema");
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                documents.iter().cloned().map(Change::Upsert),
                &[],
                &declared(),
            )
            .expect("writing the documents");
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Judging {
            _scratch: scratch,
            store,
            reader,
        }
    }

    /// The findings judged about the links `holders` hold, and the steps the
    /// judgment took.
    fn judged(&mut self, holders: &[&str]) -> (Vec<FindingFacts>, u64) {
        let request = self.store.begin_request();
        let holders: Vec<_> = holders.iter().map(|at| path(at)).collect();
        let findings = request
            .judge_link_health(&holders, &declared())
            .expect("judging link health");
        (findings, request.read_steps())
    }

    /// The findings judged about the links `selection` selects, against key
    /// summaries of their own.
    fn selected(&mut self, selection: LinkSelection<'_>) -> Vec<FindingFacts> {
        self.store
            .begin_request()
            .judge_selected_links(selection, &mut KeySummaries::default(), &declared())
            .unwrap_or_else(|refusal| panic!("judging {selection:?}: {refusal}"))
    }

    /// The findings judged about the links the document at `at` holds, by
    /// the ordinal of the link each is about. The document is named twice,
    /// which judges its links once.
    fn by_ordinal(&mut self, at: &str) -> BTreeMap<u64, FindingFacts> {
        let (findings, _) = self.judged(&[at, at]);
        let mut by_ordinal = BTreeMap::new();
        for finding in findings {
            assert_eq!(
                finding.path.as_str(),
                at,
                "a finding about another document"
            );
            let ordinal = finding
                .ordinal
                .expect("a link-health finding names its link");
            assert!(
                by_ordinal.insert(ordinal, finding).is_none(),
                "two findings about link {ordinal} of `{at}`"
            );
        }
        by_ordinal
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    /// The links the document at `at` holds, as a find's links column carries
    /// them.
    fn links(&self, at: &str) -> Vec<LinkRow> {
        let params = FindParams::new(vault())
            .with_predicates([Predicate::path(at)])
            .with_columns([Column::links()]);
        let found = self
            .snapshot()
            .find(&params, &declared())
            .unwrap_or_else(|refusal| panic!("a find of {params:?}: {refusal}"));
        let [row] = &found.rows[..] else {
            panic!("`{at}` is not one row: {:?}", found.rows);
        };
        let links = known(row.links.as_ref().expect("the links column")).clone();
        assert_eq!(links.total, links.items.len() as u64);
        links.items
    }

    /// Every finding a validate reads back.
    fn validated(&self) -> Vec<FindingRow> {
        match self
            .snapshot()
            .validate(&ValidateParams::new(vault()), &declared())
            .expect("a validate")
            .answer
        {
            Validation::Findings { rows, .. } => rows,
            Validation::Summary { .. } => panic!("a page answered a summary"),
        }
    }

    fn request(&mut self) -> Request<'_> {
        self.store.begin_request()
    }
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

/// The documents every link below is judged against.
fn targets() -> Vec<DocumentFacts> {
    let mut all = vec![
        derived("notes/glossary.md", "# Heading\n\ntext ^blk\n"),
        derived("archive/glossary.md", "archived\n"),
        derived("notes/dup.md", "one\n"),
        derived("other/dup.md", "two\n"),
        derived("x/y.md", "y\n"),
        derived("x/my note.md", "note\n"),
        derived("r/report.md", "report\n"),
        derived("r/report.md.md", "report twice\n"),
        derived("pic/photo.md", "photo\n"),
        derived("v1.md.md", "dotted\n"),
        derived("v1.md", "undotted\n"),
    ];
    all.extend((1..=7).map(|at| derived(&format!("crowd/{at}/crowd.md"), "crowd\n")));
    all
}

/// Each link `src/a.md` holds, in order, beside the kind of finding it raises
/// on a root that tells spellings apart and on one that folds ASCII case.
const SOURCE: &[(&str, Option<FindingKind>, Option<FindingKind>)] = {
    use FindingKind::{Ambiguous, Broken, MissingBlock, MissingHeading, VaultScheme};
    &[
        ("[[glossary]]", None, None),
        ("[[dup]]", Some(Ambiguous), Some(Ambiguous)),
        ("[[missing]]", Some(Broken), Some(Broken)),
        ("[[glossary#Heading]]", None, None),
        (
            "[[glossary#Nope]]",
            Some(MissingHeading),
            Some(MissingHeading),
        ),
        ("[[glossary#^blk]]", None, None),
        ("[[glossary#^nope]]", Some(MissingBlock), Some(MissingBlock)),
        ("[[notes/dup]]", None, None),
        ("[y](../x/y.md)", None, None),
        ("[note](../x/my%20note.md)", None, None),
        ("[escape](../../escape.md)", Some(Broken), Some(Broken)),
        ("[bare](../x/y)", None, None),
        ("[bare gone](../x/z)", Some(Broken), Some(Broken)),
        ("[web](https://example.com)", None, None),
        ("[[picture.png]]", Some(Broken), Some(Broken)),
        ("[self](./a.md)", None, None),
        ("[[report.md]]", Some(Ambiguous), Some(Ambiguous)),
        ("[[#Heading]]", Some(MissingHeading), Some(MissingHeading)),
        ("[img](img/pic.png)", Some(Broken), Some(Broken)),
        ("[[photo.png]]", Some(Broken), Some(Broken)),
        ("[[crowd]]", Some(Ambiguous), Some(Ambiguous)),
        ("[[archive/glossary]]", None, None),
        ("[[vault://v1.md]]", Some(Ambiguous), Some(Ambiguous)),
        ("[gone](missing.md)", Some(Broken), Some(Broken)),
        ("[[GLOSSARY]]", None, None),
        ("![[dup]]", Some(Ambiguous), Some(Ambiguous)),
        ("![[missing]]", Some(Broken), Some(Broken)),
        ("[[Glossary#heading]]", None, None),
        ("[frag](../notes/glossary.md#Heading)", None, None),
        ("[[vault://x/y.md]]", Some(VaultScheme), Some(VaultScheme)),
        (
            "[rooted](vault://x/y.md)",
            Some(VaultScheme),
            Some(VaultScheme),
        ),
        ("![[vault://x/y]]", Some(VaultScheme), Some(VaultScheme)),
        ("[[vault://nowhere.md]]", Some(Broken), Some(Broken)),
        (
            "[[vault://notes/glossary.md#Heading]]",
            Some(VaultScheme),
            Some(VaultScheme),
        ),
        (
            "[[vault://notes/glossary.md#Nope]]",
            Some(MissingHeading),
            Some(MissingHeading),
        ),
    ]
};

/// The fixture: the targets, `src/a.md` holding [`SOURCE`], and `src/b.md`
/// holding a few more.
fn corpus() -> Vec<DocumentFacts> {
    let mut all = targets();
    let source: Vec<&str> = SOURCE.iter().map(|(line, ..)| *line).collect();
    all.push(derived("src/a.md", &body_of(&source)));
    all.push(derived(
        "src/b.md",
        &body_of(&["[[crowd]]", "[[glossary]]", "[[notes/glossary#Nope]]"]),
    ));
    all
}

/// A head's candidates as the paths and suffixes that name them.
fn named(candidates: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    candidates.collect()
}

fn finding_head(finding: &FindingFacts) -> Vec<(String, String)> {
    named(finding.candidates.iter().map(|candidate| {
        (
            candidate.path.as_str().to_string(),
            candidate.suffix.clone(),
        )
    }))
}

fn row_head(row: &LinkRow) -> Vec<(String, String)> {
    named(
        row.targets
            .as_ref()
            .expect("known targets")
            .candidates()
            .iter()
            .map(|candidate| {
                (
                    candidate.path.as_str().to_string(),
                    candidate.suffix.clone(),
                )
            }),
    )
}

// ---- what the judgment finds ----

/// **The judgment agrees with the health a find's links column reads.**
#[test]
fn judgment_agrees_with_the_links_column_health() {
    for order in [Sensitive, Folding] {
        let mut judging = Judging::new(&format!("health-agrees-{order:?}"), order, &corpus());
        let mut seen: BTreeSet<Option<&str>> = BTreeSet::new();
        for holder in ["src/a.md", "src/b.md"] {
            let rows = judging.links(holder);
            let findings = judging.by_ordinal(holder);
            let stored = judging
                .request()
                .stored_facts(&path(holder))
                .expect("reading stored facts")
                .expect("the holder's row");
            assert!(
                findings
                    .keys()
                    .all(|ordinal| (*ordinal as usize) < rows.len()),
                "a finding about a link `{holder}` does not hold: {findings:?}"
            );
            for (ordinal, row) in rows.iter().enumerate() {
                let finding = findings.get(&(ordinal as u64));
                let kind = finding.map(|finding| finding.kind);
                seen.insert(kind.map(|kind| kind.as_str()));
                let context = format!("{order:?} `{holder}` link {ordinal} `{}`", row.target);
                match row.health() {
                    LinkHealth::Broken => {
                        assert_eq!(kind, Some(FindingKind::Broken), "{context}");
                    }
                    LinkHealth::Ambiguous => {
                        assert_eq!(kind, Some(FindingKind::Ambiguous), "{context}");
                    }
                    LinkHealth::Healthy => assert!(
                        matches!(
                            kind,
                            None | Some(
                                FindingKind::MissingHeading
                                    | FindingKind::MissingBlock
                                    | FindingKind::VaultScheme
                            )
                        ),
                        "{context}: {kind:?}"
                    ),
                    LinkHealth::NotJudged => assert_eq!(kind, None, "{context}"),
                    other => panic!("{context}: an unknown health {other:?}"),
                }
                let Some(finding) = finding else {
                    continue;
                };
                assert_eq!(finding.severity, Severity::Warning, "{context}");
                assert_eq!(finding.span, stored.links[ordinal].fact.span, "{context}");
                match finding.kind {
                    FindingKind::Broken => {
                        assert_eq!(
                            (finding_head(finding), finding.candidates_total),
                            (Vec::new(), 0),
                            "{context}"
                        );
                    }
                    FindingKind::Ambiguous
                    | FindingKind::MissingHeading
                    | FindingKind::MissingBlock
                    | FindingKind::VaultScheme => {
                        assert_eq!(finding_head(finding), row_head(row), "{context}");
                        assert_eq!(
                            finding.candidates_total,
                            row.targets.as_ref().expect("known targets").total(),
                            "{context}"
                        );
                    }
                    other => panic!("{context}: a finding of kind {other:?}"),
                }
                let names_a_block = row
                    .anchor
                    .as_ref()
                    .map(|anchor| matches!(anchor, norn_wire::Anchor::Block { .. }));
                match finding.kind {
                    FindingKind::MissingHeading => {
                        assert_eq!(names_a_block, Some(false), "{context}");
                    }
                    FindingKind::MissingBlock => {
                        assert_eq!(names_a_block, Some(true), "{context}");
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            seen,
            [
                None,
                Some(FindingKind::Broken.as_str()),
                Some(FindingKind::Ambiguous.as_str()),
                Some(FindingKind::MissingHeading.as_str()),
                Some(FindingKind::MissingBlock.as_str()),
                Some(FindingKind::VaultScheme.as_str())
            ]
            .into_iter()
            .collect(),
            "{order:?}: the fixture does not reach every outcome"
        );

        let stated = judging.by_ordinal("src/a.md");
        for (ordinal, (line, sensitive, folding)) in SOURCE.iter().enumerate() {
            let expected = match order {
                Sensitive => *sensitive,
                Folding => *folding,
            };
            assert_eq!(
                stated.get(&(ordinal as u64)).map(|finding| finding.kind),
                expected,
                "{order:?}: `{line}`"
            );
        }
    }
}

/// **Wikilink embeds and Markdown images carry the same finding kinds as the
/// links beside them.**
#[test]
fn embeds_and_markdown_images_match_their_links() {
    let mut documents = targets();
    documents.push(derived(
        "src/e.md",
        &body_of(&[
            "[[missing]]",
            "![[missing]]",
            "[[dup]]",
            "![[dup]]",
            "[[glossary#Nope]]",
            "![[glossary#Nope]]",
            "[[glossary]]",
            "![[glossary]]",
        ]),
    ));
    documents.push(derived(
        "src/i.md",
        &body_of(&[
            "[t](missing.md)",
            "![t](missing.md)",
            "[t](dup.md)",
            "![t](dup.md)",
            "[t](notes/glossary.md#Nope)",
            "![t](notes/glossary.md#Nope)",
            "[t](notes/glossary.md)",
            "![t](notes/glossary.md)",
            "![t](img/pic.png)",
        ]),
    ));
    let mut judging = Judging::new("health-embeds-images", Sensitive, &documents);

    let stored_e = judging
        .request()
        .stored_facts(&path("src/e.md"))
        .expect("reading stored facts")
        .expect("the holder's row");
    assert_eq!(
        stored_e
            .links
            .iter()
            .map(|link| link.fact.embed)
            .collect::<Vec<_>>(),
        [false, true].repeat(4)
    );
    let findings_e = judging.by_ordinal("src/e.md");
    let reading_e = |ordinal: u64| {
        findings_e.get(&ordinal).map(|finding| {
            (
                finding.kind,
                finding_head(finding),
                finding.candidates_total,
            )
        })
    };
    let kinds_e: Vec<Option<FindingKind>> = (0..8)
        .step_by(2)
        .map(|ordinal| {
            assert_eq!(reading_e(ordinal), reading_e(ordinal + 1));
            reading_e(ordinal).map(|(kind, ..)| kind)
        })
        .collect();
    assert_eq!(
        kinds_e,
        [
            Some(FindingKind::Broken),
            Some(FindingKind::Ambiguous),
            Some(FindingKind::MissingHeading),
            None
        ]
    );

    let stored_i = judging
        .request()
        .stored_facts(&path("src/i.md"))
        .expect("reading stored facts")
        .expect("the holder's row");
    assert_eq!(
        stored_i
            .links
            .iter()
            .map(|link| link.fact.embed)
            .collect::<Vec<_>>(),
        [false, true]
            .repeat(4)
            .into_iter()
            .chain([true])
            .collect::<Vec<_>>()
    );
    let findings_i = judging.by_ordinal("src/i.md");
    let kind_i = |ordinal: u64| findings_i.get(&ordinal).map(|finding| finding.kind);
    for ordinal in (0..8).step_by(2) {
        assert_eq!(kind_i(ordinal), kind_i(ordinal + 1));
    }
    assert_eq!(
        (0..8).step_by(2).map(kind_i).collect::<Vec<_>>(),
        [
            Some(FindingKind::Broken),
            Some(FindingKind::Ambiguous),
            Some(FindingKind::MissingHeading),
            None
        ]
    );
    assert_eq!(kind_i(8), Some(FindingKind::Broken));
}

/// **Vault-scheme warnings, ambiguous/broken heads and hints, and unplaced
/// links judged without a span.**
#[test]
fn vault_scheme_heads_hints_and_unplaced_links() {
    let mut documents = targets();
    documents.push(derived(
        "src/v.md",
        &body_of(&[
            "[[vault://x/y.md]]",
            "[rooted](vault://x/y.md)",
            "[[x/y]]",
            "[bare](/x/y.md)",
            "[rel](../x/y.md)",
            "[[vault://missing.md]]",
            "[[vault://notes/dup.md]]",
            "[[vault://v1.md]]",
            "[[vault://notes/glossary.md#Nope]]",
            "[gone](vault://notes/glossary.md#Nope)",
            "[[vault://notes/glossary.md#Heading]]",
        ]),
    ));
    documents.push(derived(
        "src/h.md",
        &body_of(&[
            "[[crowd]]",
            "[[missing]]",
            "[[vault://v1.md]]",
            "[[glossary#Nope]]",
        ]),
    ));
    let mut unplaced = derived("src/u.md", &body_of(&["[[missing]]", "[[glossary]]"]));
    for link in &mut unplaced.links {
        link.span = None;
    }
    documents.push(unplaced);

    let mut judging = Judging::new("health-scheme-heads-unplaced", Sensitive, &documents);

    // Vault-scheme findings and precedence.
    let v_findings = judging.by_ordinal("src/v.md");
    let v_kinds: Vec<Option<FindingKind>> = (0..11)
        .map(|ordinal| v_findings.get(&ordinal).map(|finding| finding.kind))
        .collect();
    assert_eq!(
        v_kinds,
        [
            Some(FindingKind::VaultScheme),
            Some(FindingKind::VaultScheme),
            None,
            None,
            None,
            Some(FindingKind::Broken),
            Some(FindingKind::VaultScheme),
            Some(FindingKind::Ambiguous),
            Some(FindingKind::MissingHeading),
            Some(FindingKind::MissingHeading),
            Some(FindingKind::VaultScheme),
        ]
    );
    let scheme = &v_findings[&0];
    assert_eq!(scheme.severity, Severity::Warning);
    assert_eq!(scheme.target.as_deref(), Some("vault://x/y.md"));
    assert_eq!(scheme.candidates_total, 1);
    assert_eq!(
        scheme
            .candidates
            .iter()
            .map(|candidate| candidate.path.as_str())
            .collect::<Vec<_>>(),
        ["x/y.md"]
    );
    let (judged_v, _) = judging.judged(&["src/v.md"]);
    assert_filed(&judging.request(), "src/v.md", &judged_v);

    // Ambiguous head, total and hint vs. broken and rooted links.
    let (judged_h, _) = judging.judged(&["src/h.md"]);
    assert_eq!(judged_h.len(), 4, "{judged_h:?}");
    let broken = judged_h
        .iter()
        .find(|finding| finding.kind == FindingKind::Broken)
        .expect("a broken finding");
    assert!(!broken.class_keys.is_empty());
    assert_filed(&judging.request(), "src/h.md", &judged_h);

    // Unplaced links are stored and judged without a span.
    let stored_u = judging
        .request()
        .stored_facts(&path("src/u.md"))
        .expect("reading a document")
        .expect("a written document");
    assert!(
        stored_u.links.len() == 2 && stored_u.links.iter().all(|link| link.fact.span.is_none())
    );
    let (judged_u, _) = judging.judged(&["src/u.md"]);
    assert_eq!(
        judged_u
            .iter()
            .map(|finding| (finding.kind, finding.span))
            .collect::<Vec<_>>(),
        [(FindingKind::Broken, None)]
    );

    // Validate reads all three back with expected messages, heads, hints, and spans.
    let rows = judging.validated();
    let read_v = rows
        .iter()
        .find(|row| {
            row.path.as_str() == "src/v.md"
                && row.kind == FindingKind::VaultScheme
                && row.target.as_deref() == Some("vault://x/y.md")
        })
        .unwrap_or_else(|| panic!("no vault-scheme finding read back: {rows:?}"));
    assert_eq!(
        read_v.message,
        "the link resolves through `vault://`, a scheme Obsidian cannot open; the `/` form names the same document in both"
    );

    let by_target_h: BTreeMap<String, &FindingRow> = rows
        .iter()
        .filter(|row| row.path.as_str() == "src/h.md")
        .map(|row| (row.target.clone().expect("a target"), row))
        .collect();
    let read_h = |target: &str| {
        let row = by_target_h
            .get(target)
            .unwrap_or_else(|| panic!("no finding about `{target}`: {rows:?}"));
        (
            row.kind,
            row.head
                .candidates()
                .iter()
                .map(|candidate| candidate.path.as_str().to_string())
                .collect::<Vec<String>>(),
            row.head.total(),
            row.hint.clone(),
        )
    };
    let crowd: Vec<String> = (1..=CANDIDATE_HEAD)
        .map(|at| format!("crowd/{at}/crowd.md"))
        .collect();
    assert_eq!(
        read_h("crowd"),
        (
            FindingKind::Ambiguous,
            crowd,
            7,
            Some(Hint::resolves(
                ResolutionTarget::new("crowd").expect("a target")
            ))
        )
    );
    assert_eq!(
        read_h("missing"),
        (FindingKind::Broken, Vec::new(), 0, None)
    );
    assert_eq!(
        read_h("vault://v1.md"),
        (
            FindingKind::Ambiguous,
            vec!["v1.md".to_string(), "v1.md.md".to_string()],
            2,
            None
        )
    );
    assert_eq!(
        read_h("glossary#Nope"),
        (
            FindingKind::MissingHeading,
            vec!["notes/glossary.md".to_string()],
            1,
            None
        )
    );

    let row_u = rows
        .iter()
        .find(|row| row.path.as_str() == "src/u.md")
        .expect("the broken link's finding row");
    assert_eq!(row_u.span, None);
}

/// The finding the judgment raises about the one link `h.md` holds, and the
/// links column's reading of that link, on a store under `order` holding
/// `documents` and `h.md` linking `link`.
fn judged_beside_the_links_column(
    label: &str,
    order: StoredPathOrder,
    documents: &[&str],
    link: &str,
) -> (FindingFacts, LinkRow) {
    let mut all: Vec<DocumentFacts> = documents.iter().map(|at| derived(at, "x\n")).collect();
    all.push(derived("h.md", &body_of(&[link])));
    let mut judging = Judging::new(&format!("{label}-{order:?}"), order, &all);
    let mut findings = judging.by_ordinal("h.md");
    let finding = findings.remove(&0).expect("a finding about the link");
    let [row] = &judging.links("h.md")[..] else {
        panic!("`h.md` holds one link");
    };
    (finding, row.clone())
}

/// **Optional `.md` totals across both classes, merged heads cut to the bound,
/// comparison-key ladder order, and rooted `.md` ranking.**
#[test]
fn optional_md_merged_heads_ladder_and_rooted_ranking() {
    let mut merged_docs: Vec<String> = (1..=5).map(|at| format!("d{at}/v1.md.md")).collect();
    merged_docs.extend((1..=3).map(|at| format!("e{at}/v1.md")));
    let merged_refs: Vec<&str> = merged_docs.iter().map(String::as_str).collect();

    for order in [Sensitive, Folding] {
        // Two document-name classes totaled under `[[v1.md]]`.
        let mut judging = Judging::new(
            &format!("health-dotted-{order:?}"),
            order,
            &[
                derived("a/v1.md.md", "a\n"),
                derived("b/v1.md.md", "b\n"),
                derived("c/v1.md", "c\n"),
                derived("h.md", &body_of(&["[[v1.md]]"])),
            ],
        );
        let findings = judging.by_ordinal("h.md");
        let finding = &findings[&0];
        assert_eq!(finding.kind, FindingKind::Ambiguous, "{order:?}");
        assert_eq!(finding.candidates_total, 3, "{order:?}");
        let rows = judging.links("h.md");
        assert_eq!(finding_head(finding), row_head(&rows[0]), "{order:?}");
        assert_eq!(
            finding
                .class_keys
                .iter()
                .map(|key| key.as_str())
                .collect::<Vec<_>>(),
            ["v1.md.md/", "v1.md/", "v1/"],
            "{order:?}"
        );

        // Merged head cut to CANDIDATE_HEAD across two keys.
        let (finding, row) =
            judged_beside_the_links_column("health-merged-cut", order, &merged_refs, "[[v1.md]]");
        assert_eq!(finding.kind, FindingKind::Ambiguous, "{order:?}");
        assert_eq!(finding.candidates.len(), CANDIDATE_HEAD, "{order:?}");
        assert_eq!(finding_head(&finding), row_head(&row), "{order:?}");
        assert_eq!(
            (
                finding.candidates_total,
                row.targets.as_ref().expect("known targets").total()
            ),
            (8, 8),
            "{order:?}"
        );
    }

    // Class head follows comparison-key ladder order rather than original path order.
    let (ladder, ladder_row) = judged_beside_the_links_column(
        "health-ladder-cut",
        Folding,
        &["F/A.md", "a/A.md", "b/A.md", "c/A.md", "d/A.md", "e/A.md"],
        "[[A]]",
    );
    assert_eq!(ladder.candidates_total, 6);
    assert_eq!(finding_head(&ladder), row_head(&ladder_row));
    assert_eq!(
        ladder
            .candidates
            .iter()
            .map(|candidate| candidate.path.as_str())
            .collect::<Vec<_>>(),
        ["a/A.md", "b/A.md", "c/A.md", "d/A.md", "e/A.md"]
    );

    // Rooted `.md` target ranks by normalized complete-path key.
    let (rooted, rooted_row) = judged_beside_the_links_column(
        "health-rooted-rung",
        Folding,
        &["v1.MD.md", "v1.md"],
        "[[vault://v1.MD]]",
    );
    assert_eq!(rooted.kind, FindingKind::Ambiguous);
    assert_eq!(finding_head(&rooted), row_head(&rooted_row));
    assert_eq!(
        rooted
            .candidates
            .iter()
            .map(|candidate| candidate.path.as_str())
            .collect::<Vec<_>>(),
        ["v1.md", "v1.MD.md"]
    );
}

/// Mixed candidate kinds share one ordered head and exact total; exact paths
/// precede deeper suffixes, optional `.md` admits documents alone, and a
/// non-Markdown target never drops its extension.
#[test]
fn mixed_candidate_heads_and_vault_file_extensions() {
    for order in [Sensitive, Folding] {
        let mut judging = Judging::new(
            &format!("health-mixed-head-{order:?}"),
            order,
            &[
                derived("b/photo.png.md", "b\n"),
                derived("d/photo.png.md", "d\n"),
                derived("f/photo.png.md", "f\n"),
                derived("solo.md", "solo\n"),
                derived(
                    "holder.md",
                    &body_of(&[
                        "[[photo.png]]",
                        "[[/b/photo.png]]",
                        "[[b/photo.png]]",
                        "[[photo.png.md]]",
                        "[[solo.png]]",
                    ]),
                ),
            ],
        );
        judging
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    "a/photo.png",
                    "c/photo.png",
                    "e/photo.png",
                    "g/photo.png",
                    "deep/b/photo.png",
                ]
                .map(|at| Change::FileBirth { path: path(at) }),
                &[],
                &declared(),
            )
            .expect("files sharing the documents' class");
        let (findings, _) = judging.judged(&["holder.md"]);
        assert_filed(&judging.request(), "holder.md", &findings);
        assert_eq!(findings.len(), 3, "{order:?}: {findings:?}");
        for (finding, ordinal, total, expected) in [
            (
                &findings[0],
                0,
                8,
                vec![
                    "a/photo.png",
                    "b/photo.png.md",
                    "deep/b/photo.png",
                    "c/photo.png",
                    "d/photo.png.md",
                ],
            ),
            (
                &findings[1],
                3,
                3,
                vec!["b/photo.png.md", "d/photo.png.md", "f/photo.png.md"],
            ),
        ] {
            assert_eq!(finding.kind, FindingKind::Ambiguous, "{order:?}");
            assert_eq!(finding.ordinal, Some(ordinal), "{order:?}");
            assert_eq!(finding.candidates_total, total, "{order:?}");
            assert_eq!(
                finding
                    .candidates
                    .iter()
                    .map(|candidate| candidate.path.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{order:?}"
            );
        }
        assert_eq!(findings[2].kind, FindingKind::Broken);
        assert_eq!(findings[2].ordinal, Some(4));

        let links = judging.links("holder.md");
        for ordinal in [1, 2] {
            assert_eq!(links[ordinal].health(), LinkHealth::Healthy, "{order:?}");
            assert_eq!(
                row_head(&links[ordinal]),
                vec![("b/photo.png.md".into(), "b/photo.png".into())]
            );
        }
        assert_eq!(links[4].health(), LinkHealth::Broken);
        assert!(row_head(&links[4]).is_empty());
        for finding in &findings {
            let link = &links[finding.ordinal.expect("a link ordinal") as usize];
            assert_eq!(finding_head(finding), row_head(link), "{order:?}");
            assert_eq!(
                finding.candidates_total,
                link.targets.as_ref().expect("known targets").total(),
                "{order:?}"
            );
        }

        // Adding `solo.png.md` makes `[[solo.png]]` healthy.
        judging
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(derived("solo.png.md", "named stem\n"))],
                &[],
                &declared(),
            )
            .expect("adding solo.png.md");
        let links = judging.links("holder.md");
        assert_eq!(links[4].health(), LinkHealth::Healthy);
        assert_eq!(
            row_head(&links[4]),
            vec![("solo.png.md".to_string(), "solo.png".to_string())]
        );
    }
}

/// **The exact path comes first across a link's keys, however many stand
/// there**.
#[test]
fn the_exact_path_comes_first_across_a_links_keys() {
    let mut documents: Vec<String> = (0..8u8)
        .map(|bits| {
            let name: String = "abc"
                .chars()
                .enumerate()
                .map(|(at, letter)| {
                    if bits & (1 << at) == 0 {
                        letter
                    } else {
                        letter.to_ascii_uppercase()
                    }
                })
                .collect();
            format!("c/{name}.md")
        })
        .collect();
    documents.extend(["c/abc.md.md", "d/c/abc.md", "d/c/abc.md.md"].map(String::from));
    let documents: Vec<&str> = documents.iter().map(String::as_str).collect();
    let (finding, row) =
        judged_beside_the_links_column("health-exact-twins", Sensitive, &documents, "[[c/abc.md]]");
    assert_eq!(finding.kind, FindingKind::Ambiguous);
    assert_eq!(
        (
            finding.candidates_total,
            row.targets.as_ref().expect("known targets").total()
        ),
        (9, 9)
    );
    assert_eq!(finding_head(&finding), row_head(&row));
    assert!(
        finding
            .candidates
            .iter()
            .all(|candidate| candidate.path.as_str().starts_with("c/")),
        "{:?}",
        finding.candidates
    );

    for order in [Sensitive, Folding] {
        let mut judging = Judging::new(
            &format!("health-exact-sibling-{order:?}"),
            order,
            &[
                derived("x.md.md", "x\n"),
                derived("a/x.md", "x\n"),
                derived("h.md", &body_of(&["[[x.md]]", "[[x]]"])),
            ],
        );
        assert_eq!(judging.by_ordinal("h.md"), BTreeMap::new(), "{order:?}");
        let names: Vec<Vec<String>> = judging
            .links("h.md")
            .iter()
            .map(|row| {
                row.targets
                    .as_ref()
                    .expect("known targets")
                    .candidates()
                    .iter()
                    .map(|candidate| candidate.path.as_str().to_string())
                    .collect()
            })
            .collect();
        assert_eq!(names, [vec!["x.md.md"], vec!["a/x.md"]], "{order:?}");
    }
}

/// **A missing anchor is judged by the readings the store holds.**
#[test]
fn a_missing_anchor_is_judged_by_the_stored_readings() {
    let lines: &[(&str, Option<FindingKind>)] = &[
        ("[[t#My Heading]]", None),
        ("[[t#my   HEADING]]", None),
        ("[[t#my-heading]]", None),
        ("[[t#Nope]]", Some(FindingKind::MissingHeading)),
        ("[[t#^blk]]", None),
        ("[[t#^nope]]", Some(FindingKind::MissingBlock)),
        ("[[t#Top#Sub]]", None),
        ("[[t#Top#Nope]]", Some(FindingKind::MissingHeading)),
        ("[x](t.md#My%20Heading)", None),
        ("[x](t.md#Not%20Here)", Some(FindingKind::MissingHeading)),
        ("[x](t.md#top)", None),
        ("[[t#]]", None),
        ("[[t#^]]", None),
    ];
    for order in [Sensitive, Folding] {
        let mut judging = Judging::new(
            &format!("health-anchors-{order:?}"),
            order,
            &[
                derived("t.md", "# My Heading\n\n## Top\n\n### Sub\n\npara ^blk\n"),
                derived(
                    "h.md",
                    &body_of(&lines.iter().map(|(line, _)| *line).collect::<Vec<_>>()),
                ),
            ],
        );
        let findings = judging.by_ordinal("h.md");
        for (ordinal, (line, expected)) in lines.iter().enumerate() {
            let finding = findings.get(&(ordinal as u64));
            assert_eq!(
                finding.map(|finding| finding.kind),
                *expected,
                "{order:?}: `{line}`"
            );
            if let Some(finding) = finding {
                assert_eq!(
                    (finding_head(finding), finding.candidates_total),
                    (vec![("t.md".to_string(), "t".to_string())], 1),
                    "{order:?}: `{line}`"
                );
            }
        }
    }
}

/// Link-health findings record normalized link keys and candidate naming
/// classes, and ambiguous Unicode targets retain their enumeration hint.
#[test]
fn finding_keys_and_unicode_enumeration_hints() {
    for order in [Sensitive, Folding] {
        let space = SuffixKey::Comparison;
        let mut judging = Judging::new(
            &format!("health-keys-unicode-{order:?}"),
            order,
            &[
                derived("a/V1.md.md", "a\n"),
                derived("b/V1.md", "b\n"),
                derived("V1.md.md", "rooted\n"),
                derived("V1.md", "rooted\n"),
                derived("Été.md", "one\n"),
                derived("été.md", "two\n"),
                derived("ΟΣ.md", "one\n"),
                derived("Οσ.md", "two\n"),
                derived(
                    "Src/h.md",
                    &body_of(&[
                        "[[Missing/Thing]]",
                        "[[V1.md]]",
                        "[g](Gone/Dir.md)",
                        "[[vault://V1.md]]",
                        "[e](../../escape.md)",
                    ]),
                ),
                derived("holder.md", "[[ÉTÉ]]\n\n[[e\u{301}te\u{301}]]\n\n[[ΟΣ]]\n"),
            ],
        );
        let stored = judging
            .request()
            .stored_facts(&path("Src/h.md"))
            .expect("reading stored facts")
            .expect("the holder's row");
        let findings = judging.by_ordinal("Src/h.md");
        assert_eq!(findings.len(), 5, "{order:?}: {findings:?}");
        let (mut classes, mut paths) = (0, 0);
        for (ordinal, finding) in &findings {
            let keys: Vec<(String, bool)> = stored
                .link_keys
                .iter()
                .filter(|key| key.link == *ordinal)
                .map(|key| {
                    let spelled = match space {
                        SuffixKey::Comparison => key.key.clone(),
                    };
                    (spelled, key.segments.is_some())
                })
                .collect();
            let naming = |candidate: &str| -> &[&str] {
                match candidate.rsplit('/').next() {
                    Some("V1.md.md") => &["V1.md/", "V1/", "V1.md.md/"],
                    Some("V1.md") => &["V1/", "V1.md/"],
                    other => panic!("{order:?}: unexpected candidate: {other:?}"),
                }
            };
            let in_space = |class: &str| match space {
                SuffixKey::Comparison => class.to_ascii_lowercase(),
            };
            let expected_classes: BTreeSet<String> = keys
                .iter()
                .filter(|(_, class)| *class)
                .map(|(key, _)| key.clone())
                .chain(finding.candidates.iter().flat_map(|candidate| {
                    naming(candidate.path.as_str())
                        .iter()
                        .map(|class| in_space(class))
                }))
                .collect();
            let expected_paths: BTreeSet<String> = keys
                .iter()
                .filter(|(_, class)| !*class)
                .map(|(key, _)| key.clone())
                .collect();
            let filed_classes: BTreeSet<String> = finding
                .class_keys
                .iter()
                .map(|key| key.as_str().to_string())
                .collect();
            let filed_paths: BTreeSet<String> = finding
                .path_keys
                .iter()
                .map(|key| key.as_str().to_string())
                .collect();
            assert_eq!(filed_classes, expected_classes, "{order:?} link {ordinal}");
            assert_eq!(filed_paths, expected_paths, "{order:?} link {ordinal}");
            classes = classes.max(filed_classes.len());
            paths = paths.max(filed_paths.len());
        }
        assert_eq!((classes, paths), (3, 2), "{order:?}: the fixture's reach");
        assert!(
            findings[&4].class_keys.is_empty() && findings[&4].path_keys.is_empty(),
            "{order:?}: a link naming no vault path is keyed by nothing"
        );
        let judged: Vec<FindingFacts> = findings.into_values().collect();
        assert_filed(&judging.request(), "Src/h.md", &judged);

        // Ambiguous Unicode targets retain their normalized enumeration hint.
        let rows = judging.validated();
        for (written, address) in [("ÉTÉ", "été"), ("e\u{301}te\u{301}", "été"), ("ΟΣ", "οσ")]
        {
            let row = rows
                .iter()
                .find(|row| row.target.as_deref() == Some(written))
                .expect("an ambiguous finding");
            assert_eq!(
                row.hint,
                Some(Hint::resolves(
                    ResolutionTarget::new(address).expect("a target")
                )),
                "{order:?}: {written}"
            );
        }
    }
}

/// Assert the store filed, at `holder`, exactly the link-health findings
/// `judged` holds: each written inside the changeset that wrote the holder.
pub(crate) fn assert_filed(request: &Request<'_>, holder: &str, judged: &[FindingFacts]) {
    let mut filed: Vec<_> = request
        .stored_findings(&path(holder))
        .expect("reading findings")
        .into_iter()
        .map(|finding| {
            (
                finding.kind,
                finding.ordinal,
                finding.target,
                finding.class_keys,
                finding.path_keys,
                finding.candidates,
                finding.candidates_total,
                finding.message,
            )
        })
        .collect();
    let mut judged: Vec<_> = judged
        .iter()
        .map(|finding| {
            (
                finding.kind.as_str().to_string(),
                finding.ordinal,
                finding.target.clone(),
                finding.class_keys.clone(),
                finding.path_keys.clone(),
                finding.candidates.clone(),
                finding.candidates_total,
                finding.message.clone(),
            )
        })
        .collect();
    filed.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    judged.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    assert_eq!(filed, judged, "the findings the store filed at `{holder}`");
}

// ---- selecting the links judged ----

/// **Document, class, and path selections agree; class selection never reaches
/// path-keyed links; chunked judgments reuse resolved key summaries.**
#[test]
fn link_selections_and_chunked_key_summaries() {
    for order in [Sensitive, Folding] {
        let mut documents = targets();
        documents.push(derived(
            "src/c.md",
            &body_of(&[
                "[[dup]]",
                "![[dup]]",
                "[[notes/dup]]",
                "[[notes/dup#Nope]]",
                "[[nowhere/dup]]",
                "[[dup.md]]",
            ]),
        ));
        documents.push(derived(
            "src/p.md",
            &body_of(&[
                "[a](../notes/dup.md)",
                "[b](../notes/dup.md#Nope)",
                "[[vault://notes/dup#^nope]]",
            ]),
        ));
        documents.push(derived(
            "src/only.md",
            &body_of(&["[[alone]]", "[a](../alone/y.md)", "[[vault://alone/z]]"]),
        ));
        let mut judging = Judging::new(&format!("health-selected-{order:?}"), order, &documents);

        let by_document = judging.selected(LinkSelection::Documents(&[path("src/c.md")]));
        let class = ClassKey::new("dup/").expect("a class key");
        assert_eq!(
            judging.selected(LinkSelection::Class(&class)),
            by_document,
            "{order:?}"
        );
        let kinds: BTreeSet<&str> = by_document
            .iter()
            .map(|finding| finding.kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            [
                FindingKind::Broken,
                FindingKind::Ambiguous,
                FindingKind::MissingHeading
            ]
            .map(|kind| kind.as_str())
            .into_iter()
            .collect(),
            "{order:?}"
        );

        let by_document = judging.selected(LinkSelection::Documents(&[path("src/p.md")]));
        let at = PathKey::new("notes/dup.md").expect("a path key");
        assert_eq!(
            judging.selected(LinkSelection::Path(&at)),
            by_document,
            "{order:?}"
        );
        assert_eq!(
            by_document
                .iter()
                .map(|finding| (finding.ordinal, finding.kind))
                .collect::<Vec<_>>(),
            [
                (Some(1), FindingKind::MissingHeading),
                (Some(2), FindingKind::MissingBlock)
            ],
            "{order:?}"
        );

        // A class selection never reaches path-keyed links sorting in its byte range.
        let alone_class = ClassKey::new("alone/").expect("a class key");
        let by_class = judging.selected(LinkSelection::Class(&alone_class));
        assert_eq!(
            by_class
                .iter()
                .filter_map(|finding| finding.ordinal)
                .collect::<BTreeSet<u64>>(),
            BTreeSet::from([0]),
            "{order:?}: {by_class:?}"
        );
        assert!(
            by_class
                .iter()
                .all(|finding| finding.kind == FindingKind::Broken)
        );
        let alone_path = PathKey::new("alone/y.md").expect("a path key");
        let by_path = judging.selected(LinkSelection::Path(&alone_path));
        assert_eq!(
            by_path
                .iter()
                .filter_map(|finding| finding.ordinal)
                .collect::<BTreeSet<u64>>(),
            BTreeSet::from([1]),
            "{order:?}: {by_path:?}"
        );
    }

    // Chunked judgment resolves each key once across chunks.
    let mut documents: Vec<DocumentFacts> = (0..7)
        .map(|at| derived(&format!("m/{at}/hub.md"), "hub\n"))
        .collect();
    documents.extend((0..10).map(|at| {
        derived(
            &format!("h/{at}.md"),
            &body_of(&["[[hub]]", "[p](../m/0/hub#Nope)"]),
        )
    }));
    let mut judging = Judging::new("health-chunks", Sensitive, &documents);
    let holders: Vec<_> = (0..10).map(|at| path(&format!("h/{at}.md"))).collect();
    let (first, second) = holders.split_at(5);

    let request = judging.request();
    let mut summaries = KeySummaries::default();
    let judge = |chunk: &[norn_store::DocumentPath], summaries: &mut KeySummaries| {
        let before = request.read_steps();
        let findings = request
            .judge_selected_links(LinkSelection::Documents(chunk), summaries, &declared())
            .expect("judging a chunk");
        (findings, request.read_steps() - before)
    };
    let (mut chunked, _) = judge(first, &mut summaries);
    assert_eq!(summaries.keys_resolved(), 2);
    let (findings, warm) = judge(second, &mut summaries);
    chunked.extend(findings);
    assert_eq!(summaries.keys_resolved(), 2);

    let mut own = KeySummaries::default();
    let (alone, cold) = judge(second, &mut own);
    assert_eq!(own.keys_resolved(), 2);
    assert_eq!(alone, chunked[10..]);
    assert!(
        warm < cold,
        "reused summaries read as much: {warm} >= {cold}"
    );

    let (whole, _) = judging.judged(&holders.iter().map(|at| at.as_str()).collect::<Vec<_>>());
    assert_eq!(chunked, whole);
    assert_eq!(chunked.len(), 20);
}

// ---- the work bar ----

/// A store holding `links` documents `h/NNN.md` that each link `[[hub]]`, and
/// `multiplicity` documents `m/NNN/hub.md` the link names.
fn hub(links: usize, multiplicity: usize) -> Judging {
    let mut documents: Vec<DocumentFacts> = (0..multiplicity)
        .map(|at| derived(&format!("m/{at:03}/hub.md"), "hub\n"))
        .collect();
    documents.extend((0..links).map(|at| derived(&format!("h/{at:03}.md"), "[[hub]]\n")));
    Judging::new(
        &format!("health-work-{links}-{multiplicity}"),
        Sensitive,
        &documents,
    )
}

/// **A judgment's work adds its links and their candidates; it never
/// multiplies them.**
#[test]
fn judgment_work_is_links_plus_candidates() {
    let mut steps = BTreeMap::new();
    for links in [20, 120] {
        for multiplicity in [2, 60] {
            let mut judging = hub(links, multiplicity);
            let holders: Vec<String> = (0..links).map(|at| format!("h/{at:03}.md")).collect();
            let holders: Vec<&str> = holders.iter().map(String::as_str).collect();
            let (findings, taken) = judging.judged(&holders);
            assert_eq!(findings.len(), links, "({links}, {multiplicity})");
            assert!(
                findings.iter().all(|finding| {
                    finding.kind == FindingKind::Ambiguous
                        && finding.candidates_total == multiplicity as u64
                }),
                "({links}, {multiplicity})"
            );
            steps.insert((links, multiplicity), taken as i64);
        }
    }
    let more_links_among = |multiplicity| steps[&(120, multiplicity)] - steps[&(20, multiplicity)];
    let more_candidates_under = |links| steps[&(links, 60)] - steps[&(links, 2)];
    assert!(
        more_links_among(2) > 0 && more_candidates_under(20) > 0,
        "the grid does not move the work: {steps:?}"
    );
    assert_eq!(
        more_links_among(60),
        more_links_among(2),
        "extra links cost more where the stem names more documents: {steps:?}"
    );
    assert_eq!(more_candidates_under(120), more_candidates_under(20));
}

/// The most steps a key naming one document may add to a judgment's resolution.
const STEPS_PER_RESOLVED_KEY: u64 = 70;

/// **A distinct key costs its resolution a small constant.**
#[test]
fn a_distinct_key_costs_its_resolution_a_constant() {
    const LINKS: usize = 120;
    let judged = |distinct: bool| {
        let mut documents: Vec<DocumentFacts> = (0..LINKS)
            .map(|at| derived(&format!("t/t{at:04}.md"), "t\n"))
            .collect();
        documents.extend((0..LINKS).map(|at| {
            let target = if distinct { at } else { 0 };
            derived(&format!("h/{at:04}.md"), &format!("[[t{target:04}]]\n"))
        }));
        let mut judging = Judging::new(&format!("health-keys-{distinct}"), Sensitive, &documents);
        let holders: Vec<String> = (0..LINKS).map(|at| format!("h/{at:04}.md")).collect();
        let holders: Vec<&str> = holders.iter().map(String::as_str).collect();
        let (findings, steps) = judging.judged(&holders);
        assert_eq!(findings, Vec::new(), "every link names its one document");
        steps
    };
    let (shared, distinct) = (judged(false), judged(true));
    let keys = LINKS as u64 - 1;
    let per_key = distinct.saturating_sub(shared) / keys;
    assert!(
        per_key <= STEPS_PER_RESOLVED_KEY,
        "each of {keys} keys naming one document took {per_key} steps to resolve, more than \
         {STEPS_PER_RESOLVED_KEY}: one key {shared} steps, {LINKS} keys {distinct}"
    );
}

// ---- the plan bars ----

/// The statements the judgment runs, each of which the bar below judges.
pub(crate) const LINK_HEALTH: [ExplainedStatement<'static>; 16] = [
    ExplainedStatement::LinkHealthLinks,
    ExplainedStatement::LinkHealthClassLinks,
    ExplainedStatement::LinkHealthPathLinks,
    ExplainedStatement::LinkHealthAnchoredLinks,
    ExplainedStatement::LinkHealthTargetTypedLinks,
    ExplainedStatement::LinkHealthEveryTargetTypedLink,
    ExplainedStatement::LinkHealthTargetTypes,
    ExplainedStatement::LinkHealthHeads,
    ExplainedStatement::LinkHealthTotals,
    ExplainedStatement::LinkHealthSuffixes,
    ExplainedStatement::LinkHealthAnchors,
    ExplainedStatement::LinkHealthWrittenLinks,
    ExplainedStatement::LinkHealthClassFindings,
    ExplainedStatement::LinkHealthFoundLinks,
    ExplainedStatement::LinkHealthDiscard,
    ExplainedStatement::LinkHealthOccupied,
];

fn plan(emitted: norn_store::EmittedPlan) -> QueryPlan {
    QueryPlan::new(
        emitted.sql,
        emitted
            .steps
            .into_iter()
            .map(|step| PlanRow::new(step.id, step.parent, step.detail))
            .collect(),
    )
}

/// One seek a statement is judged by: the alias it reads a table under, the
/// index — or the row id — it reads that table through, and the constraint
/// the search carries.
struct Seek {
    alias: &'static str,
    access: Access<'static>,
    constraint: String,
}

fn seek(alias: &'static str, access: Access<'static>, constraint: &str) -> Seek {
    Seek {
        alias,
        access,
        constraint: constraint.to_string(),
    }
}

/// The seeks each judgment statement is held to under `order`.
fn seeks(statement: ExplainedStatement<'_>, order: StoredPathOrder) -> Vec<Seek> {
    let (admitted_index, key, path_index, link_index, suffix_index, link_key) = match order {
        Sensitive | Folding => (
            "documents_admitted_suffix_key",
            "suffix_key",
            "documents_path_key",
            "link_keys_key",
            "link_keys_suffix_key",
            "key",
        ),
    };
    let range = format!("(admitting_segments=? AND {key}>? AND {key}<?)");
    let reached = |driver: Vec<Seek>| {
        driver
            .into_iter()
            .chain([
                seek("l", Access::RowId, "(rowid=?)"),
                seek("d", Access::RowId, "(rowid=?)"),
                seek("k", Access::Index("link_keys_link"), "(link=?)"),
                seek("t", Access::PrimaryKey, "(link=? AND key=?)"),
            ])
            .collect()
    };
    match statement {
        ExplainedStatement::LinkHealthLinks => vec![
            seek("d", Access::Index("documents_path"), "(path=?)"),
            seek("l", Access::Index("links_document_ordinal"), "(document=?)"),
            seek("k", Access::Index("link_keys_link"), "(link=?)"),
            seek("t", Access::PrimaryKey, "(link=? AND key=?)"),
        ],
        ExplainedStatement::LinkHealthClassLinks => reached(vec![seek(
            "s",
            Access::Index(suffix_index),
            &format!("(({link_key},document,link)>(?,?,?) AND {link_key}<?)"),
        )]),
        ExplainedStatement::LinkHealthPathLinks => reached(vec![seek(
            "s",
            Access::Index(link_index),
            &format!("({link_key}=? AND (document,link)>(?,?))"),
        )]),
        ExplainedStatement::LinkHealthAnchoredLinks => reached(vec![seek(
            "s",
            Access::Index("link_anchor_keys_value"),
            "(kind=? AND value=? AND key=? AND link>?)",
        )]),
        ExplainedStatement::LinkHealthTargetTypedLinks => reached(vec![seek(
            "s",
            Access::Index("link_target_types_key"),
            "(key=? AND link>?)",
        )]),
        ExplainedStatement::LinkHealthEveryTargetTypedLink => reached(vec![
            seek(
                "s",
                Access::Index("link_target_types_key"),
                "((key,link)>(?,?))",
            ),
            seek("earlier", Access::PrimaryKey, "(link=? AND key<?)"),
        ]),
        ExplainedStatement::LinkHealthTargetTypes => vec![
            seek("d", Access::RowId, "(rowid=?)"),
            seek(
                "p",
                Access::PrimaryKey,
                "(document=? AND key=? AND ordinal=?)",
            ),
            seek(
                "v",
                Access::PrimaryKey,
                "(document=? AND key=? AND ordinal=?)",
            ),
        ],
        ExplainedStatement::LinkHealthWrittenLinks => reached(vec![
            seek(
                "dw",
                Access::Index("documents_change_feed"),
                "(generation=? AND path>?)",
            ),
            seek(
                "lw",
                Access::Index("links_document_ordinal"),
                "(document=? AND ordinal>?)",
            ),
        ]),
        ExplainedStatement::LinkHealthClassFindings => vec![
            seek(
                "s",
                Access::Index("finding_classes_class_key"),
                "((class_key,finding)>(?,?) AND class_key<?)",
            ),
            seek("f", Access::RowId, "(rowid=?)"),
            seek("d", Access::Index("documents_path"), "(path=?)"),
            seek(
                "l",
                Access::Index("links_document_ordinal"),
                "(document=? AND ordinal=?)",
            ),
        ],
        ExplainedStatement::LinkHealthFoundLinks => vec![
            seek("l", Access::RowId, "(rowid=?)"),
            seek("d", Access::RowId, "(rowid=?)"),
            seek("k", Access::Index("link_keys_link"), "(link=?)"),
            seek("t", Access::PrimaryKey, "(link=? AND key=?)"),
        ],
        ExplainedStatement::LinkHealthDiscard => vec![seek("findings", Access::RowId, "(rowid=?)")],
        ExplainedStatement::LinkHealthOccupied => vec![
            seek(
                "sc",
                Access::Index(suffix_index),
                &format!("({link_key}>? AND {link_key}<?)"),
            ),
            seek(
                "fc",
                Access::Index("finding_classes_class_key"),
                "(class_key>? AND class_key<?)",
            ),
            seek("sp", Access::Index(link_index), &format!("({link_key}=?)")),
        ],
        ExplainedStatement::LinkHealthHeads => vec![
            seek(
                "dl",
                Access::Index(admitted_index),
                &format!("(admitting_segments=? AND {key}>? AND {key}<?)"),
            ),
            seek("da", Access::RowId, "(rowid=?)"),
            seek("dc", Access::RowId, "(rowid=?)"),
            seek("dp", Access::Index(path_index), "(path_key=?)"),
        ],
        ExplainedStatement::LinkHealthTotals => vec![
            seek("dl", Access::Index(admitted_index), &range),
            seek(
                "de",
                Access::Index("documents_suffix_key"),
                "(suffix_key=?)",
            ),
            seek("dp", Access::Index(path_index), "(path_key=?)"),
        ],
        ExplainedStatement::LinkHealthSuffixes => vec![
            seek("dl", Access::Index(admitted_index), &range),
            seek(
                "de",
                Access::Index("documents_suffix_key"),
                "(suffix_key=?)",
            ),
        ],
        ExplainedStatement::LinkHealthAnchors => vec![
            seek("l", Access::RowId, "(rowid=?)"),
            seek(
                "hr",
                Access::Index("headings_document_reading"),
                "(document=? AND reading=?)",
            ),
            seek(
                "hs",
                Access::Index("headings_document_slug"),
                "(document=? AND slug=?)",
            ),
            seek(
                "hb",
                Access::Index("blocks_document_block_id"),
                "(document=? AND block_id=?)",
            ),
        ],
        other => panic!("{other:?} is no judgment statement"),
    }
}

/// Judge `statement`'s plan on `store`: nothing read end to end, and each
/// seek it is held to present on every step that reads its alias.
fn judge(store: &mut Store, statement: ExplainedStatement<'_>, order: StoredPathOrder) {
    let read = plan(
        store
            .begin_request()
            .emitted_plan(statement)
            .expect("a query plan"),
    );
    read.assert_no_full_scan();
    let sorted = match statement {
        ExplainedStatement::LinkHealthSuffixes => Some("USE TEMP B-TREE FOR ORDER BY"),
        ExplainedStatement::LinkHealthWrittenLinks => {
            Some("USE TEMP B-TREE FOR LAST TERM OF ORDER BY")
        }
        _ => None,
    };
    if let Some(sorted) = sorted {
        let sorts: Vec<&str> = read
            .rows()
            .iter()
            .map(|row| row.detail.as_str())
            .filter(|detail| detail.contains("TEMP B-TREE"))
            .collect();
        assert_eq!(
            sorts,
            vec![
                sorted;
                if matches!(statement, ExplainedStatement::LinkHealthSuffixes) {
                    4
                } else {
                    1
                }
            ],
            "{statement:?} under {order:?}: {:?}",
            read.rows()
        );
    } else {
        read.assert_no_temp_btree();
    }
    let paged = matches!(
        statement,
        ExplainedStatement::LinkHealthClassLinks
            | ExplainedStatement::LinkHealthPathLinks
            | ExplainedStatement::LinkHealthAnchoredLinks
            | ExplainedStatement::LinkHealthTargetTypedLinks
            | ExplainedStatement::LinkHealthEveryTargetTypedLink
            | ExplainedStatement::LinkHealthWrittenLinks
    );
    let details: Vec<&str> = read.rows().iter().map(|row| row.detail.as_str()).collect();
    assert!(
        !details
            .iter()
            .any(|detail| detail.starts_with("MATERIALIZE"))
            && details.contains(&"CO-ROUTINE p") == paged,
        "{statement:?} under {order:?}: {details:?}"
    );
    for Seek {
        alias,
        access,
        constraint,
    } in seeks(statement, order)
    {
        let steps: Vec<&PlanRow> = read
            .rows()
            .iter()
            .filter(|row| row.searches() == Some(alias) || row.scans() == Some(alias))
            .collect();
        assert!(
            !steps.is_empty()
                && steps.iter().all(|row| {
                    row.searches() == Some(alias)
                        && row.access() == Some(access)
                        && row.constraint() == Some(constraint.as_str())
                }),
            "{statement:?} under {order:?}: `{alias}` is not a seek through {access:?} on \
             {constraint}: {:?}\nemitted SQL: {}",
            read.rows(),
            read.sql()
        );
    }
}

/// Link-health judgment uses indexed comparison-key seeks on every root, seeks
/// each candidate kind once in heads, and fails when any required index is dropped.
#[test]
fn the_link_health_judgment_seeks_every_row_it_reads() {
    for order in [Sensitive, Folding] {
        let scratch = Scratch::new(&format!("health-plans-{order:?}"));
        let mut store = scratch.open_under(order);
        for statement in LINK_HEALTH {
            judge(&mut store, statement, order);
        }

        // Heads seek each candidate kind (documents, vault_files) exactly once.
        let heads = plan(
            store
                .begin_request()
                .emitted_plan(ExplainedStatement::LinkHealthHeads)
                .expect("a query plan"),
        );
        for (alias, index) in [
            ("dl", "documents_admitted_suffix_key"),
            ("fl", "vault_files_admitted_suffix_key"),
        ] {
            let count = heads
                .rows()
                .iter()
                .filter(|row| {
                    row.searches() == Some(alias) && row.access() == Some(Access::Index(index))
                })
                .count();
            assert_eq!(count, 1, "{order:?}: {index}: {:?}", heads.rows());
        }
    }

    // Group required indexes across statements so each unique index is dropped
    // once on a fresh store (alternating Sensitive/Folding) and every dependent
    // statement's plan bar is verified to fail.
    let mut by_index: BTreeMap<&'static str, Vec<ExplainedStatement<'static>>> = BTreeMap::new();
    for statement in LINK_HEALTH {
        for Seek { access, .. } in seeks(statement, Sensitive) {
            if let Access::Index(index) = access {
                let list = by_index.entry(index).or_default();
                if !list.contains(&statement) {
                    list.push(statement);
                }
            }
        }
    }
    for (slot, (index, statements)) in by_index.into_iter().enumerate() {
        let order = if slot.is_multiple_of(2) {
            Sensitive
        } else {
            Folding
        };
        let scratch = Scratch::new(&format!("health-plans-{order:?}-drop-{index}"));
        let mut store = scratch.open_under(order);
        induced_failure::execute_out_of_band(&mut store, &format!("DROP INDEX {index}"))
            .unwrap_or_else(|problem| panic!("dropping {index}: {problem}"));
        for statement in statements {
            failure_of(
                &format!("{statement:?} under {order:?} without {index}"),
                || judge(&mut store, statement, order),
            );
        }
    }
}

pub(crate) fn directory_mark(at: &str) -> FindingFacts {
    let mut finding = crate::common::unread_block(at);
    finding.kind = FindingKind::UnreadableDirectory;
    finding.message = format!("`{at}` could not be listed; what stands beneath it is unknown");
    finding
}

/// **Directory marks refuse extra keys, suppress broken-link findings and mark
/// links NotJudged in a segment-aligned case-folded range, and run zero probes
/// when no mark exists.**
#[test]
fn directory_marks_gate_broken_links_segment_aligned_and_probe_free_when_absent() {
    let mut vault = Judging::new(
        "directory-marks-gating",
        Sensitive,
        &[
            derived("ref_probe.md", "[x](/locked/gone.md)\n"),
            derived(
                "ref_seg.md",
                "[inside](/locked/gone.md) [beside](/lockedx/gone.md) [file](/locked.md) [suffix](locked/gone.md)\n",
            ),
        ],
    );

    // Keying a directory mark beyond its subject is refused.
    let mut keyed = directory_mark("locked");
    keyed
        .path_keys
        .insert(PathKey::new("locked/x.md").expect("a path key"));
    assert_eq!(
        vault.store.begin_request().record_finding(&keyed),
        Err(StoreError::KeySpace {
            what: "an unreadable-directory finding keyed beyond its subject"
        })
    );

    // With no mark: broken link is judged, and find_plans runs zero DirectoryMarks probes.
    assert_eq!(vault.judged(&["ref_probe.md"]).0.len(), 1);
    let params = FindParams::new(self::vault())
        .with_predicates([Predicate::path("ref_probe.md")])
        .with_columns([Column::links()]);
    let snapshot = vault.snapshot();
    let before = snapshot.counters().statements_executed();
    let plain = snapshot.find_plans(&params, &declared()).unwrap();
    assert_eq!(
        snapshot.counters().statements_executed() - before,
        plain.len() as u64
    );
    assert!(!plain.iter().any(|plan| matches!(
        plan.statement,
        norn_store::ReadStatement::Resolution(norn_store::ResolutionStatement::DirectoryMarks)
    )));
    drop(snapshot);

    // File a case-varied mark: broken path link beneath it is suppressed & NotJudged,
    // while sibling prefixes, exact file name, and suffix links remain Broken.
    vault
        .request()
        .record_finding(&directory_mark("Locked"))
        .unwrap();
    assert!(vault.judged(&["ref_probe.md"]).0.is_empty());
    assert!(
        vault
            .store
            .begin_request()
            .stored_findings(&path("ref_probe.md"))
            .unwrap()
            .is_empty()
    );
    let findings = vault.judged(&["ref_seg.md"]).0;
    assert_eq!(
        findings
            .iter()
            .map(|finding| finding.target.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["/lockedx/gone.md", "/locked.md", "locked/gone.md"]
    );
    assert_eq!(
        vault
            .selected(LinkSelection::Beneath(
                &norn_store::DirectoryPrefix::new("LOCKED").unwrap()
            ))
            .len(),
        0
    );

    let links = vault.links("ref_seg.md");
    assert_eq!(links[0].health(), LinkHealth::NotJudged);
    assert_eq!(links[0].targets.as_ref().expect("known targets").total(), 0);
    assert_eq!(links[3].health(), LinkHealth::Broken);

    // With a mark present, find_plans runs exactly one DirectoryMarks probe for `ref_probe.md`.
    let snapshot = vault.snapshot();
    let before = snapshot.counters().statements_executed();
    let marked = snapshot.find_plans(&params, &declared()).unwrap();
    assert_eq!(
        snapshot.counters().statements_executed() - before,
        marked.len() as u64
    );
    assert_eq!(marked.len(), plain.len() + 1);
    assert_eq!(
        marked
            .iter()
            .filter(|plan| matches!(
                plan.statement,
                norn_store::ReadStatement::Resolution(
                    norn_store::ResolutionStatement::DirectoryMarks
                )
            ))
            .count(),
        1
    );
}

/// **Filing, ending, and every deletion door of a directory mark re-judges
/// only links beneath the mark in the same transaction.**
#[test]
fn filing_ending_and_deleting_directory_marks_rejudges_only_their_range() {
    let mut vault = Judging::new(
        "directory-mark-lifecycle",
        Sensitive,
        &[derived(
            "ref.md",
            "[a](/locked/a.md) [b](/locked/b.md) [outside](/open/gone.md)\n",
        )],
    );
    let mut request = vault.store.begin_request();
    request.record_finding(&directory_mark("locked")).unwrap();
    assert_eq!(request.counters().links_redecided(), 2);
    let findings = request.stored_findings(&path("ref.md")).unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].target.as_deref(), Some("/open/gone.md"));

    request
        .discard_findings_about(
            &path("locked"),
            norn_store::DiscardScope::Kinds(&[FindingKind::UnreadableDirectory]),
        )
        .unwrap();
    let after_end = request.stored_findings(&path("ref.md")).unwrap();
    assert_eq!(after_end.len(), 3);
    assert!(after_end.iter().all(|f| f.kind == "link/broken"));
    assert_eq!(request.counters().links_redecided(), 4);
    drop(request);

    for door in ["replace", "upsert", "death", "unreadable", "pin"] {
        let mut vault = Judging::new(
            &format!("directory-delete-door-{door}"),
            Sensitive,
            &[derived("ref.md", "[x](/locked/gone.md)\n")],
        );
        let mut request = vault.store.begin_request();
        request.record_finding(&directory_mark("locked")).unwrap();
        match door {
            "replace" => {
                let mut finding = crate::common::unread_block("locked");
                finding.kind = FindingKind::BodyBytesNotUtf8;
                request
                    .apply_increment(
                        IncrementProvenance::Derived,
                        [],
                        &[norn_store::DerivedFinding {
                            facts: finding,
                            replaces: Some(norn_store::DiscardScope::Kinds(&[
                                FindingKind::UnreadableDirectory,
                            ])),
                            bytes_hash: None,
                        }],
                        &declared(),
                    )
                    .unwrap();
            }
            "pin" => {
                request.pin_vault_schema(b"changed", "changed").unwrap();
            }
            _ => {
                let change = match door {
                    "upsert" => Change::Upsert(derived("locked", "readable\n")),
                    "death" => Change::Death {
                        path: path("locked"),
                        provenance: norn_store::Provenance::WatcherRemoval,
                    },
                    "unreadable" => Change::Unreadable {
                        path: path("locked"),
                    },
                    _ => unreachable!(),
                };
                request
                    .apply_increment(IncrementProvenance::Derived, [change], &[], &declared())
                    .unwrap();
            }
        }
        let findings = request.stored_findings(&path("ref.md")).unwrap();
        assert_eq!(findings.len(), 1, "{door}");
        assert_eq!(findings[0].kind, "link/broken", "{door}");
    }
}
