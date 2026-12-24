//! The one resolver: which documents a target names under the comparison key
//! and the places its schema ignores, read the same
//! way by a find's `resolves` part, by a class read, and by the finding a
//! producer files about the class.

use std::collections::BTreeSet;
use std::sync::Arc;

use norn_store::{
    AmbiguityIgnore, CandidateFact, Change, ClassKey, ContentModel, DerivedFinding,
    ExplainedStatement, FindingFacts, IncrementProvenance, Provenance, SnapshotReader, Store,
    StoreError, StoredPathOrder, SuffixKey, TargetClass,
};
use norn_wire::{FindParams, FindingKind, Pattern, Predicate, ResolutionTarget, Severity};

use crate::common::{Scratch, document, path, record_death, write_document, write_documents};

/// The fingerprint the suite's schema is pinned under.
const SCHEMA: &str = "resolve-schema";

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

/// A store over a root proven to have one case behaviour, holding documents at
/// `paths`, its schema pinned, and a read handle over it.
struct Vault {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
    documents: Vec<norn_store::DocumentFacts>,
    last_ignored: Vec<String>,
}

impl Vault {
    fn holding(label: &str, order: StoredPathOrder, paths: &[&str]) -> Self {
        let scratch = Scratch::new(label);
        let mut store = Store::open(scratch.database(), order, crate::common::DERIVATION)
            .expect("opening a store");
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the suite's schema");
        let documents: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(index, at)| document(at, &format!("hash-{index}"), "a body\n"))
            .collect();
        write_documents(&mut store.begin_request(), &documents);
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Vault {
            _scratch: scratch,
            store,
            reader,
            documents,
            last_ignored: Vec::new(),
        }
    }

    /// The paths a find's `resolves` part keeps on this vault's root, the
    /// schema ignoring `ignored`, in path order.
    fn resolves(&mut self, target: &str, ignored: &[&str]) -> Vec<String> {
        self.resolves_beside(target, ignored, &[])
    }

    /// The paths a find keeps that has a `resolves` part for `target` beside
    /// `others`, the schema ignoring `ignored`, in path order.
    fn resolves_beside(
        &mut self,
        target: &str,
        ignored: &[&str],
        others: &[Predicate],
    ) -> Vec<String> {
        let (declared, params) = self.resolving(target, ignored, others);
        let snapshot = self.snapshot();
        let found = snapshot
            .find(&params, &declared)
            .unwrap_or_else(|refusal| panic!("a find resolving `{target}`: {refusal}"));
        assert!(found.unsatisfied.is_empty(), "{:?}", found.unsatisfied);
        found
            .rows
            .iter()
            .map(|row| row.path.as_str().to_string())
            .collect()
    }

    /// The text of every statement a find with a `resolves` part for `target`
    /// beside `others` ran, the schema ignoring `ignored`.
    fn resolving_statements(
        &mut self,
        target: &str,
        ignored: &[&str],
        others: &[Predicate],
    ) -> Vec<String> {
        let (declared, params) = self.resolving(target, ignored, others);
        self.snapshot()
            .find_plans(&params, &declared)
            .unwrap_or_else(|refusal| panic!("a find resolving `{target}`: {refusal}"))
            .into_iter()
            .map(|plan| plan.plan.sql)
            .collect()
    }

    /// The declaration ignoring `ignored`, with the vault healed under it when
    /// the ignore set changed, and the find whose parts are a `resolves` part
    /// for `target` and `others`.
    fn resolving(
        &mut self,
        target: &str,
        ignored: &[&str],
        others: &[Predicate],
    ) -> (ContentModel, FindParams) {
        let declared = self.ensure_declared(ignored);
        let params = FindParams::new(address()).with_predicates(
            std::iter::once(Predicate::resolves(
                ResolutionTarget::new(target).expect("a target"),
            ))
            .chain(others.iter().cloned()),
        );
        (declared, params)
    }

    fn ensure_declared(&mut self, ignored: &[&str]) -> ContentModel {
        let declared = ignored
            .iter()
            .fold(ContentModel::under(SCHEMA), |declared, glob| {
                declared.declare_ambiguity_ignore(Pattern::parse(glob).expect("a glob"))
            });
        let next: Vec<String> = ignored.iter().map(|s| (*s).to_string()).collect();
        if self.last_ignored != next {
            self.rederive(&declared);
            self.last_ignored = next;
        }
        declared
    }

    fn snapshot(&self) -> norn_store::Snapshot {
        let snapshot = self
            .reader
            .try_take()
            .expect("a free handle")
            .establish()
            .expect("a snapshot");
        assert_eq!(snapshot.path_order(), self.store.path_order());
        snapshot
    }

    fn rederive(&mut self, declared: &ContentModel) {
        self.store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                self.documents.iter().cloned().map(Change::Upsert),
                &[],
                declared,
            )
            .expect("healing rows under the reading's declaration");
    }

    /// `target` compiled on this vault's store, the schema ignoring `ignored`.
    fn target_class(&mut self, target: &str, ignored: &[&str]) -> TargetClass {
        self.ensure_declared(ignored);
        self.store
            .begin_request()
            .target_class(target, &ignoring(ignored))
            .expect("a suffix target")
    }

    /// The class the same resolution reads through the store's class read, in
    /// path order.
    fn class(&mut self, resolution: &TargetClass) -> Vec<String> {
        let mut paths: Vec<String> = self
            .store
            .begin_request()
            .suffix_candidates(resolution)
            .expect("reading a class")
            .iter()
            .map(|at| at.as_str().to_string())
            .collect();
        paths.sort();
        paths
    }
}

fn address() -> norn_wire::VaultAddress {
    norn_wire::VaultAddress::name(norn_wire::VaultName::new("resolve").expect("a vault name"))
}

fn ignoring(globs: &[&str]) -> AmbiguityIgnore {
    AmbiguityIgnore::new(
        globs
            .iter()
            .map(|glob| Pattern::parse(glob).expect("a glob")),
    )
}

fn strings(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|at| at.to_string()).collect()
}

/// Case variants share one comparison class on every root without exact-spelling
/// precedence, and only `.md` is optional in a target (including `.md.md` twins
/// and dotted stems).
#[test]
fn case_variants_and_optional_md_share_comparison_classes() {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::holding(
            &format!("resolve-case-md-{order:?}"),
            order,
            &[
                "a/Foo.md",
                "b/foo.md",
                "c/food.md",
                "archive/notes.md.md",
                "docs/NOTES.md",
                "docs/v1.md",
                "photo.md",
                "v1.2.md",
                "note.md",
                "note.md.md",
            ],
        );
        for target in ["Foo", "foo", "FOO", "Foo#Heading"] {
            assert_eq!(
                vault.resolves(target, &[]),
                strings(&["a/Foo.md", "b/foo.md"]),
                "`{target}` under {order:?}"
            );
        }
        for target in ["Notes.MD", "NOTES.MD"] {
            assert_eq!(
                vault.resolves(target, &[]),
                strings(&["archive/notes.md.md", "docs/NOTES.md"]),
                "`{target}` under {order:?}"
            );
        }
        assert!(vault.resolves("photo.png", &[]).is_empty());
        assert_eq!(vault.resolves("v1.2", &[]), strings(&["v1.2.md"]));
        assert_eq!(
            vault.resolves("NOTE.MD", &[]),
            strings(&["note.md", "note.md.md"])
        );

        let mut with_photo = Vault::holding(
            &format!("resolve-photo-stem-{order:?}"),
            order,
            &["photo.md", "photo.png.md"],
        );
        assert_eq!(
            with_photo.resolves("photo.png", &[]),
            strings(&["photo.png.md"])
        );
    }
}

/// Unicode lowercase, NFC/NFD canonical equivalents, and contextual lowercase
/// twins share one comparison key on every root.
#[test]
fn unicode_case_canonical_and_contextual_lowercase_share_comparison_keys() {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::holding(
            &format!("resolve-unicode-{order:?}"),
            order,
            &[
                "a/Été.md",
                "b/été.md",
                "c/ÉTÉ.md",
                "n422-Éclair.md",
                "résumé.md",
                "decomposed/cafe\u{301}.md",
                "ΟΣ.md",
                "Οσ.md",
            ],
        );
        for target in ["Été", "été", "ÉtÉ"] {
            assert_eq!(
                vault.resolves(target, &[]),
                strings(&["a/Été.md", "b/été.md", "c/ÉTÉ.md"]),
                "{order:?}: {target}"
            );
        }
        for (target, expected) in [
            ("n422-éclair", "n422-Éclair.md"),
            ("re\u{301}sume\u{301}", "résumé.md"),
            ("CAFÉ", "decomposed/cafe\u{301}.md"),
        ] {
            assert_eq!(
                vault.resolves(target, &[]),
                strings(&[expected]),
                "{order:?}: {target}"
            );
        }
        for target in ["ΟΣ", "Οσ", "ΟΣ.md", "Οσ.md"] {
            assert_eq!(
                vault.resolves(target, &[]),
                strings(&["ΟΣ.md", "Οσ.md"]),
                "{order:?}: {target}"
            );
        }
    }
}

/// **Ambiguity-ignore globs exclude places unless named by the target**, under
/// the shared comparison key across ASCII case, Unicode case, and NFC/NFD.
#[test]
fn ambiguity_ignore_excludes_places_until_named_across_case_and_unicode() {
    let archive = ["archive/**"];
    for order in [Sensitive, Folding] {
        let mut vault = Vault::holding(
            &format!("resolve-ignored-{order:?}"),
            order,
            &[
                "archive/glossary.md",
                "archive/norn/glossary.md",
                "docs/norn/glossary.md",
                "notes/glossary.md",
            ],
        );
        assert_eq!(
            vault.resolves("glossary", &archive),
            strings(&["docs/norn/glossary.md", "notes/glossary.md"]),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves("norn/glossary", &archive),
            strings(&["docs/norn/glossary.md"]),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves("archive/norn/glossary", &archive),
            strings(&["archive/norn/glossary.md"]),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves("archive/glossary", &archive),
            strings(&["archive/glossary.md"]),
            "{order:?}"
        );
        assert_eq!(vault.resolves("glossary", &[]).len(), 4, "{order:?}");

        let mut cased = Vault::holding(
            &format!("resolve-ignored-case-{order:?}"),
            order,
            &[
                "Archive/norn/glossary.md",
                "archive/deep/term.md",
                "docs/norn/glossary.md",
                "notes/term.md",
            ],
        );
        assert_eq!(
            cased.resolves("glossary", &["archive/**"]),
            strings(&["docs/norn/glossary.md"])
        );
        assert_eq!(
            cased.resolves("norn/glossary", &["archive/**"]),
            strings(&["docs/norn/glossary.md"])
        );
        assert_eq!(
            cased.resolves("archive/norn/glossary", &["archive/**"]),
            strings(&["Archive/norn/glossary.md"])
        );
        let class = cased.target_class("glossary", &["archive/**"]);
        assert!(!class.admits("Archive/norn/glossary.md"));
        assert_eq!(cased.class(&class), strings(&["docs/norn/glossary.md"]));

        assert_eq!(
            cased.resolves("term", &["Archive/**"]),
            strings(&["notes/term.md"])
        );
        for target in [
            "ARCHIVE/deep/term",
            "archive/deep/term",
            "Archive/Deep/Term",
        ] {
            assert_eq!(
                cased.resolves(target, &["Archive/**"]),
                strings(&["archive/deep/term.md"]),
                "{order:?}: `{target}`"
            );
        }
        let class = cased.target_class("term", &["Archive/**"]);
        assert!(!class.admits("archive/deep/term.md"));
        assert_eq!(cased.class(&class), strings(&["notes/term.md"]));

        let mut unicode = Vault::holding(
            &format!("resolve-ignore-unicode-{order:?}"),
            order,
            &[
                "Été/x/term.md",
                "été/x/term.md",
                "ARCHIVE/re\u{301}sume\u{301}/note.md",
                "notes/note.md",
            ],
        );
        for glob in ["Été/**", "ÉTé/**", "été/**"] {
            assert!(unicode.resolves("term", &[glob]).is_empty());
            assert_eq!(unicode.resolves("été/x/term", &[glob]).len(), 2);
        }
        assert_eq!(
            unicode.resolves("note", &["archive/RÉSUMÉ/**"]),
            strings(&["notes/note.md"])
        );
        assert_eq!(
            unicode.resolves("archive/résumé/note", &["archive/RÉSUMÉ/**"]),
            strings(&["ARCHIVE/re\u{301}sume\u{301}/note.md"])
        );
    }
}

/// **An ignored leaf resolves to any longer target naming it, and an ignored
/// root-level document resolves to a target naming it whole.**
#[test]
fn ignored_leaf_and_root_documents_resolve_when_named() {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::holding(
            &format!("resolve-ignored-leaf-root-{order:?}"),
            order,
            &[
                "attachments/image.md",
                "notes/image.md",
                "docs/glossary.md",
                "glossary.md",
            ],
        );
        assert_eq!(
            vault.resolves("image", &["attachments/*"]),
            strings(&["notes/image.md"])
        );
        assert_eq!(
            vault.resolves("attachments/image", &["attachments/*"]),
            strings(&["attachments/image.md"])
        );
        for target in ["glossary", "glossary.md"] {
            assert_eq!(
                vault.resolves(target, &["glossary.md"]),
                strings(&["glossary.md"]),
                "`{target}` under {order:?}"
            );
        }
    }
}

/// **A `resolves` part another part drives is tested one document at a time,
/// and tests the class the target opens.**
#[test]
fn a_resolves_part_beside_a_driving_part_judges_each_document_against_its_class() {
    let archive = ["archive/**"];
    let path_part = |glob: &str| [Predicate::path(glob)];
    for order in [Sensitive, Folding] {
        let mut vault = Vault::holding(
            &format!("resolve-beside-{order:?}"),
            order,
            &["notes/index.md", "archive/x/index.md", "other/index.md"],
        );
        let statements = vault.resolving_statements("index", &archive, &path_part("notes/**"));
        assert!(
            statements
                .iter()
                .any(|sql| sql.contains("dr.id = d.id") && sql.contains("dr.admitting_segments")),
            "the resolves part was not tested one document at a time under {order:?}: \
             {statements:?}"
        );
        assert_eq!(
            vault.resolves_beside("index", &archive, &path_part("notes/**")),
            strings(&["notes/index.md"]),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves_beside("index", &archive, &path_part("other/**")),
            strings(&["other/index.md"]),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves_beside("index", &archive, &path_part("archive/**")),
            Vec::<String>::new(),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves_beside("archive/x/index", &archive, &path_part("archive/**")),
            strings(&["archive/x/index.md"]),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves_beside("x/index", &archive, &path_part("archive/**")),
            Vec::<String>::new(),
            "{order:?}"
        );
        assert_eq!(
            vault.resolves_beside("archive/x/index", &archive, &path_part("notes/**")),
            Vec::<String>::new(),
            "{order:?}"
        );
    }
}

/// **The exact vault path comes first, after the ambiguity-ignore globs
/// drop**, while comparison twins at the exact path stay ambiguous.
#[test]
fn the_exact_vault_path_comes_first_after_the_ignore_globs() {
    let archive = ["archive/**"];
    for order in [Sensitive, Folding] {
        let mut vault = Vault::holding(
            &format!("resolve-exact-first-{order:?}"),
            order,
            &[
                "a/s/t/exact.md",
                "shadow/a/s/t/exact.md",
                "archive/twin.md",
                "notes/twin.md",
                "archive/x.md",
                "deep/archive/x.md",
            ],
        );
        for (target, named) in [
            ("a/s/t/exact", &["a/s/t/exact.md"][..]),
            ("a/s/t/exact.md", &["a/s/t/exact.md"]),
            ("s/t/exact", &["a/s/t/exact.md", "shadow/a/s/t/exact.md"]),
            ("twin", &["notes/twin.md"]),
            ("archive/twin", &["archive/twin.md"]),
            ("archive/x", &["archive/x.md"]),
            ("x", &["deep/archive/x.md"]),
        ] {
            assert_eq!(
                vault.resolves(target, &archive),
                strings(named),
                "`{target}` under {order:?}"
            );
        }
    }
    let mut twins = Vault::holding(
        "resolve-exact-twins",
        Sensitive,
        &["c/Y.md", "c/y.md", "deep/c/y.md"],
    );
    assert_eq!(
        twins.resolves("c/y", &[]),
        strings(&["c/Y.md", "c/y.md"]),
        "comparison twins at the exact path"
    );
}

/// The finding a producer files about the target `Foo`, whose class on the
/// root is `class`: under the resolution's class keys, with the class as its
/// candidates.
fn finding_about_foo(resolution: &TargetClass, class: &[String]) -> FindingFacts {
    FindingFacts {
        kind: FindingKind::PathNamesNoDocument,
        severity: Severity::Warning,
        path: path("note.md"),
        class_keys: resolution.class_keys(),
        path_keys: BTreeSet::new(),
        target: Some("Foo".to_string()),
        span: None,
        ordinal: None,
        candidates: class
            .iter()
            .map(|at| CandidateFact {
                path: path(at),
                suffix: at.clone(),
            })
            .collect(),
        candidates_total: class.len() as u64,
        message: "`Foo` names more than one document".to_string(),
        detail: None,
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    }
}

/// Findings and resolution share one comparison class on every root: a document
/// joining or leaving the class invalidates the finding filed under it and
/// reports the affected class key.
#[test]
fn findings_join_and_leave_shared_comparison_classes() {
    for (order, joining) in [(Sensitive, "c/Foo.md"), (Folding, "c/FOO.md")] {
        let mut vault = Vault::holding(
            &format!("resolve-finding-{order:?}"),
            order,
            &["a/Foo.md", "b/foo.md", "archive/foo.md"],
        );
        let resolution = vault.target_class("Foo", &["archive/**"]);
        let class = vault.class(&resolution);
        assert_eq!(class, vault.resolves("Foo", &["archive/**"]));

        let mut request = vault.store.begin_request();
        request
            .record_finding(&finding_about_foo(&resolution, &class))
            .expect("recording the finding");
        let recorded = request
            .findings_in_class(resolution.probe())
            .expect("reading the class's findings");
        assert_eq!(recorded.len(), 1, "under {order:?}");
        let filed: Vec<String> = recorded[0]
            .candidates
            .iter()
            .map(|candidate| candidate.path.as_str().to_string())
            .collect();
        assert_eq!(filed, class, "under {order:?}");

        // Joining the class discards the finding for re-derivation.
        let joined = write_document(&mut request, &document(joining, "hash-j", "a body\n"));
        assert_eq!(
            joined.invalidated.findings_discarded, 1,
            "`{joining}` under {order:?}"
        );
        assert!(
            request
                .findings_in_class(resolution.probe())
                .expect("reading the class's findings")
                .is_empty()
        );

        // Re-record and remove the joined document: leaving also discards it
        // and reports the affected class key.
        request
            .record_finding(&finding_about_foo(&resolution, &class))
            .expect("re-recording the finding");
        let left = record_death(&mut request, &path(joining), Provenance::WatcherRemoval);
        assert_eq!(
            left.invalidated.findings_discarded, 1,
            "`{joining}` left the class of `Foo` under {order:?}"
        );
        assert!(
            request
                .findings_in_class(resolution.probe())
                .expect("reading the class's findings")
                .is_empty()
        );
        assert_eq!(
            left.affected_classes,
            BTreeSet::from([request.class_key_of(&path(joining))]),
            "the classes a change names under {order:?}"
        );
    }
}

/// Candidate ladders order by normalized suffix key then original path spelling,
/// and a compiled class reads identically across filesystem orders.
#[test]
fn class_read_ordering_and_cross_order_portability() {
    let paths = [
        "b/x/Foo.md",
        "a/y/foo.md",
        "c/x/FOO.md",
        "a/x/foo.md",
        "a/x/Foo.md",
    ];
    let mut folding = Vault::holding("resolve-class-order", Folding, &paths);
    let class = folding.target_class("foo", &[]);
    let read: Vec<String> = folding
        .store
        .begin_request()
        .suffix_candidates(&class)
        .expect("reading a class")
        .iter()
        .map(|at| at.as_str().to_string())
        .collect();

    let ordered_by = |key: fn(&norn_store::DocumentPath) -> String| {
        let mut ordered = strings(&paths);
        ordered.sort_by_key(|at| (key(&path(at)), at.clone()));
        ordered
    };
    let expected = ordered_by(|at| at.suffix_key().to_string());
    let by_raw_key = ordered_by(|at| {
        let mut segments: Vec<_> = at.as_str().split('/').collect();
        let leaf = segments.pop().expect("a leaf");
        format!(
            "{}/{}/",
            leaf.trim_end_matches(".md"),
            segments.into_iter().rev().collect::<Vec<_>>().join("/")
        )
    });
    let mut by_path = strings(&paths);
    by_path.sort();
    assert_ne!(expected, by_raw_key);
    assert_ne!(expected, by_path);
    assert_eq!(read, expected);

    // Cross-order portability of a compiled class.
    let held = ["a/Foo.md", "b/foo.md"];
    let mut sensitive = Vault::holding("resolve-foreign-class", Sensitive, &held);
    let mut folding = Vault::holding("resolve-foreign-class-folded", Folding, &held);
    let foreign = folding.target_class("Foo", &[]);
    assert_eq!(folding.class(&foreign), strings(&held));
    assert_eq!(sensitive.class(&foreign), strings(&held));
    sensitive
        .store
        .begin_request()
        .emitted_plan(ExplainedStatement::SuffixCandidates(&foreign))
        .expect("a portable class plan");
    let own = sensitive.target_class("Foo", &[]);
    assert_eq!(sensitive.class(&own), strings(&held));
}

/// The finding a producer files about `Foo` under `class_keys`, with no
/// candidate head.
fn finding_filed_under(class_keys: &[&str]) -> FindingFacts {
    FindingFacts {
        kind: FindingKind::PathNamesNoDocument,
        severity: Severity::Warning,
        path: path("note.md"),
        class_keys: class_keys
            .iter()
            .map(|key| ClassKey::new(key).expect("a class key"))
            .collect(),
        path_keys: BTreeSet::new(),
        target: Some("Foo".to_string()),
        span: None,
        ordinal: None,
        candidates: Vec::new(),
        candidates_total: 0,
        message: "`Foo` names more than one document".to_string(),
        detail: None,
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    }
}

/// Class probes reach normalized findings across filesystem orders, and every
/// root refuses unnormalized finding class keys.
#[test]
fn class_probes_and_unnormalized_finding_class_keys() {
    let mut folding = Vault::holding("resolve-class-probe", Folding, &["a/Foo.md", "b/foo.md"]);
    let mut request = folding.store.begin_request();
    request
        .record_finding(&finding_filed_under(&["foo/"]))
        .expect("recording the finding");
    let probe = request.class_probe("Foo").expect("a class stem");
    assert_eq!(probe.key(), SuffixKey::Comparison);
    assert_eq!(
        request
            .findings_in_class(&probe)
            .expect("reading the class")
            .len(),
        1
    );

    let raw = norn_store::suffix_probe("Foo").expect("a suffix target");
    assert_eq!(raw.key(), SuffixKey::Comparison);
    for ok in [
        request.findings_in_class(&raw).map(|_| ()),
        request
            .emitted_plan(ExplainedStatement::FindingsInClass(&raw))
            .map(|_| ()),
    ] {
        assert!(
            ok.is_ok(),
            "the normalized probe reads across stores: {ok:?}"
        );
    }
    assert_eq!(
        request
            .findings_in_class(&probe)
            .expect("reading the class")
            .len(),
        1
    );

    // Unnormalized finding class keys are refused via both record_finding and apply_increment.
    let filed = finding_filed_under(&["Foo/"]);
    assert!(matches!(
        request.record_finding(&filed),
        Err(StoreError::KeySpace { .. })
    ));
    let refused = request.apply_increment(
        IncrementProvenance::Derived,
        [Change::Upsert(document("b/FOO.md", "hash-b", "a body\n"))],
        &[DerivedFinding {
            facts: filed,
            replaces: None,
            bytes_hash: None,
        }],
        &ContentModel::none(),
    );
    assert!(matches!(refused, Err(StoreError::KeySpace { .. })));
    assert_eq!(
        request
            .stored_findings(&path("note.md"))
            .expect("reading findings")
            .len(),
        1,
        "refused findings stay at rest"
    );

    let mut sensitive = Vault::holding("resolve-foreign-key-raw", Sensitive, &["a/Foo.md"]);
    let mut req = sensitive.store.begin_request();
    req.record_finding(&finding_filed_under(&["Foo/", "foo/"]))
        .expect_err("a sensitive store also refuses an unnormalized class key");
    assert!(
        req.stored_findings(&path("note.md"))
            .expect("reading findings")
            .is_empty()
    );
}
