//! The write-through increment: what a changeset is, and what survives one that
//! never finished.
//!
//! The cases here are the ones the entry point exists for — atomicity across
//! several documents, one generation for the whole act, the order entries apply
//! in, the findings a changed path invalidates on either axis, and the counter
//! reading a `Composed` changeset is held to. Atomicity is judged from both
//! ends: a changeset refused partway through, and a process killed partway
//! through. Every other suite writes through the same entry point; these are the
//! ones that judge it.

use std::path::Path;
use std::process::Command;

use crate::common::{
    Scratch, class, classes, document, document_with_every_fact, drained, full_text_matches,
    keyed_by_paths, path, path_key, path_names_no_document_in_class, snapshot, unread_block,
    violation, write_document, write_documents,
};
use norn_wire::{CaseFold, FindingKind, Pattern};

use norn_store::{
    Change, DerivedFinding, DirectoryPrefix, DiscardScope, DocumentPath, ExplainedStatement,
    IncrementProvenance, OpenOutcome, PathKey, Provenance, Request, Store, StoreError,
    StoredPathOrder, SubjectScope,
};

/// One upsert entry, from a document and a hash.
fn upsert(at: &str, hash: &str, body: &str) -> Change {
    Change::Upsert(document(at, hash, body))
}

/// One death entry.
fn death(at: &str, provenance: Provenance) -> Change {
    Change::Death {
        path: path(at),
        provenance,
    }
}

/// The statement census is process-wide, so this case runs alone in its child.
/// Fresh rows owe no fact deletion; replacements still clear every fact lane,
/// including a second write at the same path inside one changeset.
#[test]
fn fact_discards_follow_standing_rows_in_the_transaction() {
    const CHILD: &str = "NORN_FACT_DISCARD_CENSUS_CHILD";
    const COMPLETED: &str = "fact discard census completed";
    if std::env::var_os(CHILD).is_none() {
        let child = Command::new(std::env::current_exe().expect("this suite's executable"))
            .args([
                "--exact",
                "increments::fact_discards_follow_standing_rows_in_the_transaction",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("running the isolated statement census");
        assert!(
            child.status.success(),
            "fact discard census failed:\n{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(
            String::from_utf8_lossy(&child.stdout).contains(COMPLETED),
            "the isolated child did not complete the census:\n{}",
            String::from_utf8_lossy(&child.stdout)
        );
        return;
    }

    use norn_store::{WriteStatement, induced_failure};
    induced_failure::record_statements_begun();
    let scratch = Scratch::new("fact-discard-census");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    let discard_sql = [
        WriteStatement::DiscardLinks,
        WriteStatement::DiscardHeadings,
        WriteStatement::DiscardBlocks,
        WriteStatement::DiscardTags,
        WriteStatement::DiscardFields,
    ]
    .map(|statement| {
        request
            .emitted_plan(ExplainedStatement::Write(statement))
            .expect("the registered fact discard")
            .sql
    });
    let discards = || {
        let mut statements = induced_failure::statements_begun();
        // SQLite repeats the parent's SQL while entering foreign-key cascade
        // programs. Adjacent repeats are one prepared DELETE's execution.
        statements.dedup();
        discard_sql
            .each_ref()
            .map(|discard| statements.iter().filter(|sql| *sql == discard).count())
    };

    // Neither finding requires a document row. Both invalidation axes must
    // still run when a document arrives for the first time.
    request
        .record_finding(&violation("fresh.md"))
        .expect("a subject finding");
    request
        .record_finding(&keyed_by_paths("observer.md", &["fresh.md"]))
        .expect("a path-key finding");
    induced_failure::statements_begun();
    write_document(&mut request, &document_with_every_fact("fresh.md", "first"));
    assert_eq!(discards(), [0; 5], "a fresh row executed fact DELETEs");
    assert_eq!(request.counters().get("findings_discarded"), Some(2));
    assert!(
        request
            .stored_findings(&path("observer.md"))
            .expect("findings")
            .is_empty()
    );

    write_document(
        &mut request,
        &document("fresh.md", "second", "replacement\n"),
    );
    assert_eq!(discards(), [1; 5], "a standing row skipped a fact lane");
    let replaced = request
        .stored_facts(&path("fresh.md"))
        .expect("facts")
        .expect("the row");
    assert!(
        replaced.links.is_empty()
            && replaced.headings.is_empty()
            && replaced.blocks.is_empty()
            && replaced.tags.is_empty()
            && replaced.fields.is_empty()
    );

    request
        .apply_increment(
            IncrementProvenance::Derived,
            [
                Change::Upsert(document_with_every_fact("twice.md", "first")),
                upsert("twice.md", "second", "last write\n"),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("two writes at one path");
    assert_eq!(
        discards(),
        [1; 5],
        "the second entry did not see the first row"
    );
    let twice = request
        .stored_facts(&path("twice.md"))
        .expect("facts")
        .expect("the row");
    assert_eq!(twice.document.content_hash.as_deref(), Some("second"));
    assert!(twice.links.is_empty() && twice.fields.is_empty());

    write_document(
        &mut request,
        &document_with_every_fact("fresh.md", "before-death"),
    );
    induced_failure::statements_begun();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [
                death("fresh.md", Provenance::WatcherRemoval),
                upsert("fresh.md", "reborn", "reborn\n"),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("death and rebirth");
    assert_eq!(discards(), [0; 5], "a reborn row executed fact DELETEs");
    assert_eq!(
        request
            .stored_document(&path("fresh.md"))
            .expect("row")
            .expect("reborn")
            .content_hash
            .as_deref(),
        Some("reborn")
    );
    request.finish();
    store
        .verify_integrity()
        .expect("fact ownership remains intact");
    induced_failure::stop_recording_statements();
    report_census_completion(COMPLETED);
}

#[allow(clippy::disallowed_macros)] // Machine-consumed child completion signal.
fn report_census_completion(marker: &str) {
    println!("{marker}");
}

/// Parent ids must remain correct while document, link, rule-set and finding
/// inserts interleave, including after a refused transaction is retried.
#[test]
fn inserted_links_and_findings_keep_their_own_children_after_rollback() {
    let scratch = Scratch::new("inserted-parent-children");
    let mut store = scratch.open();
    norn_store::induced_failure::execute_out_of_band(
        &mut store,
        "CREATE TRIGGER refuse_test_finding BEFORE INSERT ON findings
         WHEN new.message = 'injected write failure'
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END",
    )
    .expect("a refusal after the earlier findings have written their children");
    let mut request = store.begin_request();
    let mut documents = Vec::new();
    let mut findings = Vec::new();
    for (at, target, rule, candidates) in [
        (
            "first.md",
            "alpha",
            "first-rule",
            ["a/alpha.md", "b/alpha.md"],
        ),
        (
            "second.md",
            "beta",
            "second-rule",
            ["a/beta.md", "b/beta.md"],
        ),
    ] {
        let mut facts = document_with_every_fact(at, "hash");
        let mut link = facts.links[0].clone();
        link.anchor = None;
        link.target = target.to_string();
        facts.links = vec![link.clone(), link];
        documents.push(facts);
        let mut finding =
            path_names_no_document_in_class(at, target, &format!("{target}/"), &candidates, 2);
        finding.path_keys.insert(path_key(candidates[0]));
        finding.rules = [rule.to_string(), "shared-rule".to_string()].into();
        findings.push(DerivedFinding {
            facts: finding,
            replaces: None,
            bytes_hash: None,
        });
    }

    // The injected refusal comes after both parent findings and their children
    // were written. Their transaction must leave no rows.
    let mut refused = findings.clone();
    let mut injected = findings[0].clone();
    injected.facts.message = "injected write failure".to_string();
    refused.push(injected);
    let refusal = request
        .apply_increment(
            IncrementProvenance::Derived,
            documents.iter().cloned().map(Change::Upsert),
            &refused,
            &norn_store::ContentModel::none(),
        )
        .expect_err("the injected finding write refusal");
    assert!(
        refusal.to_string().contains("injected write failure"),
        "{refusal}"
    );
    for facts in &documents {
        assert!(request.stored_facts(&facts.path).expect("facts").is_none());
        assert!(
            request
                .stored_findings(&facts.path)
                .expect("findings")
                .is_empty()
        );
    }

    request
        .apply_increment(
            IncrementProvenance::Derived,
            documents.iter().cloned().map(Change::Upsert),
            &findings,
            &norn_store::ContentModel::none(),
        )
        .expect("a retry without the injected refusal");
    for (facts, expected) in documents.iter().zip(&findings) {
        let stored = request
            .stored_facts(&facts.path)
            .expect("facts")
            .expect("the document");
        assert_eq!(crate::common::written_links(&stored), facts.links);
        let key = format!("{}/", expected.facts.target.as_deref().expect("target"));
        assert_eq!(
            stored.link_keys,
            vec![
                norn_store::StoredLinkKey {
                    link: 0,
                    key: key.clone(),
                    segments: Some(1),
                    target_types: None,
                },
                norn_store::StoredLinkKey {
                    link: 1,
                    key,
                    segments: Some(1),
                    target_types: None,
                },
            ]
        );
        let stored_findings = request.stored_findings(&facts.path).expect("findings");
        let stored_finding = stored_findings
            .iter()
            .find(|finding| finding.kind == FindingKind::PathNamesNoDocument.as_str())
            .expect("the caller's finding");
        assert_eq!(stored_finding.candidates, expected.facts.candidates);
        assert_eq!(stored_finding.class_keys, expected.facts.class_keys);
        assert_eq!(stored_finding.path_keys, expected.facts.path_keys);
        assert_eq!(stored_finding.rules, expected.facts.rules);
    }
    request.finish();
    norn_store::induced_failure::execute_out_of_band(
        &mut store,
        "DROP TRIGGER refuse_test_finding",
    )
    .expect("removing the induced refusal");
    store
        .verify_integrity()
        .expect("children and rule citations agree with their parents");
}

/// **Stored document pages are bounded, ordered in sensitive and ASCII-folded
/// order, and step cleanly through rows that fold together.**
#[test]
fn stored_document_pages_are_bounded_ordered_and_step_through_folded_pairs() {
    // Bounded, exclusive sensitive pagination and zero-limit refusal.
    {
        let scratch = Scratch::new("document-pages");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        write_documents(
            &mut request,
            &[
                document("c.md", "hash-c", "c\n"),
                document("a.md", "hash-a", "a\n"),
                document("b.md", "hash-b", "b\n"),
            ],
        );

        let first = request
            .stored_documents_after_ordered(None, 2, StoredPathOrder::Sensitive)
            .expect("the first page");
        assert_eq!(
            first
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["a.md", "b.md"]
        );
        let second = request
            .stored_documents_after_ordered(Some(&first[1].path), 2, StoredPathOrder::Sensitive)
            .expect("the second page");
        assert_eq!(
            second
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["c.md"]
        );
        assert!(matches!(
            request.stored_documents_after_ordered(None, 0, StoredPathOrder::Sensitive),
            Err(StoreError::Bound { .. })
        ));
    }

    // ASCII-folded vs sensitive order and page-of-one stepping across a folded pair.
    {
        let scratch = Scratch::new("document-page-case-order");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        write_documents(
            &mut request,
            &[
                document("B.md", "hash-b", "b\n"),
                document("a.md", "hash-a", "a\n"),
                document("A.md", "hash-upper-a", "upper a\n"),
            ],
        );

        let folded = request
            .stored_documents_after_ordered(None, 10, StoredPathOrder::AsciiCaseInsensitive)
            .expect("the folded page");
        assert_eq!(
            folded
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["A.md", "a.md", "B.md"]
        );
        let sensitive = request
            .stored_documents_after_ordered(None, 10, StoredPathOrder::Sensitive)
            .expect("the sensitive page");
        assert_eq!(
            sensitive
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["A.md", "B.md", "a.md"]
        );

        assert_eq!(
            drained_pages(
                &request,
                SubjectScope::Vault,
                StoredPathOrder::AsciiCaseInsensitive
            ),
            ["A.md", "a.md", "B.md"]
        );
        assert_eq!(
            drained_pages(&request, SubjectScope::Vault, StoredPathOrder::Sensitive),
            ["A.md", "B.md", "a.md"]
        );
    }
}

/// The sample the filesystem page order and query path-glob fold are pinned
/// over, shared verbatim with `norn-fs`'s test of `CaseSensitivity::compare`.
const FOLD_CONTRACT_SAMPLE: &[&str] = &[
    "B.md",
    "a.md",
    "A.md",
    "_x.md",
    "[y.md",
    "Zeta.md",
    "zeta.md",
    "Éclair.md",
    "éclair.md",
    "Straße.md",
    "STRASSE.md",
    "Éb.md",
    "éa.md",
    "a/Z.md",
    "A/b.md",
    "ab/no.md",
];

/// The written contract both implementations of the fold are held to: ASCII
/// lowercase, then the raw bytes to break a fold's ties.
fn contract_order(sample: &[&str]) -> Vec<String> {
    let mut ordered: Vec<String> = sample.iter().map(|path| (*path).to_string()).collect();
    ordered.sort_by(|left, right| {
        left.bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(right.bytes().map(|byte| byte.to_ascii_lowercase()))
            .then_with(|| left.as_bytes().cmp(right.as_bytes()))
    });
    ordered
}

/// Whether the written contract makes two spellings one: their bytes, ASCII
/// lowercased, are equal.
fn contract_folds_together(left: &str, right: &str) -> bool {
    left.bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .eq(right.bytes().map(|byte| byte.to_ascii_lowercase()))
}

/// **Folded pages, resolution suffix keys, and query path globs keep their
/// written comparison contracts.**
#[test]
fn folded_pages_suffix_keys_and_query_globs_keep_their_comparison_contracts() {
    let scratch = Scratch::new("document-page-fold-contract");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    let rows: Vec<_> = FOLD_CONTRACT_SAMPLE
        .iter()
        .enumerate()
        .map(|(index, at)| document(at, &format!("hash-{index}"), "body\n"))
        .collect();
    write_documents(&mut request, &rows);

    let paged: Vec<String> = request
        .stored_documents_after_ordered(
            None,
            FOLD_CONTRACT_SAMPLE.len(),
            StoredPathOrder::AsciiCaseInsensitive,
        )
        .expect("the folded page")
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect();
    assert_eq!(paged, contract_order(FOLD_CONTRACT_SAMPLE));

    let at = |path: &str| {
        paged
            .iter()
            .position(|held| held == path)
            .expect("the sample holds it")
    };
    assert!(at("A.md") < at("a.md"));
    assert!(at("Éclair.md") < at("éclair.md"));
    assert!(at("STRASSE.md") < at("Straße.md"));
    assert!(at("Éb.md") < at("éa.md"));

    // Resolution suffix keys normalize Unicode case and canonical spelling.
    for (name, key) in [
        ("A.md", "a/"),
        ("a.md", "a/"),
        ("Éclair.md", "éclair/"),
        ("e\u{301}clair.md", "éclair/"),
        ("STRASSE.md", "strasse/"),
        ("Straße.md", "straße/"),
    ] {
        assert_eq!(path(name).suffix_key(), key);
    }

    // Query path globs retain the filesystem's ASCII-fold contract.
    for pattern in FOLD_CONTRACT_SAMPLE {
        let glob = Pattern::parse(pattern).expect("a glob");
        for subject in FOLD_CONTRACT_SAMPLE {
            assert_eq!(
                glob.matches(subject, CaseFold::Ascii),
                contract_folds_together(pattern, subject),
                "`{pattern}` against `{subject}` under the fold"
            );
            assert_eq!(
                glob.matches(subject, CaseFold::Exact),
                pattern == subject,
                "`{pattern}` against `{subject}` bytewise"
            );
        }
    }
}

/// One scope's pages of one, as the paths they name.
fn drained_pages(
    request: &Request<'_>,
    scope: SubjectScope<'_>,
    order: StoredPathOrder,
) -> Vec<String> {
    drained(|after| {
        request
            .stored_documents_in_range_after_ordered(scope, after, 1, order)
            .expect("a page of one")
            .into_iter()
            .map(|row| row.path)
            .collect()
    })
}

/// **Subtree and directory-prefix pages are segment-safe, bounded at
/// `MAX_PAGE`, cursor-stable, and exclude textual neighbours under both case
/// orders** — including directories like `..md` that cannot name a document.
#[test]
fn subtree_and_prefix_pages_are_segment_safe_bounded_and_cursor_stable() {
    // ASCII-folded subtree cursor stability.
    {
        let scratch = Scratch::new("document-subtree-case-order");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        write_documents(
            &mut request,
            &[
                document("A/Z.md", "hash-z", "z\n"),
                document("a/b.md", "hash-b", "b\n"),
                document("ab/no.md", "hash-no", "no\n"),
            ],
        );

        let root = path("a");
        let first = request
            .stored_documents_in_subtree_after_ordered(
                &root,
                None,
                1,
                StoredPathOrder::AsciiCaseInsensitive,
            )
            .expect("the first folded subtree page");
        assert_eq!(first[0].path.as_str(), "a/b.md");
        let second = request
            .stored_documents_in_subtree_after_ordered(
                &root,
                Some(&first[0].path),
                2,
                StoredPathOrder::AsciiCaseInsensitive,
            )
            .expect("the second folded subtree page");
        assert_eq!(
            second
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["A/Z.md"]
        );
    }

    // Subtree vs Under neighbour exclusion, page-of-one draining, and MAX_PAGE bound.
    {
        let scratch = Scratch::new("document-subtree-pages");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        write_documents(
            &mut request,
            &[
                document("ab/neighbor.md", "hash-ab", "neighbor\n"),
                document("a/nested/deep.md", "hash-deep", "deep\n"),
                document("a", "hash-root", "root\n"),
                document("a/one.md", "hash-one", "one\n"),
                document("a/two.md", "hash-two", "two\n"),
                document("a-b/neighbor.md", "hash-a-b", "neighbor\n"),
                document("b.md", "hash-b", "b\n"),
            ],
        );

        let root = path("a");
        let prefix = DirectoryPrefix::new("a").expect("a directory");
        for order in [
            StoredPathOrder::Sensitive,
            StoredPathOrder::AsciiCaseInsensitive,
        ] {
            assert_eq!(
                drained_pages(&request, SubjectScope::Subtree(&root), order),
                ["a", "a/nested/deep.md", "a/one.md", "a/two.md"],
                "a subtree page of one took a textual neighbour or dropped a descendant"
            );
            assert_eq!(
                drained_pages(&request, SubjectScope::Under(&prefix), order),
                ["a/nested/deep.md", "a/one.md", "a/two.md"],
                "a directory page of one took the row at the directory's own name"
            );
        }

        let first = request
            .stored_documents_in_subtree_after_ordered(&root, None, 2, StoredPathOrder::Sensitive)
            .expect("the first subtree page");
        assert_eq!(
            first
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["a", "a/nested/deep.md"]
        );
        let second = request
            .stored_documents_in_subtree_after_ordered(
                &root,
                Some(&first[1].path),
                2,
                StoredPathOrder::Sensitive,
            )
            .expect("the second subtree page");
        assert_eq!(
            second
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["a/one.md", "a/two.md"]
        );
        assert!(
            request
                .stored_documents_in_subtree_after_ordered(
                    &root,
                    Some(&second[1].path),
                    2,
                    StoredPathOrder::Sensitive,
                )
                .expect("the exhausted subtree page")
                .is_empty()
        );
        assert!(matches!(
            request.stored_documents_in_subtree_after_ordered(
                &root,
                None,
                1025,
                StoredPathOrder::Sensitive
            ),
            Err(StoreError::Bound { .. })
        ));
    }

    // Directory prefix pages reach a directory (`..md`) that names no document.
    {
        let scratch = Scratch::new("document-prefix-pages");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        write_documents(
            &mut request,
            &[
                document("..md/note.md", "hash-note", "note\n"),
                document("..md/nested/deep.md", "hash-deep", "deep\n"),
                document("..mdx/neighbor.md", "hash-neighbor", "neighbor\n"),
                document("keep.md", "hash-keep", "keep\n"),
            ],
        );

        assert!(DocumentPath::new("..md").is_err());
        let prefix = DirectoryPrefix::new("..md").expect("a directory prefix");
        let first = request
            .stored_documents_under_after_ordered(&prefix, None, 1, StoredPathOrder::Sensitive)
            .expect("the first prefix page");
        assert_eq!(
            first
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["..md/nested/deep.md"]
        );
        let second = request
            .stored_documents_under_after_ordered(
                &prefix,
                Some(&first[0].path),
                10,
                StoredPathOrder::Sensitive,
            )
            .expect("the second prefix page");
        assert_eq!(
            second
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            ["..md/note.md"]
        );
        assert!(
            request
                .stored_documents_under_after_ordered(
                    &prefix,
                    Some(&second[0].path),
                    10,
                    StoredPathOrder::Sensitive
                )
                .expect("the exhausted prefix page")
                .is_empty()
        );
        assert!(matches!(
            request.stored_documents_under_after_ordered(
                &prefix,
                None,
                1025,
                StoredPathOrder::Sensitive
            ),
            Err(StoreError::Bound { .. })
        ));
    }
}

/// **One generation stamps every row a changeset wrote, while an empty
/// changeset writes nothing and takes no generation.**
#[test]
fn changeset_generations_stamp_every_row_and_empty_changesets_take_none() {
    let scratch = Scratch::new("one-generation");
    let mut store = scratch.open();
    let mut request = store.begin_request();

    write_document(&mut request, &document("gone.md", "hash-1", "a body\n"));

    let outcome = request
        .apply_increment(
            IncrementProvenance::Derived,
            [
                upsert("one.md", "hash-1", "one\n"),
                upsert("two.md", "hash-1", "two\n"),
                upsert("three.md", "hash-1", "three\n"),
                death("gone.md", Provenance::WatcherRemoval),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");
    let stamped = outcome
        .generation
        .expect("a changeset that wrote takes one");

    for at in ["one.md", "two.md", "three.md"] {
        assert_eq!(
            request
                .stored_document(&path(at))
                .expect("reading a document")
                .expect("a document")
                .generation,
            stamped,
            "`{at}` is stamped with a generation of its own"
        );
    }
    assert_eq!(
        request
            .stored_tombstone(&path("gone.md"))
            .expect("reading a tombstone")
            .expect("a tombstone")
            .generation,
        stamped,
        "the death in the changeset took a generation of its own"
    );

    let empty = request
        .apply_increment(
            IncrementProvenance::Derived,
            [],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying an empty changeset");
    assert_eq!(empty.generation, None);
    assert_eq!(empty.documents_upserted, 0);
    assert_eq!(empty.documents_deleted, 0);
    assert_eq!(empty.tombstones_recorded, 0);
    assert!(empty.affected_classes.is_empty());
    assert_eq!(empty.invalidated.findings_discarded, 0);

    let next = request
        .apply_increment(
            IncrementProvenance::Derived,
            [upsert("four.md", "hash-1", "four\n")],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");
    assert_eq!(next.generation, Some(stamped + 1));
    assert_eq!(request.pillars().expect("a pillar report").documents, 4);
}

/// **Entries apply in arrival order (2- and 3-entry sequences), a re-death
/// within one changeset keeps its recorded hash, and deriving a path clears
/// only its own exact-spelling tombstone.**
#[test]
fn entry_ordering_re_death_hash_retention_and_exact_tombstone_clear() {
    // Pairs of entries at the same path.
    {
        let scratch = Scratch::new("in-order");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    upsert("twice.md", "hash-1", "first\n"),
                    upsert("twice.md", "hash-2", "second\n"),
                    upsert("killed.md", "hash-1", "a body\n"),
                    death("killed.md", Provenance::WatcherRemoval),
                    death("revived.md", Provenance::HealPrune),
                    upsert("revived.md", "hash-1", "a body\n"),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert_eq!(outcome.documents_upserted, 4, "one per upsert entry");
        assert_eq!(outcome.documents_deleted, 1, "only one entry found a row");
        assert_eq!(outcome.tombstones_recorded, 2);

        let stored = request
            .stored_facts(&path("twice.md"))
            .expect("reading a document")
            .expect("a document");
        assert_eq!(stored.document.content_hash.as_deref(), Some("hash-2"));
        assert_eq!(stored.body.as_deref(), Some("second\n"));

        assert_eq!(
            request
                .stored_document(&path("killed.md"))
                .expect("reading a document"),
            None
        );
        let killed = request
            .stored_tombstone(&path("killed.md"))
            .expect("reading a tombstone")
            .expect("a tombstone");
        assert_eq!(
            killed.last_content_hash.as_deref(),
            Some("hash-1"),
            "the death did not see the upsert that ran before it"
        );

        assert!(
            request
                .stored_document(&path("revived.md"))
                .expect("reading a document")
                .is_some(),
            "the upsert after the death did not stand"
        );
        assert!(
            request
                .stored_tombstone(&path("revived.md"))
                .expect("reading a tombstone")
                .is_none(),
            "the upsert after the death did not clear the tombstone the death left"
        );
        assert_eq!(request.pillars().expect("a pillar report").documents, 2);
        assert_eq!(request.pillars().expect("a pillar report").tombstones, 1);

        request.finish();
        store.verify_integrity().expect("a store after a changeset");
    }

    // Three-entry sequences and re-death hash retention in one changeset.
    {
        let scratch = Scratch::new("three-entries");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    upsert("revived.md", "hash-1", "first\n"),
                    death("revived.md", Provenance::WatcherRemoval),
                    upsert("revived.md", "hash-2", "second\n"),
                    death("twice/dead.md", Provenance::HealPrune),
                    death("twice/dead.md", Provenance::PlanDelete),
                    upsert("glossary.md", "hash-1", "a body\n"),
                    death("glossary.md", Provenance::WatcherRemoval),
                    death("glossary.md", Provenance::HealPrune),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert_eq!(outcome.documents_upserted, 3);
        assert_eq!(outcome.documents_deleted, 2);
        assert_eq!(outcome.tombstones_recorded, 5);

        let revived = request
            .stored_facts(&path("revived.md"))
            .expect("reading a document")
            .expect("the upsert after the death did not stand");
        assert_eq!(revived.document.content_hash.as_deref(), Some("hash-2"));
        assert_eq!(revived.body.as_deref(), Some("second\n"));
        assert!(
            request
                .stored_tombstone(&path("revived.md"))
                .expect("reading a tombstone")
                .is_none()
        );

        let twice_dead = request
            .stored_tombstone(&path("twice/dead.md"))
            .expect("reading a tombstone")
            .expect("a tombstone");
        assert_eq!(twice_dead.last_content_hash, None);
        assert_eq!(twice_dead.provenance, Provenance::PlanDelete);

        let retained = request
            .stored_tombstone(&path("glossary.md"))
            .expect("reading a tombstone")
            .expect("a tombstone");
        assert_eq!(
            retained.last_content_hash.as_deref(),
            Some("hash-1"),
            "the re-death overwrote the hash move-following matches a holder by"
        );
        assert_eq!(retained.provenance, Provenance::HealPrune);
        assert_eq!(Some(retained.generation), outcome.generation);

        assert_eq!(request.pillars().expect("a pillar report").documents, 1);
        assert_eq!(request.pillars().expect("a pillar report").tombstones, 2);

        request.finish();
        store.verify_integrity().expect("a store after a changeset");
    }

    // Deriving a path clears its own tombstone and no case/prefix variant.
    {
        let scratch = Scratch::new("clear-scope");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        let standing = ["docs/A.md", "docs/a.md.md", "docs/b.md"];
        request
            .apply_increment(
                IncrementProvenance::Derived,
                ["docs/a.md"]
                    .iter()
                    .chain(standing.iter())
                    .map(|at| death(at, Provenance::HealPrune)),
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("recording four deaths");

        request
            .apply_increment(
                IncrementProvenance::Derived,
                [upsert("docs/a.md", "hash-1", "a body\n")],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("deriving one of the dead paths");

        assert!(
            request
                .stored_tombstone(&path("docs/a.md"))
                .expect("reading a tombstone")
                .is_none()
        );
        for at in standing {
            assert!(
                request
                    .stored_tombstone(&path(at))
                    .expect("reading a tombstone")
                    .is_some(),
                "deriving `docs/a.md` took the death recorded at `{at}`"
            );
        }
        assert_eq!(request.pillars().expect("a pillar report").tombstones, 3);
    }
}

/// **The resolution axis is scoped by affected ambiguity class, and the scope is
/// exact.** A finding in a class the changeset's paths are in dies; a finding in
/// a class none of them is in survives; a finding in no class at all is outside
/// this axis, and the subject axis is what reaches it. The outcome names the
/// classes, because re-recording what holds now is the caller's half of
/// discard-then-record.
///
/// Every finding here is recorded about `docs/index.md`, and no changeset names
/// that path until the last one — so what the discards reach is the class axis
/// alone, until the case says otherwise.
#[test]
fn a_changeset_discards_the_findings_in_the_classes_its_paths_are_in() {
    let scratch = Scratch::new("class-scope");
    let mut store = scratch.open();
    let mut request = store.begin_request();

    write_documents(
        &mut request,
        &[document("docs/index.md", "hash-1", "a body\n")],
    );
    // In the class a `**/glossary.md` born affects — including one about a
    // longer suffix inside that class, which the same range reaches.
    request
        .record_finding(&path_names_no_document_in_class(
            "docs/index.md",
            "glossary",
            "glossary/",
            &[],
            3,
        ))
        .expect("recording a finding");
    request
        .record_finding(&path_names_no_document_in_class(
            "docs/index.md",
            "norn/glossary",
            "glossary/norn/",
            &[],
            2,
        ))
        .expect("recording a finding");
    // In another class, and in no class at all.
    request
        .record_finding(&path_names_no_document_in_class(
            "docs/index.md",
            "notes",
            "notes/",
            &[],
            4,
        ))
        .expect("recording a finding");
    request
        .record_finding(&violation("docs/index.md"))
        .expect("recording a finding");
    assert_eq!(request.pillars().expect("a pillar report").findings, 4);

    let outcome = request
        .apply_increment(
            IncrementProvenance::Derived,
            [upsert("docs/norn/glossary.md", "hash-1", "a body\n")],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");

    assert_eq!(
        outcome.affected_classes,
        classes(&["glossary/"]),
        "the changeset named a class its paths are not in"
    );
    assert_eq!(outcome.invalidated.findings_discarded, 2);
    assert_eq!(request.counters().get("findings_discarded"), Some(2));

    let surviving = request
        .stored_findings(&path("docs/index.md"))
        .expect("reading findings");
    assert_eq!(surviving.len(), 2, "the discard reached outside the class");
    let mut targets: Vec<Option<&str>> = surviving
        .iter()
        .map(|finding| finding.target.as_deref())
        .collect();
    targets.sort();
    assert_eq!(targets, vec![None, Some("notes")]);

    // A death scopes the same way, from the class the dead path was in.
    let died = request
        .apply_increment(
            IncrementProvenance::Derived,
            [death("archive/notes.md", Provenance::HealPrune)],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");
    assert_eq!(died.affected_classes, classes(&["notes/"]));
    assert_eq!(died.invalidated.findings_discarded, 1);
    assert_eq!(request.counters().get("findings_discarded"), Some(3));

    // What is left is the finding no class reaches: two changesets have run and
    // neither named the path it is about.
    let left = request
        .stored_findings(&path("docs/index.md"))
        .expect("reading findings");
    assert_eq!(left.len(), 1);
    assert!(left[0].class_keys.is_empty());

    // It is reachable on the other axis, and only there. Re-deriving the
    // document it is about discards it, from a changeset naming no class at
    // all: a rewrite in place that moves no anchor value moves no name.
    let subject = request
        .apply_increment(
            IncrementProvenance::Derived,
            [upsert("docs/index.md", "hash-2", "another body\n")],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");
    assert_eq!(subject.affected_classes, classes(&[]));
    assert_eq!(subject.affected_paths, path_keys(&[]));
    assert_eq!(
        subject.invalidated.findings_discarded, 1,
        "a re-derivation kept the findings read off the facts it replaced"
    );
    assert!(
        request
            .stored_findings(&path("docs/index.md"))
            .expect("reading findings")
            .is_empty()
    );

    request.finish();
    store
        .verify_integrity()
        .expect("a store whose findings left through a changeset");
}

/// **A changeset discards every finding about the paths it names, including
/// findings co-resident beside a document row.**
#[test]
fn subject_discards_clear_named_paths_and_co_resident_findings() {
    let scratch = Scratch::new("subject-scope");
    let mut store = scratch.open();
    let mut request = store.begin_request();

    write_documents(
        &mut request,
        &[
            document("re/derived.md", "hash-1", "a body\n"),
            document("about/to/die.md", "hash-1", "a body\n"),
            document("untouched.md", "hash-1", "a body\n"),
            document("note.md", "hash-1", "a body\n"),
        ],
    );
    for at in ["re/derived.md", "about/to/die.md", "untouched.md"] {
        let finding = if at == "about/to/die.md" {
            path_names_no_document_in_class(
                at,
                "glossary",
                "glossary/",
                &["a/glossary.md", "b/glossary.md"],
                2,
            )
        } else {
            path_names_no_document_in_class(at, "glossary", "glossary/", &[], 3)
        };
        request
            .record_finding(&finding)
            .expect("recording a finding");
    }
    request
        .record_finding(&violation("re/derived.md"))
        .expect("recording a finding");
    request
        .record_finding(&unread_block("note.md"))
        .expect("recording a co-resident finding");
    assert_eq!(request.pillars().expect("a pillar report").findings, 5);

    let standing = request
        .stored_findings(&path("note.md"))
        .expect("reading findings");
    assert_eq!(standing.len(), 1);
    assert_eq!(standing[0].kind, "document/frontmatter-unreadable");

    let outcome = request
        .apply_increment(
            IncrementProvenance::Derived,
            [
                upsert("re/derived.md", "hash-2", "another body\n"),
                death("about/to/die.md", Provenance::PlanDelete),
                upsert("note.md", "hash-2", "another body\n"),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");

    assert_eq!(
        outcome.affected_classes,
        classes(&["die/"]),
        "the changeset names the class the findings are in, so the axes are not told apart"
    );
    assert_eq!(
        outcome.invalidated.findings_discarded, 4,
        "the changeset did not take exactly the findings about the paths it named"
    );
    assert_eq!(request.counters().get("findings_discarded"), Some(4));

    for at in ["re/derived.md", "about/to/die.md", "note.md"] {
        assert!(
            request
                .stored_findings(&path(at))
                .expect("reading findings")
                .is_empty(),
            "a finding about `{at}`, which the changeset named, survived it"
        );
    }
    assert_eq!(
        request
            .stored_findings(&path("untouched.md"))
            .expect("reading findings")
            .len(),
        1,
        "the discard reached a path the changeset never named"
    );

    request.finish();
    store
        .verify_integrity()
        .expect("a store whose findings left through a changeset");
}

/// **Finding discard deduplicates across both axes, across two affected
/// classes, and across multiple paths sharing one class.**
#[test]
fn finding_discard_deduplicates_across_axes_and_classes() {
    // Reached on both subject and class axes: counted once.
    {
        let scratch = Scratch::new("both-axes");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        request
            .record_finding(&path_names_no_document_in_class(
                "docs/glossary.md",
                "glossary",
                "glossary/",
                &[],
                3,
            ))
            .expect("recording a finding");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [upsert("docs/glossary.md", "hash-1", "a body\n")],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");
        assert_eq!(outcome.affected_classes, classes(&["glossary/"]));
        assert_eq!(outcome.invalidated.findings_discarded, 1);
        assert_eq!(request.counters().get("findings_discarded"), Some(1));
        assert_eq!(request.pillars().expect("a pillar report").findings, 0);
    }

    // One finding in two affected classes (`notes.md/` and `notes/`): counted once.
    {
        let scratch = Scratch::new("two-classes");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        request
            .record_finding(&crate::common::path_names_no_document_for_target(
                "docs/index.md",
                "notes.md",
                &[],
                2,
            ))
            .expect("recording a finding");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    upsert("archive/notes.md.md", "hash-1", "a body\n"),
                    upsert("notes.md", "hash-1", "a body\n"),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert_eq!(outcome.affected_classes, classes(&["notes.md/", "notes/"]));
        assert_eq!(outcome.invalidated.findings_discarded, 1);
        assert_eq!(request.counters().get("findings_discarded"), Some(1));
        assert_eq!(request.pillars().expect("a pillar report").findings, 0);
        assert_eq!(
            request
                .pillars()
                .expect("a pillar report")
                .finding_candidates,
            0
        );
    }

    // Multiple paths with the same stem name that class once.
    {
        let scratch = Scratch::new("one-class");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    upsert("one/glossary.md", "hash-1", "a body\n"),
                    upsert("two/glossary.md", "hash-1", "a body\n"),
                    death("three/glossary.md", Provenance::HealPrune),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");
        assert_eq!(outcome.affected_classes, classes(&["glossary/"]));
    }
}

/// The path keys `texts` spell, as a set.
fn path_keys(texts: &[&str]) -> std::collections::BTreeSet<PathKey> {
    texts.iter().copied().map(path_key).collect()
}

/// The targets of the findings standing at `at`.
fn targets_at(request: &Request<'_>, at: &str) -> Vec<Option<String>> {
    let mut targets: Vec<Option<String>> = request
        .stored_findings(&path(at))
        .expect("reading findings")
        .into_iter()
        .map(|finding| finding.target)
        .collect();
    targets.sort();
    targets
}

/// **Path-axis invalidation handles deaths, renames (both old and new paths),
/// and never lets a class range catch a path key it prefixes.**
#[test]
fn path_axis_invalidation_handles_deaths_renames_and_class_prefix_isolation() {
    // Death discards findings keyed by exact path, not another path in the same class.
    {
        let scratch = Scratch::new("path-axis-death");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        write_documents(
            &mut request,
            &[
                document("index.md", "hash-1", "a body\n"),
                document("notes.md", "hash-1", "a body\n"),
                document("dir/t.md", "hash-1", "a body\n"),
                document("other/t.md", "hash-1", "a body\n"),
            ],
        );
        request
            .record_finding(&keyed_by_paths("index.md", &["dir/t.md"]))
            .expect("recording a finding");
        request
            .record_finding(&keyed_by_paths("notes.md", &["other/t.md"]))
            .expect("recording a finding");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [death("dir/t.md", Provenance::WatcherRemoval)],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert_eq!(outcome.affected_classes, classes(&["t/"]));
        assert_eq!(outcome.affected_paths, path_keys(&["dir/t.md"]));
        assert_eq!(outcome.invalidated.findings_discarded, 1);
        assert_eq!(request.counters().get("findings_discarded"), Some(1));
        assert!(targets_at(&request, "index.md").is_empty());
        assert_eq!(
            targets_at(&request, "notes.md"),
            vec![Some("other/t.md".to_string())]
        );

        request.finish();
        store
            .verify_integrity()
            .expect("a store whose path-keyed finding left through a changeset");
    }

    // Rename discards under both old and new paths and leaves unrelated paths alone.
    {
        let scratch = Scratch::new("path-axis-rename");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        write_documents(
            &mut request,
            &[
                document("index.md", "hash-1", "a body\n"),
                document("notes.md", "hash-1", "a body\n"),
                document("journal.md", "hash-1", "a body\n"),
                document("old/name.md", "hash-1", "a body\n"),
            ],
        );
        request
            .record_finding(&keyed_by_paths("index.md", &["old/name.md"]))
            .expect("recording a finding");
        request
            .record_finding(&keyed_by_paths("notes.md", &["new/place.md"]))
            .expect("recording a finding");
        request
            .record_finding(&keyed_by_paths("journal.md", &["else/where.md"]))
            .expect("recording a finding");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    death("old/name.md", Provenance::WatcherRemoval),
                    upsert("new/place.md", "hash-1", "a body\n"),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert_eq!(
            outcome.affected_paths,
            path_keys(&["new/place.md", "old/name.md"])
        );
        assert_eq!(outcome.invalidated.findings_discarded, 2);
        assert!(targets_at(&request, "index.md").is_empty());
        assert!(targets_at(&request, "notes.md").is_empty());
        assert_eq!(
            targets_at(&request, "journal.md"),
            vec![Some("else/where.md".to_string())]
        );
    }

    // Class range `glossary/` does not catch path key `glossary/x.md`.
    {
        let scratch = Scratch::new("path-axis-class-range");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        write_document(&mut request, &document("index.md", "hash-1", "a body\n"));
        request
            .record_finding(&keyed_by_paths("index.md", &["glossary/x.md"]))
            .expect("recording a finding");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [upsert("a/glossary.md", "hash-1", "a body\n")],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");
        assert_eq!(outcome.affected_classes, classes(&["glossary/"]));
        assert_eq!(outcome.invalidated.findings_discarded, 0);
        assert_eq!(
            targets_at(&request, "index.md"),
            vec![Some("glossary/x.md".to_string())]
        );
    }
}

/// Class and path keys reject each other's shapes. Finding writes and
/// path-discard plans also refuse unnormalized comparison spellings.
#[test]
fn class_and_path_keys_reject_each_others_shapes_and_unnormalized_spellings() {
    for spelling in ["glossary/", "glossary/norn/", "dir/"] {
        assert!(
            matches!(
                PathKey::new(spelling),
                Err(StoreError::Path { problem, .. }) if problem.contains("class key")
            ),
            "`{spelling}` ends in the separator and was not refused as a class key's spelling"
        );
    }
    let class_key = class("glossary/norn/");
    assert!(
        PathKey::new(class_key.as_str()).is_err(),
        "a class key was read as a path key"
    );
    assert!(
        norn_store::ClassKey::new("dir/t.md").is_err(),
        "a path was read as a class key"
    );

    let scratch = Scratch::new("path-axis-key-space");
    let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
    let mut request = store.begin_request();
    write_document(&mut request, &document("index.md", "hash-1", "a body\n"));
    let raw = keyed_by_paths("index.md", &["Dir/t.md"]);

    let refused = request.record_finding(&raw);
    assert!(
        matches!(refused, Err(StoreError::KeySpace { what, .. }) if what.contains("path key")),
        "a folding store filed a finding under `Dir/t.md`: {refused:?}"
    );
    let refused = request.apply_increment(
        IncrementProvenance::Derived,
        [upsert("dir/t.md", "hash-1", "a body\n")],
        &[DerivedFinding {
            facts: raw,
            replaces: None,
            bytes_hash: None,
        }],
        &norn_store::ContentModel::none(),
    );
    assert!(
        matches!(refused, Err(StoreError::KeySpace { what, .. }) if what.contains("path key")),
        "a folding store's changeset filed a finding under `Dir/t.md`: {refused:?}"
    );
    let foreign = path_key("Dir/t.md");
    assert!(
        matches!(
            request.emitted_plan(ExplainedStatement::PathDiscard(&foreign)),
            Err(StoreError::KeySpace { .. })
        ),
        "a folding store explained a discard over a raw path key"
    );
    assert!(
        targets_at(&request, "index.md").is_empty(),
        "a refused finding is at rest"
    );
}

/// **Normalized ASCII and Unicode path keys invalidate prior findings, and
/// path discard runs before the changeset's own derived findings are written.**
#[test]
fn normalized_and_unicode_path_keys_invalidate_prior_findings_before_writes() {
    // ASCII and Unicode normalized path-key invalidation on a folding store.
    {
        let scratch = Scratch::new("path-axis-folded");
        let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
        let mut request = store.begin_request();
        write_document(&mut request, &document("index.md", "hash-1", "a body\n"));
        request
            .record_finding(&keyed_by_paths("index.md", &["dir/t.md"]))
            .expect("recording a finding");
        request
            .record_finding(&keyed_by_paths("index.md", &["été.md"]))
            .expect("recording a Unicode finding");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [
                    death("Dir/T.md", Provenance::WatcherRemoval),
                    death("Été.md", Provenance::WatcherRemoval),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");
        assert_eq!(outcome.affected_paths, path_keys(&["dir/t.md", "été.md"]));
        assert_eq!(outcome.invalidated.findings_discarded, 2);
        assert!(targets_at(&request, "index.md").is_empty());
    }

    // A changeset's own derived finding stands through its own path discard.
    {
        let scratch = Scratch::new("path-axis-discard-before-write");
        let mut store = scratch.open();
        let mut request = store.begin_request();

        let outcome = request
            .apply_increment(
                IncrementProvenance::Derived,
                [upsert("dir/t.md", "hash-1", "a body\n")],
                &[DerivedFinding {
                    facts: keyed_by_paths("about.md", &["dir/t.md"]),
                    replaces: None,
                    bytes_hash: None,
                }],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert_eq!(outcome.affected_paths, path_keys(&["dir/t.md"]));
        assert_eq!(
            targets_at(&request, "about.md"),
            vec![Some("dir/t.md".to_string())],
            "the finding keyed by the path its own changeset wrote did not stand"
        );
    }
}

/// **A `Composed` changeset records no store-side recomputation of the state it
/// was handed.** The mark changes no statement the increment runs, so the bar is
/// the counters: the same changeset reads the same counters under either mark,
/// and the counters that moved are the rows it wrote and discarded.
///
/// The one counter here that names a computation over what was handed over is
/// the canonical-JSON projection, and it is storage encoding rather than
/// derivation — the identical code path under either mark, learning nothing
/// the caller did not hand over. The link health the store re-decides is its
/// own judgment rather than a recomputation of anything composed: it reads the
/// facts handed over beside the documents already stored, and runs the same
/// under either mark. See `norn_store::DerivationCounters`.
#[test]
fn a_composed_changeset_recomputes_nothing_it_was_handed() {
    let reading = |provenance| {
        let scratch = Scratch::new("composed");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        request
            .apply_increment(
                provenance,
                [
                    Change::Upsert(document_with_every_fact("docs/norn/glossary.md", "hash-1")),
                    Change::Upsert(document_with_every_fact("docs/index.md", "hash-1")),
                    death("gone.md", Provenance::PlanDelete),
                ],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");
        let outcome = request
            .apply_increment(
                provenance,
                [Change::Upsert(document_with_every_fact(
                    "docs/norn/glossary.md",
                    "hash-2",
                ))],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("re-deriving a document");
        assert_eq!(outcome.documents_upserted, 1);
        snapshot(&request.finish())
    };

    let derived = reading(IncrementProvenance::Derived);
    let composed = reading(IncrementProvenance::Composed);
    derived.assert_equal_counts(&composed, "the same changeset under either mark");

    // The whole of what a Composed changeset moved: rows written, rows
    // discarded, deaths recorded, the projections that encoded supplied
    // frontmatter for storage, and the store's own link-health judgment —
    // six links re-decided over the two changesets, the second re-deciding
    // only the two its rewrite in place holds, two keys resolved to the one
    // document each names, and three missing anchors filed, one of them
    // replacing the one the second changeset discarded. Nothing handed over
    // was re-derived.
    assert_eq!(
        composed.nonzero(),
        vec![
            ("block_rows_written", 6),
            ("documents_upserted", 3),
            ("fact_rows_discarded", 12),
            ("field_rows_written", 12),
            ("findings_discarded", 1),
            ("findings_written", 3),
            ("frontmatter_projections", 3),
            ("heading_rows_written", 6),
            ("link_health_candidates_read", 2),
            ("link_health_keys_resolved", 2),
            ("link_rows_written", 6),
            ("links_redecided", 6),
            ("tag_rows_written", 6),
            ("tombstones_recorded", 1),
            ("trigram_rows_written", 15),
        ]
    );
    assert_eq!(
        composed.get("vault_schema_pins"),
        0,
        "a changeset pinned a schema, which is not a changeset's to pin"
    );
}

/// **A changeset is streamed, and what lives across its entries is bounded.** The
/// entry point takes an `IntoIterator`, so a caller hands over something that
/// yields entries rather than a collection of them — this case hands over a
/// generator that materializes no collection at all and applies a thousand
/// documents out of it.
///
/// What the store keeps across entries is stated at
/// `norn_store::Request::apply_increment`: the prepared statements, which are a
/// fixed cost; the running tally, which is scalars; and the set of affected
/// classes, which holds one key per distinct stem among the changed paths. The
/// entry itself is dropped before the next one is pulled, so the store holds
/// one.
///
/// What the counter pair either side of the thousand asserts is **attribution
/// size-independence**: writing one document of a given shape costs the same
/// counters whatever else the store now holds. Counters count rows, so they say
/// nothing about what a stream held in memory or how long a lock was kept — that
/// is measured, not counted.
#[test]
fn a_changeset_is_applied_from_a_generator_that_materializes_nothing() {
    const BULK: usize = 200;
    let scratch = Scratch::new("streamed");
    let mut store = scratch.open();

    let mut first = store.begin_request();
    write_document(
        &mut first,
        &document_with_every_fact("small/one.md", "hash-1"),
    );
    let small = snapshot(&first.finish());

    let mut request = store.begin_request();
    let mut produced = 0_usize;
    let outcome = request
        .apply_increment(
            IncrementProvenance::Derived,
            std::iter::from_fn(|| {
                if produced == BULK {
                    return None;
                }
                let index = produced;
                produced += 1;
                Some(upsert(
                    &format!("bulk/note-{index}.md"),
                    &format!("hash-{index}"),
                    "a body\n",
                ))
            }),
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset out of a generator");

    assert_eq!(outcome.documents_upserted, BULK as u64);
    assert_eq!(
        outcome.affected_classes.len(),
        BULK,
        "the classes are the changed paths' distinct stems"
    );
    assert!(
        outcome.generation.is_some(),
        "a thousand documents landed under one generation"
    );
    request.finish();

    let mut second = store.begin_request();
    write_document(
        &mut second,
        &document_with_every_fact("large/one.md", "hash-1"),
    );
    let large = snapshot(&second.finish());
    small.assert_equal_counts(&large, "one document of the same shape, either side");

    store.verify_integrity().expect("a store after a thousand");
}

/// **A changeset that refuses leaves nothing behind and consumes no
/// generation.** The entries ahead of the refusal already ran their statements,
/// so what makes them absent afterwards is the rollback rather than their never
/// having happened — and the same rollback returns the generation the changeset
/// took before its first entry.
///
/// This is the other end of the tear: a process killed mid-changeset and a
/// changeset refused mid-changeset leave the same store, and only one of them is
/// reachable without killing anything.
#[test]
fn a_refused_changeset_rolls_back_the_entries_that_ran_before_it() {
    let scratch = Scratch::new("refused-changeset");
    let mut store = scratch.open();
    let mut request = store.begin_request();

    let before = write_documents(
        &mut request,
        &[
            document("notes/one.md", "hash-1", "the first body\n"),
            document("notes/two.md", "hash-1", "the second body\n"),
        ],
    );
    // Written in the first document and about the third one's class, so both
    // axes of the refused changeset's findings maintenance would reach it.
    request
        .record_finding(&path_names_no_document_in_class(
            "notes/one.md",
            "three",
            "three/",
            &[],
            2,
        ))
        .expect("recording a finding");
    // A committed changeset immediately before, so the generation the refused
    // one would have taken is known exactly.
    let marker = write_document(&mut request, &document("marker.md", "hash-1", "a body\n"));
    let counted = snapshot(request.counters());

    // The third entry does not add up: its body offset and body do not account
    // for the byte length it claims.
    let mut refused = document("notes/three.md", "hash-1", "a body\n");
    refused.byte_length = 4_096;

    let error = request
        .apply_increment(
            IncrementProvenance::Derived,
            [
                upsert("notes/one.md", "hash-2", "a replaced body\n"),
                death("notes/two.md", Provenance::PlanDelete),
                Change::Upsert(refused),
                upsert("notes/four.md", "hash-1", "never reached\n"),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect_err("a changeset carrying an entry that does not add up");

    let StoreError::Entry {
        index,
        path: named,
        problem,
    } = &error
    else {
        panic!("the refusal does not say which entry it came from: {error:?}");
    };
    assert_eq!(*index, 2, "the refusal named the wrong entry");
    assert_eq!(named, "notes/three.md");
    assert!(matches!(**problem, StoreError::Bound { .. }), "{problem:?}");

    // The entries that ran before the refusal are rolled back: the re-derivation
    // did not stand and the death did not stand.
    let one = request
        .stored_facts(&path("notes/one.md"))
        .expect("reading a document")
        .expect("a document the refused changeset removed");
    assert_eq!(one.document.content_hash.as_deref(), Some("hash-1"));
    assert_eq!(one.body.as_deref(), Some("the first body\n"));
    assert_eq!(
        Some(one.document.generation),
        before.generation,
        "a re-derivation inside a refused changeset stood"
    );
    assert!(
        request
            .stored_document(&path("notes/two.md"))
            .expect("reading a document")
            .is_some(),
        "a death inside a refused changeset stood"
    );
    assert_eq!(
        request
            .stored_tombstone(&path("notes/two.md"))
            .expect("reading a tombstone"),
        None,
        "a refused changeset left a tombstone at rest"
    );
    // Neither the entry that was refused nor the one after it is anywhere.
    for at in ["notes/three.md", "notes/four.md"] {
        assert_eq!(
            request
                .stored_document(&path(at))
                .expect("reading a document"),
            None,
            "`{at}` is at rest after the changeset that named it refused"
        );
    }
    assert_eq!(request.pillars().expect("a pillar report").documents, 3);
    // The discards the entries ahead of the refusal ran are rolled back too.
    assert_eq!(
        request
            .stored_findings(&path("notes/one.md"))
            .expect("reading findings")
            .len(),
        1,
        "a refused changeset's findings discard stood"
    );

    // Counters record what happened, and none of this did.
    snapshot(request.counters())
        .assert_equal_counts(&counted, "a request either side of a refused changeset");

    // No generation was consumed: the next changeset takes the one the refused
    // changeset would have.
    let next = request
        .apply_increment(
            IncrementProvenance::Derived,
            [upsert("notes/five.md", "hash-1", "a body\n")],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");
    assert_eq!(
        next.generation,
        marker.generation.map(|generation| generation + 1),
        "the refused changeset consumed a generation"
    );

    request.finish();
    assert!(
        full_text_matches(&store, "replaced").is_empty(),
        "the full-text index holds terms only the refused changeset wrote"
    );
    store
        .verify_integrity()
        .expect("a store a changeset was refused in");
}

/// The environment variable that puts this suite's own binary in the child role,
/// carrying the database whose changeset the child is to be killed inside.
const TORN_CHANGESET_DATABASE: &str = "NORN_STORE_TORN_CHANGESET_DATABASE";

/// The case the child is asked to run, which is this one. A name that has moved
/// runs nothing in the child, and the parent's assertion on how the child ended
/// is what says so.
const TORN_CHANGESET_CASE: &str =
    "increments::a_torn_changeset_leaves_the_previous_generation_whole";

/// `SIGABRT`, which is how [`std::process::abort`] ends a process. Spelled as
/// the number rather than taken from a dependency, because the harness's own
/// `libc` is not this crate's.
#[cfg(unix)]
const SIGABRT: i32 = 6;

/// **A process killed mid-changeset leaves the previous generation whole.** The
/// child opens the store the parent wrote and applies a changeset it does not
/// survive: the abort lands between two entries, with the transaction open and
/// nothing committed, which is what a `SIGKILL` looks like to the file. No
/// unwinding, no rollback, no destructor — the tidy end is not the one rung 2
/// has to survive.
///
/// The parent then reopens and judges what is there: the pre-changeset documents
/// read back exactly, at the generation they were written at; nothing the torn
/// changeset was writing is at rest at any generation; the findings it would
/// have discarded by class are still there; and the database is a database this
/// build reuses rather than one it has to rebuild.
///
/// **This case is its own child.** The environment variable is what tells the
/// two roles apart, so the child is a run of this same binary filtered to this
/// same name — which keeps the arrangement and the assertions in one place
/// instead of behind an ignored case that says nothing when it is run alone.
#[test]
fn a_torn_changeset_leaves_the_previous_generation_whole() {
    if let Some(database) = std::env::var_os(TORN_CHANGESET_DATABASE) {
        tear_a_changeset(Path::new(&database));
    }

    let scratch = Scratch::new("torn-changeset");
    let database = scratch.database();

    let mut store = Store::open(
        &database,
        StoredPathOrder::Sensitive,
        crate::common::DERIVATION,
    )
    .expect("creating a store");
    let mut request = store.begin_request();
    let before = write_documents(
        &mut request,
        &[
            document("notes/one.md", "hash-1", "the first body\n"),
            document("notes/two.md", "hash-1", "the second body\n"),
        ],
    );
    // A finding in a class the torn changeset affects, so the discard it folds
    // in is observable by its absence.
    request
        .record_finding(&path_names_no_document_in_class(
            "notes/two.md",
            "one",
            "one/",
            &[],
            2,
        ))
        .expect("recording a finding");
    request.finish();
    store.verify_integrity().expect("a store just written to");
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(store);

    let child = Command::new(std::env::current_exe().expect("this suite's own executable"))
        .args(["--exact", TORN_CHANGESET_CASE])
        .env(TORN_CHANGESET_DATABASE, &database)
        .output()
        .expect("running this suite in the child role");
    assert!(
        !child.status.success(),
        "the child was to be killed inside a changeset and it finished: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            child.status.signal(),
            Some(SIGABRT),
            "the child ended some way other than the abort the arrangement arms, so it did not \
             reach the changeset: {}",
            String::from_utf8_lossy(&child.stderr)
        );
    }

    // The write-ahead log the child left is the evidence that the tear happened
    // to the file. Read before reopening, because an open recovers the log.
    let spilled = write_ahead_log_size(&database);
    assert!(
        spilled >= SPILLED_WAL_FLOOR,
        "the torn changeset left a {spilled}-byte write-ahead log, so it never reached the file \
         and what survived the tear was one process's memory"
    );

    let mut reopened = Store::open(
        &database,
        StoredPathOrder::Sensitive,
        crate::common::DERIVATION,
    )
    .expect("reopening a store");
    assert_eq!(
        *reopened.open_outcome(),
        OpenOutcome::Reused,
        "a torn changeset left a database this build cannot read"
    );

    let mut request = reopened.begin_request();
    for (at, hash, body) in [
        ("notes/one.md", "hash-1", "the first body\n"),
        ("notes/two.md", "hash-1", "the second body\n"),
    ] {
        let stored = request
            .stored_facts(&path(at))
            .expect("reading a document")
            .expect("a document the previous generation wrote");
        assert_eq!(
            stored.document.content_hash.as_deref(),
            Some(hash),
            "`{at}` carries what the torn changeset was writing"
        );
        assert_eq!(stored.body.as_deref(), Some(body));
        assert_eq!(
            Some(stored.document.generation),
            before.generation,
            "`{at}` moved to a generation the torn changeset took"
        );
    }

    // Nothing the torn changeset was writing is at rest, at any generation —
    // neither the entry it applied before the tear nor the one it never reached.
    for at in ["notes/three.md", "notes/four.md"] {
        assert_eq!(
            request
                .stored_document(&path(at))
                .expect("reading a document"),
            None,
            "`{at}`, which only the torn changeset wrote, is at rest"
        );
    }
    assert_eq!(request.pillars().expect("a pillar report").documents, 2);
    // The discard the torn changeset would have folded in did not happen either.
    assert_eq!(
        request
            .stored_findings(&path("notes/two.md"))
            .expect("reading findings")
            .len(),
        1,
        "the torn changeset's class discard survived it"
    );

    request.finish();
    assert!(
        full_text_matches(&reopened, "torn").is_empty(),
        "the full-text index holds terms only the torn changeset wrote"
    );
    reopened
        .verify_integrity()
        .expect("a store a changeset was torn in");
}

/// How many bytes stand in the write-ahead log beside a database, or zero where
/// there is none.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: sizing the sidecar a torn changeset left.
fn write_ahead_log_size(database: &Path) -> u64 {
    let mut wal = database.to_path_buf().into_os_string();
    wal.push("-wal");
    std::fs::metadata(&wal).map_or(0, |wal| wal.len())
}

/// The child half of the case above: apply a changeset this process does not
/// survive, and never return.
fn tear_a_changeset(database: &Path) -> ! {
    let mut store = Store::open(
        database,
        StoredPathOrder::Sensitive,
        crate::common::DERIVATION,
    )
    .expect("opening the store the parent wrote");
    // A page cache far smaller than the changeset's own pages. SQLite then
    // writes the uncommitted pages into the write-ahead log rather than holding
    // them, which is what makes the file — and not one process's memory — the
    // thing the invariant is asserted about.
    norn_store::induced_failure::execute_out_of_band(&mut store, "PRAGMA cache_size = 16")
        .expect("shrinking the page cache");

    // Two entries either side of the tear: a re-derivation and a new document
    // are applied and never committed, and a third entry is never reached at
    // all. Both are absent afterwards, and neither for the same reason.
    norn_store::induced_failure::abort_after_changeset_entries(2);
    let _ = store.begin_request().apply_increment(
        IncrementProvenance::Derived,
        [
            upsert("notes/one.md", "hash-2", &torn_body()),
            upsert("notes/three.md", "hash-1", &torn_body()),
            upsert("notes/four.md", "hash-1", &torn_body()),
        ],
        &[],
        &norn_store::ContentModel::none(),
    );
    panic!("the changeset committed, so the arrangement that arms the abort did not fire");
}

/// A body large enough that writing it dirties far more pages than the child's
/// page cache holds, so the transaction has to spill before it is torn.
fn torn_body() -> String {
    "a torn body\n".repeat(TORN_BODY_LINES)
}

/// How many lines each torn body carries. Twenty thousand of them is a little
/// over 200 KiB per document, against a 16-page cache.
const TORN_BODY_LINES: usize = 20_000;

/// The smallest write-ahead log the torn changeset can plausibly have left.
///
/// One document's body is over 200 KiB and two of them were written before the
/// tear, so a log this size cannot have been produced by anything but the
/// changeset's own uncommitted pages. The bar is a floor rather than a
/// measurement: what it fails on is a log that is absent or trivial, which is
/// what "the increment stopped writing through an open transaction" looks like
/// from outside.
const SPILLED_WAL_FLOOR: u64 = 128 * 1024;

/// **Vacated places discard content findings without recording tombstones,
/// preserve spelling findings, advance the write generation, and refuse any
/// path holding a standing or same-changeset document row.**
#[test]
fn vacated_places_discard_content_findings_advance_generation_and_refuse_live_rows() {
    // Discard content finding without tombstone, leave other places & spelling findings standing, advance generation.
    {
        let scratch = Scratch::new("vacated-place");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        request
            .record_finding(&violation("held/quarantined.md"))
            .expect("recording a finding");
        request
            .record_finding(&path_names_no_document_in_class(
                "held/quarantined.md",
                "one",
                "one/",
                &[],
                1,
            ))
            .expect("recording a spelling finding");
        request
            .record_finding(&violation("held/other.md"))
            .expect("recording a finding at another place");
        let before = request.write_generation().expect("a generation");

        let outcome = request
            .apply_increment(
                IncrementProvenance::Composed,
                [Change::Vacated {
                    path: path("held/quarantined.md"),
                }],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("applying a changeset");

        assert!(outcome.generation.is_some());
        assert!(request.write_generation().expect("a generation") > before);
        assert_eq!(outcome.invalidated.findings_discarded, 1);
        assert_eq!(outcome.tombstones_recorded, 0);
        assert_eq!(outcome.documents_deleted, 0);
        assert_eq!(request.pillars().expect("a pillar report").documents, 0);
        let standing = request
            .stored_findings(&path("held/quarantined.md"))
            .expect("findings");
        assert_eq!(standing.len(), 1);
        assert_eq!(standing[0].kind, "document/path-names-no-document");
        assert_eq!(
            request
                .stored_tombstone(&path("held/quarantined.md"))
                .expect("a tombstone read"),
            None
        );
        assert_eq!(
            request
                .stored_findings(&path("held/other.md"))
                .expect("findings")
                .len(),
            1,
            "the vacated discard reached a finding about another place"
        );
    }

    // Refuses a path holding a standing or same-changeset document row, rolling back everything.
    {
        let scratch = Scratch::new("vacated-row");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        write_documents(&mut request, &[document("held/d.md", "hash-1", "body\n")]);
        request
            .record_finding(&violation("held/d.md"))
            .expect("recording a finding");

        for entries in [
            vec![Change::Vacated {
                path: path("held/d.md"),
            }],
            vec![
                upsert("held/e.md", "hash-1", "body\n"),
                Change::Vacated {
                    path: path("held/e.md"),
                },
            ],
        ] {
            let refused = request.apply_increment(
                IncrementProvenance::Composed,
                entries,
                &[],
                &norn_store::ContentModel::none(),
            );
            assert!(
                matches!(
                    &refused,
                    Err(StoreError::Entry { problem, .. })
                        if matches!(**problem, StoreError::VacatedPlaceHoldsRow)
                ),
                "{refused:?}"
            );
        }
        assert_eq!(request.pillars().expect("a pillar report").documents, 1);
        assert_eq!(
            request
                .stored_findings(&path("held/d.md"))
                .expect("findings")
                .len(),
            1
        );
        assert_eq!(
            request.stored_document(&path("held/e.md")).expect("a read"),
            None
        );
    }
}

/// The environment variable that puts this suite's own binary in the child role
/// for the vacated-place tear.
const TORN_VACATED_DATABASE: &str = "NORN_STORE_TORN_VACATED_DATABASE";

const TORN_VACATED_CASE: &str =
    "increments::a_torn_changeset_holding_a_vacated_place_leaves_its_finding_standing";

/// **A changeset torn after a vacated entry leaves the finding standing.** The
/// vacated discard commits with the changeset or not at all: the child is killed
/// inside a changeset that has discarded the finding, the abort landing on the
/// vacated entry itself and the pages spilled to the log, and the reopened store holds the finding and no new generation.
#[test]
#[cfg(unix)]
fn a_torn_changeset_holding_a_vacated_place_leaves_its_finding_standing() {
    if let Some(database) = std::env::var_os(TORN_VACATED_DATABASE) {
        let mut store = Store::open(
            Path::new(&database),
            StoredPathOrder::Sensitive,
            crate::common::DERIVATION,
        )
        .expect("opening the store the parent wrote");
        norn_store::induced_failure::execute_out_of_band(&mut store, "PRAGMA cache_size = 16")
            .expect("shrinking the page cache");
        norn_store::induced_failure::abort_after_changeset_entries(2);
        let _ = store.begin_request().apply_increment(
            IncrementProvenance::Composed,
            [
                upsert("notes/three.md", "hash-1", &torn_body()),
                Change::Vacated {
                    path: path("held/q.md"),
                },
                upsert("notes/four.md", "hash-1", &torn_body()),
            ],
            &[],
            &norn_store::ContentModel::none(),
        );
        panic!("the changeset committed, so the arrangement that arms the abort did not fire");
    }

    let scratch = Scratch::new("torn-vacated");
    let database = scratch.database();
    let mut store = Store::open(
        &database,
        StoredPathOrder::Sensitive,
        crate::common::DERIVATION,
    )
    .expect("creating a store");
    let mut request = store.begin_request();
    request
        .record_finding(&violation("held/q.md"))
        .expect("recording a finding");
    let before = request.write_generation().expect("a generation");
    request.finish();
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(store);

    let child = Command::new(std::env::current_exe().expect("this suite's own executable"))
        .args(["--exact", TORN_VACATED_CASE])
        .env(TORN_VACATED_DATABASE, &database)
        .output()
        .expect("running this suite in the child role");
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            child.status.signal(),
            Some(SIGABRT),
            "the child did not reach the changeset: {}",
            String::from_utf8_lossy(&child.stderr)
        );
    }
    assert!(write_ahead_log_size(&database) >= SPILLED_WAL_FLOOR);

    let mut reopened = Store::open(
        &database,
        StoredPathOrder::Sensitive,
        crate::common::DERIVATION,
    )
    .expect("reopening a store");
    let request = reopened.begin_request();
    assert_eq!(
        request
            .stored_findings(&path("held/q.md"))
            .expect("findings")
            .len(),
        1,
        "the torn changeset's vacated discard survived it"
    );
    assert_eq!(request.write_generation().expect("a generation"), before);
    assert_eq!(request.pillars().expect("a pillar report").documents, 0);
}

/// A content finding at `at`, filed with the hash of the bytes it was judged
/// over, replacing what the content side concluded there before.
fn quarantined(at: &str, hash: &str) -> DerivedFinding<'static> {
    DerivedFinding {
        facts: violation(at),
        replaces: Some(DiscardScope::Kinds(&[FindingKind::BodyBytesNotUtf8])),
        bytes_hash: Some(hash.to_string()),
    }
}

/// Apply `changes` and `findings` as one changeset.
fn applied(request: &mut Request<'_>, changes: Vec<Change>, findings: &[DerivedFinding<'_>]) {
    request
        .apply_increment(
            IncrementProvenance::Derived,
            changes,
            findings,
            &norn_store::ContentModel::none(),
        )
        .expect("applying a changeset");
}

/// An act that ends the content finding standing at `q.md`.
type Ending = fn(&mut Request<'_>);

/// **Content quarantine hashes track content findings exclusively**: recorded
/// and replaced with the content finding, cleared on vacating/deriving/content
/// discard, untouched by spelling discards, never stored beside a document row,
/// and refused on non-content findings before anything lands.
#[test]
fn content_quarantine_hashes_track_content_findings_exclusively() {
    // Record, replace, and survive a spelling-side discard.
    {
        let scratch = Scratch::new("quarantined-hash-recorded");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        assert_eq!(
            request.content_quarantine_hash(&path("q.md")).unwrap(),
            None
        );

        let mut spelling = violation("q.md");
        spelling.kind = FindingKind::PathNamesNoDocument;
        request
            .record_finding(&spelling)
            .expect("recording a spelling finding");

        applied(&mut request, vec![], &[quarantined("q.md", "hash-1")]);
        assert_eq!(
            request
                .content_quarantine_hash(&path("q.md"))
                .unwrap()
                .as_deref(),
            Some("hash-1")
        );

        applied(&mut request, vec![], &[quarantined("q.md", "hash-2")]);
        assert_eq!(
            request
                .content_quarantine_hash(&path("q.md"))
                .unwrap()
                .as_deref(),
            Some("hash-2")
        );

        request
            .discard_findings_about(
                &path("q.md"),
                DiscardScope::Kinds(&[FindingKind::PathNamesNoDocument]),
            )
            .expect("a discard of the spelling side");
        assert_eq!(
            request
                .content_quarantine_hash(&path("q.md"))
                .unwrap()
                .as_deref(),
            Some("hash-2")
        );
        assert_eq!(request.stored_findings(&path("q.md")).unwrap().len(), 1);
    }

    // Cleared by vacating, deriving, or discarding the content finding.
    let ends: [(&str, Ending); 3] = [
        ("vacated", |request| {
            applied(request, vec![Change::Vacated { path: path("q.md") }], &[]);
        }),
        ("derived", |request| {
            applied(request, vec![upsert("q.md", "hash-2", "a body\n")], &[]);
        }),
        ("discarded", |request| {
            request
                .discard_findings_about(
                    &path("q.md"),
                    DiscardScope::Kinds(&[FindingKind::BodyBytesNotUtf8]),
                )
                .expect("a discard");
        }),
    ];
    for (end, act) in ends {
        let scratch = Scratch::new(&format!("quarantined-hash-ends-{end}"));
        let mut store = scratch.open();
        let mut request = store.begin_request();
        applied(&mut request, vec![], &[quarantined("q.md", "hash-1")]);
        act(&mut request);
        assert_eq!(
            request.content_quarantine_hash(&path("q.md")).unwrap(),
            None,
            "the hash outlived its finding where the place was {end}"
        );
    }

    // Never recorded beside a standing or same-changeset document row.
    for (arranged, earlier) in [("standing row", true), ("same-changeset row", false)] {
        let scratch = Scratch::new(&format!("quarantined-hash-beside-row-{earlier}"));
        let mut store = scratch.open();
        let mut request = store.begin_request();
        let changes = if earlier {
            write_document(&mut request, &document("q.md", "hash-0", "a body\n"));
            vec![]
        } else {
            vec![upsert("q.md", "hash-0", "a body\n")]
        };
        applied(&mut request, changes, &[quarantined("q.md", "hash-1")]);
        assert_eq!(
            request.content_quarantine_hash(&path("q.md")).unwrap(),
            None,
            "a hash was recorded beside a {arranged}"
        );
        store.verify_integrity().unwrap();
    }

    // Refused on a non-content finding before anything lands.
    {
        let scratch = Scratch::new("bytes-hash-on-another-finding");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        let mut other = violation("q.md");
        other.kind = FindingKind::PathNamesNoDocument;
        let refused = request.apply_increment(
            IncrementProvenance::Derived,
            [upsert("a.md", "hash-0", "a body\n")],
            &[DerivedFinding {
                facts: other,
                replaces: None,
                bytes_hash: Some("hash-1".to_string()),
            }],
            &norn_store::ContentModel::none(),
        );
        assert!(
            matches!(refused, Err(StoreError::NotAContentFinding { .. })),
            "{refused:?}"
        );
        assert!(request.stored_document(&path("a.md")).unwrap().is_none());
        assert!(request.stored_findings(&path("q.md")).unwrap().is_empty());
    }
}

/// A real derived in-place rewrite whose body hash is unchanged preserves
/// headings, blocks, and body links (shifting their spans and heading
/// `body_offset` in place when the frontmatter size changes), skips outgoing
/// link re-decision when link targets and standing finding spans are
/// unaffected, and lands the exact same derived state as a fresh rebuild.
#[test]
fn body_unchanged_derived_upsert_preserves_body_facts_and_matches_rebuild() {
    use norn_store::{
        AnchorReadings, BlockFact, DocumentFacts, FrontmatterValue, HeadingFact, LinkAnchor,
        LinkFact, LinkFamily, Span, TagFact, TagSource,
    };

    let build_doc = |at: &str,
                     hash: &str,
                     body_offset: u64,
                     line_shift: u64,
                     status: &str,
                     broken_link: bool,
                     fm_link: Option<&str>| {
        let body = "# Intro\nbody text\n";
        let mut facts = DocumentFacts::new(path(at), hash, body, body_offset + body.len() as u64)
            .with_frontmatter(
                Some(FrontmatterValue::Map(
                    [(
                        "status".to_string(),
                        FrontmatterValue::String(status.into()),
                    )]
                    .into_iter()
                    .collect(),
                )),
                &norn_store::ContentModel::none(),
            )
            .with_body_facts_derived();
        facts.body_offset = body_offset;
        facts.headings = vec![HeadingFact {
            text: "Intro".into(),
            reading: "intro".into(),
            slug: "intro".into(),
            level: 1,
            span: Span {
                line: 4 + line_shift,
                column: 1,
                byte_offset: body_offset,
            },
            body_offset: body_offset + 8,
            inside_container: false,
        }];
        facts.blocks = vec![BlockFact {
            block_id: "b1".into(),
            span: Some(Span {
                line: 5 + line_shift,
                column: 10,
                byte_offset: body_offset + 18,
            }),
        }];
        let mut links = Vec::new();
        if let Some(target) = fm_link {
            links.push(LinkFact {
                family: LinkFamily::Wikilink,
                embed: false,
                protocol: None,
                target: target.into(),
                title: None,
                anchor: None,
                span: Some(Span {
                    line: 2,
                    column: 6,
                    byte_offset: 10,
                }),
                field: Some("ref".into()),
            });
        }
        links.push(LinkFact {
            family: LinkFamily::Wikilink,
            embed: false,
            protocol: None,
            target: if broken_link { "missing" } else { "peer" }.into(),
            title: None,
            anchor: if broken_link {
                None
            } else {
                Some(LinkAnchor::Heading {
                    written: "Intro".into(),
                    readings: AnchorReadings {
                        text: "intro".into(),
                        marked: None,
                    },
                })
            },
            span: Some(Span {
                line: 5 + line_shift,
                column: 1,
                byte_offset: body_offset + 8,
            }),
            field: None,
        });
        facts.links = links;
        facts.tags = vec![TagFact {
            name: status.into(),
            source: TagSource::Frontmatter,
            span: None,
        }];
        facts
    };

    let assert_matches_rebuild =
        |incremental: &mut Store, docs: Vec<DocumentFacts>, label: &str| {
            let fresh_scratch = Scratch::new("body-unchanged-fresh");
            let mut fresh = fresh_scratch.open();
            let mut req = fresh.begin_request();
            req.apply_increment(
                IncrementProvenance::Derived,
                docs.into_iter().map(Change::Upsert),
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("fresh rebuild");
            let _ = req.finish();
            let inc_proj =
                norn_testkit::equivalence::StoreProjection::read(incremental).expect("read inc");
            let fresh_proj =
                norn_testkit::equivalence::StoreProjection::read(&mut fresh).expect("read fresh");
            inc_proj.assert_equivalent(&fresh_proj, label);
        };

    let scratch = Scratch::new("body-unchanged-fast-path");
    let mut store = scratch.open();
    let peer = build_doc("peer.md", "peer-1", 20, 0, "open", false, None);
    let subject_v1 = build_doc("subject.md", "sub-1", 20, 0, "open", false, None);

    // Seed initial state.
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(peer.clone()), Change::Upsert(subject_v1)],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("seed");
        let _ = req.finish();
    }

    // 1. Same body, same offset/line -> zero body fact rewrites, zero link re-decisions.
    let subject_v2 = build_doc("subject.md", "sub-2", 20, 0, "done", false, None);
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Composed,
            [Change::Upsert(subject_v2.clone())],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("same-offset frontmatter edit");
        let counts = snapshot(&req.finish());
        assert_eq!(counts.get("heading_rows_written"), 0);
        assert_eq!(counts.get("block_rows_written"), 0);
        assert_eq!(counts.get("link_rows_written"), 0);
        assert_eq!(counts.get("links_redecided"), 0);
        assert_eq!(counts.get("tag_rows_written"), 1);
        assert_eq!(
            counts.get("field_rows_written"),
            subject_v2.fields().rows().len() as u64
        );
    }
    assert_matches_rebuild(
        &mut store,
        vec![peer.clone(), subject_v2],
        "same-offset frontmatter edit",
    );

    // 2. Same body, shifted offset/line, healthy link -> shifts spans + heading body_offset in place, zero link re-decisions.
    let subject_v3 = build_doc("subject.md", "sub-3", 38, 2, "reviewed", false, None);
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Composed,
            [Change::Upsert(subject_v3.clone())],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("shifted frontmatter edit");
        let counts = snapshot(&req.finish());
        assert_eq!(counts.get("heading_rows_written"), 0);
        assert_eq!(counts.get("block_rows_written"), 0);
        assert_eq!(counts.get("link_rows_written"), 0);
        assert_eq!(counts.get("links_redecided"), 0);
    }
    assert_matches_rebuild(
        &mut store,
        vec![peer.clone(), subject_v3],
        "shifted healthy frontmatter edit",
    );

    // 3. Frontmatter link added -> replaces links and re-decides own links, still preserves headings/blocks.
    let subject_v4 = build_doc(
        "subject.md",
        "sub-4",
        50,
        3,
        "linked",
        false,
        Some("missing-fm"),
    );
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Composed,
            [Change::Upsert(subject_v4.clone())],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("frontmatter link added");
        let counts = snapshot(&req.finish());
        assert_eq!(counts.get("heading_rows_written"), 0);
        assert_eq!(counts.get("block_rows_written"), 0);
        assert_eq!(counts.get("link_rows_written"), 2);
        assert_eq!(counts.get("links_redecided"), 2);
    }
    assert_matches_rebuild(
        &mut store,
        vec![peer.clone(), subject_v4],
        "frontmatter link added",
    );

    // 4. Shifted edit when a broken body link exists -> re-decides so finding span updates.
    let broken_v1 = build_doc("broken.md", "brk-1", 20, 0, "open", true, None);
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(broken_v1)],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("seed broken");
        let _ = req.finish();
    }
    let broken_v2 = build_doc("broken.md", "brk-2", 42, 3, "closed", true, None);
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Composed,
            [Change::Upsert(broken_v2.clone())],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("shifted broken link edit");
        let counts = snapshot(&req.finish());
        assert_eq!(counts.get("heading_rows_written"), 0);
        assert_eq!(counts.get("block_rows_written"), 0);
        assert_eq!(counts.get("link_rows_written"), 0);
        assert_eq!(counts.get("links_redecided"), 1);
    }
    let subject_v5 = build_doc("subject.md", "sub-5", 20, 0, "clean", false, None);
    // 5. Mixed changeset: one unchanged-links entry + one link-changing entry -> no finding collision.
    let broken_v3 = build_doc("broken.md", "brk-3", 42, 3, "final", true, None);
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Composed,
            [
                Change::Upsert(broken_v3.clone()),
                Change::Upsert(subject_v5.clone()),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("mixed changeset");
        let _ = req.finish();
    }
    assert_matches_rebuild(
        &mut store,
        vec![peer.clone(), subject_v5.clone(), broken_v3.clone()],
        "mixed changeset with shifted broken finding",
    );

    // 6. After a schema pin wipes findings under the old fingerprint, an
    //    unchanged-body derived upsert must re-decide its outgoing links so
    //    standing broken-link findings are restored under the new schema pin.
    let new_model = norn_store::ContentModel::under("schema-v2");
    {
        let mut req = store.begin_request();
        req.pin_vault_schema(b"version: 1\n", "schema-v2")
            .expect("pin schema");
        let _ = req.finish();
    }
    let broken_v4 = build_doc("broken.md", "brk-4", 42, 3, "final", true, None);
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(broken_v4)],
            &[],
            &new_model,
        )
        .expect("re-derive after schema pin");
        let counts = snapshot(&req.finish());
        assert_eq!(counts.get("heading_rows_written"), 0);
        assert_eq!(counts.get("block_rows_written"), 0);
        assert_eq!(counts.get("link_rows_written"), 0);
        assert_eq!(counts.get("links_redecided"), 1);
    }
    {
        let req = store.begin_request();
        let findings = req.stored_findings(&path("broken.md")).unwrap();
        assert_eq!(
            findings.len(),
            1,
            "broken link finding must be restored after schema pin"
        );
    }
    store.verify_integrity().unwrap();
}

/// A changeset consisting solely of `Change::BeneathUnlistable` (and one mixed
/// with an unchanged-links upsert) still stamps `written_generation` so
/// `redecide` discards standing `Ambiguous` and `MissingHeading` class findings
/// without colliding on `findings_one_per_link_concern` or leaving stale findings.
#[test]
fn beneath_unlistable_discards_standing_class_findings_without_collision() {
    use norn_store::{AnchorReadings, DocumentFacts, LinkAnchor, LinkFact, LinkFamily, Span};

    let scratch = Scratch::new("beneath-unlistable-class-findings");
    let mut store = scratch.open();

    let secret_target = DocumentFacts::new(path("secret/target.md"), "st-1", "# Present\n", 10)
        .with_body_facts_derived();
    let other_target = DocumentFacts::new(path("other/target.md"), "ot-1", "# Present\n", 10)
        .with_body_facts_derived();
    let secret_solo = DocumentFacts::new(path("secret/solo.md"), "ss-1", "# Present\n", 10)
        .with_body_facts_derived();

    let mut holder = DocumentFacts::new(
        path("notes/holder.md"),
        "h-1",
        "[[target]] [[solo#Missing]]\n",
        28,
    )
    .with_body_facts_derived();
    holder.links = vec![
        LinkFact {
            family: LinkFamily::Wikilink,
            embed: false,
            protocol: None,
            target: "target".into(),
            title: None,
            anchor: None,
            span: Some(Span {
                line: 1,
                column: 1,
                byte_offset: 0,
            }),
            field: None,
        },
        LinkFact {
            family: LinkFamily::Wikilink,
            embed: false,
            protocol: None,
            target: "solo".into(),
            title: None,
            anchor: Some(LinkAnchor::Heading {
                written: "Missing".into(),
                readings: AnchorReadings {
                    text: "missing".into(),
                    marked: None,
                },
            }),
            span: Some(Span {
                line: 1,
                column: 12,
                byte_offset: 11,
            }),
            field: None,
        },
    ];

    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Derived,
            [
                Change::Upsert(secret_target),
                Change::Upsert(other_target),
                Change::Upsert(secret_solo),
                Change::Upsert(holder),
            ],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("seed");
        let _ = req.finish();
    }
    {
        let req = store.begin_request();
        let before: Vec<String> = req
            .stored_findings(&path("notes/holder.md"))
            .unwrap()
            .into_iter()
            .map(|f| f.kind)
            .collect();
        assert_eq!(
            before.len(),
            2,
            "expected Ambiguous + MissingHeading: {before:?}"
        );
    }

    // Apply BeneathUnlistable alone: Ambiguous re-files cleanly (no UNIQUE
    // collision) and MissingHeading is discarded (withheld target is unreadable).
    {
        let mut req = store.begin_request();
        req.apply_increment(
            IncrementProvenance::Derived,
            [Change::BeneathUnlistable {
                prefix: DirectoryPrefix::new("secret").unwrap(),
            }],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("beneath unlistable must discard class findings cleanly");
        let _ = req.finish();
    }
    {
        let req = store.begin_request();
        let after: Vec<String> = req
            .stored_findings(&path("notes/holder.md"))
            .unwrap()
            .into_iter()
            .map(|f| f.kind)
            .collect();
        assert_eq!(
            after,
            vec![FindingKind::Ambiguous.as_str().to_string()],
            "MissingHeading should be cleared while Ambiguous survives without collision"
        );
    }
    store.verify_integrity().unwrap();
}
