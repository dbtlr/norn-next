//! Drain semantics: triage by fingerprint, cursors that persist, epochs that
//! reconcile, deaths that retract.

use crate::common::{
    CountingEmbedder, Scratch, document, path, recompute, record_death, write_document,
};
use norn_store::{ContentModel, FrontmatterValue, induced_failure};

/// An empty store drains to an empty sidecar; the drain after it is the
/// settled all-zero reading.
#[test]
fn an_empty_store_settles_immediately() {
    let scratch = Scratch::new("empty");
    let mut store = scratch.store();
    let mut engine = scratch.engine(CountingEmbedder::new());

    let first = engine.drain(&mut store.feed_read()).expect("a drain");
    assert!(first.rescan, "a fresh sidecar has no recorded epoch");
    assert_eq!(first.embedded, 0);

    let second = engine.drain(&mut store.feed_read()).expect("a drain");
    assert!(second.is_settled(), "{second:?}");
}

/// Derived documents are embedded once: the second drain triages every row as
/// current by fingerprint alone.
#[test]
fn derived_documents_are_embedded_once() {
    let scratch = Scratch::new("once");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 2);
    assert_eq!(embedder.calls(), 2);

    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert!(report.is_settled(), "{report:?}");
    assert_eq!(embedder.calls(), 2, "a settled drain recomputes nothing");
}

/// A frontmatter-only edit moves the document's generation and its
/// `content_hash`, and the drain still recomputes nothing: the body's own
/// fingerprint is the input key, and it did not move.
#[test]
fn a_frontmatter_only_edit_does_not_reembed() {
    let scratch = Scratch::new("frontmatter");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(embedder.calls(), 1);

    let mut edited = document("docs/a.md", "hash-2", "alpha\n");
    edited = edited.with_frontmatter(
        Some(FrontmatterValue::Map(vec![(
            "title".to_string(),
            FrontmatterValue::String("Alpha".to_string()),
        )])),
        &ContentModel::none(),
    );
    write_document(&mut store, &edited);

    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.skipped_current, 1, "{report:?}");
    assert_eq!(report.embedded, 0);
    assert_eq!(
        embedder.calls(),
        1,
        "the body did not change, so nothing recomputes"
    );
}

/// A body edit re-embeds, and the row's recorded input moves with it.
#[test]
fn a_body_edit_reembeds() {
    let scratch = Scratch::new("body-edit");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    engine.drain(&mut store.feed_read()).expect("a drain");
    let before = engine.projection().expect("a projection");

    write_document(
        &mut store,
        &document("docs/a.md", "hash-2", "alpha rewritten\n"),
    );
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 1);
    assert_eq!(embedder.calls(), 2);

    let after = engine.projection().expect("a projection");
    assert_eq!(after.len(), 1);
    assert_ne!(after[0].input_hash, before[0].input_hash);
    assert_ne!(after[0].values, before[0].values);
}

/// A death retracts the path's rows; a re-derivation after it embeds them
/// again.
#[test]
fn a_death_retracts_and_a_rederivation_reembeds() {
    let scratch = Scratch::new("death");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    engine.drain(&mut store.feed_read()).expect("a drain");

    record_death(&mut store, "docs/a.md");
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.retracted, 1, "{report:?}");
    let held: Vec<String> = engine
        .projection()
        .expect("a projection")
        .into_iter()
        .map(|row| row.path)
        .collect();
    assert_eq!(held, vec!["docs/b.md".to_string()]);

    write_document(
        &mut store,
        &document("docs/a.md", "hash-3", "alpha reborn\n"),
    );
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 1);
    assert_eq!(engine.projection().expect("a projection").len(), 2);
}

/// The cursors are the sidecar's rows, not the engine value's: a reopened
/// engine resumes where the drained feed left off.
#[test]
fn the_cursor_survives_an_engine_reopen() {
    let scratch = Scratch::new("cursor");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder);
    engine.drain(&mut store.feed_read()).expect("a drain");
    drop(engine);

    write_document(&mut store, &document("docs/c.md", "hash-3", "charlie\n"));
    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert!(!report.rescan, "the recorded epoch still names this store");
    assert_eq!(report.embedded, 1, "{report:?}");
    assert_eq!(
        report.skipped_current, 0,
        "a held cursor never re-reads the drained prefix"
    );
    assert_eq!(embedder.calls(), 1);
}

/// A store rebuilt from zero moves its epoch: the drain rescans, and the
/// content-addressed rows make the rescan recompute nothing that did not
/// change.
#[test]
fn a_store_rebuild_rescans_but_recomputes_nothing() {
    let scratch = Scratch::new("rebuild");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(embedder.calls(), 2);

    let mut store = store
        .discard_and_reopen(norn_store::StoredPathOrder::Sensitive)
        .expect("a store rebuilt from zero");
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert!(report.rescan, "a moved epoch is a rescan");
    assert_eq!(report.reconciled_away, 0);
    assert_eq!(report.skipped_current, 2, "{report:?}");
    assert_eq!(embedder.calls(), 2, "unchanged bodies recompute nothing");
}

/// A death the engine never saw — the store was rebuilt without the path, and
/// no tombstone survived into the new lifetime — is reconciled away by the
/// rescan.
#[test]
fn a_rescan_reconciles_paths_the_new_lifetime_does_not_hold() {
    let scratch = Scratch::new("reconcile");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    engine.drain(&mut store.feed_read()).expect("a drain");

    let mut store = store
        .discard_and_reopen(norn_store::StoredPathOrder::Sensitive)
        .expect("a store rebuilt from zero");
    write_document(&mut store, &document("docs/b.md", "hash-2", "bravo\n"));

    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert!(report.rescan);
    assert_eq!(report.reconciled_away, 1, "{report:?}");
    let held = engine.projection().expect("a projection");
    assert_eq!(
        held,
        recompute(&mut store, embedder.as_ref()),
        "the reconciled sidecar holds the bar"
    );
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].path, "docs/b.md");
    assert_eq!(
        embedder.calls(),
        3,
        "the bar's own recompute is the third call"
    );
}

/// The drain pages: a working set past one page arrives whole.
#[test]
fn a_drain_pages_past_its_page_bound() {
    let scratch = Scratch::new("paging");
    let mut store = scratch.store();
    // Comfortably past the drain's page bound of 256.
    crate::common::apply_changes(
        &mut store,
        (0..300)
            .map(|serial| {
                norn_store::Change::Upsert(document(
                    &format!("docs/{serial:03}.md"),
                    &format!("hash-{serial}"),
                    &format!("body {serial}\n"),
                ))
            })
            .collect(),
    );

    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 300);
    let held = engine.projection().expect("a projection");
    assert_eq!(held.len(), 300);
    assert_eq!(
        held,
        recompute(&mut store, embedder.as_ref()),
        "the bar holds across the document page seam"
    );

    // And the path type stays honest across the page seam.
    assert!(held.iter().all(|row| {
        path(&row.path);
        true
    }));

    // Every path dies, so the retraction loop crosses its own page seam too.
    let gone: Vec<String> = (0..300)
        .map(|serial| format!("docs/{serial:03}.md"))
        .collect();
    crate::common::delete_all(&mut store, &gone);
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.retracted, 300);
    assert_eq!(engine.projection().expect("a projection"), Vec::new());
    assert_eq!(
        recompute(&mut store, embedder.as_ref()),
        Vec::new(),
        "the bar agrees: nothing stands"
    );
}

/// The deferred arm, reached for real: a writer lands a newer version of a
/// page-mate between the page read and its fetch, so the fetch answers at a
/// generation past the feed row's. The stale reading is dropped, and the
/// successor — at its strictly higher generation — converges on a later
/// drain.
///
/// A page fetches every body it embeds before it embeds any, so the write is
/// placed right after the page is read, through the store's own seam for it.
#[test]
fn a_row_superseded_mid_drain_is_deferred_and_converges() {
    let scratch = Scratch::new("deferred");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-a1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-b1", "bravo\n"));

    // b.md is rewritten after the page holding both was read, and before
    // either is fetched. The step's census reads one page of each feed
    // first, so the drain's own document page is the third.
    induced_failure::write_after_feed_pages(3, |store| {
        write_document(
            store,
            &document("docs/b.md", "hash-b2", "bravo rewritten\n"),
        );
    });
    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 1, "{report:?}");
    assert_eq!(report.deferred, 1, "{report:?}");

    // The deferred row's successor stands at a higher generation than the
    // advanced cursor, so the next drain consumes it and the bar closes.
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 1, "{report:?}");
    assert_eq!(
        engine.projection().expect("a projection"),
        recompute(&mut store, embedder.as_ref()),
        "the deferral converged"
    );
}

/// The deferred arm's other half: the fetch comes back empty because the
/// document died mid-drain. Its successor is a tombstone at a generation
/// past the tombstone cursor, and the same drain's second loop retracts the
/// row the path holds from an earlier drain.
#[test]
fn a_death_mid_drain_defers_and_the_same_drain_retracts_it() {
    let scratch = Scratch::new("mid-drain-death");
    let mut store = scratch.store();
    write_document(&mut store, &document("docs/a.md", "hash-a1", "alpha\n"));
    write_document(&mut store, &document("docs/b.md", "hash-b1", "bravo\n"));

    let mut engine = scratch.engine(CountingEmbedder::new());
    engine
        .drain(&mut store.feed_read())
        .expect("the first drain");
    drop(engine);

    write_document(
        &mut store,
        &document("docs/a.md", "hash-a2", "alpha edited\n"),
    );
    write_document(
        &mut store,
        &document("docs/b.md", "hash-b2", "bravo edited\n"),
    );

    // b.md dies after the page holding both edits was read, and before
    // either is fetched. Same model, so the reopened engine adopts the
    // sidecar and its cursors. The step's census reads one page of each
    // feed first, so the drain's own document page is the third.
    induced_failure::write_after_feed_pages(3, |store| record_death(store, "docs/b.md"));
    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    let report = engine.drain(&mut store.feed_read()).expect("a drain");
    assert_eq!(report.embedded, 1, "{report:?}");
    assert_eq!(report.deferred, 1, "{report:?}");
    assert_eq!(
        report.retracted, 1,
        "the death's tombstone stands past the tombstone cursor, so this \
         same drain consumes it: {report:?}"
    );
    assert_eq!(
        engine.projection().expect("a projection"),
        recompute(&mut store, embedder.as_ref()),
        "the dropped reading converged as a retraction"
    );
}

/// A broken document has no bytes to embed. Its held vector is removed with
/// feed progress, while a never-read document produces no vector at all.
#[test]
fn an_unreadable_document_retracts_its_embedding_and_recovery_reembeds() {
    let scratch = Scratch::new("unreadable");
    let mut store = scratch.store();
    let original = document("docs/a.md", "hash-a", "alpha\n");
    write_document(&mut store, &original);
    write_document(&mut store, &document("docs/b.md", "hash-b", "bravo\n"));
    let embedder = CountingEmbedder::new();
    let mut engine = scratch.engine(embedder.clone());
    engine
        .drain(&mut store.feed_read())
        .expect("the readable documents drain");
    assert_eq!(embedder.calls(), 2);

    crate::common::record_unreadable(&mut store, "docs/a.md");
    crate::common::record_unreadable(&mut store, "docs/never-read.md");
    let generation = store
        .feed_read()
        .write_generation()
        .expect("the broken generation");
    let report = engine
        .drain(&mut store.feed_read())
        .expect("broken documents drain");
    assert_eq!(report.retracted, 1, "{report:?}");
    assert_eq!(report.embedded, 0, "{report:?}");
    assert_eq!(embedder.calls(), 2, "unknown content is never embedded");
    let held = engine.projection().expect("the remaining vectors");
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].path, "docs/b.md");
    assert_eq!(held, recompute(&mut store, embedder.as_ref()));
    assert_eq!(
        engine
            .watermarks()
            .documents
            .as_ref()
            .expect("document progress")
            .generation,
        generation
    );
    let revision = engine.revision();
    let watermarks = engine.watermarks().clone();
    drop(engine);

    let mut engine = scratch.engine(embedder.clone());
    assert_eq!(engine.revision(), revision);
    assert_eq!(engine.watermarks(), &watermarks);
    assert_eq!(engine.projection().expect("persisted retraction"), held);
    assert!(
        engine
            .drain(&mut store.feed_read())
            .expect("no new work")
            .is_settled()
    );

    let before = embedder.calls();
    write_document(&mut store, &original);
    let report = engine
        .drain(&mut store.feed_read())
        .expect("identical bytes recover");
    assert_eq!(report.embedded, 1, "{report:?}");
    assert_eq!(embedder.calls(), before + 1);
    assert_eq!(
        engine.projection().expect("recovered vectors"),
        recompute(&mut store, embedder.as_ref())
    );
}
