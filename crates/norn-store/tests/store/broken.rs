//! Broken documents keep their names and disclose no facts from unread bytes.

use std::sync::Arc;

use norn_store::{
    Change, ContentModel, DerivedFinding, IncrementProvenance, Provenance, Request, induced_failure,
};
use norn_wire::FindingKind;

use crate::common::{
    Scratch, document, document_with_every_fact, full_text_matches, path, unread_block,
    write_document,
};
use crate::health::derived;

fn unreadable(request: &mut Request<'_>, at: &str) -> norn_store::IncrementOutcome {
    let mut finding = unread_block(at);
    finding.kind = FindingKind::UnreadableDocument;
    finding.message = format!("`{at}` could not be read");
    finding.detail = Some("Permission denied (os error 13)".to_string());
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Unreadable { path: path(at) }],
            &[DerivedFinding {
                facts: finding,
                replaces: None,
                bytes_hash: None,
            }],
            &ContentModel::none(),
        )
        .expect("recording the broken document")
}

fn assert_names_only(request: &mut Request<'_>, at: &str) {
    let facts = request
        .stored_facts(&path(at))
        .expect("reading facts")
        .expect("the name stands");
    assert_eq!(facts.document.content_hash, None);
    assert_eq!(facts.document.byte_length, None);
    assert_eq!(facts.document.body_offset, None);
    assert_eq!(facts.document.frontmatter, None);
    assert_eq!(facts.document.frontmatter_diagnostic_count, 0);
    assert_eq!(facts.body, None);
    assert!(
        facts.links.is_empty()
            && facts.link_keys.is_empty()
            && facts.headings.is_empty()
            && facts.blocks.is_empty()
            && facts.tags.is_empty()
            && facts.fields.is_empty()
    );
    let findings = request.stored_findings(&path(at)).expect("findings");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, "document/unreadable");
    assert_eq!(findings[0].severity, "error");
    assert_eq!(
        findings[0].detail.as_deref(),
        Some("Permission denied (os error 13)")
    );
    assert!(
        request
            .stored_tombstone(&path(at))
            .expect("tombstone lookup")
            .is_none()
    );
}

#[test]
fn unreadable_transitions_clear_or_birth_names_only_and_end_outgoing_links() {
    // Clearing an existing row preserves row identity and clears all facts.
    {
        let scratch = Scratch::new("broken-cleared");
        let mut store = scratch.open();
        let before = write_document(
            &mut store.begin_request(),
            &document_with_every_fact("a.md", "old"),
        )
        .generation
        .unwrap();
        store
            .begin_request()
            .record_finding(&unread_block("a.md"))
            .expect("old finding");
        induced_failure::execute_out_of_band(
            &mut store,
            "CREATE TEMP TABLE original_identity AS SELECT id FROM documents WHERE path = 'a.md'",
        )
        .expect("remembering identity");
        let outcome = unreadable(&mut store.begin_request(), "a.md");
        assert!(outcome.generation.unwrap() > before);
        assert_eq!(outcome.documents_upserted, 1);
        assert_eq!(outcome.documents_deleted, 0);
        assert_eq!(outcome.tombstones_recorded, 0);
        assert_names_only(&mut store.begin_request(), "a.md");
        induced_failure::execute_out_of_band(&mut store, "CREATE TEMP TABLE identity_check (same INTEGER CHECK(same = 1)); INSERT INTO identity_check SELECT id = (SELECT id FROM original_identity) FROM documents WHERE path = 'a.md'").expect("the row keeps its identity");
    }

    // Birthing a names-only row resolves incoming suffix links; outgoing links end.
    {
        let scratch = Scratch::new("broken-birth-and-outgoing");
        let mut store = scratch.open();
        write_document(&mut store.begin_request(), &derived("ref.md", "[[a]]\n"));
        assert_eq!(
            store
                .begin_request()
                .stored_findings(&path("ref.md"))
                .unwrap()
                .len(),
            1
        );
        unreadable(&mut store.begin_request(), "a.md");
        assert_names_only(&mut store.begin_request(), "a.md");
        assert!(
            store
                .begin_request()
                .stored_findings(&path("ref.md"))
                .unwrap()
                .is_empty()
        );
        let request = store.begin_request();
        let class = request
            .target_class("a", &norn_store::AmbiguityIgnore::none())
            .unwrap();
        assert_eq!(request.suffix_candidates(&class).unwrap(), [path("a.md")]);
        drop(request);

        write_document(
            &mut store.begin_request(),
            &derived("out.md", "[[absent]]\n"),
        );
        assert_eq!(
            store
                .begin_request()
                .stored_findings(&path("out.md"))
                .unwrap()
                .len(),
            1
        );
        unreadable(&mut store.begin_request(), "out.md");
        assert_names_only(&mut store.begin_request(), "out.md");
    }
}

#[test]
fn hashless_row_live_holder_death_feed_and_integrity() {
    let scratch = Scratch::new("broken-lifecycle");
    let mut store = scratch.open();
    write_document(
        &mut store.begin_request(),
        &document("a.md", "old", "text\n"),
    );
    unreadable(&mut store.begin_request(), "a.md");
    store.verify_integrity().expect("a names-only row is sound");

    let reader = Arc::new(store.open_reader().reader.unwrap());
    let snapshot = reader.try_take().unwrap().establish().unwrap();
    assert!(snapshot.live_holders("old").unwrap().is_empty());
    drop(snapshot);
    drop(reader);

    let feed = store.feed_read().changed_documents_after(None, 10).unwrap();
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].1.content_hash, None);
    assert_eq!(feed[0].1.body_hash, None);
    assert_eq!(feed[0].1.frontmatter_projection_hash, None);

    let outcome = store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Death {
                path: path("a.md"),
                provenance: Provenance::WatcherRemoval,
            }],
            &[],
            &ContentModel::none(),
        )
        .unwrap();
    assert_eq!(outcome.documents_deleted, 1);
    let tombstone = store
        .begin_request()
        .stored_tombstone(&path("a.md"))
        .unwrap()
        .unwrap();
    assert_eq!(tombstone.last_content_hash, None);
}

#[test]
fn anchors_on_broken_vs_empty_readable_documents() {
    let scratch = Scratch::new("broken-vs-empty-anchor");
    let mut store = scratch.open();
    write_document(
        &mut store.begin_request(),
        &derived("a.md", "# Heading\n\nblock ^b\n"),
    );
    write_document(
        &mut store.begin_request(),
        &derived(
            "ref.md",
            "[[a#missing]] [[a#^missing]] [[a#Heading]] [[a#^b]]\n",
        ),
    );
    assert_eq!(
        store
            .begin_request()
            .stored_findings(&path("ref.md"))
            .unwrap()
            .len(),
        2
    );
    unreadable(&mut store.begin_request(), "a.md");
    assert!(
        store
            .begin_request()
            .stored_findings(&path("ref.md"))
            .unwrap()
            .is_empty()
    );

    // Empty readable document judges anchors as missing.
    write_document(&mut store.begin_request(), &derived("empty.md", ""));
    write_document(
        &mut store.begin_request(),
        &derived("ref2.md", "[[empty#Heading]] [[empty#^b]]\n"),
    );
    let findings = store
        .begin_request()
        .stored_findings(&path("ref2.md"))
        .unwrap();
    assert_eq!(
        findings.iter().map(|f| f.kind.as_str()).collect::<Vec<_>>(),
        ["link/missing-heading", "link/missing-block"]
    );
}

#[test]
fn fts_consistency_across_broken_clear_recovery_and_ddl_partial_body_refusal() {
    let scratch = Scratch::new("broken-fts");
    let mut store = scratch.open();
    write_document(
        &mut store.begin_request(),
        &document("a.md", "old", "searchable words\n"),
    );
    assert_eq!(full_text_matches(&store, "searchable"), ["a.md"]);
    unreadable(&mut store.begin_request(), "a.md");
    assert!(full_text_matches(&store, "searchable").is_empty());
    induced_failure::execute_out_of_band(
        &mut store,
        "INSERT INTO documents_fts(documents_fts, rank) VALUES ('integrity-check', 1)",
    )
    .expect("FTS agrees with the NULL body");

    // Recovery makes row searchable again.
    write_document(
        &mut store.begin_request(),
        &document("a.md", "new", "searchable words\n"),
    );
    assert_eq!(full_text_matches(&store, "searchable"), ["a.md"]);
    store.verify_integrity().expect("recovery agrees with FTS");

    // DDL refuses partial NULLs across body columns.
    for column in ["body", "body_hash", "byte_length", "body_offset"] {
        assert!(
            induced_failure::execute_out_of_band(
                &mut store,
                &format!("UPDATE documents SET {column} = NULL WHERE path = 'a.md'"),
            )
            .is_err(),
            "a partial body through {column} was admitted"
        );
    }
    assert!(
        induced_failure::execute_out_of_band(
            &mut store,
            "UPDATE documents SET body = NULL, body_hash = NULL, byte_length = NULL, body_offset = NULL WHERE path = 'a.md'",
        )
        .is_err()
    );
}

#[test]
fn field_predicates_never_match_a_broken_document() {
    use norn_store::FrontmatterValue;
    use norn_wire::{CountParams, FindParams, Predicate, VaultAddress, VaultName};
    let scratch = Scratch::new("broken-field-predicates");
    let mut store = scratch.open();
    let declared = ContentModel::none();
    for (at, status) in [
        ("broken.md", Some("done")),
        ("done.md", Some("done")),
        ("missing.md", None),
        ("open.md", Some("open")),
    ] {
        let fields = status.map(|value| {
            FrontmatterValue::Map(vec![(
                "status".to_string(),
                FrontmatterValue::String(value.to_string()),
            )])
        });
        write_document(
            &mut store.begin_request(),
            &document(at, "hash", "body\n").with_frontmatter(fields, &declared),
        );
    }
    unreadable(&mut store.begin_request(), "broken.md");
    let reader = Arc::new(store.open_reader().reader.unwrap());
    let snapshot = reader.try_take().unwrap().establish().unwrap();
    let vault = VaultAddress::name(VaultName::new("notes").unwrap());
    let found = snapshot
        .find(&FindParams::new(vault.clone()), &declared)
        .unwrap();
    assert_eq!(
        found
            .rows
            .iter()
            .map(|row| row.path.as_str())
            .collect::<Vec<_>>(),
        ["broken.md", "done.md", "missing.md", "open.md"]
    );
    for (predicate, expected) in [
        (Predicate::missing("status"), vec!["missing.md"]),
        (
            Predicate::not_equal_to("status", "done"),
            vec!["missing.md", "open.md"],
        ),
        (Predicate::has("status"), vec!["done.md", "open.md"]),
        (Predicate::equal_to("status", "done"), vec!["done.md"]),
    ] {
        for predicates in [
            vec![predicate.clone()],
            vec![Predicate::path("*.md"), predicate],
        ] {
            let found = snapshot
                .find(
                    &FindParams::new(vault.clone()).with_predicates(predicates.clone()),
                    &declared,
                )
                .unwrap();
            assert_eq!(
                found
                    .rows
                    .iter()
                    .map(|row| row.path.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{predicates:?}"
            );
            let counted = snapshot
                .count(
                    &CountParams::new(vault.clone()).with_predicates(predicates),
                    &declared,
                )
                .unwrap();
            assert_eq!(counted.tallies[0].count, expected.len() as u64);
        }
    }
}

#[test]
fn beneath_unlistable_clears_rows_in_range_to_names_only() {
    let scratch = Scratch::new("directory-names-only");
    let mut store = scratch.open_under(norn_store::StoredPathOrder::AsciiCaseInsensitive);
    for at in [
        "Locked/a.md",
        "locked/sub/b.md",
        "Lockedx/c.md",
        "Locked.md",
    ] {
        write_document(
            &mut store.begin_request(),
            &document_with_every_fact(at, "old"),
        );
    }
    let mut spelling = unread_block("Locked/a.md");
    spelling.kind = FindingKind::PathNamesNoDocument;
    store.begin_request().record_finding(&spelling).unwrap();
    store
        .begin_request()
        .record_finding(&unread_block("Locked/a.md"))
        .unwrap();
    let mut rowless = unread_block("Locked/bad.md");
    rowless.kind = FindingKind::BodyBytesNotUtf8;
    store.begin_request().record_finding(&rowless).unwrap();
    rowless.kind = FindingKind::PathNamesNoDocument;
    store.begin_request().record_finding(&rowless).unwrap();
    induced_failure::execute_out_of_band(&mut store,
        "CREATE TEMP TABLE original_directory_rows AS SELECT id, path, path_key, suffix_key FROM documents").unwrap();
    let outcome = store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::BeneathUnlistable {
                prefix: norn_store::DirectoryPrefix::new("LOCKED").unwrap(),
            }],
            &[DerivedFinding {
                facts: crate::health::directory_mark("Locked"),
                replaces: None,
                bytes_hash: None,
            }],
            &ContentModel::none(),
        )
        .unwrap();
    assert_eq!(outcome.documents_upserted, 2);
    assert_eq!(outcome.documents_deleted, 0);
    assert_eq!(outcome.tombstones_recorded, 0);
    for at in ["Locked/a.md", "locked/sub/b.md"] {
        let mut request = store.begin_request();
        let facts = request.stored_facts(&path(at)).unwrap().unwrap();
        assert_eq!(facts.document.content_hash, None);
        assert_eq!(facts.body, None);
        assert!(
            facts.links.is_empty()
                && facts.link_keys.is_empty()
                && facts.headings.is_empty()
                && facts.blocks.is_empty()
                && facts.tags.is_empty()
                && facts.fields.is_empty()
        );
        assert!(request.stored_tombstone(&path(at)).unwrap().is_none());
    }
    assert_eq!(
        store
            .begin_request()
            .stored_findings(&path("Locked/a.md"))
            .unwrap()
            .iter()
            .map(|f| f.kind.as_str())
            .collect::<Vec<_>>(),
        ["document/path-names-no-document"]
    );
    assert!(
        store
            .begin_request()
            .stored_findings(&path("locked/sub/b.md"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .begin_request()
            .stored_findings(&path("Locked/bad.md"))
            .unwrap()
            .iter()
            .map(|finding| finding.kind.as_str())
            .collect::<Vec<_>>(),
        ["document/path-names-no-document"],
        "rowless byte-derived findings end while spelling findings stand",
    );
    for at in ["Lockedx/c.md", "Locked.md"] {
        assert_eq!(
            store
                .begin_request()
                .stored_document(&path(at))
                .unwrap()
                .unwrap()
                .content_hash
                .as_deref(),
            Some("old")
        );
    }
    induced_failure::execute_out_of_band(&mut store,
        "CREATE TEMP TABLE directory_identity_check (same INTEGER CHECK(same = 1));
         INSERT INTO directory_identity_check SELECT count(*) = 4 FROM documents d JOIN original_directory_rows o
         ON d.id=o.id AND d.path=o.path AND d.path_key=o.path_key AND d.suffix_key=o.suffix_key").unwrap();
    store.verify_integrity().unwrap();
}

#[test]
fn marked_directory_link_judgment_and_nested_withdrawal() {
    {
        let scratch = Scratch::new("directory-held-target");
        let mut store = scratch.open();
        write_document(
            &mut store.begin_request(),
            &derived("Locked/held.md", "# Heading\n"),
        );
        write_document(
            &mut store.begin_request(),
            &derived(
                "ref.md",
                "[[held#Heading]] [path](/locked/held.md#Heading) [gone](/locked/gone.md)\n",
            ),
        );
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::BeneathUnlistable {
                    prefix: norn_store::DirectoryPrefix::new("Locked").unwrap(),
                }],
                &[DerivedFinding {
                    facts: crate::health::directory_mark("Locked"),
                    replaces: None,
                    bytes_hash: None,
                }],
                &ContentModel::none(),
            )
            .unwrap();
        assert!(
            store
                .begin_request()
                .stored_findings(&path("ref.md"))
                .unwrap()
                .is_empty()
        );
        let class = store
            .begin_request()
            .target_class("held", &norn_store::AmbiguityIgnore::none())
            .unwrap();
        assert_eq!(
            store.begin_request().suffix_candidates(&class).unwrap(),
            [path("Locked/held.md")]
        );
        let reader = Arc::new(store.open_reader().reader.unwrap());
        let snapshot = reader.try_take().unwrap().establish().unwrap();
        let found = snapshot
            .find(
                &norn_wire::FindParams::new(norn_wire::VaultAddress::name(
                    norn_wire::VaultName::new("notes").unwrap(),
                ))
                .with_predicates([norn_wire::Predicate::path("ref.md")])
                .with_columns([norn_wire::Column::links()]),
                &ContentModel::none(),
            )
            .unwrap();
        let links = crate::common::known(found.rows[0].links.as_ref().unwrap());
        assert_eq!(
            links
                .items
                .iter()
                .map(norn_wire::LinkRow::health)
                .collect::<Vec<_>>(),
            [
                norn_wire::LinkHealth::Healthy,
                norn_wire::LinkHealth::Healthy,
                norn_wire::LinkHealth::NotJudged
            ]
        );
    }

    {
        let scratch = Scratch::new("directory-nested-end");
        let mut store = scratch.open();
        write_document(
            &mut store.begin_request(),
            &derived("ref.md", "[x](/locked/sub/gone.md)\n"),
        );
        store
            .begin_request()
            .record_finding(&crate::health::directory_mark("locked/sub"))
            .unwrap();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::BeneathUnlistable {
                    prefix: norn_store::DirectoryPrefix::new("locked").unwrap(),
                }],
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        assert!(
            store
                .begin_request()
                .stored_findings(&path("locked/sub"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .begin_request()
                .stored_findings(&path("ref.md"))
                .unwrap()[0]
                .kind,
            "link/broken"
        );
    }
}
