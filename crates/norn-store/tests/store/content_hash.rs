//! The `content_hash` column: the whole-file hash a find and a get carry from
//! the row the store indexed, and what asking for it costs.

use std::sync::Arc;

use norn_store::{
    ContentModel, FindStatement, IncrementProvenance, ReadStatement, SnapshotReader, Store,
};
use norn_wire::{
    Column, Content, ContentHash, DocumentRow, FindParams, GetParams, ResolutionTarget,
    UnknownReason, VaultAddress, VaultName,
};

use crate::common::{Scratch, document, known, path, write_documents};

/// Three readable documents under distinct digests, and `notes/broken.md`
/// which the store holds as unreadable.
struct Held {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

const DOCUMENTS: [(&str, u8); 3] = [
    ("notes/a.md", 0xa),
    ("notes/b.md", 0xb),
    ("notes/c.md", 0xc),
];

fn hex(digit: u8) -> String {
    format!("{digit:x}").repeat(64)
}

fn token(digit: u8) -> ContentHash {
    ContentHash::new(format!("sha256:{}", hex(digit))).expect("a hash")
}

impl Held {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        let facts: Vec<_> = DOCUMENTS
            .iter()
            .map(|(at, digit)| document(at, &hex(*digit), "a body\n"))
            .collect();
        {
            let mut request = store.begin_request();
            write_documents(&mut request, &facts);
            request
                .apply_increment(
                    IncrementProvenance::Derived,
                    [norn_store::Change::Unreadable {
                        path: path("notes/broken.md"),
                    }],
                    &[],
                    &ContentModel::none(),
                )
                .expect("recording an unreadable document");
        }
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Held {
            _scratch: scratch,
            store,
            reader,
        }
    }

    fn snapshot(&self) -> norn_store::Snapshot {
        self.reader
            .try_take()
            .expect("a free handle")
            .establish()
            .expect("a snapshot")
    }
}

fn address() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a name"))
}

fn finding(columns: Vec<Column>) -> FindParams {
    FindParams::new(address()).with_columns(columns)
}

fn getting(target: &str, columns: Vec<Column>) -> GetParams {
    GetParams::new(address(), ResolutionTarget::new(target).expect("a target"))
        .with_columns(columns)
}

/// The hash each row of the vault carries, by path.
fn expected(at: &str) -> Content<ContentHash> {
    DOCUMENTS.iter().find(|(held, _)| *held == at).map_or_else(
        || Content::unknown(UnknownReason::Unreadable),
        |(_, digit)| Content::known(token(*digit)),
    )
}

fn assert_hashed(row: &DocumentRow) {
    assert_eq!(
        row.content_hash.as_ref(),
        Some(&expected(row.path.as_str())),
        "{}",
        row.path.as_str()
    );
}

#[test]
fn every_row_of_every_page_carries_its_own_documents_hash() {
    let held = Held::new("content-hash-pages");
    let snapshot = held.snapshot();
    let mut params = finding(vec![Column::content_hash()]).with_limit(2);
    let mut seen = Vec::new();
    loop {
        let found = snapshot
            .find(&params, &ContentModel::none())
            .expect("a page");
        for row in &found.rows {
            assert_hashed(row);
            seen.push(row.path.as_str().to_string());
        }
        let Some(next) = found.next else { break };
        params = params.clone().with_after(next);
    }
    assert_eq!(
        seen,
        ["notes/a.md", "notes/b.md", "notes/broken.md", "notes/c.md"]
    );
}

/// The page statement already reads each document's hash, so the column costs
/// no further statement and hydrates nothing.
#[test]
fn a_finds_hash_column_adds_no_statement() {
    let held = Held::new("content-hash-find-cost");
    let snapshot = held.snapshot();
    let without = snapshot
        .find(&finding(Vec::new()), &ContentModel::none())
        .expect("a find");
    let with = snapshot
        .find(
            &finding(vec![Column::content_hash()]),
            &ContentModel::none(),
        )
        .expect("a find");
    assert_eq!(with.work.statements, without.work.statements);
    assert_eq!(with.work.keys_read, without.work.keys_read);
    assert_eq!(with.work.documents_hydrated, 0);
    assert!(without.rows.iter().all(|row| row.content_hash.is_none()));
}

#[test]
fn a_get_carries_the_hash_without_reading_the_body() {
    let held = Held::new("content-hash-get");
    let snapshot = held.snapshot();
    for at in ["notes/a.md", "notes/broken.md"] {
        let params = getting(at, vec![Column::content_hash()]);
        let gotten = snapshot
            .get(&params, &ContentModel::none(), &crate::get::Text)
            .expect("a get");
        let norn_wire::GetReport::Record { document, .. } = &gotten.report else {
            panic!("a record, got {:?}", gotten.report);
        };
        assert_hashed(document);
        assert!(document.body.is_none() && document.fields.is_none());
        let plans = snapshot
            .get_plans(&params, &ContentModel::none(), &crate::get::Text)
            .expect("the plans");
        assert!(
            plans
                .iter()
                .any(|plan| plan.statement == ReadStatement::Find(FindStatement::HydrateDocuments))
        );
        for plan in &plans {
            assert!(
                plan.plan.reads.iter().all(|read| read.column != "body"),
                "{:?} read a body: {}",
                plan.statement,
                plan.plan.sql
            );
        }
    }
}

/// A get naming no column answers the record it answered before the column
/// existed: the hash is asked for by name.
#[test]
fn a_record_naming_no_column_carries_no_hash() {
    let held = Held::new("content-hash-default");
    let gotten = held
        .snapshot()
        .get(
            &getting("notes/a.md", Vec::new()),
            &ContentModel::none(),
            &crate::get::Text,
        )
        .expect("a get");
    let norn_wire::GetReport::Record { document, .. } = gotten.report else {
        panic!("a record");
    };
    assert!(document.content_hash.is_none());
    assert_eq!(
        known(document.body.as_ref().expect("the body")).text(),
        "a body\n"
    );
}

/// A stored value outside the hash's spelling is a row the store did not write.
#[test]
fn a_stored_hash_that_spells_none_is_damage() {
    let mut held = Held::new("content-hash-damage");
    write_documents(
        &mut held.store.begin_request(),
        &[document("notes/a.md", "not-a-digest", "a body\n")],
    );
    let refused = held
        .snapshot()
        .find(
            &finding(vec![Column::content_hash()]),
            &ContentModel::none(),
        )
        .expect_err("a hash that spells none");
    assert!(
        refused.to_string().contains("documents.content_hash"),
        "{refused}"
    );
}
