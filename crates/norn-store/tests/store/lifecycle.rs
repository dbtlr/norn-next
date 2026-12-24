//! Opening a store, and the database-side heal rung.
//!
//! Rung 3 is *discard and rebuild*, and it has five triggers: a store schema
//! that is not this build's, which pre-release means the DDL was edited; a schema
//! that no longer holds what the statement list created; rows derived under a
//! case behaviour the root no longer proves; rows another derivation wrote; and
//! damage the lower rungs cannot resolve. All are reached here, along with the cases that must
//! **not** reach it — a broken environment, a busy database, a name that is not a
//! file — where discarding a sound database would destroy work to fix nothing.

use std::path::{Path, PathBuf};

use norn_store::{
    AtRest, DerivationVersion, OpenOutcome, RebuildReason, Store, StoreError, StoreMode,
    StoredPathOrder, ddl, induced_failure,
};

use crate::common::{DERIVATION, Scratch, document, path, write_document, write_documents};

/// Write bytes at `path`, preparing its parent.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging a file a store has to judge.
fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a scratch directory");
    }
    std::fs::write(path, bytes).expect("writing a scratch file");
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: the bytes a store wrote, to damage them.
fn read_file(path: &Path) -> Vec<u8> {
    std::fs::read(path).expect("reading a scratch file")
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: whether a store's file survived.
fn exists(path: &Path) -> bool {
    std::fs::metadata(path).is_ok()
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The first open creates, the second reuses, the parent directory is prepared
/// rather than required, the schema version and DDL fingerprint are pinned, and
/// a durable store keeps its file across close.
#[test]
fn open_creates_reuses_pins_schema_and_keeps_durable_file() {
    assert_eq!(ddl::STORE_SCHEMA_VERSION, 8);
    let fingerprint = ddl::fingerprint();
    assert_eq!(
        fingerprint.len(),
        16,
        "`{fingerprint}` is not 16 hex digits"
    );
    assert!(
        fingerprint.chars().all(|digit| digit.is_ascii_hexdigit()),
        "`{fingerprint}` is not hex"
    );
    assert_eq!(fingerprint, ddl::fingerprint(), "it is not deterministic");
    assert!(ddl::statements().len() > 20, "the statement list is short");

    let scratch = Scratch::new("create");
    let database = scratch.database();
    assert!(!exists(&database), "the file exists before any open");

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    assert_eq!(*store.open_outcome(), OpenOutcome::Created);
    assert_eq!(store.mode(), StoreMode::Durable);
    assert_eq!(store.path(), database.as_path());
    let recorded = store.recorded_store_schema().expect("the recorded schema");
    assert_eq!(recorded.version, Some(ddl::STORE_SCHEMA_VERSION));
    assert_eq!(recorded.ddl_fingerprint, Some(ddl::fingerprint()));
    assert_eq!(
        recorded.schema_digest,
        Some(store.schema_digest().expect("the schema digest")),
        "a database records the schema it was created holding"
    );
    store.verify_integrity().expect("a store it just created");
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    store.close().expect("closing a durable store");

    assert!(exists(&database));
    let reopened =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    reopened.close().expect("closing a reused durable store");
    assert!(exists(&database));
}

/// **An epoch is minted at create, survives every reopen and write, moves on
/// every discard or rebuild, and an absent epoch is damage that rebuilds from
/// zero.**
#[test]
fn epoch_survives_reopen_moves_on_rebuild_and_absent_epoch_rebuilds() {
    let scratch = Scratch::new("epoch");
    let database = scratch.database();

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    assert_eq!(*store.open_outcome(), OpenOutcome::Created);
    let minted = store.epoch().to_string();
    assert!(!minted.is_empty(), "a created store minted no epoch");
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(store);

    let reopened =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    assert_eq!(
        reopened.epoch(),
        minted,
        "reopening one database handed back a second epoch, so every consumer's cursor would \
         read as stale"
    );
    drop(reopened);

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    let subject = path("glossary.md");
    write_document(
        &mut store.begin_request(),
        &document(subject.as_str(), "hash-1", "a body\n"),
    );
    assert_eq!(store.epoch(), minted, "a write moved the epoch");
    drop(store);

    let mut written = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("reopening after a write");
    assert_eq!(written.epoch(), minted, "a write moved the epoch at rest");

    // Removing the epoch while leaving version, fingerprint, and schema digest
    // intact is damage and triggers a rebuild from zero with a new epoch.
    let recorded = written
        .recorded_store_schema()
        .expect("the recorded schema");
    induced_failure::execute_out_of_band(
        &mut written,
        "DELETE FROM meta WHERE key = 'store_epoch'",
    )
    .expect("removing the epoch");
    assert_eq!(
        written
            .recorded_store_schema()
            .expect("the recorded schema"),
        recorded,
        "removing the epoch moved a value one of the earlier gates reads"
    );
    drop(written);

    let mut rebuilt =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    match rebuilt.open_outcome() {
        OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { detail }) => {
            assert!(detail.contains("store epoch"), "{detail}");
        }
        other => panic!("the store opened as {other:?} rather than rebuilding"),
    }
    let after_absent = rebuilt.epoch().to_string();
    assert!(!after_absent.is_empty(), "the rebuilt store minted none");
    assert_ne!(
        after_absent, minted,
        "the rebuilt store adopted the epoch the damaged database lost"
    );
    assert_eq!(
        rebuilt
            .begin_request()
            .stored_document(&subject)
            .expect("reading a document"),
        None,
        "a rebuild from zero kept derived state from the database it discarded"
    );

    // Deliberate discard and open-time rung-3 rebuild each mint a fresh epoch.
    let replaced = rebuilt
        .discard_and_reopen(StoredPathOrder::Sensitive)
        .expect("discarding and reopening");
    let second = replaced.epoch().to_string();
    assert_ne!(
        after_absent, second,
        "a discarded database's replacement carries its epoch, so a cursor into the discarded \
         sequence reads as a position in the new one"
    );
    drop(replaced);

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    induced_failure::record_store_schema_out_of_band(
        &mut store,
        ddl::STORE_SCHEMA_VERSION,
        "0000000000000000",
    )
    .expect("recording a store schema this build did not write");
    drop(store);

    let rebuilt =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    assert!(matches!(
        rebuilt.open_outcome(),
        OpenOutcome::RebuiltFromZero(RebuildReason::DdlFingerprint { .. })
    ));
    assert_ne!(
        rebuilt.epoch(),
        second,
        "a rebuild from zero kept its epoch"
    );
}

/// **The schema-side rung-3 triggers**: a DDL fingerprint this build did not
/// write, a store schema version that is not pinned, or a dropped schema object
/// whose digest disagrees with what was recorded all rebuild from zero and drop
/// derived state.
#[test]
fn schema_version_fingerprint_and_digest_mismatch_rebuild_from_zero() {
    let document_path = path("docs/norn/glossary.md");

    // 1. Unrecognized DDL fingerprint.
    {
        let scratch = Scratch::new("fingerprint");
        let database = scratch.database();
        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store");
        write_document(
            &mut store.begin_request(),
            &document(document_path.as_str(), "hash-1", "a body\n"),
        );
        induced_failure::record_store_schema_out_of_band(
            &mut store,
            ddl::STORE_SCHEMA_VERSION,
            "0000000000000000",
        )
        .expect("recording a store schema this build did not write");
        drop(store);

        let mut rebuilt = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening a store");
        match rebuilt.open_outcome() {
            OpenOutcome::RebuiltFromZero(RebuildReason::DdlFingerprint { expected, found }) => {
                assert_eq!(*expected, ddl::fingerprint());
                assert_eq!(found.as_deref(), Some("0000000000000000"));
            }
            other => panic!("the store opened as {other:?} rather than rebuilding"),
        }
        let recorded = rebuilt
            .recorded_store_schema()
            .expect("the recorded schema");
        assert_eq!(recorded.version, Some(ddl::STORE_SCHEMA_VERSION));
        assert_eq!(recorded.ddl_fingerprint, Some(ddl::fingerprint()));
        assert_eq!(
            rebuilt
                .begin_request()
                .stored_document(&document_path)
                .expect("reading a document"),
            None,
            "a rebuild from zero kept derived state from the shape it discarded"
        );
        rebuilt.verify_integrity().expect("a rebuilt store");
    }

    // 2. Unpinned store schema version.
    {
        let scratch = Scratch::new("version");
        let database = scratch.database();
        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store");
        induced_failure::record_store_schema_out_of_band(&mut store, 9, &ddl::fingerprint())
            .expect("recording another version");
        drop(store);

        let rebuilt = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening a store");
        match rebuilt.open_outcome() {
            OpenOutcome::RebuiltFromZero(RebuildReason::StoreSchemaVersion { expected, found }) => {
                assert_eq!(*expected, ddl::STORE_SCHEMA_VERSION);
                assert_eq!(*found, Some(9));
            }
            other => panic!("the store opened as {other:?} rather than rebuilding"),
        }
    }

    // 3. Dropped schema object detected via schema digest.
    {
        let scratch = Scratch::new("dropped-index");
        let database = scratch.database();
        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store");
        write_document(
            &mut store.begin_request(),
            &document(document_path.as_str(), "hash-1", "a body\n"),
        );
        store
            .finish_construction()
            .expect("finish before damaging a completed store");
        let recorded = store.recorded_store_schema().expect("the recorded schema");

        induced_failure::execute_out_of_band(&mut store, "DROP INDEX documents_path")
            .expect("dropping an index");
        assert_eq!(
            store.recorded_store_schema().expect("the recorded schema"),
            recorded,
            "dropping an index moved the recorded pair, so it was not blind to one after all"
        );
        assert_ne!(
            store.schema_digest().expect("the schema digest"),
            recorded.schema_digest.clone().expect("a recorded digest"),
            "the digest of the schema in front of the reader did not move"
        );
        drop(store);

        let mut rebuilt = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening a store");
        match rebuilt.open_outcome() {
            OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { detail }) => {
                assert!(detail.contains("changed or removed"), "{detail}");
            }
            other => panic!("the store opened as {other:?} rather than rebuilding"),
        }
        assert_eq!(
            rebuilt
                .begin_request()
                .stored_document(&document_path)
                .expect("reading a document"),
            None
        );
        rebuilt.verify_integrity().expect("a rebuilt store");
    }
}

/// **File-level corruption at open**: a non-database file or a store whose
/// schema pages were overwritten is rebuilt from zero as damaged state.
#[test]
fn non_database_and_overwritten_header_pages_rebuild_from_zero() {
    // 1. A file that is not a database at all.
    {
        let scratch = Scratch::new("garbage");
        let database = scratch.database();
        write_file(&database, b"this is not a database\n");

        let store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("opening over a file that is not a database");
        match store.open_outcome() {
            OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { detail }) => {
                assert!(!detail.is_empty(), "the damage was not named");
            }
            other => panic!("the store opened as {other:?} rather than rebuilding"),
        }
        store.verify_integrity().expect("a rebuilt store");
    }

    // 2. A SQLite header intact, schema pages behind it overwritten.
    {
        let scratch = Scratch::new("corrupt");
        let database = scratch.database();

        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store");
        write_document(
            &mut store.begin_request(),
            &document("glossary.md", "hash-1", "a body\n"),
        );
        drop(store);

        let mut bytes = read_file(&database);
        for byte in bytes.iter_mut().skip(100) {
            *byte = 0x5a;
        }
        write_file(&database, &bytes);

        let store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("opening over a corrupt database");
        match store.open_outcome() {
            OpenOutcome::RebuiltFromZero(RebuildReason::Damaged { detail }) => {
                assert!(!detail.is_empty(), "the damage was not named");
            }
            other => panic!("the store opened as {other:?} rather than rebuilding"),
        }
        store.verify_integrity().expect("a rebuilt store");
    }
}

/// **Rung 3 is for damaged state, never for a hostile environment or a caller
/// error**: an unpreparable parent, non-file names, a bound refusal, and a
/// read-only connection report no damage and never discard.
#[test]
fn environment_and_caller_refusals_do_not_report_damage_or_rebuild() {
    let scratch = Scratch::new("hostile");
    let blocker = scratch.database();
    write_file(&blocker, b"a file where a directory would go\n");

    let error = Store::open(
        blocker.join("store.sqlite3"),
        StoredPathOrder::Sensitive,
        DERIVATION,
    )
    .expect_err("a hostile environment");
    let StoreError::Lifecycle { operation, .. } = &error else {
        panic!("the environment failed as {error:?} rather than as a lifecycle refusal");
    };
    assert!(operation.contains("preparing"), "{operation}");

    for name in [":memory:", ""] {
        let error = Store::open(name, StoredPathOrder::Sensitive, DERIVATION)
            .expect_err("a name that is not a file");
        let StoreError::Lifecycle { operation, .. } = &error else {
            panic!("`{name}` was refused as {error:?} rather than as a lifecycle refusal");
        };
        assert!(operation.contains("opening"), "{operation}");
    }

    let scratch = Scratch::new("no-damage");
    let mut store = scratch.open();

    let error = store
        .begin_request()
        .stored_documents_after_ordered(None, 0, StoredPathOrder::Sensitive)
        .expect_err("a page bound of zero");
    assert_eq!(error.damage(), None, "{error:?}");

    induced_failure::execute_out_of_band(&mut store, "PRAGMA query_only = ON")
        .expect("arranging a connection that cannot write");
    let error = store
        .verify_integrity()
        .expect_err("a verification that cannot write its full-text check");
    assert_eq!(
        error.damage(),
        None,
        "a database nothing can write to was reported as damaged state"
    );
}

/// **Damage an open cannot see is damage a later operation meets, and it is
/// reported as damage there too.** An open reads the store schema and nothing
/// else, so pages holding documents are judged by the reads and writes that
/// touch them — and a corrupt page reported as the refused operation would be
/// indistinguishable from a full disk to every caller of it.
#[test]
fn a_corrupt_page_an_open_never_reads_is_damage_at_the_read_that_meets_it() {
    let scratch = Scratch::new("warm-corruption");
    let database = scratch.database();

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    let documents: Vec<_> = (0..200)
        .map(|index| {
            document(
                &format!("notes/note-{index:04}.md"),
                &format!("hash-{index}"),
                &format!("a body of prose for note {index}\n").repeat(24),
            )
        })
        .collect();
    write_documents(&mut store.begin_request(), &documents);
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(store);

    // The store schema sits in the pages a database is created with, and the
    // documents written after it are appended past them: overwriting the tail
    // leaves the schema an open reads intact and damages the rows a read
    // returns.
    let mut bytes = read_file(&database);
    let schema_pages = bytes.len() / 2;
    for byte in bytes.iter_mut().skip(schema_pages) {
        *byte = 0x5a;
    }
    write_file(&database, &bytes);

    let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("opening over intact store schema pages");
    assert_eq!(
        *store.open_outcome(),
        OpenOutcome::Reused,
        "the open read the damaged pages after all, so this case no longer stands over the \
         reads that meet them"
    );

    let error = store
        .begin_request()
        .stored_documents_after_ordered(None, 64, StoredPathOrder::Sensitive)
        .expect_err("a read over corrupt pages");
    let damage = error.damage().unwrap_or_else(|| {
        panic!("the corruption was reported as {error:?} rather than as damage")
    });
    assert!(!damage.is_empty(), "the damage was not named");

    // Rung 3 for damage found after the open: the file goes, and the store the
    // caller derives into again is the one a create produces.
    let mut rebuilt = store
        .discard_and_reopen(StoredPathOrder::Sensitive)
        .expect("discarding a damaged store");
    assert_eq!(*rebuilt.open_outcome(), OpenOutcome::Created);
    assert_eq!(rebuilt.path(), database.as_path());
    assert_eq!(rebuilt.mode(), StoreMode::Durable);
    assert_eq!(
        rebuilt
            .begin_request()
            .stored_documents_after_ordered(None, 64, StoredPathOrder::Sensitive)
            .expect("reading a rebuilt store"),
        Vec::new(),
        "the rebuilt store holds rows the discarded database held"
    );
    rebuilt.verify_integrity().expect("a rebuilt store");
}

/// **URI filenames are off**, so a path that looks like one is a filename. A
/// store whose path begins `file:` is a file called that, which is what makes
/// removing it at rung 3 remove the database that was written.
///
/// Unix-only: `:` and `?` are not legal in an NTFS file name, so this exact
/// spelling is not a filename Windows can hold.
#[cfg(unix)]
#[test]
fn a_path_that_looks_like_a_uri_is_a_filename() {
    let scratch = Scratch::new("uri");
    let uri_shaped = scratch
        .database()
        .parent()
        .expect("a parent directory")
        .join("file:store.sqlite3?mode=memory&cache=shared");

    let mut store = Store::open(&uri_shaped, StoredPathOrder::Sensitive, DERIVATION)
        .expect("creating a store at a URI-shaped path");
    assert_eq!(*store.open_outcome(), OpenOutcome::Created);
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(store);
    assert!(
        exists(&uri_shaped),
        "the database went somewhere other than the path it was given"
    );

    let store = Store::open(&uri_shaped, StoredPathOrder::Sensitive, DERIVATION)
        .expect("reopening a store");
    assert_eq!(*store.open_outcome(), OpenOutcome::Reused);
    store.discard().expect("discarding a store");
    assert!(!exists(&uri_shaped), "the discard removed another file");
}

/// **Throwaway stores tear their files down on close or drop, and a durable
/// open adopts the leftovers of a dead throwaway store.**
#[test]
fn throwaway_tears_down_and_durable_adopts_leftovers() {
    let scratch = Scratch::new("throwaway");
    let database = scratch.database();

    let store = Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("creating a throwaway store");
    assert_eq!(store.mode(), StoreMode::Throwaway);
    assert!(exists(&database));
    store.close().expect("closing a throwaway store");
    assert!(!exists(&database), "close left the file behind");

    let store = Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("creating a throwaway store");
    assert!(exists(&database));
    drop(store);
    assert!(!exists(&database), "a drop left the file behind");

    // A process that died rather than closing leaves the file behind; a durable
    // open adopts it and keeps it as durable afterwards.
    let mut leftover = Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("creating a throwaway store");
    leftover
        .finish_construction()
        .expect("finishing the leftover's construction");
    std::mem::forget(leftover);

    let adopted = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("adopting the leftovers");
    assert_eq!(*adopted.open_outcome(), OpenOutcome::Reused);
    drop(adopted);
    assert!(exists(&database), "the adopting store tore the file down");

    Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect_err("a throwaway open over what is now a durable store");
}

/// **A throwaway open refuses a durable store, an absent `store_mode`, or a
/// non-text `store_mode`**, keeping the database and its rows intact; a durable
/// open adopts an unrecognized mode and records itself.
#[test]
fn throwaway_refuses_durable_unrecorded_or_non_text_mode() {
    let subject = path("docs/norn/glossary.md");

    for (label, tamper, expect_unrecorded_msg) in [
        ("durable", None, false),
        (
            "unrecorded",
            Some("DELETE FROM meta WHERE key = 'store_mode'"),
            true,
        ),
        (
            "non-text",
            Some("UPDATE meta SET value = 1 WHERE key = 'store_mode'"),
            true,
        ),
    ] {
        let scratch = Scratch::new(&format!("throwaway-over-{label}"));
        let database = scratch.database();

        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a durable store");
        write_document(
            &mut store.begin_request(),
            &document(subject.as_str(), "hash-1", "a body\n"),
        );
        if let Some(sql) = tamper {
            induced_failure::execute_out_of_band(&mut store, sql)
                .expect("tampering with store_mode");
        }
        store
            .finish_construction()
            .expect("finishing the seed's construction");
        drop(store);

        let error = Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect_err("a throwaway over a durable or unrecorded mode");
        let StoreError::Lifecycle {
            operation, message, ..
        } = &error
        else {
            panic!("{label}: it was refused as {error:?} rather than as a lifecycle refusal");
        };
        assert!(operation.contains("throwaway"), "{label}: {operation}");
        if expect_unrecorded_msg {
            assert!(
                message.contains("does not record itself"),
                "{label}: {message}"
            );
        }

        assert!(
            exists(&database),
            "{label}: the refused open removed the file"
        );
        let mut reopened = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening the durable store");
        assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
        assert_eq!(reopened.mode(), StoreMode::Durable);
        assert_eq!(
            stored_paths(&mut reopened),
            [subject.as_str()],
            "{label}: the refused open took the durable store's derived state with it"
        );
        drop(reopened);

        if label == "non-text" {
            Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
                .expect_err("a throwaway open over what the durable open recorded");
        }
    }
}

/// Rung 3 reached deliberately: the store discards its own file, and the next
/// open builds one from the statement list. Every sidecar a journal leaves goes
/// with it — a rebuilt database beside a stale journal is a database with
/// somebody else's committed pages in it.
#[test]
fn a_discarded_store_is_gone_and_the_next_open_creates() {
    let scratch = Scratch::new("discard");
    let database = scratch.database();
    let document_path = path("glossary.md");

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    write_document(
        &mut store.begin_request(),
        &document(document_path.as_str(), "hash-1", "a body\n"),
    );
    // A rollback journal beside a store this build did not write, which is the
    // kind of file rung 3 is reached for.
    write_file(&sidecar(&database, "-journal"), b"a stale rollback journal");
    store.discard().expect("discarding a store");

    for suffix in ["", "-wal", "-shm", "-journal"] {
        let candidate = sidecar(&database, suffix);
        assert!(
            !exists(&candidate),
            "`{}` survived the discard",
            candidate.display()
        );
    }

    let mut created = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("creating a store again");
    assert_eq!(*created.open_outcome(), OpenOutcome::Created);
    assert_eq!(
        created
            .begin_request()
            .stored_document(&document_path)
            .expect("reading a document"),
        None
    );
}

/// The paths a store holds rows for, in bytewise order.
fn stored_paths(store: &mut Store) -> Vec<String> {
    store
        .begin_request()
        .stored_documents_after_ordered(None, 50, StoredPathOrder::Sensitive)
        .expect("reading the stored documents")
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

/// Each order, beside the other one.
const ORDER_PAIRS: [(StoredPathOrder, StoredPathOrder); 2] = [
    (
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ),
    (
        StoredPathOrder::AsciiCaseInsensitive,
        StoredPathOrder::Sensitive,
    ),
];

/// **A store keeps its rows when opened under the same path order, and rebuilds
/// from zero when its root proves the other order.**
#[test]
fn path_order_reuse_and_mismatch_rebuild() {
    for (derived, proven) in ORDER_PAIRS {
        let scratch = Scratch::new(&format!("order-kept-{}", derived.as_str()));
        let database = scratch.database();

        let mut store = Store::open(&database, derived, DERIVATION).expect("creating a store");
        assert_eq!(store.path_order(), derived);
        write_documents(
            &mut store.begin_request(),
            &[
                document("a/Foo.md", "hash-1", "a body\n"),
                document("b/foo.md", "hash-2", "a body\n"),
            ],
        );
        store
            .finish_construction()
            .expect("finishing the seed's construction");
        let epoch = store.epoch().to_string();
        drop(store);

        // Same order reuses everything derived under it.
        let mut reopened = Store::open(&database, derived, DERIVATION).expect("reopening a store");
        assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
        assert_eq!(reopened.path_order(), derived);
        assert_eq!(stored_paths(&mut reopened), ["a/Foo.md", "b/foo.md"]);
        drop(reopened);

        // Moving to the other order rebuilds from zero and records the new order.
        let mut rebuilt = Store::open(&database, proven, DERIVATION).expect("reopening a store");
        let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
        else {
            panic!(
                "a store derived under {derived:?} opened under {proven:?} as {:?}",
                rebuilt.open_outcome()
            );
        };
        assert!(
            detail.contains(&format!("`{}`", derived.as_str()))
                && detail.contains(&format!("`{}`", proven.as_str())),
            "the reason does not name both orders: {detail}"
        );
        assert_eq!(rebuilt.path_order(), proven);
        assert_ne!(rebuilt.epoch(), epoch, "a rebuild from zero kept its epoch");
        assert!(
            stored_paths(&mut rebuilt).is_empty(),
            "the rebuild kept rows derived under the other order"
        );
        rebuilt
            .finish_construction()
            .expect("finishing the seed's construction");
        drop(rebuilt);

        let reopened = Store::open(&database, proven, DERIVATION).expect("reopening a store");
        assert_eq!(
            *reopened.open_outcome(),
            OpenOutcome::Reused,
            "the rebuild did not record the order it was opened under"
        );
    }
}

/// **A missing, unknown-text, or non-text `path_order` rebuilds from zero**
/// under every proven order and records the proven order on rebuild.
#[test]
fn missing_or_invalid_path_order_rebuilds_from_zero() {
    for (_, proven) in ORDER_PAIRS {
        let scratch = Scratch::new(&format!("order-unrecorded-{}", proven.as_str()));
        let database = scratch.database();

        let mut store = Store::open(&database, proven, DERIVATION).expect("creating a store");
        write_document(
            &mut store.begin_request(),
            &document("a/Foo.md", "hash-1", "a body\n"),
        );
        induced_failure::execute_out_of_band(
            &mut store,
            "DELETE FROM meta WHERE key = 'path_order'",
        )
        .expect("deleting the path_order row");
        let epoch = store.epoch().to_string();
        drop(store);

        let mut rebuilt = Store::open(&database, proven, DERIVATION).expect("reopening a store");
        let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
        else {
            panic!(
                "a store recording no order opened under {proven:?} as {:?}",
                rebuilt.open_outcome()
            );
        };
        assert!(
            detail.contains("records no path order")
                && detail.contains(&format!("`{}`", proven.as_str())),
            "the reason does not say the store records none and name the proven order: {detail}"
        );
        assert_ne!(rebuilt.epoch(), epoch, "a rebuild from zero kept its epoch");
        assert!(
            stored_paths(&mut rebuilt).is_empty(),
            "the rebuild kept rows no recorded order vouches for"
        );
        rebuilt
            .finish_construction()
            .expect("finishing the seed's construction");
        drop(rebuilt);

        let reopened = Store::open(&database, proven, DERIVATION).expect("reopening a store");
        assert_eq!(
            *reopened.open_outcome(),
            OpenOutcome::Reused,
            "the rebuild did not record the order it was opened under"
        );
    }

    for (label, value, expected_detail) in [
        ("unreadable", "'sideways'", "`sideways`"),
        ("not-text", "1", "`integer`"),
    ] {
        let scratch = Scratch::new(&format!("order-{label}"));
        let database = scratch.database();

        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store");
        write_document(
            &mut store.begin_request(),
            &document("a/Foo.md", "hash-1", "a body\n"),
        );
        induced_failure::execute_out_of_band(
            &mut store,
            &format!("UPDATE meta SET value = {value} WHERE key = 'path_order'"),
        )
        .expect("recording an invalid path_order");
        drop(store);

        let mut rebuilt = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening a store");
        let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
        else {
            panic!("{label}: opened as {:?}", rebuilt.open_outcome());
        };
        assert!(
            detail.contains(expected_detail)
                && detail.contains(&format!("`{}`", StoredPathOrder::Sensitive.as_str())),
            "{label}: unexpected reason: {detail}"
        );
        assert!(
            stored_paths(&mut rebuilt).is_empty(),
            "{label}: the rebuild kept rows no recorded order vouches for"
        );
        rebuilt
            .finish_construction()
            .expect("finishing the seed's construction");
        drop(rebuilt);

        let reopened = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening a store");
        assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    }
}

/// **The mode is judged before the order** (a throwaway open over a durable
/// store under another order refuses without discarding), and **a deliberate
/// discard reopens under the supplied order and its existing derivation
/// version**.
#[test]
fn throwaway_refusal_precedes_order_and_discard_reopens_with_order_and_derivation() {
    let scratch = Scratch::new("order-throwaway-and-discard");
    let database = scratch.database();

    let mut durable =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY).expect("creating a store");
    write_document(
        &mut durable.begin_request(),
        &document("a/Foo.md", "hash-1", "a body\n"),
    );
    durable
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(durable);

    let error = Store::open_throwaway(&database, StoredPathOrder::AsciiCaseInsensitive, DERIVED_BY)
        .expect_err("a throwaway over a durable store");
    assert!(matches!(error, StoreError::Lifecycle { .. }), "{error:?}");

    let mut reopened = Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY)
        .expect("reopening the durable store");
    assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    assert_eq!(stored_paths(&mut reopened), ["a/Foo.md"]);

    let mut replaced = reopened
        .discard_and_reopen(StoredPathOrder::AsciiCaseInsensitive)
        .expect("discarding and reopening");
    assert_eq!(replaced.path_order(), StoredPathOrder::AsciiCaseInsensitive);
    assert_eq!(replaced.derivation_version(), DERIVED_BY);
    replaced
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(replaced);

    let reused = Store::open(&database, StoredPathOrder::AsciiCaseInsensitive, DERIVED_BY)
        .expect("reopening a store");
    assert_eq!(*reused.open_outcome(), OpenOutcome::Reused);
}

/// A derivation version, and the one a later build of the deriver names.
const DERIVED_BY: DerivationVersion = DerivationVersion::new(3);
const LATER: DerivationVersion = DerivationVersion::new(4);

/// **A store keeps its rows under the same derivation version and rebuilds
/// from zero under another.**
#[test]
fn derivation_version_reuse_and_mismatch_rebuild() {
    let scratch = Scratch::new("derivation-moved");
    let database = scratch.database();

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY).expect("creating a store");
    assert_eq!(store.derivation_version(), DERIVED_BY);
    write_document(
        &mut store.begin_request(),
        &document("a/Foo.md", "hash-1", "a body\n"),
    );
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    let epoch = store.epoch().to_string();
    drop(store);

    let mut same =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY).expect("reopening a store");
    assert_eq!(*same.open_outcome(), OpenOutcome::Reused);
    assert_eq!(same.derivation_version(), DERIVED_BY);
    assert_eq!(stored_paths(&mut same), ["a/Foo.md"]);
    drop(same);

    let mut rebuilt =
        Store::open(&database, StoredPathOrder::Sensitive, LATER).expect("reopening a store");
    let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
    else {
        panic!(
            "a store derived by version {DERIVED_BY} opened under {LATER} as {:?}",
            rebuilt.open_outcome()
        );
    };
    assert!(
        detail.contains(&format!("`{DERIVED_BY}`")) && detail.contains(&format!("`{LATER}`")),
        "the reason does not name both derivation versions: {detail}"
    );
    assert_eq!(rebuilt.derivation_version(), LATER);
    assert_ne!(rebuilt.epoch(), epoch, "a rebuild from zero kept its epoch");
    assert!(
        stored_paths(&mut rebuilt).is_empty(),
        "the rebuild kept rows another derivation wrote"
    );
    rebuilt
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(rebuilt);

    let reopened =
        Store::open(&database, StoredPathOrder::Sensitive, LATER).expect("reopening a store");
    assert_eq!(
        *reopened.open_outcome(),
        OpenOutcome::Reused,
        "the rebuild did not record the derivation version it was opened under"
    );
}

/// **A missing or unreadable derivation version (text, leading zero, integer,
/// or null) rebuilds from zero** and records this build's version.
#[test]
fn missing_or_invalid_derivation_version_rebuilds_from_zero() {
    for (label, sql, named) in [
        (
            "unrecorded",
            "DELETE FROM meta WHERE key = 'derivation_version'",
            "records no derivation version",
        ),
        (
            "text",
            "UPDATE meta SET value = 'sideways' WHERE key = 'derivation_version'",
            "`sideways`",
        ),
        (
            "leading-zero",
            "UPDATE meta SET value = '03' WHERE key = 'derivation_version'",
            "`03`",
        ),
        (
            "integer",
            "UPDATE meta SET value = 3 WHERE key = 'derivation_version'",
            "`integer`",
        ),
        (
            "null",
            "UPDATE meta SET value = NULL WHERE key = 'derivation_version'",
            "`null`",
        ),
    ] {
        let scratch = Scratch::new(&format!("derivation-unreadable-{label}"));
        let database = scratch.database();

        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY)
            .expect("creating a store");
        write_document(
            &mut store.begin_request(),
            &document("a/Foo.md", "hash-1", "a body\n"),
        );
        induced_failure::execute_out_of_band(&mut store, sql)
            .expect("tampering with derivation_version");
        drop(store);

        let mut rebuilt = Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY)
            .expect("reopening a store");
        let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
        else {
            panic!("{label}: the store opened as {:?}", rebuilt.open_outcome());
        };
        assert!(
            detail.contains(named) && detail.contains(&format!("`{DERIVED_BY}`")),
            "{label}: the reason does not name what the store records and this build's version: \
             {detail}"
        );
        assert!(
            stored_paths(&mut rebuilt).is_empty(),
            "{label}: the rebuild kept rows no recorded derivation vouches for"
        );
        if label == "unrecorded" {
            rebuilt
                .finish_construction()
                .expect("finishing the seed's construction");
            drop(rebuilt);

            let reopened = Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY)
                .expect("reopening a store");
            assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
        }
    }
}

/// **Multiple client-side mismatches (order + derivation, or unfinished
/// construction + order) rebuild once and name every input that disagreed.**
#[test]
fn combined_client_mismatches_name_every_reason_in_one_rebuild() {
    {
        let scratch = Scratch::new("derivation-and-order-moved");
        let database = scratch.database();

        drop(
            Store::open(&database, StoredPathOrder::Sensitive, DERIVED_BY)
                .expect("creating a store"),
        );
        let rebuilt = Store::open(&database, StoredPathOrder::AsciiCaseInsensitive, LATER)
            .expect("reopening a store");
        let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
        else {
            panic!("the store opened as {:?}", rebuilt.open_outcome());
        };
        assert!(
            detail.contains(&format!("`{}`", StoredPathOrder::Sensitive.as_str()))
                && detail.contains(&format!("`{DERIVED_BY}`"))
                && detail.contains(&format!("`{LATER}`")),
            "the reason does not name both moved inputs: {detail}"
        );
    }

    {
        let scratch = Scratch::new("construction-and-order");
        let database = scratch.database();

        drop(Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating"));
        let rebuilt = Store::open(&database, StoredPathOrder::AsciiCaseInsensitive, DERIVATION)
            .expect("reopening a store");
        let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
        else {
            panic!("the store opened as {:?}", rebuilt.open_outcome());
        };
        assert!(
            detail.contains("construction")
                && detail.contains(&format!("`{}`", StoredPathOrder::Sensitive.as_str())),
            "the reason does not name both inputs: {detail}"
        );
    }
}

/// **A created or discarded store is under construction until its build
/// finishes**, and finishing construction is idempotent and moves neither
/// epoch nor write generation.
#[test]
fn under_construction_lifecycle_and_finish_invariants() {
    let scratch = Scratch::new("construction-lifecycle");
    let database = scratch.database();

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    assert_eq!(*store.open_outcome(), OpenOutcome::Created);
    assert!(store.under_construction(), "a created store is not marked");
    write_document(
        &mut store.begin_request(),
        &document("a/Foo.md", "hash-1", "a body\n"),
    );
    let epoch = store.epoch().to_string();
    let generation = store
        .begin_request()
        .write_generation()
        .expect("the write generation");

    store.finish_construction().expect("finishing construction");
    store
        .finish_construction()
        .expect("finishing a finished store");
    assert!(!store.under_construction());
    assert_eq!(store.epoch(), epoch);
    assert_eq!(
        store
            .begin_request()
            .write_generation()
            .expect("the write generation"),
        generation
    );
    drop(store);

    let reopened =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    assert!(
        !reopened.under_construction(),
        "a store adopted as finished reports itself under construction"
    );

    let replaced = reopened
        .discard_and_reopen(StoredPathOrder::Sensitive)
        .expect("discarding and reopening");
    assert_eq!(*replaced.open_outcome(), OpenOutcome::Created);
    assert!(replaced.under_construction());
}

/// **An unfinished store refuses throwaway opens without discarding, rebuilds
/// from zero on durable reopen (saying why), and treats a mark of any SQLite
/// type as unfinished.**
#[test]
fn unfinished_construction_rebuilds_any_mark_and_refuses_throwaway() {
    let scratch = Scratch::new("construction-unfinished");
    let database = scratch.database();

    let mut durable =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    write_document(
        &mut durable.begin_request(),
        &document("a/Foo.md", "hash-1", "a body\n"),
    );
    let first = durable.epoch().to_string();
    drop(durable);

    let error = Store::open_throwaway(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect_err("a throwaway over an unfinished durable store");
    assert!(matches!(error, StoreError::Lifecycle { .. }), "{error:?}");
    assert!(exists(&database), "the refusal removed the file");

    let mut rebuilt = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect("reopening an unfinished store");
    let OpenOutcome::RebuiltFromZero(RebuildReason::Client { detail }) = rebuilt.open_outcome()
    else {
        panic!("an unfinished store opened as {:?}", rebuilt.open_outcome());
    };
    assert!(detail.contains("construction"), "{detail}");
    assert!(
        rebuilt.under_construction(),
        "the replacement is not marked"
    );
    assert_ne!(rebuilt.epoch(), first, "the rebuild kept the epoch");
    assert!(
        stored_paths(&mut rebuilt).is_empty(),
        "the rebuild resumed over rows a build left"
    );
    drop(rebuilt);

    for (label, value) in [("text", "'yes'"), ("blob", "x'00ff'"), ("null", "NULL")] {
        let scratch = Scratch::new(&format!("construction-{label}"));
        let database = scratch.database();

        let mut store = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store");
        store.finish_construction().expect("finishing construction");
        induced_failure::execute_out_of_band(
            &mut store,
            &format!("INSERT INTO meta (key, value) VALUES ('under_construction', {value})"),
        )
        .expect("recording a mark");
        drop(store);

        let reopened = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
            .expect("reopening a store");
        assert!(
            matches!(
                reopened.open_outcome(),
                OpenOutcome::RebuiltFromZero(RebuildReason::Client { .. })
            ),
            "a {label} mark opened as {:?}",
            reopened.open_outcome()
        );
    }
}

/// **The installation check's reading of a store.** A finished store at this
/// derivation is kept, one another derivation wrote and one whose
/// construction never finished are rebuilt with the open's own reason, and an
/// absent store is absent — each judged without writing a byte or making a
/// file beside the database.
#[test]
fn an_at_rest_inspection_reaches_the_open_s_verdict_and_writes_nothing() {
    let scratch = Scratch::new("at-rest");
    let database = scratch.database();
    assert_eq!(
        Store::inspect_at_rest(&database, DERIVATION).expect("an absent store"),
        AtRest::Absent
    );
    assert!(!exists(&database), "an inspection created the store");

    let unfinished =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("creating a store");
    unfinished.close().expect("closing an unfinished store");
    let at_rest = |derivation| Store::inspect_at_rest(&database, derivation).expect("inspecting");
    assert_eq!(
        at_rest(DERIVATION),
        AtRest::Rebuilt(RebuildReason::Client {
            detail: "the store's construction never finished, so its rows are a partial \
                     derivation"
                .to_string()
        })
    );

    let mut store =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("rebuilding");
    store.finish_construction().expect("finishing construction");
    store.close().expect("closing a finished store");
    let before = read_file(&database);
    assert!(!exists(&sidecar(&database, "-wal")) && !exists(&sidecar(&database, "-shm")));

    assert_eq!(at_rest(DERIVATION), AtRest::Kept);
    assert_eq!(
        at_rest(DerivationVersion::new(2)),
        AtRest::Rebuilt(RebuildReason::Client {
            detail: "the store's rows were written by derivation version `1` and this build \
                     derives under `2`"
                .to_string()
        })
    );
    assert_eq!(
        read_file(&database),
        before,
        "an inspection wrote the store"
    );
    assert!(!exists(&sidecar(&database, "-wal")) && !exists(&sidecar(&database, "-shm")));
}
