//! Links: what each link a document holds names at the read, the documents
//! holding a link to one document, and the plan and work bars those reads are
//! judged by.
//!
//! A link row carries the documents its target resolves to now and the health
//! that gives it, on a find's links column and a get's links page alike. Both
//! families read a target by its form: an unprefixed one is a
//! suffix address read through the one resolver, its exact vault path first;
//! `./` and `../` are paths from the holder's folder and `/` from the vault
//! root. A link is judged by resolving it first, and one addressed elsewhere
//! is not judged. A `links_to` part matches the documents holding a link that
//! resolves to exactly the one document its own target names.

use std::sync::Arc;

use norn_store::{
    CANDIDATE_HEAD, Change, ContentModel, DocumentFacts, DocumentPath, FindStatement,
    IncrementProvenance, LinkFact, LinkFamily, ReadFilter, ReadStatement, Snapshot, SnapshotReader,
    Store, StoredPathOrder, SuffixKey, Validation, induced_failure,
};
use norn_testkit::explain::{Access, PlanRow, QueryPlan};
use norn_wire::{
    CollectionPage, CollectionSelector, Column, CountParams, Cursor, FindParams, GetParams,
    GetReport, LinkHealth, LinkRow, Pattern, Predicate, ResolutionTarget, Unsatisfied,
    ValidateParams, VaultAddress, VaultName,
};

use crate::common::known;
use crate::common::{
    DOCUMENT_PAYLOAD, Scratch, document, heading_anchor, planned_get_work, reads_of, span,
    violation,
};
use crate::find::{failure_of, is_page, rows_of};

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

// ---- fixtures ----

/// The fingerprint the suite's schema is pinned under.
const SCHEMA: &str = "links-schema";

/// The statements a read of what targets name runs, which the find census
/// holds this suite's resolution bar to.
pub(crate) const LINK_READS: [FindStatement; 4] = [
    FindStatement::ClassHead,
    FindStatement::ClassTotal,
    FindStatement::CandidateSuffixes,
    FindStatement::LinkTargets,
];

/// The declaration, keeping nothing out of any class.
fn bare() -> ContentModel {
    ContentModel::under(SCHEMA)
}

/// The declaration the fixture is read under: `archive/**` kept out of every
/// class a target that does not name it opens.
fn declared() -> ContentModel {
    bare().declare_ambiguity_ignore(Pattern::parse("archive/**").expect("a glob"))
}

fn link(
    family: LinkFamily,
    protocol: Option<&str>,
    target: &str,
    anchor: Option<&str>,
) -> LinkFact {
    LinkFact {
        field: None,
        family,
        embed: false,
        protocol: protocol.map(str::to_string),
        target: target.to_string(),
        title: None,
        anchor: anchor.and_then(heading_anchor),
        span: Some(span(1, 1, 0)),
    }
}

fn wikilink(target: &str) -> LinkFact {
    link(LinkFamily::Wikilink, None, target, None)
}

fn markdown(target: &str) -> LinkFact {
    link(LinkFamily::Markdown, None, target, None)
}

/// A document at `at` holding `links`.
fn holding(at: &str, links: Vec<LinkFact>) -> DocumentFacts {
    let mut facts = document(at, &format!("hash-{at}"), "a body\n");
    facts.links = links;
    facts
}

/// The links `src/a.md` holds, in order, beside what each names on a root
/// that tells spellings apart, under [`declared`].
fn source_links() -> Vec<LinkFact> {
    vec![
        wikilink("glossary"),
        wikilink("dup"),
        wikilink("missing"),
        link(LinkFamily::Wikilink, None, "glossary", Some("Heading")),
        wikilink("notes/dup"),
        markdown("../x/y.md"),
        markdown("../x/my%20note.md"),
        markdown("../../escape.md"),
        markdown("../x/z"),
        link(LinkFamily::Markdown, Some("https"), "example.com", None),
        wikilink("picture.png"),
        markdown("./a.md"),
        wikilink("report.md"),
        link(LinkFamily::Wikilink, None, "", Some("Heading")),
        link(LinkFamily::Markdown, None, "", Some("frag")),
    ]
}

/// The fixture's documents.
fn documents() -> Vec<DocumentFacts> {
    vec![
        holding("notes/glossary.md", Vec::new()),
        holding("archive/glossary.md", Vec::new()),
        holding("notes/dup.md", Vec::new()),
        holding("other/dup.md", Vec::new()),
        holding("x/y.md", Vec::new()),
        holding("x/my note.md", Vec::new()),
        holding("r/report.md", Vec::new()),
        holding("r/report.md.md", Vec::new()),
        holding("src/a.md", source_links()),
        holding(
            "src/b.md",
            vec![wikilink("glossary"), wikilink("notes/dup")],
        ),
        holding("src/c.md", vec![markdown("../notes/glossary.md")]),
        holding(
            "src/d.md",
            vec![wikilink("GLOSSARY"), markdown("../NOTES/Glossary.md")],
        ),
    ]
}

/// A store over a root proven to have one case behaviour, its schema pinned,
/// holding `documents`, and a read handle over it.
struct Linked {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

impl Linked {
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
                IncrementProvenance::Derived,
                documents.iter().cloned().map(Change::Upsert),
                &[],
                declared,
            )
            .expect("deriving under the reading's declaration");
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Linked {
            _scratch: scratch,
            store,
            reader,
        }
    }

    /// The fixture, and `bulk` more documents under `bulk/` that link
    /// nowhere the fixture's documents are.
    fn new(label: &str, order: StoredPathOrder, bulk: usize) -> Self {
        let mut all = documents();
        all.extend((0..bulk).map(|at| {
            holding(
                &format!("bulk/{at:04}.md"),
                vec![wikilink(&format!("bulk/{:04}", (at + 1) % bulk.max(1)))],
            )
        }));
        Self::holding(label, order, &all)
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    fn find_under(&self, params: &FindParams, declared: &ContentModel) -> norn_store::Found {
        self.snapshot()
            .find(params, declared)
            .unwrap_or_else(|refusal| panic!("a find of {params:?}: {refusal}"))
    }

    fn find(&self, params: &FindParams) -> norn_store::Found {
        self.find_under(params, &declared())
    }

    fn plans(&self, params: &FindParams) -> Vec<norn_store::FindPlan> {
        self.snapshot()
            .find_plans(params, &declared())
            .unwrap_or_else(|refusal| panic!("the plans of {params:?}: {refusal}"))
    }

    /// The links the document at `at` holds, as a find's links column carries
    /// them, under `declared`.
    fn links_under(&self, at: &str, declared: &ContentModel) -> Vec<LinkRow> {
        let found = self.find_under(
            &request()
                .with_predicates([Predicate::path(at)])
                .with_columns([Column::links()]),
            declared,
        );
        let [row] = &found.rows[..] else {
            panic!("`{at}` is not one row: {:?}", found.rows);
        };
        let links = known(row.links.as_ref().expect("the links column")).clone();
        assert_eq!(links.total, links.items.len() as u64);
        links.items
    }

    fn links(&self, at: &str) -> Vec<LinkRow> {
        self.links_under(at, &declared())
    }

    /// The paths of the documents holding a link to `target`, and the parts
    /// the find reported.
    fn linking_to(&self, target: &str) -> (Vec<String>, Vec<Unsatisfied>) {
        let found =
            self.find(&request().with_predicates([Predicate::links_to(resolution(target))]));
        (paths(&found), found.unsatisfied)
    }

    fn backlinks(&self, target: &str) -> Vec<String> {
        let (paths, unsatisfied) = self.linking_to(target);
        assert_eq!(unsatisfied, Vec::new(), "`{target}`");
        paths
    }

    fn drop_index(&mut self, index: &str) {
        induced_failure::execute_out_of_band(&mut self.store, &format!("DROP INDEX {index}"))
            .unwrap_or_else(|problem| panic!("dropping {index}: {problem}"));
    }
}

fn address() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

fn request() -> FindParams {
    FindParams::new(address())
}

fn resolution(text: &str) -> ResolutionTarget {
    ResolutionTarget::new(text).expect("a target")
}

fn paths(found: &norn_store::Found) -> Vec<String> {
    found
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

/// A link row's health and the paths its head names.
fn reading(row: &LinkRow) -> (LinkHealth, Vec<String>, u64) {
    (
        row.health(),
        row.targets
            .as_ref()
            .expect("known targets")
            .candidates()
            .iter()
            .map(|candidate| candidate.path.as_str().to_string())
            .collect(),
        row.targets.as_ref().expect("known targets").total(),
    )
}

fn names(health: LinkHealth, paths: &[&str]) -> (LinkHealth, Vec<String>, u64) {
    (
        health,
        paths.iter().map(|path| path.to_string()).collect(),
        paths.len() as u64,
    )
}

// ---- where a target is read from ----

/// **The form chooses where a target is read from, alike in both families.**
#[test]
fn both_families_read_a_target_from_where_its_form_says() {
    use LinkHealth::{Ambiguous, Broken, Healthy};
    let targets = [
        "x/t/x.md",
        "a/b/x.md",
        "else/t.md",
        "x/sources/choice.md",
        "other/choice.md",
        "x/targets/p.md",
        "x/sources/targets/p.md",
    ];
    let cases: [(&str, LinkHealth, &[&str]); 12] = [
        ("./choice", Healthy, &["x/sources/choice.md"]),
        ("./choice.md", Healthy, &["x/sources/choice.md"]),
        ("../t/x", Healthy, &["x/t/x.md"]),
        ("../sources/./../t/x.md", Healthy, &["x/t/x.md"]),
        ("/a/b/x", Healthy, &["a/b/x.md"]),
        ("../../..", Broken, &[]),
        ("t.md", Healthy, &["else/t.md"]),
        ("t", Healthy, &["else/t.md"]),
        (
            "choice.md",
            Ambiguous,
            &["other/choice.md", "x/sources/choice.md"],
        ),
        (
            "targets/p.md",
            Ambiguous,
            &["x/sources/targets/p.md", "x/targets/p.md"],
        ),
        ("./targets/p.md", Healthy, &["x/sources/targets/p.md"]),
        ("../targets/p", Healthy, &["x/targets/p.md"]),
    ];
    for order in [Sensitive, Folding] {
        let mut documents: Vec<_> = targets.iter().map(|at| holding(at, vec![])).collect();
        for (holder, family) in [
            ("x/sources/holder-w.md", LinkFamily::Wikilink),
            ("x/sources/holder-m.md", LinkFamily::Markdown),
        ] {
            documents.push(holding(
                holder,
                cases
                    .iter()
                    .map(|(target, ..)| link(family, None, target, None))
                    .collect(),
            ));
        }
        let linked = Linked::holding(&format!("links-forms-{order:?}"), order, &documents);
        for holder in ["x/sources/holder-w.md", "x/sources/holder-m.md"] {
            let rows = linked.links(holder);
            for (row, (target, health, paths)) in rows.iter().zip(&cases) {
                assert_eq!(
                    reading(row),
                    names(*health, paths),
                    "{order:?} `{holder}` `{target}`"
                );
            }
        }
        assert_eq!(
            linked.backlinks("/x/t/x"),
            ["x/sources/holder-m.md", "x/sources/holder-w.md"],
            "{order:?}"
        );
    }
}

/// **Markdown segment-by-segment percent-decoding, literal `%` without two hex
/// digits, wikilink non-decoding, and exact-vault-path precedence in both families.**
#[test]
fn markdown_decoding_and_exact_vault_paths() {
    use LinkHealth::{Broken, Healthy};
    for order in [Sensitive, Folding] {
        let linked = Linked::holding(
            &format!("links-decode-exact-{order:?}"),
            order,
            &[
                holding("t/space name.md", vec![]),
                holding("t/percent%name.md", vec![]),
                holding("a/b.md", vec![]),
                holding("else/t.md", vec![]),
                holding("a/100%+1.md", vec![]),
                holding("a/s/t/exact.md", vec![]),
                holding("shadow/a/s/t/exact.md", vec![]),
                holding("archive/twin.md", vec![]),
                holding("notes/twin.md", vec![]),
                holding("archive/x.md", vec![]),
                holding("deep/archive/x.md", vec![]),
                holding(
                    "sources/h.md",
                    vec![
                        markdown("../t/space%20name.md"),
                        markdown("../t/space name.md"),
                        markdown("../t/percent%25name.md"),
                        link(LinkFamily::Markdown, None, "t.md?x=1", Some("h")),
                        markdown("a%2Fb.md"),
                        wikilink("space%20name"),
                        wikilink("t/space name"),
                    ],
                ),
                holding("a/src.md", vec![markdown("100%+1.md")]),
                holding(
                    "h_exact.md",
                    vec![
                        wikilink("a/s/t/exact"),
                        markdown("a/s/t/exact.md"),
                        wikilink("twin"),
                        markdown("twin"),
                        wikilink("archive/twin"),
                        wikilink("archive/x"),
                        markdown("archive/x.md"),
                    ],
                ),
            ],
        );

        let rows = linked.links("sources/h.md");
        for (at, health, paths) in [
            (0, Healthy, &["t/space name.md"][..]),
            (1, Healthy, &["t/space name.md"]),
            (2, Healthy, &["t/percent%name.md"]),
            (3, Healthy, &["else/t.md"]),
            (4, Broken, &[]),
            (5, Broken, &[]),
            (6, Healthy, &["t/space name.md"]),
        ] {
            assert_eq!(reading(&rows[at]), names(health, paths), "{order:?} {at}");
        }
        assert_eq!(
            reading(&linked.links("a/src.md")[0]),
            names(Healthy, &["a/100%+1.md"]),
            "{order:?}"
        );

        let exact_rows = linked.links("h_exact.md");
        for (row, path) in exact_rows.iter().zip([
            "a/s/t/exact.md",
            "a/s/t/exact.md",
            "notes/twin.md",
            "notes/twin.md",
            "archive/twin.md",
            "archive/x.md",
            "archive/x.md",
        ]) {
            assert_eq!(
                reading(row),
                names(Healthy, &[path]),
                "{order:?} `{}`",
                row.target
            );
            assert_eq!(
                linked.backlinks(&format!("/{path}")),
                ["h_exact.md"],
                "{order:?} {path}"
            );
        }
        assert_eq!(
            linked.backlinks("/shadow/a/s/t/exact"),
            Vec::<String>::new()
        );

        let literal = Linked::holding(
            &format!("links-literal-percent-{order:?}"),
            order,
            &[
                holding("space%20name.md", vec![]),
                holding("space name.md", vec![]),
                holding("h.md", vec![wikilink("space%20name")]),
            ],
        );
        assert_eq!(
            reading(&literal.links("h.md")[0]),
            names(Healthy, &["space%20name.md"]),
            "{order:?}"
        );
    }
}

// ---- what a link names ----

/// **Wikilinks, Markdown paths, unjudged vs. broken vault files, case folding
/// across both families, and get collection paging.**
#[test]
fn wikilinks_markdown_unjudged_case_and_get_paging() {
    for order in [Sensitive, Folding] {
        let linked = Linked::new(&format!("links-core-{order:?}"), order, 0);
        let links = linked.links("src/a.md");
        assert_eq!(links.len(), source_links().len());

        // Wikilinks: healthy, ambiguous with disambiguating suffixes, broken, anchor, `.md` twins.
        assert_eq!(
            reading(&links[0]),
            names(LinkHealth::Healthy, &["notes/glossary.md"]),
            "{order:?}"
        );
        assert_eq!(
            reading(&links[1]),
            names(LinkHealth::Ambiguous, &["notes/dup.md", "other/dup.md"]),
            "{order:?}"
        );
        assert_eq!(
            links[1]
                .targets
                .as_ref()
                .expect("known targets")
                .candidates()
                .iter()
                .map(|candidate| candidate.suffix.as_str())
                .collect::<Vec<_>>(),
            ["notes/dup", "other/dup"]
        );
        assert_eq!(reading(&links[2]), names(LinkHealth::Broken, &[]));
        assert_eq!(
            reading(&links[3]),
            names(LinkHealth::Healthy, &["notes/glossary.md"])
        );
        assert_eq!(links[3].anchor, Some(norn_wire::Anchor::heading("Heading")));
        assert_eq!(
            reading(&links[4]),
            names(LinkHealth::Healthy, &["notes/dup.md"])
        );
        assert_eq!(
            reading(&links[12]),
            names(LinkHealth::Ambiguous, &["r/report.md.md", "r/report.md"])
        );

        // Markdown path forms and self-links.
        assert_eq!(reading(&links[5]), names(LinkHealth::Healthy, &["x/y.md"]));
        assert_eq!(
            reading(&links[6]),
            names(LinkHealth::Healthy, &["x/my note.md"])
        );
        assert_eq!(reading(&links[7]), names(LinkHealth::Broken, &[]));
        assert_eq!(reading(&links[8]), names(LinkHealth::Broken, &[]));
        for at in [11, 13, 14] {
            assert_eq!(
                reading(&links[at]),
                names(LinkHealth::Healthy, &["src/a.md"]),
                "{order:?} link {at}"
            );
        }
        assert_eq!(
            reading(&linked.links("src/c.md")[0]),
            names(LinkHealth::Healthy, &["notes/glossary.md"])
        );

        // External protocol is NotJudged; absent vault file is Broken.
        assert_eq!(reading(&links[9]), names(LinkHealth::NotJudged, &[]));
        assert_eq!(reading(&links[10]), names(LinkHealth::Broken, &[]));

        // Both families compare case variants under one comparison key.
        for row in linked.links("src/d.md") {
            assert_eq!(
                reading(&row),
                names(LinkHealth::Healthy, &["notes/glossary.md"]),
                "{order:?} {row:?}"
            );
        }
        let upper = Linked::holding(
            &format!("links-case-upper-{order:?}"),
            order,
            &[
                holding("Notes/Glossary.md", Vec::new()),
                holding("src/e.md", vec![markdown("../notes/glossary.md")]),
            ],
        );
        assert_eq!(
            reading(&upper.links("src/e.md")[0]),
            names(LinkHealth::Healthy, &["Notes/Glossary.md"]),
            "{order:?}"
        );

        // Get pages a document's links identically to find's links column.
        if order == Sensitive {
            for limit in 1..=3u32 {
                let mut drained: Vec<LinkRow> = Vec::new();
                let mut after: Option<Cursor> = None;
                loop {
                    let mut params = GetParams::new(address(), resolution("src/a"))
                        .with_collection(CollectionSelector::Links)
                        .with_limit(limit);
                    if let Some(cursor) = after.take() {
                        params = params.with_after(cursor);
                    }
                    let gotten = linked
                        .snapshot()
                        .get(&params, &declared(), &NoText)
                        .unwrap_or_else(|refusal| panic!("a links page: {refusal}"));
                    let GetReport::Collection {
                        page: CollectionPage::Links { page, .. },
                        ..
                    } = gotten.report
                    else {
                        panic!("a get answered {:?}, not a links page", gotten.report);
                    };
                    let page = known(&page).clone();
                    assert!(page.rows.len() <= limit as usize);
                    drained.extend(page.rows);
                    match page.next {
                        Some(cursor) => after = Some(cursor),
                        None => break,
                    }
                }
                assert_eq!(drained, links, "at {limit}");
            }
        }
    }
}

/// A vault whose `x/src.md` holds a link of every address shape, beside the
/// documents they may name.
fn addressed() -> Vec<DocumentFacts> {
    vec![
        holding("v1.2.md", Vec::new()),
        holding("diagram.png.md", Vec::new()),
        holding("notes/glossary.md", Vec::new()),
        holding("x/y.md", Vec::new()),
        holding("x/a/b.md", Vec::new()),
        holding("x/q.md", Vec::new()),
        holding(
            "x/src.md",
            vec![
                wikilink("v1.2"),
                wikilink("photo.png"),
                wikilink("diagram.png"),
                link(
                    LinkFamily::Wikilink,
                    Some("vault"),
                    "notes/glossary.md",
                    None,
                ),
                link(LinkFamily::Markdown, Some("vault"), "x/y.md", None),
                markdown("mailto:someone@example.com"),
                markdown("tel:+1-555-0100"),
                markdown("a%2Fb.md"),
                markdown("a/b.md"),
                markdown("q.md?x=1"),
                markdown("/x/y.md"),
            ],
        ),
    ]
}

/// **A link is judged by resolving it first, and its address is read
/// protocol first and form second**, on either root.
#[test]
fn a_link_is_judged_by_resolving_it_first() {
    for order in [Sensitive, Folding] {
        let linked = Linked::holding(&format!("links-addressed-{order:?}"), order, &addressed());
        let links = linked.links("x/src.md");
        for (at, expected) in [
            (0, names(LinkHealth::Healthy, &["v1.2.md"])),
            (1, names(LinkHealth::Broken, &[])),
            (2, names(LinkHealth::Healthy, &["diagram.png.md"])),
            (3, names(LinkHealth::Healthy, &["notes/glossary.md"])),
            (4, names(LinkHealth::Healthy, &["x/y.md"])),
            (5, names(LinkHealth::NotJudged, &[])),
            (6, names(LinkHealth::NotJudged, &[])),
            (7, names(LinkHealth::Broken, &[])),
            (8, names(LinkHealth::Healthy, &["x/a/b.md"])),
            (9, names(LinkHealth::Healthy, &["x/q.md"])),
            (10, names(LinkHealth::Healthy, &["x/y.md"])),
        ] {
            assert_eq!(
                reading(&links[at]),
                expected,
                "{order:?} link {at}, `{}`",
                links[at].target
            );
        }
        for target in [
            "v1.2",
            "diagram.png",
            "notes/glossary",
            "x/a/b",
            "x/q",
            "x/y",
        ] {
            assert_eq!(
                linked.backlinks(target),
                ["x/src.md"],
                "{order:?} `{target}`"
            );
        }
    }
}

/// A `vault://` link of `family` to `target`.
fn vault(family: LinkFamily, target: &str) -> LinkFact {
    link(family, Some("vault"), target, None)
}

/// A vault whose `h/` documents each hold one `vault://` link, beside the
/// documents they may name.
fn rooted() -> Vec<DocumentFacts> {
    use LinkFamily::{Markdown, Wikilink};
    let mut all = vec![
        holding("Notes.md", Vec::new()),
        holding("v1.md", Vec::new()),
        holding("sub/Deep.md", Vec::new()),
        holding("my note.md", Vec::new()),
    ];
    all.extend(
        [
            ("h/w-notes.md", Wikilink, "Notes"),
            ("h/w-notes-md.md", Wikilink, "Notes.md"),
            ("h/w-v12.md", Wikilink, "v1.2"),
            ("h/w-deep.md", Wikilink, "Deep"),
            ("h/w-encoded.md", Wikilink, "my%20note"),
            ("h/w-query.md", Wikilink, "Notes?x"),
            ("h/w-lower.md", Wikilink, "notes"),
            ("h/m-notes.md", Markdown, "Notes"),
            ("h/m-notes-md.md", Markdown, "Notes.md"),
            ("h/m-encoded.md", Markdown, "my%20note.md"),
            ("h/m-query.md", Markdown, "Notes.md?x=1"),
            ("h/m-lower.md", Markdown, "notes.md"),
            ("h/w-v1-md.md", Wikilink, "v1.md"),
        ]
        .into_iter()
        .map(|(at, family, target)| holding(at, vec![vault(family, target)])),
    );
    all.push(holding("h/s-v1-md.md", vec![wikilink("v1.md")]));
    all
}

/// **A `vault://` link is a root path in both families, allows optional `.md`,
/// and when ambiguous with a `.md.md` twin is a backlink of neither.**
#[test]
fn vault_links_and_optional_md_extension() {
    for order in [Sensitive, Folding] {
        let linked = Linked::holding(&format!("links-rooted-{order:?}"), order, &rooted());
        let folded = names(LinkHealth::Healthy, &["Notes.md"]);
        for (at, expected) in [
            ("h/w-notes.md", names(LinkHealth::Healthy, &["Notes.md"])),
            ("h/w-notes-md.md", names(LinkHealth::Healthy, &["Notes.md"])),
            ("h/w-v12.md", names(LinkHealth::Broken, &[])),
            ("h/w-deep.md", names(LinkHealth::Broken, &[])),
            ("h/w-encoded.md", names(LinkHealth::Broken, &[])),
            ("h/w-query.md", names(LinkHealth::Broken, &[])),
            ("h/w-lower.md", folded.clone()),
            ("h/m-notes.md", names(LinkHealth::Healthy, &["Notes.md"])),
            ("h/m-notes-md.md", names(LinkHealth::Healthy, &["Notes.md"])),
            (
                "h/m-encoded.md",
                names(LinkHealth::Healthy, &["my note.md"]),
            ),
            ("h/m-query.md", names(LinkHealth::Healthy, &["Notes.md"])),
            ("h/m-lower.md", folded.clone()),
            ("h/w-v1-md.md", names(LinkHealth::Healthy, &["v1.md"])),
            ("h/s-v1-md.md", names(LinkHealth::Healthy, &["v1.md"])),
        ] {
            assert_eq!(reading(&linked.links(at)[0]), expected, "{order:?} `{at}`");
        }
        let mut notes = vec![
            "h/m-lower.md",
            "h/m-notes-md.md",
            "h/m-notes.md",
            "h/m-query.md",
            "h/w-lower.md",
            "h/w-notes-md.md",
            "h/w-notes.md",
        ];
        notes.sort_unstable();
        assert_eq!(linked.backlinks("Notes"), notes, "{order:?}");
        assert_eq!(
            linked.backlinks("v1"),
            ["h/s-v1-md.md", "h/w-v1-md.md"],
            "{order:?}"
        );
        assert_eq!(linked.backlinks("my note"), ["h/m-encoded.md"], "{order:?}");
        assert_eq!(
            linked.backlinks("sub/Deep"),
            Vec::<String>::new(),
            "{order:?}"
        );

        // Rooted `.md` naming both `.md` and `.md.md` is ambiguous and a backlink of neither.
        let amb = Linked::holding(
            &format!("links-rooted-ambiguous-{order:?}"),
            order,
            &[
                holding("Notes.md", Vec::new()),
                holding("Notes.md.md", Vec::new()),
                holding("h/a.md", vec![vault(LinkFamily::Wikilink, "Notes.md")]),
                holding("h/b.md", vec![vault(LinkFamily::Markdown, "Notes.md")]),
            ],
        );
        for at in ["h/a.md", "h/b.md"] {
            assert_eq!(
                reading(&amb.links(at)[0]),
                names(LinkHealth::Ambiguous, &["Notes.md", "Notes.md.md"]),
                "{order:?} `{at}`"
            );
        }
        assert_eq!(amb.backlinks("Notes"), Vec::<String>::new(), "{order:?}");
        assert_eq!(
            amb.backlinks("Notes.md.md"),
            Vec::<String>::new(),
            "{order:?}"
        );
    }
}

/// **An ignored place stays out of a link's resolution and `links_to` unless
/// named; an exact path link is not narrowed by any ignore glob.**
#[test]
fn an_ignored_place_stays_out_of_a_links_resolution() {
    for order in [Sensitive, Folding] {
        let linked = Linked::new(&format!("links-ignored-{order:?}"), order, 0);
        assert_eq!(
            reading(&linked.links_under("src/b.md", &declared())[0]),
            names(LinkHealth::Healthy, &["notes/glossary.md"])
        );
        let unignored = Linked::holding_under("links-unignored", order, &documents(), &bare());
        assert_eq!(
            reading(&unignored.links_under("src/b.md", &bare())[0]),
            names(
                LinkHealth::Ambiguous,
                &["archive/glossary.md", "notes/glossary.md"]
            )
        );
        // Under bare(), `[[glossary]]` is ambiguous so only path links remain backlinks.
        let found = unignored.find_under(
            &request().with_predicates([Predicate::links_to(resolution("notes/glossary"))]),
            &bare(),
        );
        assert_eq!(paths(&found), ["src/c.md", "src/d.md"]);
        let found = unignored.find_under(
            &request().with_predicates([Predicate::links_to(resolution("archive/glossary"))]),
            &bare(),
        );
        assert_eq!(paths(&found), Vec::<String>::new());
        assert_eq!(found.unsatisfied, Vec::new());

        let archived = bare().declare_ambiguity_ignore(Pattern::parse("x/**").expect("a glob"));
        let path_linked =
            Linked::holding_under("links-ignored-path", order, &documents(), &archived);
        assert_eq!(
            reading(&path_linked.links_under("src/a.md", &archived)[5]),
            names(LinkHealth::Healthy, &["x/y.md"])
        );
    }
}

/// A get's document reader, which a links page never reads.
struct NoText;

impl norn_store::DocumentText for NoText {
    fn section(
        &self,
        _: &[norn_store::HeadingFact],
        _: &str,
        _: usize,
        _: &str,
    ) -> Option<norn_store::SectionAt> {
        None
    }

    fn sections(
        &self,
        _: &[norn_store::HeadingFact],
        _: &str,
        _: usize,
        _: &[String],
    ) -> Vec<norn_store::NamedSection> {
        unreachable!("a get of a whole record cuts no section")
    }

    fn blocks(&self, _: &str, _: usize, _: &[u64]) -> Vec<std::ops::Range<usize>> {
        Vec::new()
    }
}

// ---- which documents link to one ----

/// **`links_to` matches unique backlinks, reports ambiguous/unknown targets in
/// band, drains across page sizes, and narrows `count` and `validate`.**
#[test]
fn links_to_matching_reporting_draining_count_and_validate() {
    for order in [Sensitive, Folding] {
        let mut linked = Linked::new(&format!("links-to-all-{order:?}"), order, 0);
        let glossary = vec!["src/a.md", "src/b.md", "src/c.md", "src/d.md"];
        assert_eq!(linked.backlinks("glossary"), glossary, "{order:?}");
        assert_eq!(linked.backlinks("notes/glossary#Heading"), glossary);
        assert_eq!(linked.backlinks("notes/dup"), ["src/a.md", "src/b.md"]);
        assert_eq!(linked.backlinks("other/dup"), Vec::<String>::new());
        assert_eq!(linked.backlinks("x/y"), ["src/a.md"]);
        assert_eq!(linked.backlinks("my note"), ["src/a.md"]);
        assert_eq!(linked.backlinks("src/a"), ["src/a.md"]);
        assert_eq!(linked.backlinks("r/report"), Vec::<String>::new());
        assert_eq!(linked.backlinks("report.md.md"), Vec::<String>::new());
        assert_eq!(linked.backlinks("archive/glossary"), Vec::<String>::new());

        // Drain backlinks at limits 1, 2, 3.
        for limit in 1..=3u32 {
            let mut drained: Vec<String> = Vec::new();
            let mut params = request()
                .with_predicates([Predicate::links_to(resolution("glossary"))])
                .with_limit(limit);
            loop {
                let found = linked.find(&params);
                assert!(found.rows.len() <= limit as usize);
                drained.extend(paths(&found));
                match found.next {
                    Some(cursor) => params = params.with_after(cursor),
                    None => break,
                }
            }
            assert_eq!(drained, glossary, "{order:?} at {limit}");
        }

        if order == Sensitive {
            // Ambiguous / unknown / escaping targets reported in band.
            let (found_paths, unsatisfied) = linked.linking_to("dup");
            assert_eq!(found_paths, Vec::<String>::new());
            let [
                Unsatisfied::LinksToAmbiguous {
                    target, candidates, ..
                },
            ] = unsatisfied.as_slice()
            else {
                panic!("an ambiguous target reported {unsatisfied:?}");
            };
            assert_eq!(target, &resolution("dup"));
            assert_eq!(candidates.total(), 2);
            assert_eq!(
                candidates
                    .candidates()
                    .iter()
                    .map(|candidate| candidate.suffix.as_str())
                    .collect::<Vec<_>>(),
                ["notes/dup", "other/dup"]
            );
            let (found_paths, unsatisfied) = linked.linking_to("missing");
            assert_eq!(found_paths, Vec::<String>::new());
            assert_eq!(
                unsatisfied,
                vec![Unsatisfied::links_to_unknown(resolution("missing"))]
            );
            let (_, unsatisfied) = linked.linking_to("../escape");
            assert_eq!(
                unsatisfied,
                vec![Unsatisfied::links_to_unknown(resolution("../escape"))]
            );

            // Count and validate narrow by `links_to`.
            let part = Predicate::links_to(resolution("glossary"));
            let counted = linked
                .snapshot()
                .count(
                    &CountParams::new(address()).with_predicates([part.clone()]),
                    &declared(),
                )
                .expect("a count");
            assert_eq!(counted.tallies.len(), 1);
            assert_eq!(counted.tallies[0].count, 4);
            let reported = linked
                .snapshot()
                .count(
                    &CountParams::new(address())
                        .with_predicates([Predicate::links_to(resolution("dup"))]),
                    &declared(),
                )
                .expect("a count");
            assert_eq!(reported.tallies[0].count, 0);
            assert!(matches!(
                reported.unsatisfied.as_slice(),
                [Unsatisfied::LinksToAmbiguous { .. }]
            ));

            for at in ["src/b.md", "x/y.md"] {
                linked
                    .store
                    .begin_request()
                    .record_finding(&violation(at))
                    .expect("recording a finding");
            }
            let validated = linked
                .snapshot()
                .validate(
                    &ValidateParams::new(address())
                        .with_predicates([part])
                        .with_kinds([norn_wire::FindingKind::BodyBytesNotUtf8]),
                    &declared(),
                )
                .expect("a validate");
            let Validation::Findings { rows, .. } = validated.answer else {
                panic!("a validate answered a summary");
            };
            assert_eq!(
                rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(),
                ["src/b.md"]
            );
        }
    }
}

/// **A links-to part keeps a link only where the named document is in the
/// link's class and no other document is**, each bound of that class read as
/// a resolution reads it, on either root.
#[test]
fn links_to_keeps_a_link_whose_class_holds_the_named_document_alone() {
    for order in [Sensitive, Folding] {
        let archived = Linked::holding(
            &format!("links-to-admitted-{order:?}"),
            order,
            &[
                holding("archive/glossary.md", Vec::new()),
                holding("src/a.md", vec![wikilink("glossary")]),
                holding("src/b.md", vec![wikilink("archive/glossary")]),
            ],
        );
        assert_eq!(
            archived.backlinks("archive/glossary"),
            ["src/b.md"],
            "{order:?}"
        );
        let beside = Linked::holding(
            &format!("links-to-upper-{order:?}"),
            order,
            &[
                holding("n/foo.md", Vec::new()),
                holding("foo0.md", Vec::new()),
                holding("src/a.md", vec![wikilink("foo")]),
            ],
        );
        assert_eq!(beside.backlinks("n/foo"), ["src/a.md"], "{order:?}");
        let ambiguous = Linked::holding(
            &format!("links-to-lower-{order:?}"),
            order,
            &[
                holding("glossary.md", Vec::new()),
                holding("notes/glossary.md", Vec::new()),
                holding("src/a.md", vec![wikilink("glossary")]),
            ],
        );
        assert_eq!(
            ambiguous.backlinks("notes/glossary"),
            Vec::<String>::new(),
            "{order:?}"
        );
    }
}

// ---- the plan bars ----

/// The plan the store reported for one statement, in the harness's shape.
fn plan(emitted: &norn_store::FindPlan) -> QueryPlan {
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

/// Every plan `plans` holds for `statement`.
fn plans_of(plans: &[norn_store::FindPlan], statement: FindStatement) -> Vec<QueryPlan> {
    let matching: Vec<QueryPlan> = plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Find(statement))
        .map(plan)
        .collect();
    assert!(
        !matching.is_empty(),
        "the find runs no {statement:?}: {:?}",
        plans.iter().map(|plan| plan.statement).collect::<Vec<_>>()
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

/// Judge a read of what a page's links name.
fn judge_link_targets(plan: &QueryPlan, class_index: &str, key: &str, path_index: &str) {
    plan.assert_no_full_scan();
    for alias in ["lk", "lr"] {
        let keys = rows_of(plan, alias);
        keys.assert_searches_through("link_keys", Access::Index("link_keys_link"));
        keys.assert_search_constraint("link_keys", "(link=?)");
    }
    let class = rows_of(plan, "dl");
    class.assert_searches_through("documents", Access::Index(class_index));
    class.assert_search_constraint(
        "documents",
        &format!("(admitting_segments=? AND {key}>? AND {key}<?)"),
    );
    let at = rows_of(plan, "dp");
    at.assert_searches_through("documents", Access::Index(path_index));
    at.assert_search_constraint("documents", "(path_key=?)");
}

/// A vault whose `src/many.md` links to a target naming seven documents and
/// to a path at which seven case spellings stand, so every head a link's
/// resolution reads fills and is counted.
fn crowded(label: &str, order: StoredPathOrder) -> Linked {
    let mut all: Vec<DocumentFacts> = (1..=7)
        .map(|at| holding(&format!("d{at}/glossary.md"), Vec::new()))
        .collect();
    all.extend(
        [
            "p/Q.md", "p/q.md", "P/q.md", "P/Q.md", "p/Q.MD", "P/q.MD", "p/q.MD",
        ]
        .iter()
        .map(|at| holding(at, Vec::new())),
    );
    all.push(holding(
        "src/many.md",
        vec![wikilink("glossary"), markdown("../p/q.md")],
    ));
    Linked::holding(label, order, &all)
}

/// **Target reads seek the class or path each names (failing when any index is
/// dropped) and cut each link's candidate head inside the statement across find
/// and get.**
#[test]
fn target_read_plans_and_head_cut_bounds() {
    let (class_index, key, path_index) = (
        "documents_admitted_suffix_key",
        "suffix_key",
        "documents_path_key",
    );
    let params = request()
        .with_predicates([Predicate::path("src/many.md")])
        .with_columns([Column::links()]);

    for order in [Sensitive, Folding] {
        let linked = crowded(&format!("links-resolution-plan-{order:?}"), order);
        let plans = linked.plans(&params);
        let [targets] = &plans_of(&plans, FindStatement::LinkTargets)[..] else {
            panic!("a page's links are not read by one statement: {plans:?}");
        };
        judge_link_targets(targets, class_index, key, path_index);
        let [suffixes] = &plans_of(&plans, FindStatement::CandidateSuffixes)[..] else {
            panic!("a page's candidates are not named by one statement: {plans:?}");
        };
        judge_class(suffixes, class_index, key);

        let walked = rewritten(targets, |detail| {
            if detail.starts_with("SEARCH dl ") {
                "SCAN dl".to_string()
            } else {
                detail.to_string()
            }
        });
        failure_of("a class read end to end", || {
            judge_link_targets(&walked, class_index, key, path_index)
        });

        // A links-to part's target is read by the class statements.
        let linking =
            linked.plans(&request().with_predicates([Predicate::links_to(resolution("glossary"))]));
        for statement in [
            FindStatement::ClassHead,
            FindStatement::ClassTotal,
            FindStatement::CandidateSuffixes,
        ] {
            for plan in plans_of(&linking, statement) {
                judge_class(&plan, class_index, key);
            }
        }

        // Candidate heads are cut inside the statement across find, get links page, and get record.
        let found = linked.find(&params);
        let [row] = &found.rows[..] else {
            panic!("`src/many.md` is not one row: {:?}", found.rows);
        };
        let links = &known(row.links.as_ref().expect("the links column")).items;
        let glossary = links
            .iter()
            .find(|link| link.target == "glossary")
            .expect("the glossary link");
        assert_eq!(
            (
                glossary
                    .targets
                    .as_ref()
                    .expect("known targets")
                    .candidates()
                    .len(),
                glossary.targets.as_ref().expect("known targets").total()
            ),
            (CANDIDATE_HEAD, 7),
            "{order:?}"
        );
        let carried: u64 = links
            .iter()
            .map(|link| {
                link.targets
                    .as_ref()
                    .expect("known targets")
                    .candidates()
                    .len() as u64
            })
            .sum();
        let ceiling = (links.len() * CANDIDATE_HEAD) as u64;
        let getting = GetParams::new(address(), resolution("src/many"));
        let page = getting
            .clone()
            .with_collection(CollectionSelector::Links)
            .with_limit(10);
        let record = getting.with_columns([Column::links()]);
        let mut read_by = vec![(found.work.link_candidates_read, "a find's links column")];
        for (get_params, reader) in [(page, "a get's links page"), (record, "a get's record")] {
            let gotten = linked
                .snapshot()
                .get(&get_params, &declared(), &NoText)
                .unwrap_or_else(|refusal| panic!("{reader}: {refusal}"));
            let get_plans = linked
                .snapshot()
                .get_plans(&get_params, &declared(), &NoText)
                .unwrap_or_else(|refusal| panic!("the plans of {reader}: {refusal}"));
            assert_eq!(
                planned_get_work(&get_plans),
                gotten.work,
                "the plans of {reader} under {order:?} sum to its work"
            );
            read_by.push((gotten.work.link_candidates_read, reader));
        }
        for (read, reader) in read_by {
            assert!(read <= ceiling, "{reader} under {order:?}");
            assert_eq!(read, carried, "{reader} under {order:?}");
        }
    }

    // Negative controls: each required index dropped on its own fresh fixture fails the bar.
    for (slot, index) in ["link_keys_link", class_index, path_index]
        .into_iter()
        .enumerate()
    {
        let order = if slot.is_multiple_of(2) {
            Sensitive
        } else {
            Folding
        };
        let mut probe = crowded(
            &format!("links-resolution-plan-{order:?}-without-{index}"),
            order,
        );
        probe.drop_index(index);
        let unindexed = probe.plans(&params);
        failure_of(&format!("{index} dropped"), || {
            judge_link_targets(
                &plans_of(&unindexed, FindStatement::LinkTargets)[0],
                class_index,
                key,
                path_index,
            )
        });
    }
}

/// Judge a links-to part's rows in a page's plan.
fn judge_links_to(
    page: &QueryPlan,
    key_index: &str,
    key: &str,
    suffix_index: &str,
    path_index: &str,
) {
    page.assert_no_full_scan();
    let seek = rows_of(page, "lk");
    seek.assert_searches_through("link_keys", Access::Index(key_index));
    seek.assert_search_constraint("link_keys", &format!("({key}=?)"));
    for alias in ["lo", "lp"] {
        let own = rows_of(page, alias);
        own.assert_searches_through("link_keys", Access::Index("link_keys_link"));
        own.assert_search_constraint("link_keys", "(link=?)");
    }
    let reached = rows_of(page, "dl");
    reached.assert_searches_through("documents", Access::Index(suffix_index));
    reached.assert_search_constraint(
        "documents",
        "(admitting_segments=? AND suffix_key>? AND suffix_key<?)",
    );
    let at = rows_of(page, "dp");
    at.assert_searches_through("documents", Access::Index(path_index));
    at.assert_search_constraint("documents", "(path_key=?)");
}

/// **Backlinks seek normalized link keys, confirm candidates by indexed seeks,
/// and never read document payload columns.**
#[test]
fn a_links_to_part_seeks_the_link_index_and_never_reads_payload() {
    let (key_index, key, suffix_index, path_index) = (
        "link_keys_key",
        "key",
        "documents_admitted_suffix_key",
        "documents_path_key",
    );
    for order in [Sensitive, Folding] {
        let mut linked = Linked::new(&format!("links-to-plan-{order:?}"), order, 0);

        // No link read reads a document's payload (body/frontmatter).
        let with_links = linked.plans(
            &request()
                .with_predicates([Predicate::links_to(resolution("glossary"))])
                .with_columns([Column::links()]),
        );
        assert!(
            with_links
                .iter()
                .any(|plan| plan.statement == ReadStatement::Find(FindStatement::LinkTargets))
        );
        for emitted in &with_links {
            reads_of(&emitted.plan).assert_reads_none_of(DOCUMENT_PAYLOAD);
        }
        let body = linked.plans(&request().with_columns([Column::body()]));
        let hydrate = body
            .iter()
            .find(|plan| plan.statement == ReadStatement::Find(FindStatement::HydrateDocuments))
            .expect("a hydration");
        failure_of("a body read", || {
            reads_of(&hydrate.plan).assert_reads_none_of(DOCUMENT_PAYLOAD)
        });

        let params = request().with_predicates([Predicate::links_to(resolution("glossary"))]);
        let page_of = |linked: &Linked| {
            let plans = linked.plans(&params);
            let page = plans
                .iter()
                .find(|plan| {
                    plan.filters == [ReadFilter::LinksTo(SuffixKey::Comparison)]
                        && is_page(plan.statement)
                })
                .expect("the page statement");
            plan(page)
        };
        let page = page_of(&linked);
        judge_links_to(&page, key_index, key, suffix_index, path_index);
        assert!(
            !page
                .rows()
                .iter()
                .any(|row| row.detail.contains(" links ") || row.detail.ends_with(" links")),
            "a links-to part read `links`: {:?}",
            page.rows()
        );
        for index in [key_index, "link_keys_link", suffix_index, path_index] {
            linked.drop_index(index);
            let unindexed = page_of(&linked);
            failure_of(&format!("{index} dropped"), || {
                judge_links_to(&unindexed, key_index, key, suffix_index, path_index)
            });
        }
    }
}

// ---- the work bars ----

/// A vault of eight target documents `t/t0.md` to `t/t7.md`, a document
/// holding `few` links to them and one holding `many`, and eight `r/` rows each
/// holding one link of every shape.
fn linking(label: &str, few: usize, many: usize) -> Linked {
    let to = |count: usize| {
        (0..count)
            .map(|at| wikilink(&format!("t{}", at % 8)))
            .collect::<Vec<LinkFact>>()
    };
    let mut all: Vec<DocumentFacts> = (0..8)
        .map(|at| holding(&format!("t/t{at}.md"), Vec::new()))
        .collect();
    all.push(holding("dup/one/d.md", Vec::new()));
    all.push(holding("dup/two/d.md", Vec::new()));
    all.push(holding("h/few.md", to(few)));
    all.push(holding("h/many.md", to(many)));
    all.extend((0..8).map(|at| {
        holding(
            &format!("r/{at}.md"),
            vec![
                wikilink(&format!("t{at}")),
                wikilink("d"),
                wikilink("missing"),
                markdown(&format!("../t/t{at}.md")),
                link(LinkFamily::Markdown, Some("https"), "example.com", None),
            ],
        )
    }));
    Linked::holding(label, Sensitive, &all)
}

/// **`links_to` work follows backlinks rather than vault size, and a page's
/// links cost a fixed number of statements across rows, links, get pages, and
/// vault sizes.**
#[test]
fn links_to_and_links_column_work_is_independent_of_vault_size() {
    let small = Linked::new("links-work-small", Sensitive, 20);
    let large = Linked::new("links-work-large", Sensitive, 140);

    let backlink_work = |linked: &Linked, target: &str| {
        let found =
            linked.find(&request().with_predicates([Predicate::links_to(resolution(target))]));
        (
            found.work.statements,
            found.work.page_vm_steps,
            found.work.page_sorts,
            found.work.page_full_scan_steps,
        )
    };
    for target in ["glossary", "notes/dup", "x/y", "dup", "missing"] {
        assert_eq!(
            backlink_work(&small, target),
            backlink_work(&large, target),
            "{target}"
        );
    }
    assert!(backlink_work(&small, "glossary").1 > backlink_work(&small, "x/y").1);
    assert_eq!(backlink_work(&small, "glossary").3, 0);

    let column_work = |linked: &Linked, at: &str| {
        let params = request()
            .with_predicates([Predicate::path(at)])
            .with_columns([Column::links()]);
        let found = linked.find(&params);
        (found.work.statements, found.work.nested_rows.links)
    };
    for at in ["src/a.md", "src/b.md", "src/c.md"] {
        assert_eq!(column_work(&small, at), column_work(&large, at), "{at}");
    }

    let linked = linking("links-column-statements", 2, 40);
    let column = |predicate: Predicate| {
        let params = request()
            .with_predicates([predicate])
            .with_columns([Column::links()]);
        let found = linked.find(&params);
        (found.work.statements, found.work.nested_rows.links)
    };
    let (few, few_rows) = column(Predicate::path("h/few.md"));
    let (many, many_rows) = column(Predicate::path("h/many.md"));
    assert_eq!((few_rows, many_rows), (2, 40));
    assert_eq!(few, many, "statements grew with the links a row holds");
    let (one, one_rows) = column(Predicate::path("r/0*"));
    let (eight, eight_rows) = column(Predicate::path("r/*"));
    assert_eq!((one_rows, eight_rows), (5, 40));
    assert_eq!(one, eight, "statements grew with the rows a page holds");

    let page = |limit: u32| {
        let gotten = linked
            .snapshot()
            .get(
                &GetParams::new(address(), resolution("h/many"))
                    .with_collection(CollectionSelector::Links)
                    .with_limit(limit),
                &declared(),
                &NoText,
            )
            .unwrap_or_else(|refusal| panic!("a links page: {refusal}"));
        let GetReport::Collection {
            page: CollectionPage::Links { page, .. },
            ..
        } = &gotten.report
        else {
            panic!("a get answered {:?}, not a links page", gotten.report);
        };
        (known(page).rows.len(), gotten.work.statements)
    };
    let (one_link, at_one) = page(1);
    let (forty_links, at_forty) = page(40);
    assert_eq!((one_link, forty_links), (1, 40));
    assert_eq!(at_one, at_forty, "a get's statements grew with its page");
}

// ---- vault files ----

/// **Vault-file birth and death re-judge links in the same changeset, and
/// optional `.md` keeps documents distinct from a name-only vault file.**
#[test]
fn vault_file_lifecycle_and_optional_md_separation() {
    for order in [Sensitive, Folding] {
        let mut linked = Linked::holding_under(
            &format!("vault-file-lifecycle-{order:?}"),
            order,
            &[
                holding(
                    "src.md",
                    vec![wikilink("photo.png"), markdown("/photo.png")],
                ),
                holding("opt.md", vec![wikilink("opt.png"), wikilink("opt.png.md")]),
            ],
            &bare(),
        );
        let read = |linked: &Linked, at: &str| linked.links_under(at, &bare());
        assert!(
            read(&linked, "src.md")
                .iter()
                .all(|link| link.health() == LinkHealth::Broken)
        );
        let photo = DocumentPath::new("photo.png").expect("a vault file path");
        let opt = DocumentPath::new("opt.png").expect("a vault file path");
        linked
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    Change::FileBirth {
                        path: photo.clone(),
                    },
                    Change::FileBirth { path: opt },
                ],
                &[],
                &bare(),
            )
            .expect("a file birth");
        for link in read(&linked, "src.md") {
            assert_eq!(reading(&link), names(LinkHealth::Healthy, &["photo.png"]));
        }
        assert_eq!(linked.backlinks("photo.png"), ["src.md"]);
        let opt_links = read(&linked, "opt.md");
        assert_eq!(
            reading(&opt_links[0]),
            names(LinkHealth::Healthy, &["opt.png"])
        );
        assert_eq!(reading(&opt_links[1]), names(LinkHealth::Broken, &[]));
        assert_eq!(
            linked
                .store
                .begin_request()
                .stored_findings(&DocumentPath::new("opt.md").unwrap())
                .unwrap()
                .into_iter()
                .map(|finding| (finding.kind, finding.ordinal))
                .collect::<Vec<_>>(),
            [("link/broken".into(), Some(1))]
        );

        linked
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::FileDeath {
                    path: photo.clone(),
                }],
                &[],
                &bare(),
            )
            .expect("the sole target dies");
        assert!(
            read(&linked, "src.md")
                .iter()
                .all(|link| link.health() == LinkHealth::Broken)
        );

        linked
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::FileBirth {
                    path: photo.clone(),
                }],
                &[],
                &bare(),
            )
            .expect("the target returns");
        linked
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    Change::Upsert(holding("photo.png.md", Vec::new())),
                    Change::Upsert(holding("opt.png.md", Vec::new())),
                ],
                &[],
                &bare(),
            )
            .expect("documents sharing the files' classes");
        assert_eq!(
            reading(&read(&linked, "src.md")[0]),
            names(LinkHealth::Ambiguous, &["photo.png", "photo.png.md"])
        );
        assert!(
            linked.backlinks("photo.png.md").is_empty(),
            "an ambiguous link is no unique backlink"
        );
        let opt_links = read(&linked, "opt.md");
        assert_eq!(
            reading(&opt_links[0]),
            names(LinkHealth::Ambiguous, &["opt.png", "opt.png.md"])
        );
        assert_eq!(
            reading(&opt_links[1]),
            names(LinkHealth::Healthy, &["opt.png.md"])
        );
        let opt_findings = linked
            .store
            .begin_request()
            .stored_findings(&DocumentPath::new("opt.md").unwrap())
            .unwrap();
        assert_eq!(
            opt_findings
                .iter()
                .map(|f| (f.kind.as_str(), f.ordinal))
                .collect::<Vec<_>>(),
            [("link/ambiguous", Some(0))]
        );

        linked
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::FileDeath { path: photo }],
                &[],
                &bare(),
            )
            .expect("a file death");
        let links = read(&linked, "src.md");
        assert_eq!(
            reading(&links[0]),
            names(LinkHealth::Healthy, &["photo.png.md"])
        );
        assert_eq!(
            reading(&links[1]),
            names(LinkHealth::Healthy, &["photo.png.md"])
        );
    }
}

/// **Vault files resolve by path, keep anchors healthy without document
/// payloads, obey ambiguity-ignore globs, and match contextual lowercasing.**
#[test]
fn vault_file_paths_ignore_and_contextual_lowercasing() {
    let mut block = wikilink("photo.png");
    block.anchor = Some(norn_store::LinkAnchor::Block {
        id: "absent".into(),
    });
    let mut image = markdown("gone.png");
    image.embed = true;
    let mut linked = Linked::holding_under(
        "vault-file-paths",
        Sensitive,
        &[
            holding("deep/photo.png.md", Vec::new()),
            holding(
                "src.md",
                vec![
                    wikilink("v1.2"),
                    image,
                    link(LinkFamily::Wikilink, None, "photo.png", Some("Absent")),
                    markdown("/photo.png"),
                    markdown("./photo.png"),
                    block,
                ],
            ),
        ],
        &bare(),
    );
    linked
        .store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [
                "photo.png",
                "deep/photo.png",
                "LICENSE",
                ".gitignore",
                ".secret.png",
            ]
            .map(|at| Change::FileBirth {
                path: DocumentPath::new(at).expect("a path"),
            }),
            &[],
            &bare(),
        )
        .expect("name-only files");
    let links = linked.links_under("src.md", &bare());
    assert_eq!(reading(&links[0]), names(LinkHealth::Broken, &[]));
    assert_eq!(reading(&links[1]), names(LinkHealth::Broken, &[]));
    for link in &links[2..] {
        assert_eq!(reading(link), names(LinkHealth::Healthy, &["photo.png"]));
    }
    let findings = linked
        .store
        .begin_request()
        .stored_findings(&DocumentPath::new("src.md").expect("a path"))
        .expect("link findings");
    assert_eq!(findings.len(), 2);
    assert!(findings.iter().all(|finding| finding.kind == "link/broken"));
    assert!(matches!(
        linked.snapshot().get(
            &GetParams::new(address(), resolution("photo.png")),
            &bare(),
            &NoText,
        ),
        Err(norn_store::PageRefusal::UnknownTarget { .. })
    ));
    let found = linked
        .snapshot()
        .find(
            &FindParams::new(address())
                .with_predicates([Predicate::resolves(resolution("photo.png"))]),
            &bare(),
        )
        .expect("a document find resolving to an exact file");
    assert!(found.rows.is_empty());
    let counted = linked
        .snapshot()
        .count(&CountParams::new(address()), &bare())
        .expect("a document count beside files");
    assert_eq!(counted.tallies[0].count, 2);
    let files = linked
        .store
        .begin_request()
        .stored_targets_in_range_after_ordered(norn_store::SubjectScope::Vault, None, 20, Sensitive)
        .expect("targets");
    assert_eq!(
        files
            .iter()
            .filter(|row| row.document.is_none())
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>(),
        ["deep/photo.png", "photo.png"]
    );

    // Ambiguity-ignore drops vault files before resolution unless named, and
    // contextual lowercasing matches a vault file's written name.
    let mut ignored = Linked::holding(
        "vault-file-ignore-unicode",
        Sensitive,
        &[
            holding("notes/photo.png.md", Vec::new()),
            holding(
                "src.md",
                vec![
                    wikilink("photo.png"),
                    wikilink("archive/photo.png"),
                    wikilink("foo.ΟΣ"),
                ],
            ),
        ],
    );
    ignored
        .store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            ["archive/photo.png", "foo.ΟΣ"].map(|at| Change::FileBirth {
                path: DocumentPath::new(at).expect("a path"),
            }),
            &[],
            &declared(),
        )
        .expect("vault files");
    let links = ignored.links("src.md");
    assert_eq!(
        reading(&links[0]),
        names(LinkHealth::Healthy, &["notes/photo.png.md"])
    );
    assert_eq!(
        reading(&links[1]),
        names(LinkHealth::Healthy, &["archive/photo.png"])
    );
    assert_eq!(reading(&links[2]), names(LinkHealth::Healthy, &["foo.ΟΣ"]));
    assert!(
        ignored
            .store
            .begin_request()
            .stored_findings(&DocumentPath::new("src.md").expect("a document path"))
            .expect("the stored link health")
            .is_empty()
    );
}

/// The virtual-machine steps each run of `statement` took in `plans`.
fn plans_of_steps(plans: &[norn_store::FindPlan], statement: FindStatement) -> Vec<u64> {
    plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Find(statement))
        .map(|plan| plan.vm_steps)
        .collect()
}

/// The link-target statement's steps for one `[[big.png]]` link whose class
/// holds `members` documents.
fn link_target_steps_over_a_class_of(members: usize) -> u64 {
    let mut all: Vec<DocumentFacts> = (1..=members)
        .map(|at| holding(&format!("d{at:03}/big.png.md"), Vec::new()))
        .collect();
    all.push(holding("src.md", vec![wikilink("big.png")]));
    let linked = Linked::holding_under(&format!("class-of-{members}"), Sensitive, &all, &bare());
    let params = request()
        .with_predicates([Predicate::path("src.md")])
        .with_columns([Column::links()]);
    let plans = linked.plans(&params);
    let [targets] = &plans_of_steps(&plans, FindStatement::LinkTargets)[..] else {
        panic!("one statement reads the links' targets");
    };
    *targets
}

/// **A class spanning documents and vault files is read once, and members past
/// the head cost only their count.**
#[test]
fn mixed_document_file_class_single_read_and_head_scaling() {
    let mut all: Vec<DocumentFacts> = (1..=4)
        .map(|at| holding(&format!("d{at}/note.png.md"), Vec::new()))
        .collect();
    all.extend(["x/pic.png.md", "y/pic.png.md"].map(|at| holding(at, Vec::new())));
    all.push(holding(
        "src.md",
        vec![wikilink("note.png"), wikilink("pic.png")],
    ));
    let mut linked = Linked::holding_under("class-spans-files", Sensitive, &all, &bare());
    linked
        .store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [
                "f1/note.png",
                "f2/note.png",
                "f3/note.png",
                "f4/note.png",
                "pic.png",
            ]
            .map(|at| Change::FileBirth {
                path: DocumentPath::new(at).expect("a path"),
            }),
            &[],
            &bare(),
        )
        .expect("name-only files");
    let links = linked.links_under("src.md", &bare());
    assert_eq!(
        reading(&links[0]),
        (
            LinkHealth::Ambiguous,
            ["d1", "d2", "d3", "d4"]
                .map(|at| format!("{at}/note.png.md"))
                .into_iter()
                .chain(["f1/note.png".to_string()])
                .collect(),
            8
        )
    );
    assert_eq!(reading(&links[1]), names(LinkHealth::Healthy, &["pic.png"]));
    let params = request()
        .with_predicates([Predicate::path("src.md")])
        .with_columns([Column::links()]);
    let plans = linked.plans(&params);
    let [targets] = &plans_of_steps(&plans, FindStatement::LinkTargets)[..] else {
        panic!("one statement reads the links' targets");
    };
    assert!(*targets < 3000, "the statement took {targets} steps");

    // A class larger than CANDIDATE_HEAD costs only its count per extra member.
    let (small, large) = (8, 128);
    let growth =
        link_target_steps_over_a_class_of(large) - link_target_steps_over_a_class_of(small);
    let per_member = growth / u64::try_from(large - small).expect("a member count fits u64");
    assert!(
        per_member < 10,
        "each member past the head cost {per_member} steps ({growth} over {} members)",
        large - small
    );
}
