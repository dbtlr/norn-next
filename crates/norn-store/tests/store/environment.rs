//! Conditions the machine imposes on a store, and the line between them and
//! damage.
//!
//! Process-wide arrangements (the page cap and the committed-changeset counter)
//! run in a child process of this test binary so concurrent cases in the same
//! process never observe or skew them. Per-thread and path-keyed arrangements
//! run directly.

use std::process::Command;

use norn_store::{
    Change, DocumentPath, IncrementProvenance, OpenOutcome, Store, StoreError, StoredPathOrder,
    ddl, induced_failure,
};

use crate::common::{DERIVATION, Scratch, document};

fn write_document(store: &mut Store, facts: norn_store::DocumentFacts) {
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(facts)],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect("applying a document upsert");
}

fn held_pages(store: &mut Store) -> u64 {
    induced_failure::page_count(store).expect("reading the page count")
}

fn growth() -> Vec<Change> {
    (0..64)
        .map(|index| {
            let body =
                "a body no page has room left for beside sixty-three of its kind\n".repeat(16);
            Change::Upsert(document(
                &format!("notes/grown-{index}.md"),
                &format!("hash-grown-{index}"),
                &body,
            ))
        })
        .collect()
}

struct ClearMetaReadArm;

impl Drop for ClearMetaReadArm {
    fn drop(&mut self) {
        induced_failure::clear_the_meta_read_arm();
    }
}

/// A full disk refuses the increment without typing it as damage and recovers
/// once uncapped; committed changesets are counted (and empty ones are not).
/// Runs in an isolated child process because the page cap and changeset counter
/// are process-wide.
#[test]
fn full_disk_and_changeset_counter_in_isolated_process() {
    const CHILD: &str = "NORN_ENVIRONMENT_ISOLATED_CHILD";
    const COMPLETED: &str = "environment isolated child completed";
    if std::env::var_os(CHILD).is_none() {
        let child = Command::new(std::env::current_exe().expect("this suite's executable"))
            .args([
                "--exact",
                "environment::full_disk_and_changeset_counter_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("running the isolated environment checks");
        assert!(
            child.status.success(),
            "environment isolated child failed:\n{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(
            String::from_utf8_lossy(&child.stdout).contains(COMPLETED),
            "the isolated child did not complete:\n{}",
            String::from_utf8_lossy(&child.stdout)
        );
        return;
    }

    // Part 1: full disk refuses the increment, never types it as damage, preserves
    // committed rows, and lands the increment once uncapped.
    {
        let scratch = Scratch::new("full-disk");
        let standing = "notes/standing.md";

        let mut store = scratch.open();
        write_document(
            &mut store,
            document(standing, "hash-1", "the row that was already there\n"),
        );
        let held = held_pages(&mut store);
        store
            .finish_construction()
            .expect("finishing the seed's construction");
        drop(store);

        induced_failure::cap_the_pages(held);
        let mut store = scratch.open();
        let error = store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                growth(),
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect_err("an increment with no room to land in");
        assert_eq!(
            error.damage(),
            None,
            "a full disk was typed as damage, which authorizes discarding the database: {error:?}"
        );
        assert!(
            error.to_string().contains("full"),
            "the refusal does not say the disk is full: {error}"
        );
        assert!(
            store
                .begin_request()
                .stored_document(&DocumentPath::new(standing).expect("a document path"))
                .expect("reading the row that was already there")
                .is_some(),
            "the refused increment took a row that had already committed"
        );
        drop(store);

        induced_failure::uncap_the_pages();
        let mut store = scratch.open();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                growth(),
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("the same increment, with room for it");
        assert!(
            store
                .begin_request()
                .stored_document(&DocumentPath::new("notes/grown-0.md").expect("a document path"))
                .expect("reading a row the second attempt landed")
                .is_some()
        );
    }

    // Part 2: every committed changeset is counted; an empty changeset is not.
    {
        let scratch = Scratch::new("counted");
        let mut store = scratch.open();

        let before = induced_failure::changesets_committed();
        write_document(
            &mut store,
            document("notes/counted.md", "hash-1", "a body\n"),
        );
        assert_eq!(induced_failure::changesets_committed(), before + 1);

        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect("an empty changeset");
        assert_eq!(induced_failure::changesets_committed(), before + 1);
    }

    #[allow(clippy::disallowed_macros)]
    {
        println!("{COMPLETED}");
    }
}

/// A database reporting busy on a pinned-scalar open is refused rather than
/// rebuilt, leaving the stored database intact afterwards.
#[test]
fn a_database_that_reports_itself_busy_is_refused_rather_than_rebuilt() {
    let _clear = ClearMetaReadArm;
    let scratch = Scratch::new("busy");
    let database = scratch.database();
    let subject = "docs/norn/glossary.md";

    let mut store = scratch.open();
    write_document(&mut store, document(subject, "hash-1", "a body\n"));
    store
        .finish_construction()
        .expect("finishing the seed's construction");
    drop(store);

    induced_failure::fail_next_meta_read_as_busy();
    let error = Store::open(&database, StoredPathOrder::Sensitive, DERIVATION)
        .expect_err("a busy database");
    assert!(
        matches!(error, StoreError::Sql { .. }),
        "a busy database was reported as {error:?} rather than as a refused operation"
    );

    let mut reopened =
        Store::open(&database, StoredPathOrder::Sensitive, DERIVATION).expect("reopening a store");
    assert_eq!(*reopened.open_outcome(), OpenOutcome::Reused);
    assert!(
        reopened
            .begin_request()
            .stored_document(&DocumentPath::new(subject).expect("a document path"))
            .expect("reading a document")
            .is_some(),
        "the refusal discarded a database it could not even read"
    );
}

/// A store schema meeting corruption is typed as damage (one-shot); a store
/// schema refused as readonly is typed as SQL refusal naming the statement.
#[test]
fn store_schema_corrupt_and_refused_errors_are_typed_distinctly() {
    // Corrupt during creation -> damage, one-shot.
    {
        let scratch = Scratch::new("create-corrupt");
        induced_failure::corrupt_the_next_store_creation_at(&scratch.database());
        let error = Store::open(scratch.database(), StoredPathOrder::Sensitive, DERIVATION)
            .expect_err("a store schema that met corruption");
        assert!(
            error.damage().is_some(),
            "a store schema that met a corrupt database reported {error:?}"
        );

        let mut store = Store::open(scratch.database(), StoredPathOrder::Sensitive, DERIVATION)
            .expect("creating a store afterwards");
        write_document(&mut store, document("notes/after.md", "hash-1", "a body\n"));
    }

    // Readonly refusal during creation -> not damage, names the failing statement.
    {
        let scratch = Scratch::new("create-refused");
        let first = ddl::statements()
            .first()
            .and_then(|statement| statement.lines().next().map(str::to_string))
            .expect("the statement list is not empty");

        induced_failure::refuse_the_next_store_creation_at(&scratch.database());
        let error = Store::open(scratch.database(), StoredPathOrder::Sensitive, DERIVATION)
            .expect_err("a store schema that was refused");
        assert!(
            error.damage().is_none(),
            "a read-only database was typed as damage: {error:?}"
        );
        let StoreError::Sql {
            operation,
            condition,
            message,
        } = &error
        else {
            panic!("a refused creation reported {error:?} rather than a refused operation");
        };
        assert!(operation.contains("store schema"), "{operation}");
        assert_eq!(
            *condition,
            Some("attempt to write a readonly database"),
            "the refusal lost SQLite's description of its result code"
        );
        assert!(
            message.contains(&first),
            "the refusal names no statement: {message}"
        );
    }
}
