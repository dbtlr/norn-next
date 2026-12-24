//! Link health re-decided inside the changeset: after every entry of a
//! changeset is written, the store judges the links the changeset reaches —
//! the links its written documents hold, the suffix-addressed links whose keys
//! fall in a changed path's class, and the path-addressed links spelling a
//! changed path — and files their findings in the same transaction.
//!
//! The documents here are derived from Markdown through the text layer, as the
//! host derives them, so a link, a heading and a block reach the store with the
//! readings a vault gives them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use norn_store::{
    Change, ContentModel, DerivationCounters, DerivedFinding, DiscardScope, FindingFacts,
    IncrementProvenance, OpenOutcome, Provenance, Store, StoreError, StoredPathOrder,
};
use norn_testkit::equivalence::{DerivedRows, StoreProjection};
use norn_testkit::work::STEPS_PER_EMPTY_KEY;
use norn_wire::{
    FindParams, FindingKind, Pattern, Predicate, ResolutionTarget, VaultAddress, VaultName,
};

use crate::common::{Scratch, path, snapshot, unread_block};
use crate::health::derived;

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

// ---- fixtures ----

/// The fingerprint the suite's schema is pinned under.
const SCHEMA: &str = "redecision-schema";

/// The declaration every changeset here is judged under: `archive/**` kept out
/// of every class a target that does not name it opens.
fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare_ambiguity_ignore(Pattern::parse("archive/**").expect("a glob"))
}

/// One link-health finding as a case reads it: its kind, the ordinal of the
/// link it is about, the paths its head names, and its total.
type Filed = (String, u64, Vec<String>, u64);

/// A store over a root proven to have one case behaviour, its schema pinned,
/// written one changeset at a time.
struct Vault {
    // Held for the vault's life: dropping a scratch removes its directory.
    _scratch: Scratch,
    store: Store,
    order: StoredPathOrder,
}

impl Vault {
    fn new(label: &str, order: StoredPathOrder) -> Self {
        let scratch = Scratch::new(label);
        let store = pinned_store(&scratch, order);
        Vault {
            _scratch: scratch,
            store,
            order,
        }
    }

    /// Apply `changes` as one changeset, and hand back what it derived.
    fn apply(&mut self, changes: impl IntoIterator<Item = Change>) -> DerivationCounters {
        let mut request = self.store.begin_request();
        request
            .apply_increment(IncrementProvenance::Derived, changes, &[], &declared())
            .unwrap_or_else(|refusal| panic!("{:?}: a changeset: {refusal}", self.order));
        request.finish()
    }

    /// Write each `(path, body)` as it now stands, in one changeset.
    fn write(&mut self, documents: &[(&str, &str)]) -> DerivationCounters {
        self.apply(upserts(documents))
    }

    /// Kill the document at `at`, in a changeset of its own.
    fn kill(&mut self, at: &str) -> DerivationCounters {
        self.apply([death(at)])
    }

    /// The link-health findings standing at `at`, in the order a reader reads
    /// them.
    fn findings(&mut self, at: &str) -> Vec<Filed> {
        filed(&mut self.store, at)
    }

    /// The paths of the documents holding a link that names `target` alone.
    fn backlinks(&self, target: &str) -> Vec<String> {
        let reader = std::sync::Arc::new(self.store.open_reader().reader.expect("a reader"));
        let found = reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
            .find(
                &FindParams::new(VaultAddress::name(
                    VaultName::new("notes").expect("a vault name"),
                ))
                .with_predicates([Predicate::links_to(
                    ResolutionTarget::new(target).expect("a target"),
                )]),
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("the backlinks of `{target}`: {refusal}"));
        assert_eq!(found.unsatisfied, Vec::new(), "`{target}`");
        found
            .rows
            .iter()
            .map(|row| row.path.as_str().to_string())
            .collect()
    }
}

/// A store at `scratch` under `order`, the suite's schema pinned.
fn pinned_store(scratch: &Scratch, order: StoredPathOrder) -> Store {
    let mut store = scratch.open_under(order);
    store
        .begin_request()
        .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
        .expect("pinning the suite's schema");
    store
}

/// The link-health findings standing at `at` in `store`, in the order a
/// reader reads them.
fn filed(store: &mut Store, at: &str) -> Vec<Filed> {
    let mut filed: Vec<Filed> = store
        .begin_request()
        .stored_findings(&path(at))
        .expect("reading findings")
        .into_iter()
        .filter(|finding| finding.kind.starts_with("link/"))
        .map(|finding| {
            (
                finding.kind,
                finding
                    .ordinal
                    .expect("a link-health finding names its link"),
                finding
                    .candidates
                    .iter()
                    .map(|candidate| candidate.path.as_str().to_string())
                    .collect(),
                finding.candidates_total,
            )
        })
        .collect();
    filed.sort_by_key(|finding| finding.1);
    filed
}

/// Each `(path, body)` as an upsert of what the text layer derives from it.
fn upserts(documents: &[(&str, &str)]) -> Vec<Change> {
    documents
        .iter()
        .map(|(at, body)| Change::Upsert(derived(at, body)))
        .collect()
}

/// The death of the document at `at`.
fn death(at: &str) -> Change {
    Change::Death {
        path: path(at),
        provenance: Provenance::WatcherRemoval,
    }
}

fn broken(ordinal: u64) -> Filed {
    (
        FindingKind::Broken.as_str().to_string(),
        ordinal,
        Vec::new(),
        0,
    )
}

fn ambiguous(ordinal: u64, head: &[&str], total: u64) -> Filed {
    (
        FindingKind::Ambiguous.as_str().to_string(),
        ordinal,
        head.iter().map(|at| (*at).to_string()).collect(),
        total,
    )
}

fn missing_heading(ordinal: u64, at: &str) -> Filed {
    missing(FindingKind::MissingHeading, ordinal, at)
}

fn missing_block(ordinal: u64, at: &str) -> Filed {
    missing(FindingKind::MissingBlock, ordinal, at)
}

fn missing(kind: FindingKind, ordinal: u64, at: &str) -> Filed {
    (kind.as_str().to_string(), ordinal, vec![at.to_string()], 1)
}

fn vault_scheme(ordinal: u64, at: &str) -> Filed {
    (
        FindingKind::VaultScheme.as_str().to_string(),
        ordinal,
        vec![at.to_string()],
        1,
    )
}

/// A counter's reading in `counters`.
fn counted(counters: &DerivationCounters, name: &str) -> u64 {
    counters
        .get(name)
        .unwrap_or_else(|| panic!("the counter `{name}`"))
}

// ---- the declaration ----

/// **Unpinned declarations and caller doors refuse before writing.**
/// A changeset handed a declaration read under another schema than the one the
/// store pins is refused whole, before any entry is written; a caller's
/// `record_finding`, changeset `DerivedFinding`, subject discard, and
/// replacement scope each refuse store-judged link-health findings before
/// touching anything, while allowing the caller's own findings and scopes.
#[test]
fn unpinned_declarations_and_callers_doors_are_refused() {
    // Unpinned declarations.
    {
        let scratch = Scratch::new("redecide-unpinned");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        request
            .pin_vault_schema(b"version: 1\n", "pinned")
            .expect("pinning a schema");
        let before = request.write_generation().expect("the write generation");

        for (declared, under) in [
            (ContentModel::none(), None),
            (ContentModel::under("another"), Some("another")),
        ] {
            let refused = request
                .apply_increment(
                    IncrementProvenance::Derived,
                    [Change::Upsert(derived("a.md", "[[nowhere]]\n"))],
                    &[],
                    &declared,
                )
                .expect_err("a declaration the store does not pin");
            assert_eq!(
                refused,
                StoreError::UnpinnedDeclaration {
                    what: "the declaration a changeset's link health is judged under was read",
                    derived_under: under.map(str::to_string),
                    pinned: Some("pinned".to_string()),
                }
            );
            assert_eq!(
                request.stored_document(&path("a.md")).expect("a read"),
                None,
                "a refused changeset's document stands"
            );
            assert_eq!(
                request.write_generation().expect("the write generation"),
                before,
                "a refused changeset took a generation"
            );
        }

        request
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(derived("a.md", "[[nowhere]]\n"))],
                &[],
                &ContentModel::under("pinned"),
            )
            .expect("the pinned schema's declaration");
    }

    // Caller's doors refuse store-judged findings.
    {
        let mut vault = Vault::new("redecide-doors", Sensitive);
        let before = vault
            .store
            .begin_request()
            .write_generation()
            .expect("the write generation");
        for (finding, what) in store_judged("a.md") {
            let refused = StoreError::StoreJudged { what };
            assert_eq!(
                vault.store.begin_request().record_finding(&finding),
                Err(refused.clone()),
                "{finding:?}"
            );
            assert_eq!(
                vault.store.begin_request().apply_increment(
                    IncrementProvenance::Derived,
                    upserts(&[("a.md", "[[nowhere]]\n")]),
                    &[DerivedFinding {
                        facts: finding.clone(),
                        replaces: None,
                        bytes_hash: None,
                    }],
                    &declared(),
                ),
                Err(refused),
                "{finding:?}"
            );
        }
        let request = vault.store.begin_request();
        assert_eq!(
            request.stored_findings(&path("a.md")).expect("a read"),
            Vec::new()
        );
        assert_eq!(
            request.stored_document(&path("a.md")).expect("a read"),
            None
        );
        assert_eq!(
            request.write_generation().expect("the write generation"),
            before
        );
        request.finish();

        vault
            .store
            .begin_request()
            .record_finding(&unread_block("a.md"))
            .expect("a caller's finding about the document");
        vault
            .store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                upserts(&[("b.md", "b\n")]),
                &[DerivedFinding {
                    facts: unread_block("b.md"),
                    replaces: None,
                    bytes_hash: None,
                }],
                &declared(),
            )
            .expect("a changeset carrying a caller's finding about the document");
    }

    // Caller's subject discard and changeset replacement refuse link-health scopes.
    {
        let mut vault = Vault::new("redecide-subject-discard", Sensitive);
        vault.write(&[("a.md", "[[nowhere]]\n")]);
        vault
            .store
            .begin_request()
            .record_finding(&unread_block("a.md"))
            .expect("a caller's finding about the document");
        for scope in REACHING_LINK_HEALTH {
            assert_eq!(
                vault
                    .store
                    .begin_request()
                    .discard_findings_about(&path("a.md"), scope),
                Err(StoreError::StoreJudged {
                    what: "a link-health or target-type finding"
                }),
                "{scope:?}"
            );
            assert_eq!(vault.findings("a.md"), [broken(0)], "{scope:?}");
        }

        let taken = vault
            .store
            .begin_request()
            .discard_findings_about(
                &path("a.md"),
                DiscardScope::Kinds(&[FindingKind::FrontmatterUnreadable]),
            )
            .expect("a discard of a caller's kind");
        assert_eq!(taken.findings_discarded, 1);
        assert_eq!(vault.findings("a.md"), [broken(0)]);

        let before = vault
            .store
            .begin_request()
            .write_generation()
            .expect("the write generation");
        for scope in REACHING_LINK_HEALTH {
            assert_eq!(
                vault.store.begin_request().apply_increment(
                    IncrementProvenance::Derived,
                    upserts(&[("b.md", "b\n")]),
                    &[DerivedFinding {
                        facts: unread_block("a.md"),
                        replaces: Some(scope),
                        bytes_hash: None,
                    }],
                    &declared(),
                ),
                Err(StoreError::StoreJudged {
                    what: "a link-health or target-type finding"
                }),
                "{scope:?}"
            );
            assert_eq!(vault.findings("a.md"), [broken(0)], "{scope:?}");
        }
        let request = vault.store.begin_request();
        assert_eq!(
            request
                .stored_findings(&path("a.md"))
                .expect("a read")
                .len(),
            1,
            "a refused changeset filed its finding"
        );
        assert_eq!(
            request.stored_document(&path("b.md")).expect("a read"),
            None
        );
        assert_eq!(
            request.write_generation().expect("the write generation"),
            before
        );
    }
}

/// The findings only the store files: one of each kind it judges about the
/// document, and one of a caller's kind about a link, each beside what its
/// refusal names.
fn store_judged(at: &str) -> Vec<(FindingFacts, &'static str)> {
    let mut judged: Vec<(FindingFacts, &'static str)> = [
        FindingKind::Broken,
        FindingKind::Ambiguous,
        FindingKind::MissingHeading,
        FindingKind::MissingBlock,
        FindingKind::VaultScheme,
        FindingKind::WrongTargetType,
    ]
    .into_iter()
    .map(|kind| {
        let mut finding = unread_block(at);
        finding.kind = kind;
        (finding, "a link-health or target-type finding")
    })
    .collect();
    let mut about_a_link = unread_block(at);
    about_a_link.ordinal = Some(0);
    judged.push((about_a_link, "a finding about a link"));
    judged
}

/// The discard scopes a caller could name that reach a link-health finding:
/// every kind, each link-health kind alone, and one beside a caller's kind.
const REACHING_LINK_HEALTH: [DiscardScope<'static>; 6] = [
    DiscardScope::EveryKind,
    DiscardScope::Kinds(&[FindingKind::Broken]),
    DiscardScope::Kinds(&[FindingKind::Ambiguous]),
    DiscardScope::Kinds(&[FindingKind::MissingHeading]),
    DiscardScope::Kinds(&[FindingKind::MissingBlock]),
    DiscardScope::Kinds(&[FindingKind::FrontmatterUnreadable, FindingKind::Broken]),
];

// ---- the re-decided set ----

/// **Suffix link health tracks creation, ambiguity, ambiguity-ignore globs,
/// and backlinks** on both case orders: creating a target heals a broken link
/// in an untouched document; a second non-ignored candidate makes it ambiguous
/// (and removes it from backlinks) while an ignored candidate does not; killing
/// the second candidate heals it; and a target reaching an ignored place three
/// deep resolves to it while a shorter suffix stays broken.
#[test]
fn suffix_link_health_tracks_creation_ambiguity_ignore_globs_and_backlinks() {
    for order in [Sensitive, Folding] {
        // Creating a document resolves a broken link in an untouched holder.
        let mut vault = Vault::new(&format!("redecide-resolves-{order:?}"), order);
        vault.write(&[("h.md", "[[t]]\n")]);
        assert_eq!(vault.findings("h.md"), [broken(0)], "{order:?}");

        let counters = vault.write(&[("t.md", "# T\n")]);
        assert_eq!(vault.findings("h.md"), [], "{order:?}");
        assert_eq!(counted(&counters, "links_redecided"), 1, "{order:?}");
        assert_eq!(counted(&counters, "findings_discarded"), 1, "{order:?}");
        assert_eq!(counted(&counters, "findings_written"), 0, "{order:?}");

        // Ignored candidate leaves link healthy; second real candidate makes it
        // ambiguous and excluded from backlinks; killing it heals it.
        let mut vault = Vault::new(&format!("redecide-ambiguous-{order:?}"), order);
        vault.write(&[
            ("a/t.md", "a\n"),
            ("h.md", "[[t]]\n"),
            ("g.md", "[[a/t]]\n"),
        ]);
        assert_eq!(vault.findings("h.md"), [], "{order:?}");

        vault.write(&[("archive/t.md", "ignored\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [],
            "{order:?}: a candidate the declaration ignores"
        );

        vault.write(&[("b/t.md", "b\n")]);
        let findings = vault.findings("h.md");
        assert_eq!(
            findings,
            [ambiguous(0, &["a/t.md", "b/t.md"], 2)],
            "{order:?}"
        );
        assert_eq!(vault.findings("g.md"), [], "{order:?}");
        assert_eq!(vault.backlinks("a/t"), ["g.md"], "{order:?}");
        assert_eq!(vault.backlinks("b/t"), Vec::<String>::new(), "{order:?}");
        for (_, _, head, _) in findings {
            for candidate in head {
                let target = candidate.trim_end_matches(".md").to_string();
                assert!(
                    !vault.backlinks(&target).contains(&"h.md".to_string()),
                    "{order:?}: `h.md` holds an ambiguous link and is a backlink of `{target}`"
                );
            }
        }

        vault.kill("b/t.md");
        assert_eq!(vault.findings("h.md"), [], "{order:?}");

        // A target reaching an ignored place three deep resolves to it, while a
        // shorter suffix naming nothing outside archive stays broken.
        vault.write(&[
            ("archive/old/twin.md", "twin\n"),
            ("holder.md", "[[archive/old/twin]]\n"),
            ("other.md", "[[old/twin]]\n"),
        ]);
        assert_eq!(vault.findings("holder.md"), [], "{order:?}");
        assert_eq!(vault.findings("other.md"), [broken(0)], "{order:?}");
    }
}

/// **Anchor edits, path renames, and Markdown destination decoding re-decide
/// links** on both case orders.
#[test]
fn anchor_edits_renames_and_markdown_destination_decoding_redecide_links() {
    for order in [Sensitive, Folding] {
        // Heading & block anchors.
        let mut vault = Vault::new(&format!("redecide-anchors-{order:?}"), order);
        let holding = "# Intro\n\nA paragraph. ^blk\n";
        vault.write(&[("t.md", holding), ("h.md", "[[t#Intro]]\n\n[[t#^blk]]\n")]);
        assert_eq!(vault.findings("h.md"), [], "{order:?}");

        vault.write(&[("t.md", "# Other\n\nA paragraph.\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "t.md"), missing_block(1, "t.md")],
            "{order:?}"
        );

        vault.write(&[("t.md", holding)]);
        assert_eq!(vault.findings("h.md"), [], "{order:?}");

        // Rename breaks and heals path links.
        vault.write(&[("dir/t.md", "t\n"), ("p.md", "[x](dir/t.md)\n")]);
        assert_eq!(vault.findings("p.md"), [], "{order:?}");

        let mut renamed = vec![death("dir/t.md")];
        renamed.extend(upserts(&[("dir/u.md", "t\n")]));
        vault.apply(renamed);
        assert_eq!(vault.findings("p.md"), [broken(0)], "{order:?}");

        let mut back = vec![death("dir/u.md")];
        back.extend(upserts(&[("dir/t.md", "t\n")]));
        vault.apply(back);
        assert_eq!(vault.findings("p.md"), [], "{order:?}");

        // Angle-bracketed and percent-encoded Markdown destinations.
        vault.write(&[
            ("t/space name.md", "s\n"),
            (
                "src/h.md",
                "[a](<../t/space name.md>) [b](../t/space%20name.md) [c](t%2Fspace%20name.md)\n",
            ),
        ]);
        assert_eq!(vault.findings("src/h.md"), [broken(2)], "{order:?}");
        assert_eq!(vault.backlinks("/t/space name"), ["src/h.md"], "{order:?}");
    }
}

/// **A missing anchor is filed under what the link names now**, after every
/// edit that can move it: a heading and a block added to, renamed in and
/// removed from the target, a link rewritten from a heading to a block and
/// back, and the target moved. After each, the findings a build from zero files
/// stand, one per link, under both case orders.
#[test]
fn a_missing_heading_and_a_missing_block_follow_every_edit_as_a_rebuild_files_them() {
    const LINKS: &str = "[[t#Here]] [[t#Nope]] [[t#^here]] [[t#^nope]]\n";
    let body = |heading: &str, block: &str| format!("# {heading}\n\nA paragraph. ^{block}\n");
    let missing = |headings: &[u64], blocks: &[u64], at: &str| {
        let mut filed: Vec<Filed> = headings
            .iter()
            .map(|ordinal| missing_heading(*ordinal, at))
            .chain(blocks.iter().map(|ordinal| missing_block(*ordinal, at)))
            .collect();
        filed.sort_by_key(|(_, ordinal, ..)| *ordinal);
        filed
    };
    let standing = missing(&[1], &[3], "t.md");
    let write = |at: &str, body: String| (at.to_string(), Some(body));
    type Edits = Vec<(String, Option<String>)>;
    let script: Vec<(&str, Edits, Vec<Filed>)> = vec![
        (
            "a heading added",
            vec![write("t.md", body("Here", "here") + "\n## Nope\n")],
            missing(&[], &[3], "t.md"),
        ),
        (
            "a heading renamed",
            vec![write("t.md", body("There", "here"))],
            missing(&[0, 1], &[3], "t.md"),
        ),
        (
            "a heading restored and the block renamed",
            vec![write("t.md", body("Here", "nope"))],
            missing(&[1], &[2], "t.md"),
        ),
        (
            "every heading and block removed",
            vec![write("t.md", "A paragraph.\n".to_string())],
            missing(&[0, 1], &[2, 3], "t.md"),
        ),
        (
            "the heading and the block added",
            vec![write("t.md", body("Here", "here"))],
            standing.clone(),
        ),
        (
            "the heading links rewritten to blocks and the block links to headings",
            vec![write(
                "h.md",
                "[[t#^Here]] [[t#^nope]] [[t#here]] [[t#nope]]\n".to_string(),
            )],
            missing(&[3], &[0, 1], "t.md"),
        ),
        (
            "the links restored",
            vec![write("h.md", LINKS.to_string())],
            standing.clone(),
        ),
        (
            "the target moved",
            vec![
                ("t.md".to_string(), None),
                write("moved/t.md", body("Here", "here")),
            ],
            missing(&[1], &[3], "moved/t.md"),
        ),
        (
            "the target removed",
            vec![("moved/t.md".to_string(), None)],
            (0..4).map(broken).collect(),
        ),
    ];
    for order in [Sensitive, Folding] {
        let label = format!("redecide-missing-kinds-{order:?}");
        let mut vault = Vault::new(&label, order);
        let mut held = BTreeMap::from([
            ("h.md".to_string(), LINKS.to_string()),
            ("t.md".to_string(), body("Here", "here")),
        ]);
        vault.write(&[("h.md", LINKS), ("t.md", &held["t.md"])]);
        assert_eq!(vault.findings("h.md"), standing, "{order:?}");
        for (at, (said, edits, expected)) in script.iter().enumerate() {
            let changes: Vec<Change> = edits
                .iter()
                .map(|(path, body)| match body {
                    Some(body) => Change::Upsert(derived(path, body)),
                    None => death(path),
                })
                .collect();
            for (path, body) in edits {
                match body {
                    Some(body) => held.insert(path.clone(), body.clone()),
                    None => held.remove(path),
                };
            }
            vault.apply(changes);
            assert_eq!(&vault.findings("h.md"), expected, "{order:?}: {said}");
            assert_rebuilds(&mut vault.store, order, &held, &format!("{label}-{at}"));
        }
    }
}

/// **Dotted `.md`, rooted, and `vault://` links re-decide across both
/// document-name classes and paths** on both case orders.
#[test]
fn dotted_md_rooted_and_vault_scheme_links_redecide_across_classes_and_paths() {
    for order in [Sensitive, Folding] {
        // Reached by two affected classes: one finding per link.
        let mut vault = Vault::new(&format!("redecide-two-classes-{order:?}"), order);
        vault.write(&[("h.md", "[[v1.md]]\n\n[[vault://v1.md]]\n")]);
        assert_eq!(vault.findings("h.md"), [broken(0), broken(1)], "{order:?}");

        let counters = vault.write(&[("v1.md", "one\n"), ("v1.md.md", "one point two\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [
                ambiguous(0, &["v1.md.md", "v1.md"], 2),
                ambiguous(1, &["v1.md", "v1.md.md"], 2),
            ],
            "{order:?}"
        );
        assert_eq!(counted(&counters, "links_redecided"), 2, "{order:?}");
        assert_eq!(counted(&counters, "findings_written"), 2, "{order:?}");

        // Link ending in `.md` rejudged when either document-name class moves.
        let mut vault = Vault::new(&format!("redecide-dotted-{order:?}"), order);
        vault.write(&[("h.md", "[[v1.md#Intro]]\n"), ("a/v1.md", "one\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "a/v1.md")],
            "{order:?}"
        );

        vault.write(&[("x/v1.md.md", "one point two\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [ambiguous(0, &["x/v1.md.md", "a/v1.md"], 2)],
            "{order:?}"
        );
        vault.kill("x/v1.md.md");
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "a/v1.md")],
            "{order:?}"
        );
        vault.write(&[("a/v1.md", "# Intro\n")]);
        assert_eq!(vault.findings("h.md"), [], "{order:?}");
        vault.write(&[("y/v1.md", "one\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [ambiguous(0, &["a/v1.md", "y/v1.md"], 2)],
            "{order:?}"
        );

        // Rooted `.md` link rejudged through its one changed path.
        let mut vault = Vault::new(&format!("redecide-rooted-{order:?}"), order);
        vault.write(&[("h.md", "[[vault://v1.md]]\n"), ("v1.md.md", "x\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [vault_scheme(0, "v1.md.md")],
            "{order:?}"
        );

        vault.write(&[("v1.md", "one\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [ambiguous(0, &["v1.md", "v1.md.md"], 2)],
            "{order:?}"
        );
        vault.kill("v1.md");
        assert_eq!(
            vault.findings("h.md"),
            [vault_scheme(0, "v1.md.md")],
            "{order:?}"
        );

        // `vault://` finding rides the changeset across birth, anchor loss,
        // rewrite to `/`, and death.
        let mut vault = Vault::new(&format!("redecide-vault-scheme-{order:?}"), order);
        vault.write(&[(
            "h.md",
            "[[vault://dir/t.md]]\n\n[m](vault://dir/t.md)\n\n[[vault://dir/t.md#Intro]]\n",
        )]);
        assert_eq!(
            vault.findings("h.md"),
            [broken(0), broken(1), broken(2)],
            "{order:?}"
        );

        let counters = vault.write(&[("dir/t.md", "# Intro\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [
                vault_scheme(0, "dir/t.md"),
                vault_scheme(1, "dir/t.md"),
                vault_scheme(2, "dir/t.md"),
            ],
            "{order:?}"
        );
        assert_eq!(counted(&counters, "findings_written"), 3, "{order:?}");

        vault.write(&[("dir/t.md", "# Other\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [
                vault_scheme(0, "dir/t.md"),
                vault_scheme(1, "dir/t.md"),
                missing_heading(2, "dir/t.md"),
            ],
            "{order:?}"
        );

        vault.write(&[("h.md", "[[/dir/t.md]]\n\n[m](vault://dir/t.md)\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [vault_scheme(1, "dir/t.md")],
            "{order:?}"
        );

        vault.kill("dir/t.md");
        assert_eq!(vault.findings("h.md"), [broken(0), broken(1)], "{order:?}");
    }
}

/// How many links one page of a re-decision reads (`LINK_HEALTH_CHUNK`).
const PAGE: usize = 256;

/// **Written-document links and path-key links past a page's end are each
/// re-decided once.**
#[test]
fn written_and_path_key_links_past_a_page_are_each_redecided_once() {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::new(&format!("redecide-long-written-{order:?}"), order);
        let body = "[[missing]]\n\n".repeat(PAGE + 1);
        let counters = vault.write(&[("h.md", &body)]);
        let expected: Vec<Filed> = (0..=PAGE as u64).map(broken).collect();
        assert_eq!(vault.findings("h.md"), expected, "{order:?}");
        assert_eq!(
            counted(&counters, "links_redecided"),
            PAGE as u64 + 1,
            "{order:?}"
        );

        let path_body = "[p](t.md#Missing)\n\n".repeat(PAGE + 1);
        vault.write(&[("t.md", "# Missing\n"), ("p.md", &path_body)]);
        assert_eq!(vault.findings("p.md"), [], "{order:?}");

        let counters = vault.write(&[("t.md", "# Other\n")]);
        let expected: Vec<Filed> = (0..=PAGE as u64)
            .map(|ordinal| missing_heading(ordinal, "t.md"))
            .collect();
        assert_eq!(vault.findings("p.md"), expected, "{order:?}");
        assert_eq!(
            counted(&counters, "links_redecided"),
            PAGE as u64 + 1,
            "{order:?}"
        );
    }
}

// ---- a candidate's name ----

/// The suffix each candidate of each link-health finding standing at `at` is
/// named by, in the order a reader reads the findings.
fn named(store: &mut Store, at: &str) -> Vec<Vec<String>> {
    let mut findings: Vec<(u64, Vec<String>)> = store
        .begin_request()
        .stored_findings(&path(at))
        .expect("reading findings")
        .into_iter()
        .filter(|finding| finding.kind.starts_with("link/"))
        .map(|finding| {
            (
                finding
                    .ordinal
                    .expect("a link-health finding names its link"),
                finding
                    .candidates
                    .into_iter()
                    .map(|candidate| candidate.suffix)
                    .collect(),
            )
        })
        .collect();
    findings.sort_by_key(|finding| finding.0);
    findings.into_iter().map(|(_, suffixes)| suffixes).collect()
}

/// A store under `order` and one built from zero out of the same documents
/// are equal under the testkit's comparator, field by field.
fn assert_rebuilds(
    store: &mut Store,
    order: StoredPathOrder,
    held: &BTreeMap<String, String>,
    subject: &str,
) {
    let scratch = Scratch::new(&format!("{subject}-rebuilt"));
    let mut rebuilt = pinned_store(&scratch, order);
    rebuilt
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            held.iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect::<Vec<_>>(),
            &[],
            &declared(),
        )
        .expect("building from zero");
    StoreProjection::read(store)
        .expect("a projection")
        .assert_equivalent(
            &StoreProjection::read(&mut rebuilt).expect("a projection"),
            subject,
        );
    assert_eq!(
        DerivedRows::read(store).expect("the derived rows").fields(),
        DerivedRows::read(&mut rebuilt)
            .expect("the derived rows")
            .fields(),
        "{subject}"
    );
}

/// One step of a naming script: the changes it makes, each a path beside the
/// body it is written with or `None` for its death, and the suffixes the
/// findings at the watched path name their candidates by after it.
type NamingStep<'a> = (&'a [(&'a str, Option<&'a str>)], &'a [&'a [&'a str]]);

/// Run `script` on both roots, a changeset per step — `Some(body)` writes the
/// path, `None` kills it — and after each step hold the suffixes the findings
/// at `at` carry to the step's `expected`, and the store to a rebuild.
fn candidates_named_after(label: &str, at: &str, script: &[NamingStep<'_>]) {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::new(&format!("{label}-{order:?}"), order);
        let mut held: BTreeMap<String, String> = BTreeMap::new();
        for (step, (changes, expected)) in script.iter().enumerate() {
            let changes: Vec<Change> = changes
                .iter()
                .map(|(written, body)| match body {
                    Some(body) => {
                        held.insert((*written).to_string(), (*body).to_string());
                        Change::Upsert(derived(written, body))
                    }
                    None => {
                        held.remove(*written);
                        death(written)
                    }
                })
                .collect();
            vault.apply(changes);
            let subject = format!("{label} {order:?} after step {step}");
            assert_eq!(
                named(&mut vault.store, at),
                expected
                    .iter()
                    .map(|head| head.iter().map(|suffix| (*suffix).to_string()).collect())
                    .collect::<Vec<Vec<String>>>(),
                "{subject}"
            );
            assert_rebuilds(&mut vault.store, order, &held, &subject);
        }
    }
}

/// **A candidate's minimal suffix is recomputed when its class moves** across
/// path links with missing anchors, same-document anchors, and dotted `.md`
/// ambiguity candidates, agreeing with a from-zero rebuild after every step.
#[test]
fn candidates_minimal_suffix_tracks_class_moves_for_path_self_and_dotted_links() {
    candidates_named_after(
        "redecide-named-path",
        "a.md",
        &[
            (
                &[("a.md", Some("[p](x/t.md#Nope)\n")), ("x/t.md", Some(""))],
                &[&["t"]],
            ),
            (&[("y/t.md", Some(""))], &[&["x/t"]]),
            (&[("y/t.md", None)], &[&["t"]]),
        ],
    );
    candidates_named_after(
        "redecide-named-self",
        "x/t.md",
        &[
            (&[("x/t.md", Some("[[#Nope]]\n"))], &[&["t"]]),
            (&[("y/t.md", Some(""))], &[&["x/t"]]),
            (&[("y/t.md", None)], &[&["t"]]),
        ],
    );
    candidates_named_after(
        "redecide-named-dotted",
        "h.md",
        &[
            (
                &[
                    ("h.md", Some("[[v1.md.md]]\n")),
                    ("v1.md.md.md", Some("")),
                    ("v1.md.md", Some("")),
                ],
                &[&["v1.md.md.md", "v1.md"]],
            ),
            (&[("v1.md", Some(""))], &[&["v1.md.md.md", "v1.md.md"]]),
            (&[("v1.md", None)], &[&["v1.md.md.md", "v1.md"]]),
        ],
    );
}

// ---- incremental equals rebuild ----

/// A deterministic stream of choices, so a failing script replays.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

/// The schemas the edit script pins between, each a fingerprint beside the
/// ambiguity-ignore globs it declares: a directory kept out, a directory and a
/// dotted leaf kept out, and nothing kept out.
const SCHEMAS: [(&str, &[&str]); 3] = [
    ("script-schema-a", &["archive/**"]),
    ("script-schema-b", &["x/**", "*.2.md"]),
    ("script-schema-c", &[]),
];

/// The declaration of the schema at `schema` in [`SCHEMAS`].
fn declared_by(schema: usize) -> ContentModel {
    let (fingerprint, globs) = SCHEMAS[schema];
    globs
        .iter()
        .fold(ContentModel::under(fingerprint), |model, glob| {
            model.declare_ambiguity_ignore(Pattern::parse(glob).expect("a glob"))
        })
}

/// Pin the schema at `schema` in [`SCHEMAS`] on `store`.
fn pin_schema(store: &mut Store, schema: usize) {
    let fingerprint = SCHEMAS[schema].0;
    store
        .begin_request()
        .pin_vault_schema(fingerprint.as_bytes(), fingerprint)
        .expect("pinning a schema");
}

/// The places the edit script writes, kills and renames between: stems shared
/// across directories and across case, a dotted stem and its optional `.md` spellings, a
/// leaf that is a directory's name, places under the ignore globs, and places
/// only a path link names.
const PLACES: [&str; 30] = [
    "t.md",
    "T.md",
    "x/t.md",
    "X/t.md",
    "x/T.md",
    "y/t.md",
    "x/y/t.md",
    "archive/t.md",
    "archive/x/t.md",
    "t/x.md",
    "t/t.md",
    "v1.md",
    "v1.2.md",
    "V1.2.md",
    "x/v1.2.md",
    "archive/v1.2.md",
    "v1.2.3.md",
    "h.md",
    "x/h.md",
    "dir/u.md",
    "Dir/u.md",
    "u.md",
    "notes.md",
    "x/Notes2.md",
    "a.md",
    "x/a.md",
    "t.md.md",
    "x.md",
    "y/x.md",
    "t/v1.md",
];

/// The lines a body is made of: headings and blocks a link's anchor may name,
/// and links of every address — suffix, dotted, anchored, same-document,
/// relative and rooted paths, embeds, attachments, ignored, elsewhere, and
/// naming nothing — in both cases.
const LINES: [&str; 56] = [
    "# Intro",
    "## Setup",
    "# intro",
    "A paragraph. ^blk",
    "An item. ^b2",
    "[[t]]",
    "[[T]]",
    "[[x/t]]",
    "[[X/T]]",
    "[[y/t]]",
    "[[x/y/t]]",
    "[[t#Intro]]",
    "[[t#intro]]",
    "[[t#Setup]]",
    "[[t#^blk]]",
    "[[v1]]",
    "[[v1.2]]",
    "[[v1.2.3]]",
    "[[v1.2#Setup]]",
    "[[vault://t]]",
    "[[vault://x/t]]",
    "[[vault://v1.2]]",
    "[[vault://t/x]]",
    "[p](t.md)",
    "[p](T.md)",
    "[p](x/t.md#Intro)",
    "[p](../t.md)",
    "[p](../x/t.md)",
    "[p](./t.md)",
    "[p](t/x.md)",
    "[p](../../t.md)",
    "![[t]]",
    "![[x/t#^b2]]",
    "![[v1.2#^blk]]",
    "[[notes]]",
    "[[notes#Intro]]",
    "[[h#^b2]]",
    "[[archive/t]]",
    "[[missing]]",
    "[p](dir/u.md)",
    "[p](Dir/u.md)",
    "[[u#^blk]]",
    "[[u]]",
    "[w](https://example.com/page)",
    "[[Notes2]]",
    "[[#Intro]]",
    "[[#^blk]]",
    "[[a]]",
    "[[a#Intro]]",
    "[[t.md]]",
    "[[t.md#Intro]]",
    "[[x]]",
    "[[t/x]]",
    "[[x.md]]",
    "[i](img.png)",
    "![[pic.png]]",
];

/// A body of up to six of [`LINES`], each its own paragraph.
fn body(rng: &mut Rng) -> String {
    (0..rng.below(7))
        .map(|_| format!("{}\n\n", rng.pick(&LINES)))
        .collect()
}

/// The spelling `held` already holds of the path `at` names on a root under
/// `order`: `at` itself, or on a folding root any spelling that folds with it.
fn held_spelling(
    order: StoredPathOrder,
    held: &BTreeMap<String, String>,
    at: &str,
) -> Option<String> {
    match order {
        Sensitive => held.contains_key(at).then(|| at.to_string()),
        Folding => held
            .keys()
            .find(|spelled| spelled.eq_ignore_ascii_case(at))
            .cloned(),
    }
}

/// One changeset of an edit script over the documents `held` tracks on a root
/// under `order` — one to four writes, deaths and renames, a rename's body
/// sometimes rewritten and its death sometimes ahead of its write — and what
/// it says it does.
fn step(
    rng: &mut Rng,
    order: StoredPathOrder,
    held: &mut BTreeMap<String, String>,
) -> (Vec<Change>, String) {
    let mut changes = Vec::new();
    let mut said = Vec::new();
    for _ in 0..=rng.below(4) {
        let live: Vec<String> = held.keys().cloned().collect();
        let at = rng.pick(&PLACES).to_string();
        match rng.below(if live.is_empty() { 1 } else { 4 }) {
            0 | 3 => {
                let written = body(rng);
                // A folding root holds one spelling of a path, so a write
                // there is a write of the spelling it holds.
                let at = held_spelling(order, held, &at).unwrap_or(at);
                said.push(format!("write {at} {written:?}"));
                changes.push(Change::Upsert(derived(&at, &written)));
                held.insert(at, written);
            }
            1 => {
                let dead = live[rng.below(live.len())].clone();
                said.push(format!("kill {dead}"));
                changes.push(death(&dead));
                held.remove(&dead);
            }
            _ => {
                let from = live[rng.below(live.len())].clone();
                if held_spelling(order, held, &at).is_some_and(|existing| existing != from)
                    || from == at
                {
                    continue;
                }
                let kept = held.remove(&from).expect("a live document");
                let moved = if rng.below(3) == 0 { body(rng) } else { kept };
                said.push(format!("rename {from} to {at} {moved:?}"));
                if rng.below(2) == 0 || from.eq_ignore_ascii_case(&at) {
                    changes.push(death(&from));
                    changes.push(Change::Upsert(derived(&at, &moved)));
                } else {
                    changes.push(Change::Upsert(derived(&at, &moved)));
                    changes.push(death(&from));
                }
                held.insert(at, moved);
            }
        }
    }
    (changes, said.join("; "))
}

/// Apply `changes` to `store` as one changeset under the schema at `schema`.
fn apply_under(store: &mut Store, changes: Vec<Change>, schema: usize, subject: &str) {
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            changes,
            &[],
            &declared_by(schema),
        )
        .unwrap_or_else(|refusal| panic!("{subject}: a changeset: {refusal}"));
}

/// Write every document `held` holds into `store` as a heal does: shuffled,
/// in changesets of one to four.
fn heal(
    rng: &mut Rng,
    store: &mut Store,
    held: &BTreeMap<String, String>,
    schema: usize,
    subject: &str,
) {
    let mut entries: Vec<(&String, &String)> = held.iter().collect();
    for at in (1..entries.len()).rev() {
        entries.swap(at, rng.below(at + 1));
    }
    let mut at = 0;
    while at < entries.len() {
        let size = 1 + rng.below(4);
        let chunk = entries[at..(at + size).min(entries.len())]
            .iter()
            .map(|(written, body)| Change::Upsert(derived(written, body)))
            .collect();
        apply_under(store, chunk, schema, subject);
        at += size;
    }
}

/// `store` equals `other` under the testkit's comparator, finding order
/// included, and every derived row agrees field by field.
///
/// Each store is read once: the comparator judges the stored-order projection
/// the derived rows carry, so a divergence in finding order alone is named by
/// the first assertion rather than the field-by-field one.
fn assert_same(store: &mut Store, other: &mut Store, subject: &str) {
    let left = DerivedRows::read(store).expect("the derived rows");
    let right = DerivedRows::read(other).expect("the derived rows");
    left.projection()
        .assert_equivalent(right.projection(), subject);
    assert_eq!(left.fields(), right.fields(), "{subject}");
}

/// A count the script reads from the environment variable `name`, or
/// `default` where it is unset — so a longer run is one variable away.
fn script_bound(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// **Incremental maintenance equals a rebuild, finding order included.** A
/// seeded edit script is applied to one store: changesets of one to four
/// writes, deaths and renames over bodies whose headings, blocks and links each
/// step rewrites, and now and then a pin of another schema — which moves the
/// ambiguity-ignore globs — followed by a heal of every document in shuffled
/// changesets. After every step a second store is built from zero out of the
/// documents the first holds, in one changeset, and the two are equal under
/// the testkit's comparator, which reads every finding and every candidate's
/// name in the order a reader does, and every derived row agrees field by
/// field; now and then a third store healed from zero in shuffled changesets
/// is held to the same. Both roots, the script reaching every kind the family
/// has.
///
/// `NORN_REDECISION_SEEDS` and `NORN_REDECISION_STEPS` lengthen the run.
#[test]
fn incremental_equals_rebuild_including_finding_order() {
    let seeds = script_bound("NORN_REDECISION_SEEDS", 1);
    let steps = script_bound("NORN_REDECISION_STEPS", 24);
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    for order in [Sensitive, Folding] {
        for seed in 0x253b_0000..0x253b_0000 + seeds {
            let mut rng = Rng(seed);
            let label = format!("redecide-script-{order:?}-{seed:x}");
            let scratch = Scratch::new(&label);
            let mut store = scratch.open_under(order);
            let mut schema = 0;
            pin_schema(&mut store, schema);
            let mut held: BTreeMap<String, String> = BTreeMap::new();
            let mut script: Vec<String> = Vec::new();
            for at in 0..steps {
                if rng.below(12) == 0 && !held.is_empty() {
                    schema = (schema + 1 + rng.below(2)) % SCHEMAS.len();
                    script.push(format!("pin {} and heal", SCHEMAS[schema].0));
                    pin_schema(&mut store, schema);
                    let subject = format!("{order:?} seed {seed:#x}: {script:#?}");
                    heal(&mut rng, &mut store, &held, schema, &subject);
                } else {
                    let (changes, said) = step(&mut rng, order, &mut held);
                    script.push(said);
                    let subject = format!("{order:?} seed {seed:#x}: {script:#?}");
                    apply_under(&mut store, changes, schema, &subject);
                }
                let subject = format!("{order:?} seed {seed:#x}: {script:#?}");

                // Compare against a from-zero rebuild periodically and on the
                // final step rather than opening a fresh on-disk WAL database
                // on every single step.
                if (at + 1) % 6 == 0 || at + 1 == steps {
                    let rebuilt_scratch = Scratch::new(&format!("{label}-rebuilt-{at}"));
                    let mut rebuilt = rebuilt_scratch.open_under(order);
                    pin_schema(&mut rebuilt, schema);
                    apply_under(
                        &mut rebuilt,
                        held.iter()
                            .map(|(written, body)| Change::Upsert(derived(written, body)))
                            .collect(),
                        schema,
                        &subject,
                    );
                    assert_same(&mut store, &mut rebuilt, &subject);
                    kinds.extend(
                        StoreProjection::read(&mut store)
                            .expect("a projection")
                            .findings()
                            .iter()
                            .map(|finding| finding.kind.clone()),
                    );

                    if at + 1 == steps {
                        let healed_scratch = Scratch::new(&format!("{label}-healed-{at}"));
                        let mut healed = healed_scratch.open_under(order);
                        pin_schema(&mut healed, schema);
                        heal(&mut rng, &mut healed, &held, schema, &subject);
                        assert_same(&mut healed, &mut rebuilt, &format!("healed: {subject}"));
                    }
                } else {
                    kinds.extend(
                        StoreProjection::read(&mut store)
                            .expect("a projection")
                            .findings()
                            .iter()
                            .map(|finding| finding.kind.clone()),
                    );
                }
            }
        }
    }
    for kind in [
        FindingKind::Broken,
        FindingKind::Ambiguous,
        FindingKind::MissingHeading,
        FindingKind::MissingBlock,
        FindingKind::VaultScheme,
    ] {
        assert!(
            kinds.contains(kind.as_str()),
            "the script never reached {kind:?}: {kinds:?}"
        );
    }
}

/// **A neighborhood of many pages equals a rebuild.** 270 documents each hold
/// links into one stem (`[[t]]`), its dotted neighbor (`[[v1.2]]`), one path
/// (`[p](x/t.md)`), plus one rotating variant (`[[x/t]]`, `[[t#Intro]]`,
/// `[[vault://t]]`), so every arm reads more than one 256-link page; each
/// changeset after them moves the stem's class, a path, an optional `.md`
/// class, or a holder, and the store equals one built from zero on both roots.
#[test]
fn a_neighborhood_of_many_pages_equals_a_rebuild() {
    const EXTRA: [&str; 3] = ["[[x/t]]\n\n", "[[t#Intro]]\n\n", "[[vault://t]]\n\n"];
    for order in [Sensitive, Folding] {
        let label = format!("redecide-pages-{order:?}");
        let scratch = Scratch::new(&label);
        let mut store = scratch.open_under(order);
        pin_schema(&mut store, 0);
        let mut held: BTreeMap<String, String> = (0..270)
            .map(|at| {
                let links = format!(
                    "[[t]]\n\n[p](x/t.md)\n\n[[v1.2]]\n\n{}",
                    EXTRA[at % EXTRA.len()]
                );
                (format!("h/{at:04}.md"), links)
            })
            .collect();
        let initial: Vec<Change> = held
            .iter()
            .map(|(written, body)| Change::Upsert(derived(written, body)))
            .collect();
        for chunk in initial.chunks(64) {
            apply_under(&mut store, chunk.to_vec(), 0, &label);
        }
        let script: [&[(&str, Option<&str>)]; 6] = [
            &[("t.md", Some("# Intro\n"))],
            &[("x/t.md", Some("# Intro\n"))],
            &[("y/t.md", Some("x\n"))],
            &[("v1.md", Some("x\n")), ("v1.2.md", Some("x\n"))],
            &[("x/t.md", None)],
            &[("t.md", None), ("h/0001.md", Some("[[t]]\n[[v1]]\n"))],
        ];
        for (at, changes) in script.into_iter().enumerate() {
            let changes = changes
                .iter()
                .map(|(written, body)| match body {
                    Some(body) => {
                        held.insert((*written).to_string(), (*body).to_string());
                        Change::Upsert(derived(written, body))
                    }
                    None => {
                        held.remove(*written);
                        death(written)
                    }
                })
                .collect();
            apply_under(&mut store, changes, 0, &label);
            if at == 2 || at == 5 {
                let rebuilt_scratch = Scratch::new(&format!("{label}-rebuilt-{at}"));
                let mut rebuilt = rebuilt_scratch.open_under(order);
                pin_schema(&mut rebuilt, 0);
                apply_under(
                    &mut rebuilt,
                    held.iter()
                        .map(|(written, body)| Change::Upsert(derived(written, body)))
                        .collect(),
                    0,
                    &label,
                );
                assert_same(
                    &mut store,
                    &mut rebuilt,
                    &format!("{label} after step {at}"),
                );
            }
        }
    }
}

// ---- the write-work bar ----

/// What writing one more document the stem `hub` names cost a store holding
/// `links` documents `h/NNN.md` that each link `[[hub]]`, `multiplicity`
/// documents `m/NNN/hub.md` the link names, and `unrelated` documents
/// neither: the counters the write moved and the steps its re-decision took.
fn hub_write(links: usize, multiplicity: usize, unrelated: usize) -> (DerivationCounters, u64) {
    let label = format!("redecide-work-{links}-{multiplicity}-{unrelated}");
    let mut vault = Vault::new(&label, Sensitive);
    let mut documents: Vec<(String, &str)> = (0..multiplicity)
        .map(|at| (format!("m/{at:03}/hub.md"), "hub\n"))
        .collect();
    documents.extend((0..links).map(|at| (format!("h/{at:03}.md"), "[[hub]]\n")));
    documents.extend((0..unrelated).map(|at| (format!("u/{at:04}.md"), "[[elsewhere]]\n")));
    vault.apply(
        documents
            .iter()
            .map(|(at, body)| Change::Upsert(derived(at, body)))
            .collect::<Vec<_>>(),
    );

    let mut request = vault.store.begin_request();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(derived("new/hub.md", "hub\n"))],
            &[],
            &declared(),
        )
        .expect("writing one more hub");
    let steps = request.read_steps();
    (request.finish(), steps)
}

/// **A write's work follows its neighborhood, not the vault.** Writing one
/// more document a stem names re-decides every link to that stem: over a grid
/// of 20 and 270 links — 270 crosses the 256-link chunk boundary — crossed with
/// 2 and 50 documents the stem names, the write re-decides exactly the links,
/// resolves the one key once, reads the candidates it names once, and files
/// one finding per link. Its steps are additive in links and candidates, and
/// 30 vs 300 unrelated documents cost the write the same.
#[test]
fn a_writes_work_follows_the_neighborhood_not_the_vault() {
    let mut steps = BTreeMap::new();
    for links in [20, 270] {
        for multiplicity in [2, 50] {
            let (counters, taken) = hub_write(links, multiplicity, 0);
            let at = format!("({links}, {multiplicity})");
            assert_eq!(counted(&counters, "links_redecided"), links as u64, "{at}");
            assert_eq!(counted(&counters, "link_health_keys_resolved"), 1, "{at}");
            assert_eq!(
                counted(&counters, "link_health_candidates_read"),
                multiplicity as u64 + 1,
                "{at}"
            );
            assert_eq!(counted(&counters, "findings_written"), links as u64, "{at}");
            assert_eq!(
                counted(&counters, "findings_discarded"),
                links as u64,
                "{at}"
            );
            steps.insert((links, multiplicity), taken as i64);
        }
    }
    eprintln!("re-decision steps over the grid: {steps:?}");
    let more_links_among = |multiplicity| steps[&(270, multiplicity)] - steps[&(20, multiplicity)];
    let more_candidates_under = |links| steps[&(links, 50)] - steps[&(links, 2)];
    assert!(
        more_links_among(2) > 0 && more_candidates_under(20) > 0,
        "the grid does not move the work: {steps:?}"
    );
    assert_eq!(
        more_links_among(50),
        more_links_among(2),
        "more links cost more where the stem names more documents, so \
         the work multiplies links by candidates: {steps:?}"
    );
    assert_eq!(more_candidates_under(270), more_candidates_under(20));

    for (links, multiplicity) in [(20, 2), (270, 50)] {
        let (within, within_steps) = hub_write(links, multiplicity, 30);
        let (beside, beside_steps) = hub_write(links, multiplicity, 300);
        snapshot(&beside).assert_equal_counts(
            &snapshot(&within),
            &format!("({links}, {multiplicity}) beside ten times the unrelated documents"),
        );
        assert_eq!(
            beside_steps, within_steps,
            "({links}, {multiplicity}): ten times the unrelated documents moved the write's work"
        );
    }
}

/// What writing `zz/hub.md` cost a store under `order` holding `ignored`
/// documents `{place}/aNNNN/hub.md`, which `archive/**` keeps out of the class
/// `hub` opens where the root's order matches `place` to it, beside
/// `holder.md` linking `[[hub]]`: the counters the write moved, the steps its
/// re-decision took, and the findings it left at `holder.md`.
fn hub_write_beside_ignored(
    order: StoredPathOrder,
    place: &str,
    ignored: usize,
) -> (DerivationCounters, u64, Vec<Filed>) {
    let mut vault = Vault::new(
        &format!("redecide-ignored-{order:?}-{place}-{ignored}"),
        order,
    );
    let mut documents: Vec<(String, &str)> = (0..ignored)
        .map(|at| (format!("{place}/a{at:04}/hub.md"), "hub\n"))
        .collect();
    documents.push(("holder.md".to_string(), "[[hub]]\n"));
    vault.apply(
        documents
            .iter()
            .map(|(at, body)| Change::Upsert(derived(at, body)))
            .collect::<Vec<_>>(),
    );

    let mut request = vault.store.begin_request();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(derived("zz/hub.md", "hub\n"))],
            &[],
            &declared(),
        )
        .expect("writing the hub");
    let steps = request.read_steps();
    let counters = request.finish();
    (counters, steps, vault.findings("holder.md"))
}

/// What writing `hub.md` cost a store holding twenty documents that link
/// `[[hub]]` beside `beside` documents that each link a path under the folder
/// `folder`: the counters it moved and the steps its re-decision took.
fn folder_write(beside: usize, folder: &str) -> (DerivationCounters, u64) {
    let label = format!("redecide-folder-{beside}-{}", folder.trim_end_matches('/'));
    let mut vault = Vault::new(&label, Sensitive);
    let mut documents: Vec<(String, String)> = (0..20)
        .map(|at| (format!("h/{at:03}.md"), "[[hub]]\n".to_string()))
        .collect();
    documents.extend(
        (0..beside).map(|at| (format!("u{at:04}.md"), format!("[p]({folder}{at:04}.md)\n"))),
    );
    vault.apply(
        documents
            .iter()
            .map(|(at, body)| Change::Upsert(derived(at, body)))
            .collect::<Vec<_>>(),
    );
    let mut request = vault.store.begin_request();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(derived("hub.md", "hub\n"))],
            &[],
            &declared(),
        )
        .expect("writing the hub");
    let steps = request.read_steps();
    (request.finish(), steps)
}

/// **Class walks skip ignored members and path links spelled inside the class
/// range.** Both scaling checks assert exact VM step equality across 12.5x
/// increases in ignored members (20 vs 250) and in-range folder path links
/// (20 vs 250 against 250 elsewhere).
#[test]
fn class_walks_skip_ignored_members_and_path_links_in_range() {
    for (order, place) in [
        (Sensitive, "archive"),
        (Folding, "archive"),
        (Folding, "Archive"),
    ] {
        let at = format!("{order:?} {place}");
        let (few, few_steps, few_filed) = hub_write_beside_ignored(order, place, 20);
        let (many, many_steps, many_filed) = hub_write_beside_ignored(order, place, 250);
        assert_eq!(few_filed, Vec::new(), "{at}");
        assert_eq!(many_filed, Vec::new(), "{at}");
        assert_eq!(counted(&many, "links_redecided"), 1, "{at}");
        assert_eq!(counted(&many, "link_health_keys_resolved"), 1, "{at}");
        assert_eq!(counted(&many, "findings_discarded"), 1, "{at}");
        snapshot(&many)
            .assert_equal_counts(&snapshot(&few), &format!("{at}: more ignored members"));
        assert_eq!(
            many_steps, few_steps,
            "{at}: more ignored members moved the re-decision's work"
        );
    }

    let (counters, few) = folder_write(20, "hub/");
    assert_eq!(counted(&counters, "links_redecided"), 20);
    let (_, many) = folder_write(250, "hub/");
    let (_, elsewhere) = folder_write(250, "elsewhere/");
    eprintln!(
        "hub.md write steps: 20 under hub/ {few}, 250 under hub/ {many}, 250 elsewhere {elsewhere}"
    );
    assert_eq!(
        (few, many),
        (elsewhere, elsewhere),
        "path links under the folder `hub/` moved the work of a write to the class `hub/`"
    );
}

/// What killing `deaths` documents `d/NNNNN.md` in one changeset cost a store
/// holding them beside thirty documents that each link `[[elsewhere]]`,
/// and — where `neighborhood` — a document `h/NNNNN.md` for each that links
/// it by its stem and by its path: the counters the changeset moved, the
/// steps its re-decision took, and how long the changeset took.
fn mass_delete(
    deaths: usize,
    neighborhood: bool,
) -> (DerivationCounters, u64, std::time::Duration) {
    let label = format!("redecide-mass-delete-{deaths}-{neighborhood}");
    let mut vault = Vault::new(&label, Sensitive);
    let mut documents: Vec<(String, String)> = (0..deaths)
        .map(|at| (format!("d/{at:05}.md"), format!("alpha w{at}\n")))
        .collect();
    documents.extend((0..30).map(|at| (format!("u/{at:03}.md"), "[[elsewhere]]\n".to_string())));
    if neighborhood {
        documents.extend((0..deaths).map(|at| {
            (
                format!("h/{at:05}.md"),
                format!("[[{at:05}]]\n\n[p](../d/{at:05}.md)\n"),
            )
        }));
    }
    vault.apply(
        documents
            .iter()
            .map(|(at, body)| Change::Upsert(derived(at, body)))
            .collect::<Vec<_>>(),
    );

    let mut request = vault.store.begin_request();
    let started = std::time::Instant::now();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            (0..deaths)
                .map(|at| death(&format!("d/{at:05}.md")))
                .collect::<Vec<_>>(),
            &[],
            &declared(),
        )
        .expect("the mass delete");
    let took = started.elapsed();
    let steps = request.read_steps();
    (request.finish(), steps, took)
}

/// **Chunked key resolution, filled-key totals across non-adjacent chunks, and
/// mass deletes without links all stay bounded.** Every sub-case crosses
/// `LINK_HEALTH_CHUNK = 256`.
#[test]
fn chunked_key_resolution_filled_totals_and_mass_delete_stay_bounded() {
    // 270 links (> 256 chunk) to `hub.md` share `hub/` and `hub.md/`; each key
    // is resolved once across chunks.
    {
        let mut vault = Vault::new("redecide-cross-class-chunks", Sensitive);
        let mut documents: Vec<(String, &str)> = (0..2)
            .map(|at| (format!("m/{at:03}/hub.md"), "hub\n"))
            .collect();
        documents.extend((0..270).map(|at| (format!("h/{at:03}.md"), "[[hub.md]]\n")));
        vault.apply(
            documents
                .iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect::<Vec<_>>(),
        );

        let mut request = vault.store.begin_request();
        request
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(derived("new/hub.md", "hub\n"))],
                &[],
                &declared(),
            )
            .expect("writing one more hub");
        let counters = request.finish();
        assert_eq!(counted(&counters, "links_redecided"), 270);
        assert_eq!(counted(&counters, "link_health_keys_resolved"), 2);
        assert_eq!(counted(&counters, "link_health_candidates_read"), 3);
        assert_eq!(counted(&counters, "findings_written"), 270);
    }

    // A filled key's total (20 hubs > CANDIDATE_HEAD = 5) is counted once even
    // when chunks holding `hub/` are separated by chunks holding `elsewhere/`.
    {
        let mut vault = Vault::new("redecide-filled-key-apart", Sensitive);
        vault.apply(
            (0..20)
                .map(|at| Change::Upsert(derived(&format!("m/{at:03}/hub.md"), "hub\n")))
                .collect::<Vec<_>>(),
        );

        let hubs = "[[hub]]\n".repeat(PAGE);
        let elsewhere = "[[elsewhere]]\n".repeat(PAGE);
        let written: Vec<Change> = (0..4)
            .map(|at| {
                let body = if at % 2 == 0 { &hubs } else { &elsewhere };
                Change::Upsert(derived(&format!("w/{at}.md"), body))
            })
            .collect();
        let mut request = vault.store.begin_request();
        request
            .apply_increment(IncrementProvenance::Derived, written, &[], &declared())
            .expect("writing four documents");
        let counters = request.finish();
        assert_eq!(counted(&counters, "links_redecided"), 4 * PAGE as u64);
        assert_eq!(counted(&counters, "link_health_keys_resolved"), 4);
        // The twenty counted once, and a head of five read once more.
        assert_eq!(counted(&counters, "link_health_candidates_read"), 20 + 5);
        assert_eq!(counted(&counters, "findings_written"), 4 * PAGE as u64);
    }

    // Mass delete of 270 documents (> 256 occupancy chunk) with and without
    // incoming links stays within STEPS_PER_EMPTY_KEY per class and path key.
    {
        const DEATHS: usize = 270;
        let (quiet, quiet_steps, quiet_took) = mass_delete(DEATHS, false);
        let (busy, busy_steps, busy_took) = mass_delete(DEATHS, true);
        eprintln!(
            "{DEATHS} deaths: no neighborhood {quiet_steps} steps in {quiet_took:?}, \
             a link each {busy_steps} steps in {busy_took:?}"
        );
        assert_eq!(counted(&quiet, "links_redecided"), 0);
        assert_eq!(counted(&busy, "links_redecided"), 2 * DEATHS as u64);
        let keys = (DEATHS * 2) as u64;
        assert!(
            quiet_steps <= STEPS_PER_EMPTY_KEY * keys,
            "{DEATHS} deaths no link reaches took {quiet_steps} steps, more than \
             {STEPS_PER_EMPTY_KEY} for each of the {keys} classes and paths they name"
        );
        assert!(
            busy_steps > quiet_steps,
            "the links the deaths reach cost nothing: {busy_steps} against {quiet_steps}"
        );
    }
}

// ---- an in-place rewrite ----

/// The hub the in-place cases rewrite: two headings, a block, and two links
/// of its own — one to a document that stands, one to nothing.
const HUB: &str = "# Intro\n\n## Intro Two\n\nA paragraph. ^blk\n\n[[own]]\n\n[[nowhere]]\n";

/// [`HUB`] with its first heading, its second and its block written as
/// given, and `added` between them.
fn hub_body(intro: &str, two: &str, added: &str, block: &str) -> String {
    format!("{intro}\n\n{added}{two}\n\nA paragraph. {block}\n\n[[own]]\n\n[[nowhere]]\n")
}

/// The links [`HUB`] holds.
const HUB_OWN_LINKS: u64 = 2;

/// What each holder `h/NNN.md` links the hub by: by its stem, with a heading
/// it lacks, with a heading and the block it holds, by its path, bare and
/// with a heading it lacks, and by its stem with the second heading's slug.
/// The path link with the heading it lacks files a missing anchor keyed by
/// the path `hub.md` and, through its candidate's name `hub`, under the class
/// `hub/`, which no key of the link reaches.
const IN_LINKS: &str = "[[hub]]\n\n[[hub#Nope]]\n\n[[hub#Intro]]\n\n[[hub#^blk]]\n\n\
                        [p](../hub.md)\n\n[q](../hub.md#Nope)\n\n[[hub#intro-two]]\n";

/// The links [`IN_LINKS`] holds.
const IN_LINKS_PER_HOLDER: u64 = 7;

/// A vault under `order` holding `hub.md` as [`HUB`], `own.md`, and
/// `holders` documents `h/NNN.md` each holding [`IN_LINKS`], beside the
/// documents it holds.
fn hub_vault(
    label: &str,
    order: StoredPathOrder,
    holders: usize,
) -> (Vault, BTreeMap<String, String>) {
    let mut vault = Vault::new(label, order);
    let mut held: BTreeMap<String, String> = BTreeMap::from([
        ("hub.md".to_string(), HUB.to_string()),
        ("own.md".to_string(), "own\n".to_string()),
    ]);
    held.extend((0..holders).map(|at| (format!("h/{at:03}.md"), IN_LINKS.to_string())));
    vault.apply(
        held.iter()
            .map(|(at, body)| Change::Upsert(derived(at, body)))
            .collect::<Vec<_>>(),
    );
    (vault, held)
}

/// Every finding `store` holds at a path other than `except`, as the
/// testkit's comparator reads them.
fn findings_beside(
    store: &mut Store,
    except: &str,
) -> Vec<norn_testkit::equivalence::ProjectedFinding> {
    StoreProjection::read(store)
        .expect("a projection")
        .findings()
        .iter()
        .filter(|finding| finding.path != except)
        .cloned()
        .collect()
}

/// Apply `changes` to `vault` as one changeset, and hand back what it
/// derived and the steps its re-decision took.
fn measured(vault: &mut Vault, changes: Vec<Change>) -> (DerivationCounters, u64) {
    let mut request = vault.store.begin_request();
    request
        .apply_increment(IncrementProvenance::Derived, changes, &[], &declared())
        .unwrap_or_else(|refusal| panic!("{:?}: a changeset: {refusal}", vault.order));
    let steps = request.read_steps();
    (request.finish(), steps)
}

/// **In-place rewrite work follows only its own links and moved anchors**.
/// Without moved anchors, steps are identical beside 10 vs 100
/// holders; with a moved heading, steps grow with holders naming that heading
/// and are identical beside 5 vs 50 holders naming other anchors or another
/// document in the same class.
#[test]
fn in_place_rewrite_work_follows_only_own_and_moved_anchor_links() {
    for order in [Sensitive, Folding] {
        let mut steps = BTreeMap::new();
        for holders in [10, 100] {
            let label = format!("redecide-in-place-{order:?}-{holders}");
            let (mut vault, mut held) = hub_vault(&label, order, holders);
            let before = findings_beside(&mut vault.store, "hub.md");
            assert!(
                before.iter().any(|finding| {
                    finding.path == "h/000.md"
                        && finding.kind == FindingKind::MissingHeading.as_str()
                        && finding.path_keys.contains("hub.md")
                        && finding.class_keys.contains("hub/")
                }),
                "{order:?}: no holder's path link carries a finding under its candidate's class: \
                 {before:#?}"
            );
            assert_eq!(vault.findings("hub.md"), [broken(1)], "{order:?}");

            let rewritten = "# Intro\n\nA line before the second heading.\n\n## Intro Two\n\n\
                             The paragraph, reworded. ^blk\n\n[[own]]\n\n[[nowhere]]\n\n\
                             [[elsewhere]]\n";
            held.insert("hub.md".to_string(), rewritten.to_string());
            let (counters, taken) = measured(
                &mut vault,
                vec![Change::Upsert(derived("hub.md", rewritten))],
            );
            let at = format!("{order:?} beside {holders} holders");
            assert_eq!(counted(&counters, "links_redecided"), 3, "{at}");
            assert_eq!(counted(&counters, "findings_discarded"), 1, "{at}");
            assert_eq!(counted(&counters, "findings_written"), 2, "{at}");
            assert_eq!(
                findings_beside(&mut vault.store, "hub.md"),
                before,
                "{at}: a holder's findings moved"
            );
            assert_eq!(vault.findings("hub.md"), [broken(1), broken(2)], "{at}");
            assert_rebuilds(&mut vault.store, order, &held, &at);
            steps.insert(holders, taken);
        }
        assert_eq!(
            steps[&10], steps[&100],
            "{order:?}: ten times the holders moved an in-place rewrite's work: {steps:?}"
        );
    }

    let vault_of = |label: &str, order, naming: usize, others: usize| {
        let mut vault = Vault::new(label, order);
        let mut held: BTreeMap<String, String> = BTreeMap::from([
            ("hub.md".to_string(), HUB.to_string()),
            ("own.md".to_string(), "own\n".to_string()),
            ("z/hub.md".to_string(), "# Intro\n".to_string()),
        ]);
        held.extend((0..naming).map(|at| (format!("n/{at:03}.md"), "[[hub#Intro]]\n".to_string())));
        held.extend((0..others).map(|at| {
            (
                format!("o/{at:03}.md"),
                "[[hub#Intro Two]]\n\n[[hub#^blk]]\n\n[[hub#Nope]]\n".to_string(),
            )
        }));
        held.extend(
            (0..others).map(|at| (format!("s/{at:03}.md"), "[[z/hub#Intro]]\n".to_string())),
        );
        vault.apply(
            held.iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect::<Vec<_>>(),
        );
        (vault, held)
    };
    let renamed = hub_body("# Other", "## Intro Two", "", "^blk");
    for order in [Sensitive, Folding] {
        let mut steps = BTreeMap::new();
        for (naming, others) in [(5, 5), (5, 50), (50, 5)] {
            let at = format!("{order:?} beside {naming} naming and {others} other holders");
            let (mut vault, mut held) = vault_of(
                &format!("redecide-anchor-work-{order:?}-{naming}-{others}"),
                order,
                naming,
                others,
            );
            held.insert("hub.md".to_string(), renamed.clone());
            let (counters, taken) = measured(
                &mut vault,
                vec![Change::Upsert(derived("hub.md", &renamed))],
            );
            assert_eq!(
                counted(&counters, "links_redecided"),
                HUB_OWN_LINKS + naming as u64,
                "{at}"
            );
            assert_rebuilds(&mut vault.store, order, &held, &at);
            steps.insert((naming, others), taken);
        }
        assert_eq!(
            steps[&(5, 5)],
            steps[&(5, 50)],
            "{order:?}: links naming other values or another document moved a renamed \
             heading's work: {steps:?}"
        );
        assert!(
            steps[&(50, 5)] > steps[&(5, 5)],
            "{order:?}: the links naming the renamed heading cost nothing: {steps:?}"
        );
    }
}

/// **In-place anchor moves, marked readings, and links reached by multiple
/// arms each re-decide once**.
#[test]
fn in_place_anchor_moves_and_multi_arm_reach_redecide_once() {
    // Anchor-value moves: heading rename, addition, reading-only, slug-only,
    // block rename, and case-only respelling.
    const HOLDERS: usize = 4;
    let naming = |per_holder: u64| HUB_OWN_LINKS + per_holder * HOLDERS as u64;
    let reach = naming(1);
    let holder_with = |nope: bool, missing: &[u64]| {
        let mut ordinals: Vec<u64> = missing.to_vec();
        if !nope {
            ordinals.extend([1, 5]);
        }
        ordinals.sort();
        ordinals
            .into_iter()
            .map(|ordinal| match ordinal {
                3 => missing_block(ordinal, "hub.md"),
                _ => missing_heading(ordinal, "hub.md"),
            })
            .collect::<Vec<Filed>>()
    };
    let standing = holder_with(false, &[]);
    let hub = |intro: &str, two: &str, added: &str, block: &str| hub_body(intro, two, added, block);
    let script: [(&str, String, u64, Vec<Filed>); 11] = [
        (
            "the heading renamed",
            hub("# Other", "## Intro Two", "", "^blk"),
            reach,
            holder_with(false, &[2]),
        ),
        (
            "the heading restored",
            HUB.to_string(),
            reach,
            standing.clone(),
        ),
        (
            "a heading added",
            hub("# Intro", "## Intro Two", "## Nope\n\n", "^blk"),
            naming(2),
            holder_with(true, &[]),
        ),
        (
            "the heading removed",
            HUB.to_string(),
            naming(2),
            standing.clone(),
        ),
        (
            "a reading moved where the slug stays",
            hub("# Intro!", "## Intro Two", "", "^blk"),
            reach,
            holder_with(false, &[2]),
        ),
        (
            "the reading restored",
            HUB.to_string(),
            reach,
            standing.clone(),
        ),
        (
            "a slug moved where the reading stays",
            hub("# Intro", "## Intro  Two", "", "^blk"),
            reach,
            holder_with(false, &[6]),
        ),
        (
            "the slug restored",
            HUB.to_string(),
            reach,
            standing.clone(),
        ),
        (
            "the block renamed",
            hub("# Intro", "## Intro Two", "", "^b2"),
            reach,
            holder_with(false, &[3]),
        ),
        (
            "the block restored",
            HUB.to_string(),
            reach,
            standing.clone(),
        ),
        (
            "a heading respelled only in case",
            hub("# INTRO", "## intro two", "", "^blk"),
            HUB_OWN_LINKS,
            standing.clone(),
        ),
    ];
    for order in [Sensitive, Folding] {
        let label = format!("redecide-in-place-anchor-{order:?}");
        let (mut vault, mut held) = hub_vault(&label, order, HOLDERS);
        assert_eq!(vault.findings("h/000.md"), standing, "{order:?}");
        for (idx, (said, body, redecided, expected)) in script.iter().enumerate() {
            let at = format!("{order:?}: {said}");
            held.insert("hub.md".to_string(), body.clone());
            let (counters, _) = measured(&mut vault, vec![Change::Upsert(derived("hub.md", body))]);
            assert_eq!(counted(&counters, "links_redecided"), *redecided, "{at}");
            for holder in ["h/000.md", "h/003.md"] {
                assert_eq!(&vault.findings(holder), expected, "{at}: {holder}");
            }
            if idx % 2 == 0 || idx + 1 == script.len() {
                assert_rebuilds(&mut vault.store, order, &held, &at);
            }
        }

        // Names move + anchor move in one changeset holds one finding.
        let at = format!("{order:?}");
        let mut vault = Vault::new(&format!("redecide-anchor-and-names-{order:?}"), order);
        let mut held: BTreeMap<String, String> = BTreeMap::from([
            ("a/note.md".to_string(), "# Here\n".to_string()),
            ("h.md".to_string(), "[q](./a/note.md#Gone)\n".to_string()),
        ]);
        vault.apply(
            held.iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "a/note.md")],
            "{at}"
        );
        held.insert("a/note.md".to_string(), "# Gone\n".to_string());
        held.insert("b/note.md".to_string(), "b\n".to_string());
        vault.apply(vec![
            Change::Upsert(derived("a/note.md", "# Gone\n")),
            Change::Upsert(derived("b/note.md", "b\n")),
        ]);
        assert_eq!(vault.findings("h.md"), [], "{at}: the anchor now stands");
        assert_rebuilds(&mut vault.store, order, &held, &at);
        held.insert("a/note.md".to_string(), "# Here\n".to_string());
        held.remove("b/note.md");
        vault.apply(vec![
            Change::Upsert(derived("a/note.md", "# Here\n")),
            death("b/note.md"),
        ]);
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "a/note.md")],
            "{at}"
        );
        assert_rebuilds(&mut vault.store, order, &held, &at);

        // Marked reading (`### Intro`) reaches links naming it.
        let mut vault = Vault::new(&format!("redecide-marked-reading-{order:?}"), order);
        let mut held = BTreeMap::from([
            ("t.md".to_string(), "# Other\n".to_string()),
            ("h.md".to_string(), "[[t### Intro]]\n".to_string()),
        ]);
        vault.write(&[("t.md", "# Other\n"), ("h.md", "[[t### Intro]]\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "t.md")],
            "{order:?}"
        );
        for (body, expected) in [
            ("# Intro\n", vec![]),
            ("# Other\n", vec![missing_heading(0, "t.md")]),
        ] {
            let at = format!("{order:?}: t.md as {body:?}");
            held.insert("t.md".to_string(), body.to_string());
            assert_eq!(
                redecided_by(&mut vault, upserts(&[("t.md", body)]), &[]),
                1,
                "{at}"
            );
            assert_eq!(vault.findings("h.md"), expected, "{at}");
            assert_rebuilds(&mut vault.store, order, &held, &at);
        }

        // Links reached by two arms are each judged once.
        let case = |label: &str| Vault::new(&format!("redecide-once-{label}-{order:?}"), order);

        let mut vault = case("two-values");
        vault.write(&[("t.md", "# Other\n"), ("h.md", "[[t#nope]]\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "t.md")],
            "{order:?}"
        );
        let redecided = redecided_by(&mut vault, upserts(&[("t.md", "# nope\n")]), &[]);
        assert_eq!(
            (redecided, vault.findings("h.md")),
            (1, vec![]),
            "{order:?}: two values"
        );

        let mut vault = case("class");
        vault.write(&[("t.md", "# Other\n"), ("h.md", "[[t#Nope]]\n")]);
        let redecided = redecided_by(
            &mut vault,
            upserts(&[("t.md", "# Nope\n"), ("archive/t.md", "plain\n")]),
            &[],
        );
        assert_eq!(
            (redecided, vault.findings("h.md")),
            (1, vec![]),
            "{order:?}: class"
        );

        let mut vault = case("path");
        vault.write(&[("v1.2.md", "# Other\n"), ("h.md", "[p](./v1.2#Nope)\n")]);
        let redecided = redecided_by(
            &mut vault,
            vec![
                Change::Upsert(derived("v1.2.md", "# Nope\n")),
                Change::FileBirth { path: path("v1.2") },
            ],
            &[],
        );
        assert_eq!(redecided, 1, "{order:?}: path");

        let mut vault = case("directory");
        vault.write(&[("x/t.md", "# Other\n"), ("h.md", "[p](/x/t.md#Nope)\n")]);
        assert_eq!(
            vault.findings("h.md"),
            [missing_heading(0, "x/t.md")],
            "{order:?}"
        );
        let redecided = redecided_by(
            &mut vault,
            upserts(&[("x/t.md", "# Nope\n")]),
            &[DerivedFinding {
                facts: crate::health::directory_mark("x"),
                replaces: None,
                bytes_hash: None,
            }],
        );
        assert_eq!(redecided, 1, "{order:?}: directory");

        let mut vault = case("self");
        vault.write(&[("t.md", "# Other\n\n[[#Nope]]\n")]);
        let redecided = redecided_by(
            &mut vault,
            upserts(&[("t.md", "# Nope\n\n[[#Nope]]\n")]),
            &[],
        );
        assert_eq!(
            (redecided, vault.findings("t.md")),
            (1, vec![]),
            "{order:?}: self"
        );
    }
}

/// What one changeset carrying `findings` re-decided.
fn redecided_by(vault: &mut Vault, changes: Vec<Change>, findings: &[DerivedFinding<'_>]) -> u64 {
    let mut request = vault.store.begin_request();
    request
        .apply_increment(IncrementProvenance::Derived, changes, findings, &declared())
        .unwrap_or_else(|refusal| panic!("{:?}: a changeset: {refusal}", vault.order));
    counted(&request.finish(), "links_redecided")
}

/// **Multi-page hub rewrites and changesets crossing the 256-key occupancy
/// chunk boundary both equal a from-zero rebuild**.
#[test]
fn multi_page_hub_rewrites_and_multi_chunk_key_changesets_equal_rebuild() {
    let links = [
        "[[t#Nope]]",
        "[[t.md#nope]]",
        "[[vault://t#Nope]]",
        "[p](./t.md#Nope)",
        "[[t### Nope]]",
        "[[t#A]]",
        "[[x/t#Nope]]",
    ];
    for (order, holders) in [(Sensitive, 2 * PAGE + 7), (Folding, PAGE + 7)] {
        let mut vault = Vault::new(&format!("redecide-hub-pages-{order:?}"), order);
        let mut held: BTreeMap<String, String> = BTreeMap::from([
            ("t.md".to_string(), "# A\n\n## Setup\n".to_string()),
            ("y/t.md".to_string(), "# Nope\n".to_string()),
            ("archive/t.md".to_string(), "# A\n".to_string()),
        ]);
        held.extend((0..holders).map(|at| {
            (
                format!("h/{at:03}.md"),
                format!("{}\n", links[at % links.len()]),
            )
        }));
        vault.apply(
            held.iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect::<Vec<_>>(),
        );
        held.remove("y/t.md");
        vault.kill("y/t.md");

        let mut changes = vec![Change::Upsert(derived("t.md", "# X\n\n## Setup\n"))];
        for at in (0..holders).step_by(5) {
            let at = format!("h/{at:03}.md");
            let body = format!("{}\n\nmore\n", held[&at].trim_end());
            held.insert(at.clone(), body.clone());
            changes.push(Change::Upsert(derived(&at, &body)));
        }
        held.insert("t.md".to_string(), "# Nope\n\n## Setup\n".to_string());
        changes.push(Change::Upsert(derived("t.md", "# Nope\n\n## Setup\n")));
        vault.apply(changes);
        assert_rebuilds(&mut vault.store, order, &held, &format!("{order:?}: twice"));

        held.insert("t.md".to_string(), "# A\n\n## Setup\n".to_string());
        held.remove("archive/t.md");
        held.insert("x/t.md".to_string(), "# Nope\n".to_string());
        vault.apply(vec![
            Change::Upsert(derived("t.md", "# A\n\n## Setup\n")),
            death("archive/t.md"),
            Change::Upsert(derived("x/t.md", "# Nope\n")),
        ]);

        held.insert("t.md".to_string(), "# Nope\n".to_string());
        vault.write(&[("t.md", "# Nope\n")]);
        assert_rebuilds(
            &mut vault.store,
            order,
            &held,
            &format!("{order:?}: one heading"),
        );
    }

    // 260 killed fillers + 1 write = 261 classes & paths (> 256 occupancy chunk),
    // putting `k259/`, `f/k258.md`, and `zzz/` in the second chunk.
    const FILLERS: usize = 260;
    for order in [Sensitive, Folding] {
        let label = format!("redecide-second-chunk-{order:?}");
        let mut vault = Vault::new(&label, order);
        let mut held: BTreeMap<String, String> = BTreeMap::new();
        let holder = "[p](x/zzz.md#Nope)\n\n[[k259]]\n\n[p](f/k258.md)\n";
        let mut first = vec![
            ("a.md".to_string(), holder.to_string()),
            ("x/zzz.md".to_string(), String::new()),
        ];
        first.extend((0..FILLERS).map(|at| (format!("f/k{at:03}.md"), String::new())));
        for (at, body) in &first {
            held.insert(at.clone(), body.clone());
        }
        vault.apply(
            first
                .iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            vault.findings("a.md"),
            [missing_heading(0, "x/zzz.md")],
            "{order:?}"
        );
        assert_eq!(named(&mut vault.store, "a.md"), [vec!["zzz".to_string()]]);

        let mut second: Vec<Change> = (0..FILLERS)
            .map(|at| {
                let at = format!("f/k{at:03}.md");
                held.remove(&at);
                death(&at)
            })
            .collect();
        held.insert("y/zzz.md".to_string(), String::new());
        second.push(Change::Upsert(derived("y/zzz.md", "")));
        vault.apply(second);

        assert_eq!(
            vault.findings("a.md"),
            [missing_heading(0, "x/zzz.md"), broken(1), broken(2)],
            "{order:?}"
        );
        assert_eq!(
            named(&mut vault.store, "a.md"),
            [vec!["x/zzz".to_string()], Vec::new(), Vec::new()],
            "{order:?}"
        );
        assert_rebuilds(&mut vault.store, order, &held, &label);
    }
}

/// **Non-in-place writes and admitting-count moves reach every link to their
/// names**.
#[test]
fn non_in_place_writes_and_admitting_count_changes_reach_all_links() {
    const HOLDERS: u64 = 4;
    let in_links = IN_LINKS_PER_HOLDER * HOLDERS;
    let in_suffix = (IN_LINKS_PER_HOLDER - 1) * HOLDERS;
    for order in [Sensitive, Folding] {
        let label = format!("redecide-not-in-place-{order:?}");
        let (mut vault, mut held) = hub_vault(&label, order, HOLDERS as usize);
        let names_alone = || {
            vec![Change::Unreadable {
                path: path("hub.md"),
            }]
        };
        let script: [(&str, Vec<Change>, u64, usize); 10] = [
            ("the hub's names alone", names_alone(), in_links, 0),
            (
                "the hub readable again",
                upserts(&[("hub.md", HUB)]),
                in_links + HUB_OWN_LINKS,
                2,
            ),
            ("the hub's names alone again", names_alone(), in_links, 0),
            (
                "the hub readable with no anchor",
                upserts(&[("hub.md", "")]),
                in_links,
                5,
            ),
            (
                "the hub as it was",
                upserts(&[("hub.md", HUB)]),
                HUB_OWN_LINKS + 3 * HOLDERS,
                2,
            ),
            (
                "the hub respelled by case",
                vec![death("hub.md"), Change::Upsert(derived("Hub.md", HUB))],
                in_links + HUB_OWN_LINKS,
                2,
            ),
            (
                "the hub respelled back",
                vec![Change::Upsert(derived("hub.md", HUB)), death("Hub.md")],
                in_links + HUB_OWN_LINKS,
                2,
            ),
            (
                "a second hub born",
                upserts(&[("x/hub.md", "")]),
                in_suffix,
                2,
            ),
            ("the second hub dead", vec![death("x/hub.md")], in_suffix, 2),
            (
                "the hub renamed",
                vec![death("hub.md"), Change::Upsert(derived("y/hub.md", HUB))],
                in_links + HUB_OWN_LINKS,
                3,
            ),
        ];
        let mut readable = true;
        for (said, changes, reach, filed) in script {
            let at = format!("{order:?}: {said}");
            for change in &changes {
                match change {
                    Change::Upsert(facts) => {
                        readable = true;
                        held.insert(facts.path.as_str().to_string(), facts.body.clone());
                    }
                    Change::Death { path, .. } => {
                        held.remove(path.as_str());
                    }
                    Change::Unreadable { .. } => readable = false,
                    other => unreachable!("{other:?}"),
                }
            }
            let (counters, _) = measured(&mut vault, changes);
            assert_eq!(counted(&counters, "links_redecided"), reach, "{at}");
            assert_eq!(vault.findings("h/000.md").len(), filed, "{at}");
            if readable {
                assert_rebuilds(&mut vault.store, order, &held, &at);
            }
        }

        // Admitting-count change after schema re-pin reaches every link to it.
        let label = format!("redecide-admitting-{order:?}");
        let scratch = Scratch::new(&label);
        let mut store = scratch.open_under(order);
        pin_schema(&mut store, 0);
        let held: BTreeMap<String, String> = BTreeMap::from([
            ("holder.md".to_string(), "[[hub]]\n".to_string()),
            ("a/hub.md".to_string(), "a\n".to_string()),
            ("archive/hub.md".to_string(), "archived\n".to_string()),
        ]);
        apply_under(
            &mut store,
            held.iter()
                .map(|(at, body)| Change::Upsert(derived(at, body)))
                .collect(),
            0,
            &label,
        );
        assert_eq!(filed(&mut store, "holder.md"), [], "{order:?}");
        for (schema, after) in [
            (2, vec![ambiguous(0, &["a/hub.md", "archive/hub.md"], 2)]),
            (0, Vec::new()),
        ] {
            let at = format!("{order:?} under {}", SCHEMAS[schema].0);
            pin_schema(&mut store, schema);
            for (written, reach) in [("holder.md", 1), ("a/hub.md", 0), ("archive/hub.md", 1)] {
                let mut request = store.begin_request();
                request
                    .apply_increment(
                        IncrementProvenance::Derived,
                        [Change::Upsert(derived(written, &held[written]))],
                        &[],
                        &declared_by(schema),
                    )
                    .unwrap_or_else(|refusal| panic!("{at}: {refusal}"));
                assert_eq!(
                    counted(&request.finish(), "links_redecided"),
                    reach,
                    "{at}: writing {written}"
                );
            }
            assert_eq!(filed(&mut store, "holder.md"), after, "{at}");
            let rebuilt_scratch = Scratch::new(&format!("{label}-rebuilt-{schema}"));
            let mut rebuilt = rebuilt_scratch.open_under(order);
            pin_schema(&mut rebuilt, schema);
            apply_under(
                &mut rebuilt,
                held.iter()
                    .map(|(at, body)| Change::Upsert(derived(at, body)))
                    .collect(),
                schema,
                &at,
            );
            assert_same(&mut store, &mut rebuilt, &at);
        }
    }
}

// ---- incremental equals rebuild over in-place rewrites ----

/// The lines a document's anchors are made of in [`mixed_step`]: headings,
/// one a case twin of another, one whose reading is another's slug, one
/// whose reading is a block id, an empty one and a non-ASCII one, and
/// paragraphs carrying block ids.
const ANCHOR_LINES: [&str; 14] = [
    "# Intro",
    "## Setup",
    "# intro",
    "A paragraph. ^blk",
    "An item. ^b2",
    "## Nope",
    "# Intro Two",
    "# intro-two",
    "### Deep",
    "# blk",
    "# setup",
    "#",
    "# Café",
    "Other para. ^nope",
];

/// Links naming the values [`ANCHOR_LINES`] holds, in each way a link is
/// read: by suffix and by path, with and without `.md`, rooted and by
/// `vault://`, by text reading, marked reading and slug, by block id, and
/// within the holding document — so a moved anchor value reaches some link
/// in most scripts.
const ANCHORED_LINKS: [&str; 36] = [
    "[[t#Nope]]",
    "[[t#nope]]",
    "[[t#Setup]]",
    "[[x/t#setup]]",
    "[[t#^b2]]",
    "[p](./t.md#Nope)",
    "[p](../t.md#Intro)",
    "[[vault://t#Setup]]",
    "[[h#Intro]]",
    "[[#Nope]]",
    "[[#^b2]]",
    "[[a#^blk]]",
    "[[t### Intro]]",
    "[[t#### Deep]]",
    "[[t#intro-two]]",
    "[[t#Intro Two]]",
    "[[t.md#Setup]]",
    "[[vault://x/t#Intro]]",
    "[[vault://t.md#intro-two]]",
    "[[T#Intro]]",
    "![[t#Intro]]",
    "[[t#blk]]",
    "[[t#^nope]]",
    "[[t/x#Intro]]",
    "[[v1.2#Intro]]",
    "[[v1.2.md#Setup]]",
    "[[t.md.md#Deep]]",
    "[[t###]]",
    "[[t## Setup]]",
    "[p](/t.md#Setup)",
    "[p](t.md#intro-two)",
    "[[x/t#Café]]",
    "[[t#Cafe]]",
    "[[#Intro Two]]",
    "[[archive/t#Intro]]",
    "[[u#Intro]]",
];

/// The lines a body's rewritable rest is made of: [`LINES`] without its
/// anchors, [`ANCHORED_LINKS`], and plain prose.
fn rest_line(rng: &mut Rng) -> &'static str {
    loop {
        let line = match rng.below(5) {
            0 => rng.pick(&["Plain words.", "Other words.", "A third remark."]),
            1 => rng.pick(&ANCHORED_LINKS),
            _ => rng.pick(&LINES),
        };
        if !ANCHOR_LINES.contains(&line) && !LINES[..5].contains(&line) {
            return line;
        }
    }
}

/// One document as [`mixed_step`] holds it: its anchor lines in order, and
/// the rest of its lines, each placed after the anchor line it follows.
#[derive(Clone, Debug)]
struct Composed {
    anchors: Vec<&'static str>,
    rest: Vec<(usize, &'static str)>,
}

impl Composed {
    fn random(rng: &mut Rng) -> Self {
        let anchors: Vec<&'static str> =
            (0..rng.below(4)).map(|_| rng.pick(&ANCHOR_LINES)).collect();
        let mut composed = Composed {
            anchors,
            rest: Vec::new(),
        };
        composed.rewrite_rest(rng);
        composed
    }

    /// Its rest drawn again, its anchor lines kept in order: a rewrite in
    /// place that moves no anchor value.
    fn rewrite_rest(&mut self, rng: &mut Rng) {
        let mut rest: Vec<(usize, &'static str)> = (0..rng.below(6))
            .map(|_| (rng.below(self.anchors.len() + 1), rest_line(rng)))
            .collect();
        rest.sort_by_key(|(after, _)| *after);
        self.rest = rest;
    }

    /// One anchor line added, removed or replaced, its rest kept.
    fn move_an_anchor(&mut self, rng: &mut Rng) {
        match (rng.below(3), self.anchors.is_empty()) {
            (0, _) | (_, true) => {
                let at = rng.below(self.anchors.len() + 1);
                self.anchors.insert(at, rng.pick(&ANCHOR_LINES));
            }
            (1, false) => {
                self.anchors.remove(rng.below(self.anchors.len()));
            }
            _ => {
                let at = rng.below(self.anchors.len());
                self.anchors[at] = rng.pick(&ANCHOR_LINES);
            }
        }
        let last = self.anchors.len();
        for (after, _) in &mut self.rest {
            *after = (*after).min(last);
        }
    }

    fn body(&self) -> String {
        let mut body = String::new();
        let mut rest = self.rest.iter().peekable();
        for at in 0..=self.anchors.len() {
            while let Some((_, line)) = rest.next_if(|(after, _)| *after == at) {
                body.push_str(line);
                body.push_str("\n\n");
            }
            if let Some(anchor) = self.anchors.get(at) {
                body.push_str(anchor);
                body.push_str("\n\n");
            }
        }
        body
    }
}

/// What a path holds in [`mixed_step`]'s script: a readable document, or its
/// names alone.
type MixedHeld = BTreeMap<String, Option<Composed>>;

/// The change writing what `held` holds at `at`.
fn mixed_change(at: &str, held: &Option<Composed>) -> Change {
    match held {
        Some(composed) => Change::Upsert(derived(at, &composed.body())),
        None => Change::Unreadable { path: path(at) },
    }
}

/// The spelling `held` already holds of the path `at` names under `order`.
fn mixed_spelling(order: StoredPathOrder, held: &MixedHeld, at: &str) -> Option<String> {
    match order {
        Sensitive => held.contains_key(at).then(|| at.to_string()),
        Folding => held
            .keys()
            .find(|spelled| spelled.eq_ignore_ascii_case(at))
            .cloned(),
    }
}

/// One changeset of exactly `size` entries over the paths `held` holds on a
/// root under `order`, weighted toward rewrites in place: a live document's
/// body rewritten with its anchors kept, or as often with one anchor moved; a
/// fresh write; a death; a rename; a readable document left with its names
/// alone; and a names-only row read again. Beside the changes it hands back
/// the path key of each readable document whose anchor it moved in place.
fn mixed_step(
    rng: &mut Rng,
    order: StoredPathOrder,
    held: &mut MixedHeld,
    size: usize,
) -> (Vec<Change>, String, BTreeSet<String>) {
    let mut changes = Vec::new();
    let mut said = Vec::new();
    let mut anchors_moved = BTreeSet::new();
    while changes.len() < size {
        let live: Vec<String> = held.keys().cloned().collect();
        let pick_live = |rng: &mut Rng| live[rng.below(live.len())].clone();
        let roll = if live.is_empty() { 0 } else { rng.below(20) };
        match roll {
            0..=2 => {
                let at = rng.pick(&PLACES).to_string();
                let at = mixed_spelling(order, held, &at).unwrap_or(at);
                let composed = Composed::random(rng);
                said.push(format!("write {at} {:?}", composed.body()));
                changes.push(Change::Upsert(derived(&at, &composed.body())));
                held.insert(at, Some(composed));
            }
            3..=12 => {
                let at = pick_live(rng);
                let readable = held[&at].is_some();
                let mut composed = held[&at].clone().unwrap_or_else(|| Composed::random(rng));
                if roll <= 7 {
                    composed.rewrite_rest(rng);
                    said.push(format!("rewrite {at} in place {:?}", composed.body()));
                } else {
                    composed.move_an_anchor(rng);
                    said.push(format!("move an anchor of {at} {:?}", composed.body()));
                    if readable {
                        anchors_moved.insert(path(&at).path_key().to_string());
                    }
                }
                changes.push(Change::Upsert(derived(&at, &composed.body())));
                held.insert(at, Some(composed));
            }
            13 | 14 => {
                let at = pick_live(rng);
                said.push(format!("kill {at}"));
                changes.push(death(&at));
                held.remove(&at);
            }
            15 | 16 => {
                let at = pick_live(rng);
                said.push(format!("{at} unreadable"));
                changes.push(Change::Unreadable { path: path(&at) });
                held.insert(at, None);
            }
            _ => {
                let from = pick_live(rng);
                let to = rng.pick(&PLACES).to_string();
                if from == to
                    || mixed_spelling(order, held, &to).is_some_and(|existing| existing != from)
                    || changes.len() + 2 > size
                {
                    continue;
                }
                let kept = held.remove(&from).expect("a live path");
                said.push(format!("rename {from} to {to}"));
                if rng.below(2) == 0 || from.eq_ignore_ascii_case(&to) {
                    changes.push(death(&from));
                    changes.push(mixed_change(&to, &kept));
                } else {
                    changes.push(mixed_change(&to, &kept));
                    changes.push(death(&from));
                }
                held.insert(to, kept);
            }
        }
    }
    (changes, said.join("; "), anchors_moved)
}

/// **Narrowing in-place rewrites leaves the findings a rebuild files**.
/// A seeded script of changesets of exactly one, two, five and
/// sixteen entries — mostly bodies rewritten with their anchors kept, beside
/// anchors moved, fresh writes, deaths, renames, documents left with their
/// names alone and read again, and now and then a pin that moves the
/// ambiguity-ignore globs followed by a heal in changesets of the same size —
/// is applied to one store, and after every changeset a store built from
/// zero out of the same paths, in one changeset, equals it under the
/// testkit's comparator, finding order included, on both roots. The script
/// is held to reaching both narrowings: some changesets name fewer paths than
/// they write, and some name no path at a document whose anchor they moved in
/// place, which the anchored-link index then reached.
///
/// `NORN_IN_PLACE_SEEDS` and `NORN_IN_PLACE_STEPS` lengthen the run.
#[test]
fn narrowed_rewrites_equal_a_rebuild_at_every_changeset_size() {
    let seeds = script_bound("NORN_IN_PLACE_SEEDS", 1);
    let steps = script_bound("NORN_IN_PLACE_STEPS", 8);
    let mut narrowed: BTreeMap<usize, u64> = BTreeMap::new();
    let mut anchors_narrowed: BTreeMap<usize, u64> = BTreeMap::new();
    let mut runs: BTreeMap<usize, u64> = BTreeMap::new();
    for size in [1, 2, 5, 16] {
        for order in [Sensitive, Folding] {
            for seed in 0x0460_0000..0x0460_0000 + seeds {
                let mut rng = Rng(seed ^ ((size as u64) << 32));
                let label = format!("redecide-in-place-script-{size}-{order:?}-{seed:x}");
                let scratch = Scratch::new(&label);
                let mut store = scratch.open_under(order);
                let mut schema = 0;
                pin_schema(&mut store, schema);
                let mut held = MixedHeld::new();
                let mut script: Vec<String> = Vec::new();
                for at in 0..steps {
                    let subject = |script: &[String]| {
                        format!("size {size} {order:?} seed {seed:#x}: {script:#?}")
                    };
                    if rng.below(10) == 0 && !held.is_empty() {
                        schema = (schema + 1 + rng.below(2)) % SCHEMAS.len();
                        script.push(format!("pin {} and heal", SCHEMAS[schema].0));
                        pin_schema(&mut store, schema);
                        let mut entries: Vec<Change> = held
                            .iter()
                            .map(|(written, kept)| mixed_change(written, kept))
                            .collect();
                        for at in (1..entries.len()).rev() {
                            entries.swap(at, rng.below(at + 1));
                        }
                        for chunk in entries.chunks(size) {
                            apply_under(&mut store, chunk.to_vec(), schema, &subject(&script));
                        }
                    } else {
                        let (changes, said, anchors_moved) =
                            mixed_step(&mut rng, order, &mut held, size);
                        script.push(said);
                        let written: BTreeSet<String> = changes
                            .iter()
                            .map(|change| match change {
                                Change::Upsert(facts) => facts.path.path_key().to_string(),
                                Change::Death { path, .. } | Change::Unreadable { path } => {
                                    path.path_key().to_string()
                                }
                                other => unreachable!("{other:?}"),
                            })
                            .collect();
                        let outcome = store
                            .begin_request()
                            .apply_increment(
                                IncrementProvenance::Derived,
                                changes,
                                &[],
                                &declared_by(schema),
                            )
                            .unwrap_or_else(|refusal| {
                                panic!("{}: a changeset: {refusal}", subject(&script))
                            });
                        let named: BTreeSet<String> = outcome
                            .affected_paths
                            .iter()
                            .map(|key| key.as_str().to_string())
                            .collect();
                        assert!(
                            named.is_subset(&written),
                            "{}: named {named:?} beyond {written:?}",
                            subject(&script)
                        );
                        if named.len() < written.len() {
                            *narrowed.entry(size).or_insert(0) += 1;
                        }
                        if anchors_moved.iter().any(|moved| !named.contains(moved)) {
                            *anchors_narrowed.entry(size).or_insert(0) += 1;
                        }
                    }
                    let subject = subject(&script);
                    if (at + 1) % 4 == 0 || at + 1 == steps {
                        let rebuilt_scratch = Scratch::new(&format!("{label}-rebuilt-{at}"));
                        let mut rebuilt = rebuilt_scratch.open_under(order);
                        pin_schema(&mut rebuilt, schema);
                        apply_under(
                            &mut rebuilt,
                            held.iter()
                                .map(|(written, kept)| mixed_change(written, kept))
                                .collect(),
                            schema,
                            &subject,
                        );
                        assert_same(&mut store, &mut rebuilt, &subject);
                    }
                }
                *runs.entry(size).or_insert(0_u64) += 1;
            }
        }
    }
    eprintln!(
        "in-place script: seeds run per size and root {runs:?}, narrowed changesets \
         {narrowed:?}, anchor moves narrowed {anchors_narrowed:?}"
    );
    for size in [1, 2, 5, 16] {
        assert!(
            narrowed.get(&size).is_some_and(|count| *count > 0),
            "changesets of {size} never reached an in-place rewrite: {narrowed:?}"
        );
        assert!(
            anchors_narrowed.get(&size).is_some_and(|count| *count > 0),
            "changesets of {size} never narrowed an anchor move: {anchors_narrowed:?}"
        );
    }
}

// ---- a tear inside the re-decision ----

/// The environment variable that puts this suite's own binary in the child
/// role, carrying the database whose re-decision the child is killed inside.
const TORN_REDECISION_DATABASE: &str = "NORN_STORE_TORN_REDECISION_DATABASE";

/// The case the child is asked to run, which is this one.
const TORN_REDECISION_CASE: &str =
    "redecision::a_tear_inside_the_redecision_leaves_the_prior_findings";

/// How many documents hold `[[t]]` in the torn case: more than one 256-link
/// chunk, so the tear lands with one chunk filed and the next unread.
const TORN_HOLDERS: usize = 265;

/// **A process killed inside the re-decision leaves the prior findings.** The
/// parent files a broken finding about `[[t]]` in each of three hundred
/// documents. The child applies a changeset writing two documents `t` names,
/// and is killed once the re-decision has filed its first chunk: the class
/// discard has taken every broken finding and the first chunk's ambiguous
/// findings are written, all inside the open transaction. Reopened, the store
/// holds exactly what it held before — every broken finding, no ambiguous one,
/// neither document — and is a store this build reuses.
///
/// **This case is its own child**, for the reason the torn-changeset case in
/// the increment suite states.
#[test]
fn a_tear_inside_the_redecision_leaves_the_prior_findings() {
    if let Some(database) = std::env::var_os(TORN_REDECISION_DATABASE) {
        tear_the_redecision(Path::new(&database));
    }

    let scratch = Scratch::new("redecide-torn");
    let database = scratch.database();
    let holders: Vec<String> = (0..TORN_HOLDERS)
        .map(|at| format!("h/{at:03}.md"))
        .collect();
    {
        let mut store =
            Store::open(&database, Sensitive, crate::common::DERIVATION).expect("creating a store");
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the suite's schema");
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                holders
                    .iter()
                    .map(|at| Change::Upsert(derived(at, "[[t]]\n")))
                    .collect::<Vec<_>>(),
                &[],
                &declared(),
            )
            .expect("writing the holders");
        store
            .finish_construction()
            .expect("finishing the seed's construction");
    }

    let child = Command::new(std::env::current_exe().expect("this suite's own executable"))
        .args(["--exact", TORN_REDECISION_CASE])
        .env(TORN_REDECISION_DATABASE, &database)
        .output()
        .expect("running this suite in the child role");
    assert!(
        !child.status.success(),
        "the child was to be killed inside a re-decision and it finished: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            child.status.signal(),
            Some(6),
            "the child ended some way other than the abort the arrangement arms: {}",
            String::from_utf8_lossy(&child.stderr)
        );
    }

    let mut reopened =
        Store::open(&database, Sensitive, crate::common::DERIVATION).expect("reopening the store");
    assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    for at in &holders {
        assert_eq!(
            filed(&mut reopened, at),
            [broken(0)],
            "`{at}` lost the finding the torn re-decision discarded"
        );
    }
    let request = reopened.begin_request();
    for at in ["a/t.md", "b/t.md"] {
        assert_eq!(
            request.stored_document(&path(at)).expect("a read"),
            None,
            "`{at}`, which only the torn changeset wrote, is at rest"
        );
    }
    request.finish();
    reopened
        .verify_integrity()
        .expect("a store a re-decision was torn in");
}

/// The child half of the case above: apply a changeset whose re-decision this
/// process does not survive, and never return.
fn tear_the_redecision(database: &Path) -> ! {
    let mut store = Store::open(database, Sensitive, crate::common::DERIVATION)
        .expect("opening the store the parent wrote");
    norn_store::induced_failure::abort_after_link_health_chunks(1);
    let _ = store.begin_request().apply_increment(
        IncrementProvenance::Derived,
        upserts(&[("a/t.md", "a\n"), ("b/t.md", "b\n")]),
        &[],
        &declared(),
    );
    panic!("the changeset committed, so the arrangement that arms the abort did not fire");
}

/// **Comparison twins and exact-path precedence rejudge suffix links** on both
/// case orders: creating and removing comparison twins toggles ambiguity, and
/// creating or removing an exact-path document overrides or restores deeper
/// suffix candidates.
#[test]
fn comparison_twins_and_exact_path_precedence_rejudge_suffix_links() {
    for order in [Sensitive, Folding] {
        for (first, twin, link) in [
            ("ΟΣ.md", "Οσ.md", "[[ΟΣ]]\n\n[x](ΟΣ.md)\n"),
            ("Note.md", "note.md", "[[note]]\n\n[x](NOTE.md)\n"),
            (
                "résumé.md",
                "re\u{301}sume\u{301}.md",
                "[[résumé]]\n\n[x](re\u{301}sume\u{301}.MD)\n",
            ),
        ] {
            let mut vault = Vault::new("redecide-comparison-twins", order);
            vault.write(&[(first, "target\n"), ("holder.md", link)]);
            assert_eq!(vault.findings("holder.md"), []);
            vault.write(&[(twin, "twin\n")]);
            let mut candidates = [first, twin];
            candidates.sort();
            assert_eq!(
                vault.findings("holder.md"),
                [ambiguous(0, &candidates, 2), ambiguous(1, &candidates, 2)],
                "{order:?}"
            );
            vault.kill(twin);
            assert_eq!(vault.findings("holder.md"), []);
        }

        let mut vault = Vault::new(&format!("redecide-exact-{order:?}"), order);
        vault.write(&[
            ("deep/a/x.md", "x\n"),
            ("other/a/x.md", "x\n"),
            ("deep/b/y.md", "y\n"),
            ("h.md", "[[a/x]] [x](a/x.md) [[b/y]]\n"),
        ]);
        let deeper = [
            ambiguous(0, &["deep/a/x.md", "other/a/x.md"], 2),
            ambiguous(1, &["deep/a/x.md", "other/a/x.md"], 2),
        ];
        assert_eq!(vault.findings("h.md"), deeper, "{order:?}");
        assert_eq!(vault.backlinks("/deep/b/y"), ["h.md"], "{order:?}");

        vault.write(&[("a/x.md", "x\n"), ("b/y.md", "y\n")]);
        assert_eq!(vault.findings("h.md"), [], "{order:?}");
        assert_eq!(vault.backlinks("/a/x"), ["h.md"], "{order:?}");
        assert_eq!(vault.backlinks("/b/y"), ["h.md"], "{order:?}");
        assert!(vault.backlinks("/deep/b/y").is_empty(), "{order:?}");

        vault.kill("a/x.md");
        vault.kill("b/y.md");
        assert_eq!(vault.findings("h.md"), deeper, "{order:?}");
        assert_eq!(vault.backlinks("/deep/b/y"), ["h.md"], "{order:?}");
    }
}
