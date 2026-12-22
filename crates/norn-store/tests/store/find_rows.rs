//! A find's rows: the cursor a page mints and continues, the columns a row
//! carries and what they cost, the bounds a row is cut to, and the parts of a
//! request that are reported rather than applied.
//!
//! The fixture is [`crate::find`]'s: five documents whose fields part the raw
//! and typed orders.

use norn_store::{
    BODY_ROW_CEILING, BlockFact, ContentModel, FieldDeclaration, FindStatement, FindWork, Found,
    HeadingFact, LinkFact, LinkFamily, NESTED_ROW_CEILING, Nested, NestedRows, PageRefusal,
    ReadStatement, SnapshotReader, Span, Store, TagFact, TagSource, Validation, induced_failure,
};
use norn_wire::{
    AuthoredValue, BlockRow, CollectionSelector, Column, CountParams, Cursor, CursorKey,
    CursorOrderChanged, Direction, FieldValue, FindParams, FindingKind, GroupKey, LinkHealth,
    Moved, PagedRows, Predicate, RuleClosedSet, RuleForbiddenFix, RuleMatch, SchemaRule, Severity,
    Snapshot as WireSnapshot, Sort, SortKey, TagRow, Tally, Unsatisfied, ValidateParams, ValueMap,
    VaultAddress, VaultName,
};

use crate::common::known;
use crate::common::{
    Scratch, classes, document, path_names_no_document_in_class, unread_block, violation,
    write_documents,
};
use crate::find::{
    SEED_SCHEMA, Seeded, declared, integer_order, map, order_of, request, sorted, string,
};

/// The fixture's declaration, read from the schema pinned under `schema`.
fn declared_under(schema: &str) -> ContentModel {
    ContentModel::under(schema)
        .declare("status")
        .declare_field("count", FieldDeclaration::number(integer_order()))
}

/// The fixture's keys, both ordered by their text, under `schema`.
fn declared_raw_under(schema: &str) -> ContentModel {
    ContentModel::under(schema)
        .declare("status")
        .declare("count")
}

/// A store with no schema pinned, holding three documents under no
/// declaration, `notes/a.md` with a finding.
struct Unpinned {
    _scratch: Scratch,
    _store: Store,
    reader: std::sync::Arc<SnapshotReader>,
}

impl Unpinned {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        let mut request = store.begin_request();
        let counted = |at: &str, hash: &str, count: &str| {
            document(at, hash, "a body\n").with_frontmatter(
                Some(map(vec![("count", string(count))])),
                &ContentModel::none(),
            )
        };
        write_documents(
            &mut request,
            &[
                counted("notes/a.md", "hash-a", "3"),
                counted("notes/b.md", "hash-b", "10"),
                document("notes/c.md", "hash-c", "a body\n"),
            ],
        );
        request
            .record_finding(&violation("notes/a.md"))
            .expect("recording a finding");
        let reader = std::sync::Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Unpinned {
            _scratch: scratch,
            _store: store,
            reader,
        }
    }

    fn snapshot(&self) -> norn_store::Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }
}

impl Seeded {
    /// One find on a fresh snapshot, under the fixture's declaration.
    fn found(&self, params: &FindParams) -> Found {
        self.found_under(params, &declared())
    }

    /// One find on a fresh snapshot, under `declared`.
    fn found_under(&self, params: &FindParams, declared: &ContentModel) -> Found {
        self.snapshot()
            .find(params, declared)
            .unwrap_or_else(|refusal| panic!("a find of {params:?}: {refusal}"))
    }

    /// Write `facts` in one changeset.
    fn write(&mut self, facts: &[norn_store::DocumentFacts]) {
        let mut request = self.store.begin_request();
        write_documents(&mut request, facts);
    }

    /// Pin a schema under `fingerprint`, which is a new generation.
    fn pin(&mut self, fingerprint: &str) {
        self.store
            .begin_request()
            .pin_vault_schema(fingerprint.as_bytes(), fingerprint)
            .expect("pinning a schema");
    }
}

fn paths(found: &Found) -> Vec<String> {
    found
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

// ---- the cursor ----

/// The orders a cursor is judged under: the path both ways, a raw field sort
/// both ways, and a typed one both ways.
fn orders() -> Vec<FindParams> {
    [
        SortKey::path(),
        SortKey::field("status"),
        SortKey::field("count"),
    ]
    .into_iter()
    .flat_map(|key| {
        [Direction::Ascending, Direction::Descending]
            .into_iter()
            .map(move |direction| sorted(key.clone(), direction))
    })
    .collect()
}

/// **A page's cursor continues exactly against the snapshot it was minted on,
/// every row carries its indexed content hash, and a continuation after a write
/// reports the generation moved and resumes after its position.**
#[test]
fn a_cursor_continues_exactly_carries_content_hashes_and_reports_generation_moves() {
    let mut seeded = Seeded::new("find-cursor-exact");
    let indexed = |at: &str| match at {
        "notes/a.md" => "hash-a",
        "notes/B.md" => "hash-b",
        "notes/c.md" => "hash-c",
        "other/glossary.md" => "hash-g",
        "other/v1.2.md" => "hash-v",
        other => panic!("the fixture holds no {other}"),
    };
    {
        let snapshot = seeded.snapshot();
        for params in orders() {
            let whole = paths(&snapshot.find(&params, &declared()).expect("a whole page"));
            assert_eq!(whole.len(), 5);

            let mut drained = Vec::new();
            let mut after: Option<Cursor> = None;
            let typed = matches!(&params.sort, Some(sort) if sort.key == SortKey::field("count"));
            loop {
                let mut page = params.clone().with_limit(2);
                if let Some(cursor) = after.take() {
                    page = page.with_after(cursor);
                }
                let found = snapshot.find(&page, &declared()).expect("a page");
                assert!(found.moved.is_empty(), "{params:?}: {:?}", found.moved);
                assert_eq!(
                    found.snapshot.schema_fingerprint,
                    typed.then(|| SEED_SCHEMA.to_string()),
                    "{params:?} mints under the wrong order"
                );
                assert_eq!(found.content_hashes.len(), found.rows.len(), "{params:?}");
                for (row, hash) in found.rows.iter().zip(found.content_hashes.iter()) {
                    assert_eq!(
                        hash.as_deref()
                            .expect("a readable document has a content hash"),
                        indexed(row.path.as_str()),
                        "{params:?}: {}",
                        row.path.as_str()
                    );
                }
                drained.extend(paths(&found));
                match found.next {
                    Some(cursor) => {
                        assert_eq!(cursor.snapshot(), &found.snapshot);
                        after = Some(cursor);
                    }
                    None => break,
                }
            }
            assert_eq!(
                drained, whole,
                "{params:?} drained other rows than one page holds"
            );
        }
    }

    // Continuation after a write reports the generation moved and resumes after
    // its position (skipping `notes/aa.md` before it, reading `notes/d.md` after).
    let first = seeded.found(&request().with_limit(2));
    assert_eq!(paths(&first), ["notes/a.md", "notes/B.md"]);
    let cursor = first.next.expect("a next page");

    seeded.write(&[
        document("notes/aa.md", "hash-aa", "before the position\n"),
        document("notes/d.md", "hash-d", "after the position\n"),
    ]);
    let second = seeded.found(&request().with_limit(2).with_after(cursor));
    assert_eq!(second.moved, [Moved::Generation]);
    assert_eq!(paths(&second), ["notes/c.md", "notes/d.md"]);
}

/// The order `params` names, run the other way.
fn reversed(params: &FindParams) -> FindParams {
    let order = order_of(params);
    let direction = match order.direction {
        Direction::Ascending => Direction::Descending,
        _ => Direction::Ascending,
    };
    params.clone().with_sort(Sort::new(order.key, direction))
}

/// **A cursor is refused whenever it names another order, key, direction, sort
/// value on a path order, or non-document rows, and an order change names what
/// changed.**
#[test]
fn cursor_order_type_and_row_refusals_enforce_minted_order_and_format() {
    let seeded = Seeded::new("find-cursor-refusals");
    let cursor_under = |params: &FindParams, declared: &ContentModel| {
        seeded
            .found_under(&params.clone().with_limit(1), declared)
            .next
            .expect("a next page")
    };
    let refusal_under = |params: &FindParams, cursor: &Cursor, declared: &ContentModel| {
        seeded
            .snapshot()
            .find(&params.clone().with_after(cursor.clone()), declared)
            .expect_err("a cursor that is no position in the request's order")
    };

    // Another order on one snapshot (path / raw / typed combinations).
    let by_path = request().with_sort(Sort::new(SortKey::path(), Direction::Ascending));
    let by_status = sorted(SortKey::field("status"), Direction::Descending);
    let by_count = sorted(SortKey::field("count"), Direction::Ascending);
    let path_cursor = cursor_under(&by_path, &declared());
    let raw_cursor = cursor_under(&by_status, &declared());
    let typed_cursor = cursor_under(&by_count, &declared());
    assert!(path_cursor.snapshot().schema_fingerprint.is_none());
    assert!(matches!(
        raw_cursor.key(),
        CursorKey::Document { sort: Some(_), .. }
    ));
    assert_eq!(raw_cursor.snapshot().schema_fingerprint, None);
    assert_eq!(
        typed_cursor.snapshot().schema_fingerprint.as_deref(),
        Some(SEED_SCHEMA)
    );

    let seed = || Some(SEED_SCHEMA.to_string());
    for (params, (cursor, minted_in), changed) in [
        (
            &by_count,
            (&raw_cursor, &by_status),
            CursorOrderChanged::minted_raw(seed()),
        ),
        (
            &by_count,
            (&path_cursor, &by_path),
            CursorOrderChanged::minted_raw(seed()),
        ),
        (
            &by_status,
            (&typed_cursor, &by_count),
            CursorOrderChanged::new(SEED_SCHEMA, None),
        ),
        (
            &by_path,
            (&typed_cursor, &by_count),
            CursorOrderChanged::new(SEED_SCHEMA, None),
        ),
        (
            &by_path,
            (&raw_cursor, &by_status),
            CursorOrderChanged::minted_raw(None),
        ),
        (
            &by_status,
            (&path_cursor, &by_path),
            CursorOrderChanged::minted_raw(None),
        ),
    ] {
        assert_eq!(
            refusal_under(params, cursor, &declared()),
            PageRefusal::OrderChanged(changed.in_orders(order_of(minted_in), order_of(params))),
            "{params:?} continuing {cursor:?}"
        );
    }

    // Reversed direction in every order, and another raw key.
    for params in orders() {
        let minted = cursor_under(&params, &declared());
        let CursorKey::Document { order, .. } = minted.key() else {
            panic!("a find mints a document cursor: {minted:?}");
        };
        assert_eq!(order, &order_of(&params), "the cursor names another order");
        let fingerprint = minted.snapshot().schema_fingerprint.clone();
        let unchanged = match fingerprint.clone() {
            Some(minted_under) => CursorOrderChanged::new(minted_under, fingerprint),
            None => CursorOrderChanged::minted_raw(None),
        };
        let back = reversed(&params);
        assert_eq!(
            refusal_under(&back, &minted, &declared()),
            PageRefusal::OrderChanged(unchanged.in_orders(order_of(&params), order_of(&back))),
            "{params:?} continued reversed"
        );
    }
    let by_status_asc = sorted(SortKey::field("status"), Direction::Ascending);
    let minted_raw = cursor_under(&by_status_asc, &declared_raw_under(SEED_SCHEMA));
    assert_eq!(minted_raw.snapshot().schema_fingerprint, None);
    assert_eq!(
        refusal_under(&by_count, &minted_raw, &declared_raw_under(SEED_SCHEMA)),
        PageRefusal::OrderChanged(
            CursorOrderChanged::minted_raw(None)
                .in_orders(order_of(&by_status_asc), order_of(&by_count))
        )
    );

    // OrderChange display strings.
    let due = |direction| Sort::new(SortKey::field("due"), direction);
    let path_sort = Sort::new(SortKey::path(), Direction::Ascending);
    for (changed, account) in [
        (
            CursorOrderChanged::minted_raw(None)
                .in_orders(due(Direction::Ascending), due(Direction::Descending)),
            "the cursor was minted in `due` ascending, and the request reads `due` descending",
        ),
        (
            CursorOrderChanged::minted_raw(None)
                .in_orders(path_sort.clone(), due(Direction::Ascending)),
            "the cursor was minted in the path ascending, and the request reads `due` ascending",
        ),
        (
            CursorOrderChanged::new("schema-1", Some("schema-2".to_string()))
                .in_orders(due(Direction::Ascending), due(Direction::Ascending)),
            "the cursor was minted in an order under the schema `schema-1`, and the request \
             reads one under the schema `schema-2`",
        ),
    ] {
        assert_eq!(PageRefusal::OrderChanged(changed).to_string(), account);
    }

    // A path order's cursor carrying a sort value is refused as CursorNotTaken.
    let CursorKey::Document { order, path, .. } = path_cursor.key() else {
        panic!("a find mints a document cursor: {path_cursor:?}");
    };
    let forged = Cursor::new(
        path_cursor.snapshot().clone(),
        CursorKey::document(order.clone(), Some("zzzz".to_string()), path.clone()),
    );
    assert_eq!(
        refusal_under(&request().with_limit(1), &forged, &declared()),
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::Document,
            paged: PagedRows::Document,
        }
    );
    assert_eq!(
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::Document,
            paged: PagedRows::Document,
        }
        .to_string(),
        "the cursor names no position among documents the request pages"
    );

    // A cursor among non-document rows is refused.
    let ordinal_cursor = Cursor::new(
        WireSnapshot::new(seeded.snapshot().epoch(), 1, None, None),
        CursorKey::ordinal("a.md", CollectionSelector::Headings, 3),
    );
    assert_eq!(
        refusal_under(&request(), &ordinal_cursor, &declared()),
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::Collection {
                of: CollectionSelector::Headings
            },
            paged: PagedRows::Document,
        }
    );
}

/// **Cursors across schema re-pins and unknown-to-known sort key transitions.**
#[test]
fn cursor_lifecycle_across_schema_repins_and_unknown_sort_keys() {
    // Unknown sort key reads as path ascending, continues across direction changes
    // while unknown, refuses once a document carries the key, and a cursor minted
    // while known refuses once no document carries the key.
    let mut seeded = Seeded::new("find-cursor-key-known");
    let priority = |direction| sorted(SortKey::field("priority"), direction).with_limit(2);
    let by_path = Sort::new(SortKey::path(), Direction::Ascending);

    let first = seeded.found(&priority(Direction::Descending));
    assert_eq!(paths(&first), ["notes/a.md", "notes/B.md"]);
    let minted = first.next.expect("a next page");
    assert!(
        matches!(minted.key(), CursorKey::Document { order, .. } if *order == by_path),
        "the cursor names another order than its page was read in: {minted:?}"
    );
    for direction in [Direction::Descending, Direction::Ascending] {
        let continued = seeded.found(&priority(direction).with_after(minted.clone()));
        assert!(continued.moved.is_empty());
        assert_eq!(paths(&continued), ["notes/c.md", "other/glossary.md"]);
    }

    let prioritized = |frontmatter| {
        document("notes/d.md", "hash-d", "a body\n").with_frontmatter(frontmatter, &declared())
    };
    seeded.write(&[prioritized(Some(map(vec![("priority", string("high"))])))]);
    assert_eq!(
        seeded
            .snapshot()
            .find(
                &priority(Direction::Descending).with_after(minted),
                &declared()
            )
            .expect_err("a cursor minted in the path order, continued in the key's"),
        PageRefusal::OrderChanged(
            CursorOrderChanged::minted_raw(None)
                .in_orders(by_path.clone(), order_of(&priority(Direction::Descending)))
        )
    );
    let known_cursor = seeded
        .found(&priority(Direction::Descending))
        .next
        .expect("a next page");
    assert!(
        matches!(known_cursor.key(), CursorKey::Document { order, .. } if *order == order_of(&priority(Direction::Descending))),
        "the cursor names another order than its page was read in: {known_cursor:?}"
    );
    seeded.write(&[prioritized(None)]);
    assert_eq!(
        seeded
            .snapshot()
            .find(
                &priority(Direction::Descending).with_after(known_cursor),
                &declared()
            )
            .expect_err("a cursor minted in the key's order, continued in the path's"),
        PageRefusal::OrderChanged(
            CursorOrderChanged::minted_raw(None)
                .in_orders(order_of(&priority(Direction::Descending)), by_path)
        )
    );

    // Typed cursor refuses after a schema re-pin; raw cursor survives under raw
    // declaration and refuses under a newly typed declaration.
    let mut repin = Seeded::new("find-cursor-re-pin");
    repin.pin("schema-1");
    let by_count = sorted(SortKey::field("count"), Direction::Ascending).with_limit(2);
    let typed = repin.found_under(&by_count, &declared_under("schema-1"));
    assert_eq!(
        typed.snapshot.schema_fingerprint.as_deref(),
        Some("schema-1")
    );
    let typed_cursor = typed.next.expect("a next page");

    let raw = repin.found_under(&by_count, &declared_raw_under("schema-1"));
    assert_eq!(raw.snapshot.schema_fingerprint, None);
    assert_eq!(paths(&raw), ["other/glossary.md", "other/v1.2.md"]);
    let raw_cursor = raw.next.expect("a next page");

    repin.pin("schema-2");
    let refused = |cursor: &Cursor, declared: &ContentModel| {
        repin
            .snapshot()
            .find(&by_count.clone().with_after(cursor.clone()), declared)
            .expect_err("a cursor that is no position in the request's order")
    };
    let count_ascending = || order_of(&by_count);
    assert_eq!(
        refused(&typed_cursor, &declared_under("schema-2")),
        PageRefusal::OrderChanged(
            CursorOrderChanged::new("schema-1", Some("schema-2".to_string()))
                .in_orders(count_ascending(), count_ascending())
        )
    );
    assert_eq!(
        refused(&raw_cursor, &declared_under("schema-2")),
        PageRefusal::OrderChanged(
            CursorOrderChanged::minted_raw(Some("schema-2".to_string()))
                .in_orders(count_ascending(), count_ascending())
        )
    );

    let survived = repin.found_under(
        &by_count.with_limit(10).with_after(raw_cursor),
        &declared_raw_under("schema-2"),
    );
    assert_eq!(survived.moved, [Moved::Generation]);
    assert_eq!(
        paths(&survived),
        ["notes/B.md", "notes/a.md", "notes/c.md"],
        "the continuation left the raw order it was minted in"
    );
    assert_eq!(survived.snapshot.schema_fingerprint, None);
}

/// **A find's declaration must match the pinned schema; an unpinned store mints
/// cursors under no fingerprint and still finds unpinned findings.**
#[test]
fn declaration_pinning_and_unpinned_store_cursors() {
    let mut seeded = Seeded::new("find-declaration-not-pinned");
    let refusal = |seeded: &Seeded, declared: &ContentModel| {
        seeded
            .snapshot()
            .find(&request(), declared)
            .expect_err("a declaration the snapshot does not pin")
    };
    assert_eq!(
        refusal(&seeded, &ContentModel::none()),
        PageRefusal::DeclarationNotPinned {
            declared_under: None,
            pinned: Some(SEED_SCHEMA.to_string()),
        }
    );
    seeded.pin("schema-1");
    assert_eq!(
        refusal(&seeded, &declared()),
        PageRefusal::DeclarationNotPinned {
            declared_under: Some(SEED_SCHEMA.to_string()),
            pinned: Some("schema-1".to_string()),
        }
    );

    let unpinned = Unpinned::new("find-declaration-unpinned");
    assert_eq!(
        unpinned
            .snapshot()
            .find(&request(), &declared())
            .expect_err("a declaration where no schema is pinned"),
        PageRefusal::DeclarationNotPinned {
            declared_under: Some(SEED_SCHEMA.to_string()),
            pinned: None,
        }
    );
    for key in [SortKey::path(), SortKey::field("count")] {
        for direction in [Direction::Ascending, Direction::Descending] {
            let params = sorted(key.clone(), direction).with_limit(1);
            let found = unpinned
                .snapshot()
                .find(&params, &ContentModel::none())
                .expect("a page");
            assert_eq!(found.snapshot.schema_fingerprint, None, "{params:?}");
            let next = found.next.expect("a next page");
            assert_eq!(next.snapshot().schema_fingerprint, None, "{params:?}");
            unpinned
                .snapshot()
                .find(&params.with_after(next), &ContentModel::none())
                .expect("a continuation under no schema");
        }
    }
    let with_finding = unpinned
        .snapshot()
        .find(
            &request().with_predicates([Predicate::has_finding(FindingKind::BodyBytesNotUtf8)]),
            &ContentModel::none(),
        )
        .expect("a page");
    assert_eq!(paths(&with_finding), ["notes/a.md"]);
}

// ---- what a row costs ----

/// **A snapshot counts every statement a find steps, a page hydrates only its
/// bound and named tables, work counts read out by name, and rows carry their
/// projected columns.**
#[test]
fn hydration_work_step_accounting_and_column_projection() {
    let seeded = Seeded::new("find-hydration-work");
    {
        let snapshot = seeded.snapshot();
        let before = snapshot.counters();
        let found = snapshot.find(&request(), &declared()).expect("a page");
        let after = snapshot.counters();
        assert_eq!(
            after.vm_steps() - before.vm_steps(),
            found.work.page_vm_steps,
            "a bare path page runs only its page statement"
        );
        let before_hydrated = snapshot.counters();
        let hydrated = snapshot
            .find(&request().with_columns([Column::body()]), &declared())
            .expect("a hydrated page");
        let after_hydrated = snapshot.counters();
        assert!(
            after_hydrated.vm_steps() - before_hydrated.vm_steps() > hydrated.work.page_vm_steps,
            "the snapshot counted {} steps and the page statement alone ran {}",
            after_hydrated.vm_steps() - before_hydrated.vm_steps(),
            hydrated.work.page_vm_steps
        );
    }

    let work = |params: &FindParams| {
        let snapshot = seeded.snapshot();
        let before = snapshot.counters().statements_executed();
        let found = snapshot.find(params, &declared()).expect("a page");
        assert_eq!(
            found.work.statements,
            snapshot.counters().statements_executed() - before
        );
        let work = FindWork {
            page_vm_steps: 0,
            ..found.work
        };
        (found.rows.len(), work)
    };
    let nested = |tags, headings, blocks| NestedRows {
        tags,
        headings,
        blocks,
        links: 0,
    };

    assert_eq!(
        work(&request().with_limit(2)),
        (
            2,
            FindWork {
                statements: 1,
                keys_read: 3,
                page_full_scan_steps: 0,
                page_sorts: 0,
                page_vm_steps: 0,
                documents_hydrated: 0,
                nested_rows: nested(0, 0, 0),
                link_candidates_read: 0,
                finding_rows: 0,
            }
        )
    );
    assert_eq!(
        work(&request().with_limit(2).with_columns([Column::body()])),
        (
            2,
            FindWork {
                statements: 2,
                keys_read: 3,
                page_full_scan_steps: 0,
                page_sorts: 0,
                page_vm_steps: 0,
                documents_hydrated: 2,
                nested_rows: nested(0, 0, 0),
                link_candidates_read: 0,
                finding_rows: 0,
            }
        )
    );
    assert_eq!(
        work(
            &request()
                .with_predicates([Predicate::path("notes/*.md")])
                .with_limit(2)
                .with_columns([Column::body()])
        ),
        (
            2,
            FindWork {
                statements: 2,
                keys_read: 3,
                page_full_scan_steps: 0,
                page_sorts: 0,
                page_vm_steps: 0,
                documents_hydrated: 2,
                nested_rows: nested(0, 0, 0),
                link_candidates_read: 0,
                finding_rows: 0,
            }
        )
    );
    assert_eq!(
        work(
            &sorted(SortKey::field("status"), Direction::Descending)
                .with_limit(3)
                .with_columns([Column::field("status"), Column::fields()])
        ),
        (
            3,
            FindWork {
                statements: 2,
                keys_read: 4,
                page_full_scan_steps: 0,
                page_sorts: 0,
                page_vm_steps: 0,
                documents_hydrated: 3,
                nested_rows: nested(0, 0, 0),
                link_candidates_read: 0,
                finding_rows: 0,
            }
        )
    );
    assert_eq!(
        work(&request().with_limit(2).with_columns([Column::tags()])),
        (
            2,
            FindWork {
                statements: 2,
                keys_read: 3,
                page_full_scan_steps: 0,
                page_sorts: 0,
                page_vm_steps: 0,
                documents_hydrated: 0,
                nested_rows: nested(1, 0, 0),
                link_candidates_read: 0,
                finding_rows: 0,
            }
        )
    );

    let statements: Vec<ReadStatement> = seeded
        .plans(&request().with_columns([Column::tags()]))
        .into_iter()
        .map(|plan| plan.statement)
        .collect();
    assert!(
        statements.contains(&ReadStatement::Find(FindStatement::NestedHead(
            Nested::Tags
        )))
    );
    assert!(
        !statements.contains(&ReadStatement::Find(FindStatement::NestedTotal(
            Nested::Tags
        ))),
        "a total ran where no head filled the ceiling: {statements:?}"
    );
    for unnamed in [
        FindStatement::HydrateDocuments,
        FindStatement::NestedHead(Nested::Headings),
        FindStatement::NestedTotal(Nested::Headings),
        FindStatement::NestedHead(Nested::Blocks),
        FindStatement::NestedTotal(Nested::Blocks),
    ] {
        assert!(
            !statements.contains(&ReadStatement::Find(unnamed)),
            "{unnamed:?} in {statements:?}"
        );
    }

    // FindWork readings by name.
    let sample_work = FindWork {
        statements: 1,
        keys_read: 2,
        page_full_scan_steps: 3,
        page_sorts: 4,
        page_vm_steps: 5,
        documents_hydrated: 6,
        nested_rows: NestedRows {
            tags: 7,
            headings: 0,
            blocks: 9,
            links: 11,
        },
        link_candidates_read: 12,
        finding_rows: 10,
    };
    assert_eq!(
        sample_work.readings().collect::<Vec<_>>(),
        vec![
            ("find_statements", 1),
            ("find_keys_read", 2),
            ("find_page_full_scan_steps", 3),
            ("find_page_sorts", 4),
            ("find_page_vm_steps", 5),
            ("find_documents_hydrated", 6),
            ("find_tag_rows", 7),
            ("find_heading_rows", 0),
            ("find_block_rows", 9),
            ("find_link_rows", 11),
            ("find_link_candidates_read", 12),
            ("find_finding_rows", 10),
        ]
    );

    // Projection of fields, body, tags, and bare row.
    let found = seeded.found(&request().with_columns([
        Column::fields(),
        Column::field("status"),
        Column::body(),
        Column::tags(),
    ]));
    let row = |path: &str| {
        found
            .rows
            .iter()
            .find(|row| row.path.as_str() == path)
            .unwrap_or_else(|| panic!("{path} in the page"))
    };
    let fields = |path: &str| known(row(path).fields.as_ref().expect("fields projected")).clone();

    assert_eq!(
        fields("notes/a.md"),
        [
            ("count".to_string(), FieldValue::scalar("3")),
            ("status".to_string(), FieldValue::scalar("open")),
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(
        fields("notes/B.md")["count"],
        FieldValue::sequence([FieldValue::scalar("10"), FieldValue::scalar("9")])
    );
    assert_eq!(fields("other/v1.2.md")["count"], FieldValue::sequence([]));
    assert_eq!(
        fields("other/glossary.md"),
        [("status".to_string(), FieldValue::absent())]
            .into_iter()
            .collect()
    );
    let body = known(row("notes/a.md").body.as_ref().expect("body projected")).clone();
    assert_eq!(body.text(), "the interloper walked in\n");
    assert_eq!(body.byte_length(), 25);
    assert!(!body.is_truncated());
    let tags = known(row("notes/a.md").tags.as_ref().expect("tags projected")).clone();
    assert_eq!(
        tags.items,
        [TagRow::new("draft", norn_wire::TagSource::Body, None)]
    );
    assert_eq!(tags.total, 1);
    assert_eq!(
        row("notes/c.md")
            .tags
            .as_ref()
            .map(known)
            .map(|tags| tags.total),
        Some(0)
    );
    assert!(row("notes/a.md").headings.is_none());

    let bare = seeded.found(&request().with_limit(1));
    assert_eq!(
        bare.rows[0],
        norn_wire::DocumentRow::new(bare.rows[0].path.clone())
    );
}

/// **A row's findings column matches `validate` in column order and truncates
/// at the per-row ceiling, and body and nested collections truncate at their
/// ceilings while reporting true totals.**
#[test]
fn findings_column_and_row_ceilings_truncate_with_true_totals() {
    let mut seeded = Seeded::new("find-findings-and-ceilings");
    seeded.write(&[document("long/doc.md", "hash-long", "a body\n")]);
    let about_links = [(FindingKind::Broken, 0), (FindingKind::Ambiguous, 1)];
    let about_link = |kind: FindingKind, ordinal: u64| {
        let mut finding = unread_block("notes/a.md");
        finding.kind = kind;
        finding.ordinal = Some(ordinal);
        finding.class_keys = classes(&["glossary/"]);
        finding.target = Some("glossary".to_string());
        finding
    };
    for finding in [
        about_link(FindingKind::Ambiguous, 1),
        path_names_no_document_in_class(
            "notes/a.md",
            "glossary",
            "glossary/",
            &["other/glossary.md"],
            3,
        ),
        about_link(FindingKind::Broken, 0),
        unread_block("notes/a.md"),
    ] {
        induced_failure::record_finding_out_of_band(&mut seeded.store, &finding)
            .expect("recording a finding");
    }
    {
        let mut writing = seeded.store.begin_request();
        for _ in 0..NESTED_ROW_CEILING + 3 {
            writing
                .record_finding(&violation("long/doc.md"))
                .expect("recording a finding");
        }
    }

    let found = seeded.found(&request().with_columns([Column::findings()]));
    let vault = VaultAddress::name(VaultName::new("notes").expect("a vault name"));
    let mut kept = 0;
    for row in &found.rows {
        let findings = row.findings.clone().expect("the findings column");
        let mut validated = match seeded
            .snapshot()
            .validate(
                &ValidateParams::new(vault.clone())
                    .with_predicates([Predicate::path(row.path.as_str())])
                    .with_limit(1000),
                &declared(),
            )
            .expect("a validate")
            .answer
        {
            Validation::Findings { rows, .. } => rows,
            Validation::Summary { .. } => panic!("a page answered a summary"),
        };
        validated.sort_by_key(|finding| {
            let ordinal = about_links
                .iter()
                .find(|(kind, _)| row.path.as_str() == "notes/a.md" && *kind == finding.kind)
                .map(|(_, ordinal)| *ordinal);
            (ordinal, finding.kind.as_str(), finding.id)
        });
        assert_eq!(
            crate::common::known(&findings).total,
            validated.len() as u64,
            "{}",
            row.path.as_str()
        );
        assert_eq!(
            crate::common::known(&findings).items,
            validated
                .into_iter()
                .take(NESTED_ROW_CEILING)
                .collect::<Vec<_>>(),
            "{}",
            row.path.as_str()
        );
        kept += crate::common::known(&findings).items.len() as u64;
    }
    let by_path = |at: &str| {
        found
            .rows
            .iter()
            .find(|row| row.path.as_str() == at)
            .and_then(|row| row.findings.clone())
            .expect("a row")
    };
    let long = by_path("long/doc.md");
    assert_eq!(
        (
            crate::common::known(&long).items.len(),
            crate::common::known(&long).total
        ),
        (NESTED_ROW_CEILING, NESTED_ROW_CEILING as u64 + 3)
    );
    assert!(crate::common::known(&long).is_truncated());
    let a = by_path("notes/a.md");
    assert_eq!(
        crate::common::known(&a)
            .items
            .iter()
            .map(|item| item.kind)
            .collect::<Vec<_>>(),
        vec![
            FindingKind::FrontmatterUnreadable,
            FindingKind::PathNamesNoDocument,
            FindingKind::Broken,
            FindingKind::Ambiguous,
        ],
        "the findings about the document, then link 0's, then link 1's"
    );
    assert_eq!(crate::common::known(&a).items[1].head.total(), 3);
    assert_eq!(
        crate::common::known(&a)
            .items
            .iter()
            .map(|item| item.hint.is_some())
            .collect::<Vec<_>>(),
        [false, false, false, true]
    );
    assert_eq!(
        crate::common::known(&by_path("notes/B.md")).items,
        Vec::new()
    );
    assert_eq!(crate::common::known(&by_path("notes/B.md")).total, 0);
    assert_eq!(
        found.work.finding_rows, kept,
        "the head read past the ceiling"
    );

    let unpinned = Unpinned::new("find-findings-column-unpinned");
    let bare = unpinned
        .snapshot()
        .find(
            &FindParams::new(VaultAddress::name(
                VaultName::new("notes").expect("a vault name"),
            ))
            .with_columns([Column::findings()]),
            &ContentModel::none(),
        )
        .expect("a find under no schema");
    let carried: Vec<(String, u64)> = bare
        .rows
        .iter()
        .map(|row| {
            (
                row.path.as_str().to_string(),
                crate::common::known(row.findings.as_ref().expect("the findings column")).total,
            )
        })
        .collect();
    assert_eq!(
        carried,
        vec![
            ("notes/a.md".to_string(), 1),
            ("notes/b.md".to_string(), 0),
            ("notes/c.md".to_string(), 0),
        ]
    );

    // Body and nested-collection ceilings on `long/doc.md` rewritten with full facts.
    let body = format!(
        "{}é{}",
        "a".repeat(BODY_ROW_CEILING - 1),
        "b".repeat(70_000 - BODY_ROW_CEILING - 1)
    );
    assert_eq!(body.len(), 70_000);
    let mut long = document("long/doc.md", "hash-long-ceilings", &body);
    long.tags = (0..300)
        .map(|index| TagFact {
            name: format!("t{index:03}"),
            source: TagSource::Frontmatter,
            span: None,
        })
        .collect();
    long.headings = (0..NESTED_ROW_CEILING + 1)
        .map(|index| HeadingFact {
            level: 2,
            text: format!("heading {index}"),
            reading: format!("heading {index}"),
            slug: format!("heading-{index}"),
            span: Span {
                line: index as u64 + 1,
                column: 1,
                byte_offset: 0,
            },
            body_offset: 0,
            inside_container: false,
        })
        .collect();
    long.blocks = (0..NESTED_ROW_CEILING)
        .map(|index| BlockFact {
            block_id: format!("b{index}"),
            span: None,
        })
        .collect();
    long.links = (0..NESTED_ROW_CEILING + 2)
        .map(|index| LinkFact {
            field: None,
            family: LinkFamily::Markdown,
            embed: false,
            protocol: Some("https".to_string()),
            target: format!("example.com/{index:03}"),
            title: Some(String::new()),
            anchor: None,
            span: Some(Span {
                line: 1,
                column: 1,
                byte_offset: 0,
            }),
        })
        .collect();
    seeded.write(&[long]);

    let found = seeded.found(
        &request()
            .with_predicates([Predicate::path("long/**")])
            .with_columns([
                Column::body(),
                Column::tags(),
                Column::headings(),
                Column::blocks(),
                Column::links(),
            ]),
    );
    let [row] = &found.rows[..] else {
        panic!("one row: {:?}", paths(&found));
    };
    let links = known(row.links.as_ref().expect("links")).clone();
    assert_eq!(
        (links.items.len(), links.total),
        (NESTED_ROW_CEILING, NESTED_ROW_CEILING as u64 + 2)
    );
    assert_eq!(links.items[1].target, "example.com/001");
    assert_eq!(links.items[1].health(), LinkHealth::NotJudged);
    let tags = known(row.tags.as_ref().expect("tags")).clone();
    assert_eq!((tags.items.len(), tags.total), (NESTED_ROW_CEILING, 300));
    assert_eq!(tags.items[0].name, "t000");
    assert_eq!(tags.items[NESTED_ROW_CEILING - 1].name, "t255");
    let headings = known(row.headings.as_ref().expect("headings")).clone();
    assert_eq!(
        (headings.items.len(), headings.total),
        (NESTED_ROW_CEILING, NESTED_ROW_CEILING as u64 + 1)
    );
    assert!(headings.is_truncated());
    let blocks = known(row.blocks.as_ref().expect("blocks")).clone();
    assert_eq!(
        (blocks.items.len(), blocks.total),
        (NESTED_ROW_CEILING, NESTED_ROW_CEILING as u64)
    );
    assert!(!blocks.is_truncated());
    assert_eq!(blocks.items[1], BlockRow::new("b1", None));

    let text = known(row.body.as_ref().expect("body")).clone();
    assert_eq!(text.byte_length(), 70_000);
    assert_eq!(text.text().len(), BODY_ROW_CEILING - 1);
    assert!(text.text().bytes().all(|byte| byte == b'a'));
    assert!(text.is_truncated());
    assert_eq!(
        found.work.nested_rows,
        NestedRows {
            tags: NESTED_ROW_CEILING as u64,
            headings: NESTED_ROW_CEILING as u64,
            blocks: NESTED_ROW_CEILING as u64,
            links: NESTED_ROW_CEILING as u64,
        }
    );
}

// ---- what a request cannot apply ----

/// The fixture's declaration with `due` declared too, which no document
/// carries.
fn declaring_due() -> ContentModel {
    declared().declare("due")
}

/// **A field any part of a schema rule names is in the field universe before a
/// document carries it.** Its absence selects every readable document, its
/// presence selects none and is satisfied, and no place a request names it
/// reports it. A near miss still reports it, and a creation rule's default
/// puts no field there.
#[test]
fn a_field_only_a_rule_names_is_known_wherever_a_request_names_it() {
    let seeded = Seeded::new("find-rule-fields");
    let rule = SchemaRule::new("work", Severity::Error)
        .with_match(RuleMatch::new(
            [("kind".to_string(), vec!["work".to_string()])],
            None,
        ))
        .with_required("owner", None)
        .with_forbidden(
            "assignee",
            Some(RuleForbiddenFix::RenameTo("reviewer".to_string())),
        )
        .with_one_of("phase", RuleClosedSet::new(["todo".to_string()], []))
        .with_max_length("summary", 80);
    let declared = declared().declare_rule(rule).declare_creation_rule(
        "capture",
        "notes/{{title}}.md",
        Vec::new(),
        ValueMap::new([("mood".to_string(), AuthoredValue::string("calm"))]).expect("one key"),
        None,
    );
    let found = |params: FindParams| seeded.found_under(&params, &declared);
    let every = paths(&found(request()));
    assert_eq!(every.len(), 5);

    for key in ["kind", "owner", "assignee", "reviewer", "phase", "summary"] {
        let missing = found(request().with_predicates([Predicate::missing(key)]));
        assert_eq!(paths(&missing), every, "{key}");
        assert_eq!(missing.unsatisfied, [], "{key}");
        let has = found(request().with_predicates([Predicate::has(key)]));
        assert!(has.rows.is_empty(), "{key}");
        assert_eq!(has.unsatisfied, [], "{key}");
        let elsewhere = found(
            sorted(SortKey::field(key), Direction::Ascending).with_columns([Column::field(key)]),
        );
        assert_eq!(paths(&elsewhere), every, "{key}");
        assert_eq!(elsewhere.unsatisfied, [], "{key}");
        let counted = seeded
            .snapshot()
            .count(
                &CountParams::new(request().vault).with_by([GroupKey::field(key)]),
                &declared,
            )
            .expect("a count");
        assert_eq!(
            counted.tallies,
            [Tally::new([norn_wire::GroupEntry::missing()], 5)],
            "{key}"
        );
        assert_eq!(counted.unsatisfied, [], "{key}");
    }

    let typo = found(request().with_predicates([Predicate::missing("ownre")]));
    assert!(typo.rows.is_empty());
    assert_eq!(
        typo.unsatisfied,
        [Unsatisfied::unknown_predicate_key(
            "ownre",
            vec!["owner".to_string()]
        )]
    );
    let default = found(request().with_predicates([Predicate::missing("mood")]));
    assert_eq!(
        default.unsatisfied,
        [Unsatisfied::unknown_predicate_key("mood", Vec::new())]
    );
}

/// **Unknown keys are reported with suggestions, unmatchable path parts are
/// reported while matching-nothing paths are not, and `into_report` wraps the
/// unsatisfied parts, advisories, and page.**
#[test]
fn unsatisfied_keys_path_parts_and_handler_report() {
    let mut seeded = Seeded::new("find-unsatisfied");

    // Path parts on the base fixture before adding `notes/d.md`.
    let with = |glob: &str| seeded.found(&request().with_predicates([Predicate::path(glob)]));
    let bare = with("notes");
    assert!(bare.rows.is_empty());
    assert_eq!(bare.unsatisfied, [Unsatisfied::bare_directory("notes")]);

    for impossible in ["notes//*.md", "/notes/*.md", "notes/./*.md", "*/../x.md"] {
        let found = with(impossible);
        assert!(found.rows.is_empty());
        assert_eq!(
            found.unsatisfied,
            [Unsatisfied::impossible_path(impossible)],
            "{impossible}"
        );
    }
    for nothing in ["nowhere/x.md", "archive", "notes/a.md/deeper"] {
        let found = with(nothing);
        assert!(found.rows.is_empty(), "{nothing}");
        assert!(
            found.unsatisfied.is_empty(),
            "{nothing}: {:?}",
            found.unsatisfied
        );
    }
    let exact = with("notes/a.md");
    assert_eq!(paths(&exact), ["notes/a.md"]);
    assert!(exact.unsatisfied.is_empty());

    // Handler report wrapping.
    let wrapped = seeded.found(&sorted(SortKey::field("nope"), Direction::Ascending).with_limit(1));
    let next = wrapped.next.clone();
    let rows = wrapped.rows.clone();
    let (unsatisfied, advisories, report) = wrapped.into_report();
    assert_eq!(
        unsatisfied,
        [Unsatisfied::unknown_sort_key("nope", Vec::new())]
    );
    assert!(advisories.is_empty(), "{advisories:?}");
    assert_eq!(report.page.rows, rows);
    assert_eq!(report.page.next, next);
    assert!(report.page.moved.is_empty());

    // Unknown sort, predicate, and projection keys with field-universe suggestions.
    seeded.write(&[document("notes/d.md", "hash-d", "a body\n")
        .with_frontmatter(Some(map(vec![("priority", string("high"))])), &declared())]);
    let every = [
        "notes/a.md",
        "notes/B.md",
        "notes/c.md",
        "notes/d.md",
        "other/glossary.md",
        "other/v1.2.md",
    ];
    let found = |params: FindParams| seeded.found_under(&params, &declaring_due());

    let unknown_sort = found(sorted(SortKey::field("Stauts"), Direction::Descending));
    assert_eq!(paths(&unknown_sort), every);
    assert_eq!(
        unknown_sort.unsatisfied,
        [Unsatisfied::unknown_sort_key(
            "Stauts",
            vec!["status".to_string()]
        )]
    );
    assert_eq!(unknown_sort.snapshot.schema_fingerprint, None);

    let unknown_part = found(request().with_predicates([
        Predicate::equal_to("priorty", "high"),
        Predicate::has("dew"),
    ]));
    assert_eq!(paths(&unknown_part), Vec::<String>::new());
    assert_eq!(
        unknown_part.unsatisfied,
        [
            Unsatisfied::unknown_predicate_key("priorty", vec!["priority".to_string()]),
            Unsatisfied::unknown_predicate_key("dew", vec!["due".to_string()]),
        ]
    );

    let unknown_column = found(
        request()
            .with_limit(1)
            .with_columns([Column::field("cont"), Column::field("status")]),
    );
    assert_eq!(
        unknown_column.rows[0].fields.as_ref().map(known).cloned(),
        Some(
            [("status".to_string(), FieldValue::scalar("open"))]
                .into_iter()
                .collect()
        )
    );
    assert_eq!(
        unknown_column.unsatisfied,
        [Unsatisfied::unknown_projection_key(
            "cont",
            vec!["count".to_string()]
        )]
    );

    let known_keys = found(
        sorted(SortKey::field("due"), Direction::Ascending)
            .with_predicates([Predicate::equal_to("priority", "high")]),
    );
    assert_eq!(paths(&known_keys), ["notes/d.md"]);
    assert!(known_keys.unsatisfied.is_empty());

    let all = request()
        .with_sort(Sort::new(SortKey::field("stat"), Direction::Ascending))
        .with_predicates([Predicate::missing("nothing")])
        .with_columns([Column::field("xyzzy")]);
    assert_eq!(
        found(all.clone()).unsatisfied,
        [
            Unsatisfied::unknown_sort_key("stat", vec!["status".to_string()]),
            Unsatisfied::unknown_predicate_key("nothing", Vec::new()),
            Unsatisfied::unknown_projection_key("xyzzy", Vec::new()),
        ]
    );
    let probes = |params: &FindParams| {
        let statements: Vec<ReadStatement> = seeded
            .snapshot()
            .find_plans(params, &declaring_due())
            .expect("plans")
            .into_iter()
            .map(|plan| plan.statement)
            .collect();
        (
            statements
                .iter()
                .filter(|statement| **statement == ReadStatement::Find(FindStatement::KnownKey))
                .count(),
            statements
                .iter()
                .filter(|statement| {
                    **statement == ReadStatement::Find(FindStatement::FieldUniverse)
                })
                .count(),
        )
    };
    assert_eq!(probes(&all), (3, 1));
    assert_eq!(
        probes(&request().with_predicates([Predicate::equal_to("priority", "high")])),
        (1, 0)
    );
    assert_eq!(
        probes(&sorted(SortKey::field("due"), Direction::Ascending)),
        (0, 0)
    );
}
