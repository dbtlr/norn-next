//! The count builder: what a page of tallies answers, how it agrees with a
//! find, and the plan and work bars every statement it emits is judged by.
//!
//! The fixture is seven documents whose fields hold every shape a grouping
//! meets: a sequence, a sequence repeating a value and holding a null, an
//! empty sequence, a map, a missing key, a typed key spelled two ways for one
//! value and once in a way that reads as no value of its type, and tags.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::common::{
    DOCUMENT_PAYLOAD, Scratch, assert_covers_every_driving_shape, document, driving_parts,
    narrowable, reads_of, violation, write_documents,
};
use crate::find::{failure_of, map, rows_of, string};
use norn_store::{
    COUNT_STATEMENTS, ContentModel, CountPlan, CountStatement, Counted, FieldDeclaration,
    FieldOrder, FindStatement, Found, FrontmatterValue, GroupMember, PageRefusal, ReadStatement,
    Snapshot, SnapshotReader, Store, StoredPathOrder, TagFact, TagSource, TypedOrder,
    induced_failure,
};
use norn_testkit::explain::{Access, PlanRow, QueryPlan};
use norn_wire::{
    Column, CountParams, Cursor, CursorKey, Direction, FindParams, GroupEntry, GroupKey, PagedRows,
    Predicate, ResolutionTarget, Sort, SortKey, Tally, Unsatisfied, VaultAddress, VaultName,
};

mod summary;

// ---- fixtures ----

#[test]
fn retained_count_concurrency_and_fallback() {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let params = counting(vec![field("status"), field("n")])
        .with_predicates([Predicate::tag("bulk")])
        .with_limit(3);

    // 1. Source-only first page does not wait for an identical in-flight population.
    {
        let store = Counting::with_bulk("source-only-population", 24);
        let budget = norn_store::ReadBudget::new(norn_store::ReadBudgetPolicy::default());
        let reader = Arc::new(store.store.reader_pool(&budget));
        let take = |need| {
            reader
                .acquire(need, Instant::now() + Duration::from_secs(5))
                .unwrap()
                .unwrap()
                .establish()
                .unwrap()
        };
        let leader = take(norn_store::ReadNeed::SourceAndScratch);
        let unrelated = take(norn_store::ReadNeed::Source);
        let source_only = take(norn_store::ReadNeed::SourceAndOptionalScratch);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (answered_tx, answered_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let request = params.clone();
            let held = scope.spawn(move || {
                induced_failure::before_next_result_population(move || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                });
                leader.count(&request, &declared())
            });
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("population claimed");
            let req = params.clone();
            scope.spawn(move || {
                answered_tx
                    .send(source_only.count(&req, &declared()))
                    .unwrap()
            });
            let independent = answered_rx.recv_timeout(Duration::from_secs(1));
            release_tx.send(()).unwrap();
            held.join().unwrap().unwrap();
            let independent = independent
                .expect("source-only fallback cannot wait for retention")
                .unwrap();
            assert_eq!(independent.tallies.len(), 3);
            assert!(independent.next.unwrap().retained_count_id().is_none());
        });
        drop(unrelated);
    }

    // 2. Fresh count uses source fallback when only one connection is available,
    //    and reclaims idle capacity before falling back.
    {
        let store = Counting::with_bulk("count-budget-fallback", 24);
        let budget = norn_store::ReadBudget::new(norn_store::ReadBudgetPolicy::default());
        let reader = Arc::new(store.store.reader_pool(&budget));
        let held = (0..3)
            .map(|_| {
                reader
                    .acquire(
                        norn_store::ReadNeed::Source,
                        Instant::now() + Duration::from_secs(5),
                    )
                    .unwrap()
                    .unwrap()
                    .establish()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let source = reader
            .acquire(
                norn_store::ReadNeed::SourceAndOptionalScratch,
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap()
            .expect("one source connection is sufficient for a fresh fallback")
            .establish()
            .unwrap();
        let answer = source
            .count(&params, &declared())
            .expect("retention pressure cannot refuse a fresh source page");
        assert_eq!(answer.tallies.len(), 3);
        assert!(answer.next.unwrap().retained_count_id().is_none());
        assert_eq!(budget.census().live_connections, 4);
        drop((source, held));

        // Now all 4 are idle: reclaiming idle capacity retains the count.
        let count = reader
            .acquire(
                norn_store::ReadNeed::SourceAndOptionalScratch,
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap()
            .unwrap()
            .establish()
            .unwrap();
        let retained = count.count(&params, &declared()).unwrap();
        assert!(
            retained.next.unwrap().retained_count_id().is_some(),
            "idle cache pressure does not discard aggregate-once retention"
        );
    }

    // 3. Branches of one retained count read independently, and concurrent
    //    identical first pages share one population.
    {
        let store = Counting::with_bulk("parallel-count-branches", 24);
        let budget = norn_store::ReadBudget::new(norn_store::ReadBudgetPolicy::default());
        let reader = Arc::new(store.store.reader_pool(&budget));
        let take = || {
            reader
                .acquire(
                    norn_store::ReadNeed::SourceAndScratch,
                    Instant::now() + Duration::from_secs(5),
                )
                .unwrap()
                .unwrap()
                .establish()
                .unwrap()
        };
        let one = take();
        let two = take();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first_cursor = std::thread::scope(|scope| {
            let request = params.clone();
            let held = scope.spawn(move || {
                induced_failure::before_next_result_page(move || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                });
                one.count(&request, &declared())
            });
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first population completed");
            let other = two.count(&params, &declared());
            release_tx.send(()).unwrap();
            let held = held.join().unwrap().unwrap();
            let other = other.unwrap();
            assert_eq!(
                held.next.as_ref().unwrap().retained_count_id(),
                other.next.as_ref().unwrap().retained_count_id()
            );
            assert!(
                other.work.tallies_read < 24,
                "a follower must read its page, not aggregate the source again"
            );
            held.next.unwrap()
        });
        drop(two);

        let continuation = params.with_after(first_cursor);
        let one = take();
        let two = take();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let req = continuation.clone();
            let held = scope.spawn(move || {
                induced_failure::before_next_result_page(move || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                });
                one.count(&req, &declared())
            });
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("first page entered");
            let independent = two.count(&continuation, &declared());
            release_tx.send(()).unwrap();
            let held = held.join().unwrap().unwrap();
            let independent =
                independent.expect("another branch must not refuse because the first is reading");
            assert_eq!(held.tallies, independent.tallies);
            assert_eq!(held.snapshot, independent.snapshot);
        });
        assert!(budget.census().peak_connections <= 4);
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // Arrange temporary access loss to private result storage.
fn retained_count_resilience_connection_reuse_and_accounting() {
    use std::time::{Duration, Instant};

    let params = counting(vec![field("status"), field("n")])
        .with_predicates([Predicate::tag("bulk")])
        .with_limit(3);

    // 1. Transient result page failure preserves saved result; burst reuses
    //    connections; idle shrink keeps aggregate-once storage.
    {
        let store = Counting::with_bulk("count-burst-reuse", 24);
        let budget = norn_store::ReadBudget::new(
            norn_store::ReadBudgetPolicy::new(2, Duration::from_secs(5)).unwrap(),
        );
        let reader = Arc::new(store.store.reader_pool(&budget));
        let take = || {
            reader
                .acquire(
                    norn_store::ReadNeed::SourceAndScratch,
                    Instant::now() + Duration::from_secs(5),
                )
                .unwrap()
                .unwrap()
                .establish()
                .unwrap()
        };
        let first = take().count(&params, &declared()).unwrap();
        let id = first.next.unwrap();
        let opened = budget.census().connections_opened;
        assert_eq!(
            opened, 3,
            "one source, one builder, then one sealed result reader"
        );
        for _ in 0..6 {
            let repeated = take().count(&params, &declared()).unwrap();
            assert_eq!(
                repeated.next.as_ref().unwrap().retained_count_id(),
                id.retained_count_id()
            );
            assert!(repeated.work.tallies_read < 24);
        }
        assert_eq!(budget.census().connections_opened, opened);
        budget.trim(Instant::now() + Duration::from_secs(6));
        assert_eq!(budget.census().live_connections, 0);
        let after_idle = take().count(&params, &declared()).unwrap();
        assert_eq!(
            after_idle.next.as_ref().unwrap().retained_count_id(),
            id.retained_count_id()
        );
        assert!(after_idle.work.tallies_read < 24);
        assert_eq!(budget.census().connections_opened, opened + 2);

        let continuation = params.clone().with_after(id);
        induced_failure::fail_next_result_page_as_busy();
        assert!(take().count(&continuation, &declared()).is_err());
        let retried = take()
            .count(&continuation, &declared())
            .expect("retry uses the still-healthy result");
        assert_eq!(retried.tallies.len(), 3);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            budget.trim(Instant::now() + Duration::from_secs(6));
            let source = take();
            let directory = store.store.path().with_extension("count-results");
            let result_path = std::fs::read_dir(&directory)
                .unwrap()
                .next()
                .expect("the retained result exists")
                .unwrap()
                .path();
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::symlink_metadata(&result_path).is_ok() {
                std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            } else {
                let refused = source.count(&continuation, &declared());
                std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
                drop(source);
                assert!(
                    matches!(refused, Err(PageRefusal::CountResultFailed { .. })),
                    "inability to inspect identity is transient: {refused:?}"
                );
                let retried = take()
                    .count(&continuation, &declared())
                    .expect("restoring access preserves the same retained count");
                assert_eq!(retried.tallies.len(), 3);
            }
        }
    }

    // 2. Source snapshot counters vs thread SQL accounting.
    {
        let store = Counting::with_bulk("count-source-vs-thread-account", 24);
        let params = counting(vec![field("status"), field("n")]).with_limit(2);
        let snapshot = store.snapshot();
        let source_before = snapshot.counters().statements_executed();
        let thread_before = SnapshotReader::statements_run_on_this_thread();
        let page = snapshot.count(&params, &declared()).unwrap();
        let source = snapshot.counters().statements_executed() - source_before;
        let all = SnapshotReader::statements_run_on_this_thread() - thread_before;
        assert_eq!(all, page.work.statements);
        assert!(all > source + 24);
        drop(snapshot);
        let snapshot = store.snapshot();
        let source_before = snapshot.counters().statements_executed();
        let thread_before = SnapshotReader::statements_run_on_this_thread();
        let page = snapshot
            .count(&params.with_after(page.next.unwrap()), &declared())
            .unwrap();
        assert_eq!(snapshot.counters().statements_executed(), source_before);
        assert_eq!(page.work.statements, 1);
        assert_eq!(
            SnapshotReader::statements_run_on_this_thread() - thread_before,
            1
        );
    }
}

#[test]
fn retained_count_frozen_view_expiry_and_reuse_lifetime() {
    use std::time::{Duration, Instant};

    // 1. Frozen view survives writes and schema reload.
    {
        let mut store = Counting::with_bulk("count-frozen-view", 24);
        let params = counting(vec![field("status"), field("n")])
            .with_predicates([Predicate::tag("bulk")])
            .with_limit(3);
        let first = store.count(&params);
        let source = first.snapshot.clone();
        let first_cursor = first.next.clone().expect("more groups");
        assert!(first_cursor.retained_count_id().is_some());
        let extra = tagged(
            document("bulk/new.md", "hash-new", "new").with_frontmatter(
                Some(map(vec![
                    ("status", string("filed")),
                    ("n", string("1000")),
                ])),
                &declared(),
            ),
            &["bulk"],
        );
        write_documents(&mut store.store.begin_request(), &[extra]);
        store
            .store
            .begin_request()
            .pin_vault_schema(b"new-schema", "new-schema")
            .expect("reload schema");
        let current_model = ContentModel::under("new-schema")
            .declare("status")
            .declare("n");
        let mut rows = first.tallies;
        let mut next = Some(first_cursor.clone());
        while let Some(cursor) = next {
            let counted = store
                .snapshot()
                .count(&params.clone().with_after(cursor), &current_model)
                .expect("frozen page");
            assert_eq!(counted.snapshot, source);
            assert!(counted.moved.is_empty());
            let report = counted.clone().into_report().2;
            assert_eq!(report.page().expect("a page").counted_at, source);
            rows.extend(counted.tallies);
            next = counted.next;
        }
        let expected = (0..24)
            .map(|at| tally(&[Some("filed"), Some(&at.to_string())], 1))
            .collect::<Vec<_>>();
        assert_eq!(rows, expected);
        let replay = store
            .snapshot()
            .count(&params.clone().with_after(first_cursor), &current_model)
            .expect("replay");
        assert_eq!(replay.tallies, expected[3..6]);
        let current = store
            .snapshot()
            .count(&params.clone().with_limit(1000), &current_model)
            .expect("a new count reads current state");
        assert_eq!(current.tallies.len(), 25);
        assert_ne!(current.snapshot, source);
    }

    // 2. Expiry, request rebinding, and half-lifetime reuse (never renewing deadline).
    {
        let store = Counting::with_bulk("count-expiry", 16);
        let params = counting(vec![field("status"), field("n")])
            .with_predicates([Predicate::tag("bulk")])
            .with_limit(2);
        let now = Instant::now();
        let at = |seconds| {
            store
                .snapshot()
                .count_with_time(&params, &declared(), now + Duration::from_secs(seconds))
                .unwrap()
        };
        let cursor = at(0).next.expect("a continuation");
        let reused = at(299).next.unwrap();
        assert_eq!(reused.retained_count_id(), cursor.retained_count_id());
        let replacement = at(301).next.unwrap();
        assert_ne!(replacement.retained_count_id(), cursor.retained_count_id());

        let resumed = params.clone().with_after(cursor.clone()).with_limit(3);
        let page = store
            .snapshot()
            .count_with_time(&resumed, &declared(), now)
            .expect("changed page size");
        assert_eq!(
            page.tallies,
            (2..5)
                .map(|at| tally(&[Some("filed"), Some(&at.to_string())], 1))
                .collect::<Vec<_>>()
        );
        let late = now + Duration::from_secs(601);
        let changed = resumed
            .clone()
            .with_predicates([Predicate::tag("bulk"), Predicate::equal_to("n", "15")]);
        let changed = store
            .snapshot()
            .count_with_time(&changed, &declared(), late)
            .expect("a new selection uses the tuple position even after expiry");
        assert_eq!(
            changed.tallies,
            vec![tally(&[Some("filed"), Some("15")], 1)]
        );
        assert!(matches!(
            store
                .snapshot()
                .count_with_time(&resumed, &declared(), late),
            Err(PageRefusal::CountCursorExpired)
        ));
        assert!(
            store
                .snapshot()
                .count_with_time(&params.clone().with_after(replacement), &declared(), late)
                .is_ok()
        );
        let fresh = store
            .snapshot()
            .count_with_time(&params, &declared(), late)
            .expect("restart");
        assert_ne!(
            fresh.next.as_ref().unwrap().retained_count_id(),
            cursor.retained_count_id()
        );
    }
}

/// A complete drain must not repeatedly sort the unreturned suffix; a source
/// query per page fails the same linear bar.
#[test]
fn a_two_key_drain_costs_the_tallies_it_returns() {
    let mut readings = Vec::new();
    for shape in ["constant", "null", "balanced", "unique"] {
        for filtered in [false, true] {
            let mut pair = Vec::new();
            for size in [64_usize, 256] {
                let prefixes = size.isqrt();
                let documents = (0..size)
                    .map(|at| {
                        let mut fields = vec![("n", string(&(10_000 + at).to_string()))];
                        let prefix = match shape {
                            "constant" => Some("filed".to_string()),
                            "null" => None,
                            "balanced" => Some(format!("prefix-{:04}", at % prefixes)),
                            "unique" => Some(format!("prefix-{at:04}")),
                            _ => unreachable!(),
                        };
                        if let Some(prefix) = prefix {
                            fields.push(("status", string(&prefix)));
                        }
                        tagged(
                            document(&format!("cost/{at:04}.md"), &format!("hash-{at}"), "body")
                                .with_frontmatter(Some(map(fields)), &declared()),
                            &["cost"],
                        )
                    })
                    .collect();
                let store = Counting::with_documents("two-key-drain-cost", documents);
                let mut params = counting(vec![field("status"), field("n")]).with_limit(8);
                if filtered {
                    params = params.with_predicates([Predicate::tag("cost")]);
                }
                let mut work = norn_store::CountWork::default();
                let mut pages = 0;
                let mut tallies = 0;
                let mut documents_counted = 0;
                loop {
                    let counted = store.count(&params);
                    pages += 1;
                    tallies += counted.tallies.len();
                    documents_counted += counted.tallies.iter().map(|t| t.count).sum::<u64>();
                    work.statements += counted.work.statements;
                    work.tallies_read += counted.work.tallies_read;
                    work.full_scan_steps += counted.work.full_scan_steps;
                    work.sorts += counted.work.sorts;
                    work.vm_steps += counted.work.vm_steps;
                    let Some(next) = counted.next else { break };
                    params = params.with_after(next);
                    assert!(pages <= size, "the drain must terminate");
                }
                assert_eq!(tallies, size + if filtered { 0 } else { 5 });
                assert_eq!(
                    documents_counted,
                    size as u64 + if filtered { 0 } else { 7 }
                );
                pair.push(work.vm_steps);
            }
            readings.push((shape, filtered, pair));
        }
    }
    for (shape, filtered, pair) in readings {
        assert_linear_drain(pair[0], pair[1], &format!("{shape}, filtered={filtered}"));
    }

    // Negative control: source query per page fails the linear bar.
    let pair = [64, 256].map(|size| {
        let store = Counting::with_bulk("count-source-control", size);
        let mut params = counting(vec![field("status"), field("n")])
            .with_predicates([Predicate::tag("bulk")])
            .with_limit(8);
        let mut vm = 0;
        let mut tallies = 0;
        loop {
            let page = store
                .snapshot()
                .count_without_retention(&params, &declared())
                .unwrap();
            vm += page.work.vm_steps;
            tallies += page.tallies.len();
            let Some(next) = page.next else { break };
            params = params.with_after(next);
        }
        assert_eq!(tallies, size);
        vm
    });
    failure_of("repeated source aggregation", || {
        assert_linear_drain(pair[0], pair[1], "source control")
    });
}

/// The fingerprint of the schema the fixture pins.
const COUNT_SCHEMA: &str = "count-schema";

/// An order that reads a raw value as a decimal number: `9`, `09` and `9.0`
/// are one value under it, and `10` stands after `9`.
fn decimal_order() -> TypedOrder {
    TypedOrder::new(|raw| {
        let number: f64 = raw.parse().ok()?;
        if !number.is_finite() {
            return None;
        }
        // Zero has one place whatever its sign.
        let bits = (number + 0.0).to_bits();
        let ordered = if bits >> 63 == 1 {
            !bits
        } else {
            bits | (1 << 63)
        };
        Some(format!("{ordered:016x}"))
    })
}

/// `status` and `aliases` declared as text, `n` declared as a decimal.
fn declared() -> ContentModel {
    ContentModel::under(COUNT_SCHEMA)
        .declare("status")
        .declare("aliases")
        .declare_field("n", FieldDeclaration::number(decimal_order()))
}

fn texts(values: &[&str]) -> FrontmatterValue {
    FrontmatterValue::Sequence(values.iter().map(|value| string(value)).collect())
}

fn tagged(mut facts: norn_store::DocumentFacts, tags: &[&str]) -> norn_store::DocumentFacts {
    facts.tags = tags
        .iter()
        .map(|name| TagFact {
            name: (*name).to_string(),
            source: TagSource::Frontmatter,
            span: None,
        })
        .collect();
    facts
}

/// Seven documents, written under the fixture's schema:
///
/// | path | status | aliases | n | tags |
/// |---|---|---|---|---|
/// | `a.md` | `open` | `[x, y]` | `9` | `draft`, `idea` |
/// | `b.md` | `open` | `[y]` | `9.0` | `draft` |
/// | `c.md` | `closed` | `[]` | `10` | |
/// | `d.md` | | `{k: v}` | `[3, nine]` | `idea` |
/// | `e.md` | `closed` | | `nine` | |
/// | `f.md` | `open` | `[x, x, null]` | `[9, 09]` | `draft`, `draft` |
/// | `g.md` | no frontmatter | | | |
fn seed(store: &mut Store) {
    store
        .begin_request()
        .pin_vault_schema(COUNT_SCHEMA.as_bytes(), COUNT_SCHEMA)
        .expect("pinning the fixture's schema");
    let declared = declared();
    let fields = |at: &str, entries: Vec<(&str, FrontmatterValue)>| {
        document(at, &format!("hash-{at}"), "a body\n")
            .with_frontmatter(Some(map(entries)), &declared)
    };
    write_documents(
        &mut store.begin_request(),
        &[
            tagged(
                fields(
                    "a.md",
                    vec![
                        ("status", string("open")),
                        ("aliases", texts(&["x", "y"])),
                        ("n", string("9")),
                    ],
                ),
                &["draft", "idea"],
            ),
            tagged(
                fields(
                    "b.md",
                    vec![
                        ("status", string("open")),
                        ("aliases", texts(&["y"])),
                        ("n", string("9.0")),
                    ],
                ),
                &["draft"],
            ),
            fields(
                "c.md",
                vec![
                    ("status", string("closed")),
                    ("aliases", texts(&[])),
                    ("n", string("10")),
                ],
            ),
            tagged(
                fields(
                    "d.md",
                    vec![
                        ("aliases", map(vec![("k", string("v"))])),
                        ("n", texts(&["3", "nine"])),
                    ],
                ),
                &["idea"],
            ),
            fields(
                "e.md",
                vec![("status", string("closed")), ("n", string("nine"))],
            ),
            tagged(
                fields(
                    "f.md",
                    vec![
                        ("status", string("open")),
                        (
                            "aliases",
                            FrontmatterValue::Sequence(vec![
                                string("x"),
                                string("x"),
                                FrontmatterValue::Null,
                            ]),
                        ),
                        ("n", texts(&["9", "09"])),
                    ],
                ),
                &["draft", "draft"],
            ),
            document("g.md", "hash-g.md", "a body\n"),
        ],
    );
}

/// Three documents beside the fixture holding the empty text, which is the
/// value that sorts first:
///
/// | path | status | aliases |
/// |---|---|---|
/// | `h.md` | | `[x, x, ""]` |
/// | `i.md` | `""` | `[""]` |
/// | `j.md` | `""` | `[x]` |
fn blanks() -> Vec<norn_store::DocumentFacts> {
    let fields = |at: &str, entries: Vec<(&str, FrontmatterValue)>| {
        document(at, &format!("hash-{at}"), "a body\n")
            .with_frontmatter(Some(map(entries)), &declared())
    };
    vec![
        fields("h.md", vec![("aliases", texts(&["x", "x", ""]))]),
        fields(
            "i.md",
            vec![("status", string("")), ("aliases", texts(&[""]))],
        ),
        fields(
            "j.md",
            vec![("status", string("")), ("aliases", texts(&["x"]))],
        ),
    ]
}

/// A seeded store and the read handle its snapshots are established on.
pub(crate) struct Counting {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

impl Counting {
    fn new(label: &str) -> Self {
        Self::with_bulk(label, 0)
    }

    /// The fixture and `bulk` more documents under `bulk/`, each with the
    /// `status` `filed`, its own `n` and alias, and the tag `bulk`: enough
    /// rows that a count whose work grows with the vault reads many times
    /// more of them.
    fn with_bulk(label: &str, bulk: usize) -> Self {
        Self::with_bulk_bodies(label, bulk, "a body\n")
    }

    /// [`Counting::with_bulk`], each bulk document's body `body`.
    fn with_bulk_bodies(label: &str, bulk: usize, body: &str) -> Self {
        Self::with_bulk_bodies_under(label, bulk, body, StoredPathOrder::Sensitive)
    }

    /// [`Counting::with_bulk_bodies`] in a store over a root proven to have
    /// `order`'s case behaviour.
    fn with_bulk_bodies_under(
        label: &str,
        bulk: usize,
        body: &str,
        order: StoredPathOrder,
    ) -> Self {
        let documents: Vec<_> = (0..bulk)
            .map(|at| {
                tagged(
                    document(
                        &format!("bulk/{at:04}.md"),
                        &format!("hash-bulk-{at}"),
                        body,
                    )
                    .with_frontmatter(
                        Some(map(vec![
                            ("status", string("filed")),
                            ("n", string(&at.to_string())),
                            ("aliases", texts(&[&format!("b{at}")])),
                        ])),
                        &declared(),
                    ),
                    &["bulk"],
                )
            })
            .collect();
        Self::with_documents_under(label, documents, order)
    }

    /// The fixture and `documents` beside it.
    fn with_documents(label: &str, documents: Vec<norn_store::DocumentFacts>) -> Self {
        Self::with_documents_under(label, documents, StoredPathOrder::Sensitive)
    }

    /// The fixture in a store over a root proven to have `order`'s case
    /// behaviour, which every snapshot of it reads under.
    fn under(label: &str, order: StoredPathOrder) -> Self {
        Self::with_documents_under(label, Vec::new(), order)
    }

    fn with_documents_under(
        label: &str,
        documents: Vec<norn_store::DocumentFacts>,
        order: StoredPathOrder,
    ) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open_under(order);
        seed(&mut store);
        if !documents.is_empty() {
            write_documents(&mut store.begin_request(), &documents);
        }
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Counting {
            _scratch: scratch,
            store,
            reader,
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    fn count(&self, params: &CountParams) -> Counted {
        self.snapshot()
            .count(params, &declared())
            .unwrap_or_else(|refusal| panic!("a count of {params:?}: {refusal}"))
    }

    fn find(&self, params: &FindParams) -> Found {
        self.snapshot()
            .find(params, &declared())
            .unwrap_or_else(|refusal| panic!("a find of {params:?}: {refusal}"))
    }
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

fn counting(by: Vec<GroupKey>) -> CountParams {
    CountParams::new(vault()).with_by(by)
}

fn field(key: &str) -> GroupKey {
    GroupKey::field(key)
}

/// A member as the fixture's tables spell it: a value, or `None` for missing.
fn entry(member: Option<&str>) -> GroupEntry {
    member.map_or_else(GroupEntry::missing, GroupEntry::value)
}

/// The member holding a key with nothing to group by.
const UNUSABLE: GroupEntry = GroupEntry::no_usable_value();

/// A tally of values and missing members.
fn tally(group: &[Option<&str>], count: u64) -> Tally {
    Tally::new(group.iter().copied().map(entry), count)
}

// ---- what a tally counts ----

/// Unknown content belongs to no field or tag group, a special one included.
/// Names-only documents still contribute to totals and path-only matches.
#[test]
fn broken_content_is_excluded_from_groups_but_its_name_still_counts() {
    use norn_store::{Change, DerivedFinding, IncrementProvenance};
    use norn_wire::FindingKind;

    let scratch = Scratch::new("count-broken-content");
    let mut store = scratch.open();
    store
        .begin_request()
        .pin_vault_schema(COUNT_SCHEMA.as_bytes(), COUNT_SCHEMA)
        .unwrap();
    let declared = declared();
    let positive = |at| {
        tagged(
            document(at, "hash", "body\n").with_frontmatter(
                Some(map(vec![("status", string("open")), ("n", string("9"))])),
                &declared,
            ),
            &["draft"],
        )
    };
    write_documents(
        &mut store.begin_request(),
        &[
            positive("scope/broken.md"),
            positive("scope/positive.md"),
            document("scope/missing.md", "hash", "body\n")
                .with_frontmatter(Some(map(vec![("n", string("9"))])), &declared),
            tagged(
                document("scope/unusable.md", "hash", "body\n").with_frontmatter(
                    Some(map(vec![("status", texts(&[])), ("n", string("9"))])),
                    &declared,
                ),
                &["held"],
            ),
        ],
    );
    let mut finding = crate::common::unread_block("scope/broken.md");
    finding.kind = FindingKind::UnreadableDocument;
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Unreadable {
                path: crate::common::path("scope/broken.md"),
            }],
            &[DerivedFinding {
                facts: finding,
                replaces: None,
                bytes_hash: None,
            }],
            &declared,
        )
        .unwrap();
    let reader = Arc::new(store.open_reader().reader.unwrap());
    let snapshot = reader.try_take().unwrap().establish().unwrap();

    for predicates in [Vec::new(), vec![Predicate::path("scope/**")]] {
        let count = |by| {
            snapshot
                .count(&counting(by).with_predicates(predicates.clone()), &declared)
                .unwrap()
                .tallies
        };
        assert_eq!(count(Vec::new()), vec![tally(&[], 4)]);
        for (key, groups) in [
            (
                field("status"),
                [entry(None), UNUSABLE, entry(Some("open"))],
            ),
            (
                GroupKey::tag(),
                [entry(None), entry(Some("draft")), entry(Some("held"))],
            ),
        ] {
            let nine = || entry(Some("9"));
            assert_eq!(
                count(vec![key.clone()]),
                groups.clone().map(|group| Tally::new([group], 1)),
                "{key:?} under {predicates:?}"
            );
            assert_eq!(
                count(vec![key.clone(), field("n")]),
                groups.clone().map(|group| Tally::new([group, nine()], 1)),
                "leading {key:?} under {predicates:?}"
            );
            assert_eq!(
                count(vec![field("n"), key.clone()]),
                groups.map(|group| Tally::new([nine(), group], 1)),
                "trailing {key:?} under {predicates:?}"
            );
        }
    }
    assert_eq!(
        snapshot
            .count(
                &counting(Vec::new()).with_predicates([Predicate::path("scope/broken.md")]),
                &declared,
            )
            .unwrap()
            .tallies,
        vec![tally(&[], 1)]
    );
}

/// Grouping semantics over one shared fixture: set-valued fields, typed
/// equality under least raw spelling, tags and cross-products, ungrouped
/// totals, zero-document group omission, root path case order, and null-led
/// deduplication.
#[test]
fn grouping_semantics_set_typed_tags_empty_and_null_dedup() {
    let counting_store = Counting::new("count-grouping-semantics");

    // Set-valued field.
    let counted = counting_store.count(&counting(vec![field("aliases")]));
    assert_eq!(
        counted.tallies,
        vec![
            tally(&[None], 2),
            Tally::new([UNUSABLE], 2),
            tally(&[Some("x")], 2),
            tally(&[Some("y")], 2),
        ]
    );
    assert_eq!(counted.next, None);
    assert!(counted.unsatisfied.is_empty());

    // Typed key groups by typed equality under least raw spelling.
    let typed = counting_store.count(&counting(vec![field("n")]));
    assert_eq!(
        typed.tallies,
        vec![
            tally(&[None], 1),
            Tally::new([UNUSABLE], 1),
            tally(&[Some("3")], 1),
            tally(&[Some("09")], 3),
            tally(&[Some("10")], 1),
        ]
    );
    assert!(typed.snapshot.schema_fingerprint.is_some());
    let crossed = counting_store.count(&counting(vec![field("n"), GroupKey::tag()]));
    assert!(
        crossed
            .tallies
            .contains(&tally(&[Some("09"), Some("draft")], 3))
            && crossed
                .tallies
                .contains(&tally(&[Some("9"), Some("idea")], 1))
    );

    // Tags and cross-product.
    assert_eq!(
        counting_store
            .count(&counting(vec![GroupKey::tag()]))
            .tallies,
        vec![
            tally(&[None], 3),
            tally(&[Some("draft")], 3),
            tally(&[Some("idea")], 2),
        ]
    );
    assert_eq!(
        counting_store
            .count(&counting(vec![field("aliases"), GroupKey::tag()]))
            .tallies,
        vec![
            tally(&[None, None], 2),
            Tally::new([UNUSABLE, entry(None)], 1),
            Tally::new([UNUSABLE, entry(Some("idea"))], 1),
            tally(&[Some("x"), Some("draft")], 2),
            tally(&[Some("x"), Some("idea")], 1),
            tally(&[Some("y"), Some("draft")], 2),
            tally(&[Some("y"), Some("idea")], 1),
        ]
    );

    // Empty grouping (ungrouped total) and zero-document group omission.
    assert_eq!(
        counting_store.count(&counting(Vec::new())).tallies,
        vec![tally(&[], 7)]
    );
    assert_eq!(
        counting_store
            .count(&counting(Vec::new()).with_predicates([Predicate::equal_to("status", "open")]))
            .tallies,
        vec![tally(&[], 3)]
    );
    assert_eq!(
        counting_store
            .count(&counting(vec![field("n")]).with_predicates([Predicate::tag("draft")]))
            .tallies,
        vec![tally(&[Some("09")], 3)]
    );

    // Path part respects root case order.
    let folding = Counting::under(
        "count-path-case-folded",
        StoredPathOrder::AsciiCaseInsensitive,
    );
    let tallies = |store: &Counting, glob: &str| {
        store
            .count(&counting(vec![field("status")]).with_predicates([Predicate::path(glob)]))
            .tallies
    };
    let nothing = tallies(&counting_store, "absent.md");
    for (upper, lower) in [("*.MD", "*.md"), ("A.MD", "a.md")] {
        let bytewise = tallies(&counting_store, lower);
        assert_ne!(bytewise, nothing);
        assert_eq!(tallies(&folding, upper), bytewise);
        assert_eq!(tallies(&counting_store, upper), nothing);
    }

    // Repeated value stands once in a null-led tally.
    let blank_store = Counting::with_documents("count-null-repeat", blanks());
    assert_eq!(
        blank_store
            .count(&counting(vec![field("status"), field("aliases")]))
            .tallies,
        vec![
            tally(&[None, None], 1),
            Tally::new([entry(None), UNUSABLE], 1),
            tally(&[None, Some("")], 1),
            tally(&[None, Some("x")], 1),
            tally(&[Some(""), Some("")], 1),
            tally(&[Some(""), Some("x")], 1),
            tally(&[Some("closed"), None], 1),
            Tally::new([entry(Some("closed")), UNUSABLE], 1),
            tally(&[Some("open"), Some("x")], 2),
            tally(&[Some("open"), Some("y")], 2),
        ]
    );
}

fn spelled_tags() -> Vec<norn_store::DocumentFacts> {
    [
        ("tags/a.md", &["work", "WORK"][..]),
        ("Tags/b.md", &["WORK"]),
        ("tags/c.md", &["Work"]),
        ("tags/d.md", &["Über"]),
        ("tags/e.md", &["über"]),
        ("tags/f.md", &["café"]),
        ("tags/g.md", &["cafe"]),
        ("tags/h.md", &["Area/Work"]),
    ]
    .into_iter()
    .map(|(at, tags)| {
        let mut facts = document(at, &format!("hash-{at}"), "a body\n");
        facts.tags = tags
            .iter()
            .map(|name| TagFact {
                name: (*name).to_string(),
                source: TagSource::Body,
                span: None,
            })
            .collect();
        facts
    })
    .collect()
}

fn work_labels(label: &str, documents: Vec<norn_store::DocumentFacts>) -> [Vec<Tally>; 2] {
    let counting_store = Counting::with_documents(label, documents);
    let by_tag = counting(vec![GroupKey::tag()]).with_limit(100);
    let work = |tallies: Vec<Tally>| -> Vec<Tally> {
        tallies
            .into_iter()
            .filter(|tally| {
                tally.group[0]
                    .as_value()
                    .is_some_and(|name| name.eq_ignore_ascii_case("work"))
            })
            .collect()
    };
    [
        work(counting_store.count(&by_tag).tallies),
        work(
            counting_store
                .count(&by_tag.with_predicates([Predicate::tag("work")]))
                .tallies,
        ),
    ]
}

/// Tag folding in filters and groupings, first-occurrence labels, numeric
/// ordinal ordering, and prefix-path ordering.
#[test]
fn tag_folding_and_first_occurrence_label_ordering() {
    let counting_store = Counting::with_documents("count-tag-fold", spelled_tags());
    let found = |name: &str| {
        counting_store
            .find(
                &FindParams::new(vault())
                    .with_predicates([Predicate::tag(name)])
                    .with_limit(100),
            )
            .rows
            .iter()
            .map(|row| row.path.as_str().to_string())
            .collect::<Vec<String>>()
    };
    let counted = |name: &str| {
        counting_store
            .count(&counting(Vec::new()).with_predicates([Predicate::tag(name)]))
            .tallies
    };
    for spelling in ["work", "WORK", "Work", "wORK"] {
        assert_eq!(found(spelling), ["tags/a.md", "Tags/b.md", "tags/c.md"]);
        assert_eq!(counted(spelling), vec![tally(&[], 3)]);
    }
    for spelling in ["über", "Über", "ÜBER"] {
        assert_eq!(found(spelling), ["tags/d.md", "tags/e.md"]);
    }
    assert_eq!(found("café"), ["tags/f.md"]);
    assert_eq!(found("CAFÉ"), ["tags/f.md"]);
    assert_eq!(found("cafe"), ["tags/g.md"]);
    assert_eq!(found("AREA/work"), ["tags/h.md"]);
    // A parent finds the tag nested under it, and the complete name does not.
    assert_eq!(found("area"), ["tags/h.md"]);
    let exact = |name: &str| {
        counting_store
            .count(&counting(Vec::new()).with_predicates([Predicate::tag_exact(name)]))
            .tallies
    };
    assert_eq!(exact("area"), vec![tally(&[], 0)]);
    assert_eq!(exact("AREA/work"), vec![tally(&[], 1)]);

    let by_tag = counting(vec![GroupKey::tag()]).with_limit(100);
    assert_eq!(
        counting_store.count(&by_tag).tallies,
        vec![
            tally(&[None], 3),
            tally(&[Some("Area/Work")], 1),
            tally(&[Some("cafe")], 1),
            tally(&[Some("café")], 1),
            tally(&[Some("draft")], 3),
            tally(&[Some("idea")], 2),
            tally(&[Some("work")], 3),
            tally(&[Some("Über")], 2),
        ]
    );
    assert_eq!(
        counting_store
            .count(
                &by_tag
                    .clone()
                    .with_predicates([Predicate::path("tags/c.md")])
            )
            .tallies,
        vec![tally(&[Some("Work")], 1)]
    );
    assert_eq!(
        counting_store
            .count(&counting_store.resumed(&by_tag, &[Some("WORK")]))
            .tallies,
        vec![tally(&[Some("Über")], 2)]
    );

    // Numeric position ordering (2 before 10).
    let mut names: Vec<String> = (0..11).map(|at| format!("filler-{at}")).collect();
    names[2] = "Work".to_string();
    names[10] = "WORK".to_string();
    let names_ref: Vec<&str> = names.iter().map(String::as_str).collect();
    for tallies in work_labels(
        "count-tag-label-ordinal",
        vec![tagged(
            document("pre/x.md", "hash-pre/x.md", "a body\n"),
            &names_ref,
        )],
    ) {
        assert_eq!(tallies, vec![tally(&[Some("Work")], 1)]);
    }

    // Prefix path orders before longer path.
    for tallies in work_labels(
        "count-tag-label-prefix",
        vec![
            tagged(document("pre/x.md", "hash-pre/x.md", "a body\n"), &["Work"]),
            tagged(
                document("pre/x.md0.md", "hash-pre/x.md0.md", "a body\n"),
                &["WORK"],
            ),
        ],
    ) {
        assert_eq!(tallies, vec![tally(&[Some("Work")], 2)]);
    }
}

// ---- agreement with find ----

/// The paths a find of `predicates` answers, drained in one page.
fn found_paths(counting_store: &Counting, predicates: Vec<Predicate>) -> BTreeSet<String> {
    let found = counting_store.find(
        &FindParams::new(vault())
            .with_predicates(predicates)
            .with_limit(1000),
    );
    assert_eq!(found.next, None, "the fixture fits one page");
    found
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

/// The find part that holds a document in group `label` of `key`.
fn member_part(key: &GroupKey, label: &str) -> Predicate {
    match key {
        GroupKey::Field { key, .. } => Predicate::equal_to(key.clone(), label),
        GroupKey::Tag { .. } => Predicate::tag(label),
        _ => panic!("a group key this suite does not know: {key:?}"),
    }
}

/// **Every tally agrees with a find.** For each tally a count returns, the
/// documents a find with the count's predicates and one part per member —
/// `eq key:<label>` for a field, `tag:<label>` for a tag — holds number exactly
/// the tally's count.
///
/// **A special member has its find too.** A field's missing member is the one
/// part `missing key`. Its member with no usable value is `has key` less every
/// document a find of the key's labels holds, the labels being every one the
/// count returned for the key, since a document carrying a value is counted in
/// that value's group. A tag has no presence part, so its missing member is
/// the documents of the other members' find less those of the tag's labels.
#[test]
fn every_tally_agrees_with_a_find_of_its_members() {
    let counting_store = Counting::new("count-agreement");
    let groupings = [
        vec![field("aliases")],
        vec![field("n")],
        vec![GroupKey::tag()],
        vec![field("status")],
        vec![field("aliases"), GroupKey::tag()],
        vec![field("n"), field("aliases"), GroupKey::tag()],
        vec![GroupKey::tag(), field("n")],
    ];
    let conjunctions = [
        Vec::new(),
        vec![Predicate::equal_to("status", "open")],
        vec![Predicate::tag("draft")],
        vec![Predicate::missing("status")],
        vec![Predicate::missing("aliases")],
        vec![Predicate::not_equal_to("status", "closed")],
    ];
    for predicates in &conjunctions {
        for by in &groupings {
            let counted = counting_store.count(
                &counting(by.clone())
                    .with_predicates(predicates.clone())
                    .with_limit(1000),
            );
            assert_eq!(counted.next, None, "the fixture fits one page");
            assert!(
                !counted.tallies.is_empty(),
                "every conjunction here matches some document: {by:?} under {predicates:?}"
            );
            let mut labels: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
            for tally in &counted.tallies {
                for (at, member) in tally.group.iter().enumerate() {
                    if let Some(label) = member.as_value() {
                        labels.entry(at).or_default().insert(label.to_string());
                    }
                }
            }
            for tally in &counted.tallies {
                let mut parts = predicates.clone();
                for (key, member) in by.iter().zip(&tally.group) {
                    match (key, member) {
                        (_, GroupEntry::Value { value, .. }) => {
                            parts.push(member_part(key, value));
                        }
                        (GroupKey::Field { key, .. }, GroupEntry::Missing {}) => {
                            parts.push(Predicate::missing(key));
                        }
                        (GroupKey::Field { key, .. }, GroupEntry::NoUsableValue {}) => {
                            parts.push(Predicate::has(key));
                        }
                        (GroupKey::Tag { .. }, GroupEntry::Missing {}) => {}
                        _ => panic!("{key:?} has no group {member:?}"),
                    }
                }
                let mut held = found_paths(&counting_store, parts.clone());
                for (at, (key, member)) in by.iter().zip(&tally.group).enumerate() {
                    let whole = matches!(
                        (key, member),
                        (_, GroupEntry::Value { .. })
                            | (GroupKey::Field { .. }, GroupEntry::Missing {})
                    );
                    if whole {
                        continue;
                    }
                    for label in labels.get(&at).into_iter().flatten() {
                        let mut valued = parts.clone();
                        valued.push(member_part(key, label));
                        for path in found_paths(&counting_store, valued) {
                            held.remove(&path);
                        }
                    }
                }
                assert_eq!(
                    held.len() as u64,
                    tally.count,
                    "{tally:?} of {by:?} under {predicates:?} disagrees with a find, which \
                     holds {held:?}"
                );
            }
        }
    }
}

// ---- the page ----

/// Every tally of `params`, drained a page of `limit` at a time.
fn drained(counting_store: &Counting, params: &CountParams, limit: u32) -> Vec<Tally> {
    let mut tallies = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let mut page = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            page = page.with_after(cursor);
        }
        let counted = counting_store.count(&page);
        assert!(
            counted.tallies.len() <= limit as usize,
            "a page held more than its bound"
        );
        tallies.extend(counted.tallies);
        match counted.next {
            Some(next) => after = Some(next),
            None => return tallies,
        }
        assert!(tallies.len() < 100, "the drain does not end");
    }
}

/// Paged drains agree with whole results across groupings, null vs empty text,
/// ungrouped continuations, and retained tuple byte ordering (null/empty/NUL/UTF-8).
#[test]
fn paged_drains_match_whole_results_across_null_empty_and_ungrouped() {
    let counting_store = Counting::new("count-drain");
    let groupings = [
        vec![field("aliases")],
        vec![field("n")],
        vec![GroupKey::tag()],
        vec![field("aliases"), GroupKey::tag()],
        vec![field("n"), GroupKey::tag(), field("aliases")],
    ];
    for predicates in [Vec::new(), vec![Predicate::tag("draft")]] {
        for by in &groupings {
            let params = counting(by.clone()).with_predicates(predicates.clone());
            let whole = counting_store
                .count(&params.clone().with_limit(1000))
                .tallies;
            for limit in [1, 2, 3] {
                assert_eq!(
                    drained(&counting_store, &params, limit),
                    whole,
                    "{by:?} under {predicates:?} drained {limit} at a time"
                );
            }
        }
    }
    let first = counting_store.count(&counting(vec![field("n")]).with_limit(3));
    assert_eq!(
        first.next.as_ref().map(Cursor::key),
        Some(&CursorKey::tally([field("n")], [GroupEntry::value("3")]))
    );

    // Ungrouped continuation answers empty.
    for predicates in [Vec::new(), vec![Predicate::path("")]] {
        let params = counting(Vec::new()).with_predicates(predicates.clone());
        let counted = counting_store.count(&counting_store.resumed(&params, &[]));
        assert_eq!(counted.tallies, Vec::new());
        assert_eq!(counted.next, None);
    }

    // Null vs empty text resumption.
    let blank_store = Counting::with_documents("count-drain-blank", blanks());
    for by in [
        vec![field("status")],
        vec![field("status"), field("aliases")],
    ] {
        let params = counting(by.clone());
        let whole = blank_store.count(&params.clone().with_limit(1000)).tallies;
        assert!(
            whole
                .iter()
                .any(|tally| tally.group[0] == GroupEntry::missing())
                && whole
                    .iter()
                    .any(|tally| tally.group[0].as_value() == Some(""))
        );
        for limit in [1, 2, 3] {
            assert_eq!(drained(&blank_store, &params, limit), whole);
        }
    }

    // Retained tuple byte order: null, empty, NUL, UTF-8.
    let labels = [
        None,
        Some(""),
        Some("\0"),
        Some("a"),
        Some("a\0"),
        Some("a\0z"),
        Some("aé"),
        Some("é"),
        Some("😀"),
    ];
    let documents = labels
        .iter()
        .enumerate()
        .flat_map(|(at, label)| {
            ["", "\0", "z", "é"]
                .into_iter()
                .enumerate()
                .map(move |(bt, tail)| {
                    let mut entries = vec![("aliases", string(tail))];
                    if let Some(label) = label {
                        entries.push(("status", string(label)));
                    }
                    tagged(
                        document(
                            &format!("tuple/{at}-{bt}.md"),
                            &format!("tuple-{at}-{bt}"),
                            "body",
                        )
                        .with_frontmatter(Some(map(entries)), &declared()),
                        &["tuple"],
                    )
                })
        })
        .collect();
    let tuple_store = Counting::with_documents("count-tuple-bytes", documents);
    let mut params = counting(vec![field("status"), field("aliases")])
        .with_predicates([Predicate::tag("tuple")])
        .with_limit(1);
    let mut rows = Vec::new();
    loop {
        let page = tuple_store.count(&params);
        rows.extend(page.tallies);
        let Some(next) = page.next else { break };
        params = params.with_after(next);
    }
    let expected = labels
        .into_iter()
        .flat_map(|label| ["", "\0", "z", "é"].map(|tail| tally(&[label, Some(tail)], 1)))
        .collect::<Vec<_>>();
    assert_eq!(rows, expected);
}

/// One document of [`mixed_corpus`]: its path, what it holds under each key,
/// and its tag.
struct Held {
    path: String,
    status: Option<FrontmatterValue>,
    n: Option<FrontmatterValue>,
    tag: Option<&'static str>,
}

impl Held {
    fn facts(&self, declared: &ContentModel) -> norn_store::DocumentFacts {
        let mut fields = Vec::new();
        for (key, value) in [("status", &self.status), ("n", &self.n)] {
            if let Some(value) = value {
                fields.push((key, value.clone()));
            }
        }
        tagged(
            document(&self.path, &format!("hash-{}", self.path), "body\n")
                .with_frontmatter(Some(map(fields)), declared),
            self.tag.as_slice(),
        )
    }

    /// The groups the document stands in under `key`, as `(place, sort key,
    /// raw text)`: read off the frontmatter value itself, by the rules the
    /// count states and none of its code.
    fn groups(&self, key: &GroupKey) -> BTreeSet<(u8, String, String)> {
        let special = |place| BTreeSet::from([(place, String::new(), String::new())]);
        let (held, typed) = match key {
            GroupKey::Tag { .. } => {
                return self.tag.map_or_else(
                    || special(0),
                    |tag| BTreeSet::from([(2, tag.to_string(), tag.to_string())]),
                );
            }
            GroupKey::Field { key, .. } if key == "n" => (&self.n, true),
            _ => (&self.status, false),
        };
        let items = match held {
            None | Some(FrontmatterValue::Null) => return special(0),
            // The projection has no spelling for one and writes null.
            Some(FrontmatterValue::Float(number)) if !number.is_finite() => return special(0),
            Some(FrontmatterValue::Sequence(items)) => items.clone(),
            Some(value) => vec![value.clone()],
        };
        let values: BTreeSet<_> = items
            .iter()
            .filter_map(|item| match item {
                FrontmatterValue::String(text) => Some(text.clone()),
                FrontmatterValue::Int(number) => Some(number.to_string()),
                FrontmatterValue::Bool(flag) => Some(flag.to_string()),
                _ => None,
            })
            .filter_map(|raw| {
                let sort = if typed {
                    decimal_order().sort_key(&raw)?
                } else {
                    raw.clone()
                };
                Some((2, sort, raw))
            })
            .collect();
        if values.is_empty() {
            special(1)
        } else {
            values
        }
    }
}

/// Documents pairing every shape a raw key holds with every shape a typed key
/// does, some tagged. The texts that spell a special group's name, or the
/// integer one is stored as, stand beside the special groups themselves.
fn mixed_corpus() -> Vec<Held> {
    use FrontmatterValue::{Bool, Float, Int, Null, Sequence};
    let statuses = [
        None,
        Some(Null),
        Some(Float(f64::NAN)),
        Some(Sequence(vec![Float(f64::INFINITY)])),
        Some(Sequence(Vec::new())),
        Some(map(Vec::new())),
        Some(map(vec![("k", string("v"))])),
        Some(Sequence(vec![Null, Null])),
        Some(Sequence(vec![Sequence(vec![string("deep")]), Null])),
        Some(Sequence(vec![map(Vec::new())])),
        Some(string("")),
        Some(string("null")),
        Some(string("(missing)")),
        Some(string("(no usable value)")),
        Some(Sequence(vec![Null, string("draft"), string("draft")])),
        Some(texts(&["draft", "", "-1"])),
        Some(Int(0)),
        Some(Int(1)),
        Some(Bool(false)),
    ];
    let numbers = [
        None,
        Some(Null),
        Some(Float(f64::NEG_INFINITY)),
        Some(string("nine")),
        Some(Sequence(Vec::new())),
        Some(Sequence(vec![string("nine"), Null])),
        Some(string("9")),
        Some(string("9.0")),
        Some(Sequence(vec![string("nine"), Int(9), string("10")])),
        Some(Int(0)),
    ];
    // The two lengths share no factor, so stepping both meets every pair.
    (0..statuses.len() * numbers.len())
        .map(|at| Held {
            path: format!("mixed/{at:03}.md"),
            status: statuses[at % statuses.len()].clone(),
            n: numbers[at % numbers.len()].clone(),
            tag: [None, Some("idea"), None, Some("work")][at % 4],
        })
        .collect()
}

/// Every tally of `corpus` grouped by `by`, in order, computed from the
/// documents' own frontmatter.
fn oracle(corpus: &[Held], by: &[GroupKey]) -> Vec<Tally> {
    type Place = Vec<(u8, String)>;
    let mut groups: BTreeMap<Place, (BTreeSet<&str>, Vec<String>)> = BTreeMap::new();
    for held in corpus {
        let mut tuples: Vec<Vec<(u8, String, String)>> = vec![Vec::new()];
        for key in by {
            let members = held.groups(key);
            tuples = tuples
                .iter()
                .flat_map(|tuple| {
                    members.iter().map(|member| {
                        let mut tuple = tuple.clone();
                        tuple.push(member.clone());
                        tuple
                    })
                })
                .collect();
        }
        for tuple in tuples {
            let (place, labels): (Place, Vec<String>) = tuple
                .into_iter()
                .map(|(place, sort, raw)| ((place, sort), raw))
                .unzip();
            let (documents, least) = groups
                .entry(place)
                .or_insert_with(|| (BTreeSet::new(), labels.clone()));
            documents.insert(&held.path);
            for (least, label) in least.iter_mut().zip(labels) {
                if label < *least {
                    *least = label;
                }
            }
        }
    }
    groups
        .into_iter()
        .map(|(place, (documents, labels))| {
            let group = place
                .iter()
                .zip(labels)
                .map(|((place, _), label)| match place {
                    0 => GroupEntry::missing(),
                    1 => GroupEntry::no_usable_value(),
                    _ => GroupEntry::value(label),
                });
            Tally::new(group, documents.len() as u64)
        })
        .collect()
}

fn mixed_store(label: &str, corpus: &[Held]) -> Counting {
    let documents = corpus.iter().map(|held| held.facts(&declared())).collect();
    Counting::with_documents(label, documents)
}

/// Every page of `params` through the source fallback, `limit` tallies each.
fn drained_from_source(store: &Counting, params: &CountParams, limit: u32) -> Vec<Tally> {
    let mut page = params.clone().with_limit(limit);
    let mut rows = Vec::new();
    loop {
        let counted = store
            .snapshot()
            .count_without_retention(&page, &declared())
            .expect("a source page");
        rows.extend(counted.tallies);
        let Some(next) = counted.next else {
            return rows;
        };
        assert_eq!(next.retained_count_id(), None);
        page = page.with_after(next);
    }
}

/// **Each group stands once across the pages, in one order, however the pages
/// are read.** Groupings of one, two and three keys mixing missing, no usable
/// value and values, narrowed and whole, equal an oracle read off the
/// frontmatter: whole, at one and two tallies a page, at a page the tallies
/// fill exactly and one they do not, through retained results and through the
/// source alone.
#[test]
fn special_groups_page_once_in_order_and_match_an_oracle() {
    let corpus = mixed_corpus();
    let store = mixed_store("count-special-groups", &corpus);
    let mixed = Predicate::path("mixed/**");
    let tagged_work = [mixed.clone(), Predicate::tag("work")];
    let work: Vec<Held> = mixed_corpus()
        .into_iter()
        .filter(|held| held.tag == Some("work"))
        .collect();
    for by in [
        vec![field("status")],
        vec![field("n")],
        vec![GroupKey::tag()],
        vec![field("status"), field("n")],
        vec![field("n"), field("status")],
        vec![GroupKey::tag(), field("status")],
        vec![field("status"), GroupKey::tag()],
        vec![GroupKey::tag(), field("n"), field("status")],
    ] {
        for (corpus, predicates) in [
            (&corpus, vec![mixed.clone()]),
            (&work, tagged_work.to_vec()),
        ] {
            let params = counting(by.clone()).with_predicates(predicates);
            let expected = oracle(corpus, &by);
            let every = u32::try_from(expected.len()).expect("a small oracle");
            assert_eq!(
                store.count(&params.clone().with_limit(1000)).tallies,
                expected,
                "{by:?} whole"
            );
            // A page a divisor of the tallies fills exactly, last page too.
            let exact = (2..every).find(|size| every % size == 0).unwrap_or(every);
            for limit in [1, 2, exact, every, every + 1] {
                let mut page = params.clone().with_limit(limit);
                let mut rows = Vec::new();
                loop {
                    let counted = store.count(&page);
                    rows.extend(counted.tallies);
                    let Some(next) = counted.next else { break };
                    assert_eq!(next.retained_count_id().is_some(), by.len() > 1);
                    page = page.with_after(next);
                }
                assert_eq!(rows, expected, "{by:?} paged {limit} at a time");
                // The source aggregates every page anew, so one tally a page
                // is left to the smaller selection.
                if limit > 1 || by.len() == 1 || expected.len() < 60 {
                    assert_eq!(
                        drained_from_source(&store, &params, limit),
                        expected,
                        "{by:?} paged {limit} at a time from the source"
                    );
                }
            }
        }
    }
}

/// A store edited into a corpus, and one whose key's declared type changed
/// under it, answer what a store built from that corpus does.
#[test]
fn special_groups_after_edits_and_a_new_schema_match_a_build_from_zero() {
    let corpus = mixed_corpus();
    let by = [
        vec![field("status")],
        vec![field("n")],
        vec![field("n"), field("status"), GroupKey::tag()],
    ];
    let mut edited = mixed_store("count-special-edited", &corpus);
    // Every document takes the values of another one, so each special group
    // loses documents to the others and gains some from them.
    let turned: Vec<Held> = (0..corpus.len())
        .map(|at| {
            let from = &corpus[(at + 5) % corpus.len()];
            Held {
                path: corpus[at].path.clone(),
                status: from.status.clone(),
                n: from.n.clone(),
                tag: from.tag,
            }
        })
        .collect();
    let write = |store: &mut Counting, held: &[Held], declared: &ContentModel| {
        let documents: Vec<_> = held.iter().map(|held| held.facts(declared)).collect();
        write_documents(&mut store.store.begin_request(), &documents);
    };
    write(&mut edited, &turned, &declared());
    let rebuilt = mixed_store("count-special-rebuilt", &turned);
    let mixed = |by: &Vec<GroupKey>| {
        counting(by.clone())
            .with_predicates([Predicate::path("mixed/**")])
            .with_limit(1000)
    };
    for by in &by {
        let tallies = edited.count(&mixed(by)).tallies;
        assert_eq!(tallies, oracle(&turned, by), "{by:?} after the edits");
        assert_eq!(tallies, rebuilt.count(&mixed(by)).tallies, "{by:?}");
    }

    // Under a schema declaring `n` as text, a text no number reads is a value.
    let text = ContentModel::under("text-schema")
        .declare("status")
        .declare("n");
    edited
        .store
        .begin_request()
        .pin_vault_schema(b"text-schema", "text-schema")
        .expect("pinning a schema");
    write(&mut edited, &turned, &text);
    let tallies = edited
        .snapshot()
        .count(&mixed(&vec![field("n")]), &text)
        .expect("a count under the new schema")
        .tallies;
    let holding = |entry: GroupEntry| {
        tallies
            .iter()
            .find(|tally| tally.group[0] == entry)
            .map_or(0, |tally| tally.count)
    };
    // Of ten shapes of `n` over 190 documents, three are missing, the empty
    // list alone has no usable value, and three hold `nine`.
    assert_eq!(holding(GroupEntry::missing()), 57);
    assert_eq!(holding(UNUSABLE), 19);
    assert_eq!(holding(GroupEntry::value("nine")), 57);
}

/// **The special groups cost the one walk that finds them.** Over a key null
/// or an empty list in most documents, a count reads the documents once at
/// either size, sorts nothing by one key and once a section by two, and grows
/// with the documents and no faster. A page of values past the special groups
/// walks none.
#[test]
fn special_groups_add_no_walk_no_sort_and_no_quadratic_work() {
    let build = |label: &str, size: usize| {
        let documents = (0..size)
            .map(|at| {
                let status = match at % 10 {
                    0 => string(&format!("v{at:05}")),
                    odd if odd % 2 == 1 => FrontmatterValue::Null,
                    _ => texts(&[]),
                };
                document(
                    &format!("sparse/{at:05}.md"),
                    &format!("hash-{at}"),
                    "body\n",
                )
                .with_frontmatter(
                    Some(map(vec![("status", status.clone()), ("aliases", status)])),
                    &declared(),
                )
            })
            .collect();
        Counting::with_documents(label, documents)
    };
    let sizes = [200_usize, 800];
    let stores = [
        build("count-sparse-small", sizes[0]),
        build("count-sparse-large", sizes[1]),
    ];
    for (by, sorts) in [
        (vec![field("status")], 0),
        (vec![field("status"), field("aliases")], 2),
        (vec![GroupKey::tag(), field("status")], 2),
    ] {
        let params = counting(by.clone()).with_limit(1000);
        let work = [0, 1].map(|at| {
            let counted = stores[at].count(&params);
            // The fixture's seven documents stand beside the corpus, and a
            // walk of a b-tree steps between its rows.
            assert_eq!(
                counted.work.full_scan_steps,
                sizes[at] as u64 + 6,
                "{by:?} walked the documents more than once"
            );
            assert!(counted.work.sorts <= sorts, "{by:?}: {:?}", counted.work);
            counted.work.vm_steps
        });
        assert_linear_drain(work[0], work[1], &format!("{by:?}"));
    }

    let by_status = counting(vec![field("status")]).with_limit(2);
    let first = stores[1].count(&by_status);
    assert_eq!(first.tallies[0].group, [GroupEntry::missing()]);
    assert_eq!(first.tallies[1].group, [UNUSABLE]);
    let next = by_status.with_after(first.next.expect("values past the special groups"));
    let work = [0, 1].map(|at| {
        let counted = stores[at]
            .snapshot()
            .count(&next, &declared())
            .expect("a page of values");
        assert_eq!(counted.tallies.len(), 2);
        counted.work
    });
    assert_eq!(work[0], work[1], "a page of values grew with the vault");
    assert_eq!(work[1].full_scan_steps, 0);
}

/// **Each key a grouping names adds its own cost and multiplies nothing.** A
/// list whose texts the typed order does not read shows its key held on two
/// rows, its presence row and its first value; joined on both, a document
/// would stand on twice the rows for every such key.
#[test]
fn keys_with_no_usable_value_add_their_costs_and_never_multiply_them() {
    let keys: Vec<String> = (0..6).map(|at| format!("n{at}")).collect();
    let model = keys.iter().fold(declared(), |model, key| {
        model.declare_field(key, FieldDeclaration::number(decimal_order()))
    });
    let documents = (0..200)
        .map(|at| {
            let fields = keys
                .iter()
                .map(|key| (key.as_str(), texts(&["soon", "later"])))
                .collect();
            document(&format!("typed/{at:03}.md"), &format!("hash-{at}"), "b\n")
                .with_frontmatter(Some(map(fields)), &model)
        })
        .collect();
    let store = Counting::with_documents("count-many-unusable", documents);
    let [two, four, six] = [2, 4, 6].map(|width| {
        let by = keys[..width].iter().map(|key| field(key)).collect();
        let params = counting(by).with_predicates([Predicate::path("typed/**")]);
        let counted = store
            .snapshot()
            .count(&params, &model)
            .expect("a count by typed keys");
        assert_eq!(counted.tallies, [Tally::new(vec![UNUSABLE; width], 200)]);
        counted.work.vm_steps
    });
    assert!(
        six - four <= 2 * (four - two),
        "two keys cost {two} steps, four {four} and six {six}"
    );
}

// ---- the parts a count cannot apply & cursor/declaration refusals ----

#[test]
fn unsatisfied_parts_unknown_keys_and_cursor_or_declaration_refusals() {
    let mut counting_store = Counting::new("count-unsatisfied-and-refusals");
    let target = ResolutionTarget::new("a").expect("a target");
    let open = Predicate::equal_to("status", "open");
    let earned = counting_store
        .count(&counting(vec![field("aliases")]).with_predicates([open.clone()]))
        .tallies;
    assert!(!earned.is_empty());

    // resolves in-band, malformed glob, empty match, unknown predicate key.
    let resolved = counting_store.count(
        &counting(vec![field("aliases")])
            .with_predicates([Predicate::resolves(target.clone()), open.clone()]),
    );
    assert_eq!(resolved.tallies, earned);
    assert_eq!(
        resolved.unsatisfied,
        vec![Unsatisfied::resolves_not_applicable(target)]
    );

    let malformed = counting_store.count(
        &counting(vec![field("aliases")]).with_predicates([Predicate::path(""), open.clone()]),
    );
    assert_eq!(malformed.tallies, Vec::new());
    assert!(matches!(
        malformed.unsatisfied.as_slice(),
        [Unsatisfied::MalformedGlob { .. }]
    ));

    let nowhere = Predicate::equal_to("status", "nowhere");
    let ungrouped_unapplied =
        counting_store.count(&counting(Vec::new()).with_predicates([Predicate::path("")]));
    assert_eq!(ungrouped_unapplied.tallies, vec![tally(&[], 0)]);
    assert_eq!(ungrouped_unapplied.next, None);
    assert_eq!(ungrouped_unapplied.work.tallies_read, 0);
    assert!(matches!(
        ungrouped_unapplied.unsatisfied.as_slice(),
        [Unsatisfied::MalformedGlob { .. }]
    ));
    let ungrouped_unmatched =
        counting_store.count(&counting(Vec::new()).with_predicates([nowhere.clone()]));
    assert_eq!(ungrouped_unmatched.tallies, vec![tally(&[], 0)]);
    assert!(ungrouped_unmatched.unsatisfied.is_empty());
    let grouped_unmatched =
        counting_store.count(&counting(vec![field("aliases")]).with_predicates([nowhere]));
    assert_eq!(grouped_unmatched.tallies, Vec::new());
    assert!(grouped_unmatched.unsatisfied.is_empty());

    let reported = vec![Unsatisfied::unknown_predicate_key(
        "stauts",
        vec!["status".to_string()],
    )];
    let unknown = counting_store.count(
        &counting(vec![field("aliases")]).with_predicates([Predicate::has("stauts"), open.clone()]),
    );
    assert_eq!(unknown.tallies, Vec::new());
    assert_eq!(unknown.unsatisfied, reported);
    for part in [
        Predicate::missing("stauts"),
        Predicate::not_equal_to("stauts", "open"),
    ] {
        let ungrouped_unknown = counting_store
            .count(&counting(Vec::new()).with_predicates([part.clone(), open.clone()]));
        assert_eq!(ungrouped_unknown.tallies, vec![tally(&[], 0)]);
        assert_eq!(ungrouped_unknown.work.tallies_read, 0);
        assert_eq!(ungrouped_unknown.unsatisfied, reported);
    }

    // Wordless full-text query.
    let wordless = Predicate::matches("\"!!!\"");
    let ungrouped_wordless =
        counting_store.count(&counting(Vec::new()).with_predicates([wordless.clone()]));
    assert_eq!(ungrouped_wordless.tallies, vec![tally(&[], 0)]);
    assert_eq!(
        ungrouped_wordless.unsatisfied,
        vec![Unsatisfied::query_names_no_word("\"!!!\"")]
    );
    let beside =
        counting_store.count(&counting(vec![field("aliases")]).with_predicates([wordless, open]));
    assert_eq!(beside.tallies, Vec::new());
    assert_eq!(
        beside.unsatisfied,
        vec![Unsatisfied::query_names_no_word("\"!!!\"")]
    );

    // Unknown group key reports near key and answers missing; known key reports nothing.
    let unknown_group = counting_store.count(&counting(vec![field("staus")]));
    assert_eq!(unknown_group.tallies, vec![tally(&[None], 7)]);
    assert_eq!(
        unknown_group.unsatisfied,
        vec![Unsatisfied::unknown_group_key(
            "staus",
            vec!["status".to_string()]
        )]
    );
    assert!(
        counting_store
            .count(&counting(vec![field("status")]))
            .unsatisfied
            .is_empty()
    );

    // Declaration not pinned is refused.
    for (decl, declared_under) in [
        (
            ContentModel::under("another-schema").declare("status"),
            Some("another-schema".to_string()),
        ),
        (ContentModel::none(), None),
    ] {
        for params in [counting(vec![field("status")]), counting(Vec::new())] {
            assert_eq!(
                counting_store
                    .snapshot()
                    .count(&params, &decl)
                    .expect_err("the declaration is not the pinned one"),
                PageRefusal::DeclarationNotPinned {
                    declared_under: declared_under.clone(),
                    pinned: Some(COUNT_SCHEMA.to_string()),
                }
            );
        }
    }

    // Cursor refusals: wrong kind, a tuple of another width than its grouping, invalid typed value, raw-in-typed, schema change.
    let typed = counting(vec![field("n")]);
    let reading = counting_store.count(&typed).snapshot;
    let refused = |store: &Counting, params: &CountParams| {
        store
            .snapshot()
            .count(params, &declared())
            .expect_err("the cursor is refused")
    };
    for (key, rows) in [
        (
            CursorKey::document(
                Sort::new(SortKey::path(), Direction::Ascending),
                None,
                "a.md",
            ),
            PagedRows::Document,
        ),
        (
            CursorKey::tally([field("n")], [GroupEntry::missing(), GroupEntry::missing()]),
            PagedRows::Tally,
        ),
        (
            CursorKey::tally([field("n")], [GroupEntry::value("nine")]),
            PagedRows::Tally,
        ),
        // A tag grouping holds no group without a usable value.
        (
            CursorKey::tally([GroupKey::tag()], [UNUSABLE]),
            PagedRows::Tally,
        ),
    ] {
        let by = match &key {
            CursorKey::Tally { by, .. } => by.clone(),
            _ => typed.by.clone(),
        };
        let reading = counting_store.count(&counting(by.clone())).snapshot;
        assert_eq!(
            refused(
                &counting_store,
                &counting(by).with_after(Cursor::new(reading, key.clone()))
            ),
            PageRefusal::CursorNotTaken {
                cursor: rows,
                paged: PagedRows::Tally,
            }
        );
    }

    let raw_reading = counting_store
        .count(&counting(vec![field("aliases")]))
        .snapshot;
    assert!(matches!(
        refused(
            &counting_store,
            &typed.clone().with_after(Cursor::new(
                raw_reading,
                CursorKey::tally([field("n")], [GroupEntry::value("3")])
            ))
        ),
        PageRefusal::OrderChanged(_)
    ));

    let cursor = Cursor::new(
        reading,
        CursorKey::tally([field("n")], [GroupEntry::value("3")]),
    );
    counting_store
        .store
        .begin_request()
        .pin_vault_schema(b"another-schema", "another-schema")
        .expect("pinning another schema");
    assert!(matches!(
        counting_store
            .snapshot()
            .count(
                &typed.clone().with_after(cursor),
                &ContentModel::under("another-schema")
                    .declare_field("n", FieldDeclaration::number(decimal_order())),
            )
            .expect_err("a typed cursor under another schema"),
        PageRefusal::OrderChanged(_)
    ));
}

/// A cursor continues only the ordered grouping its page was minted under: a
/// count by any other keys refuses it, retained or not, and says how to start
/// again.
#[test]
fn a_count_cursor_continues_only_the_grouping_it_was_minted_under() {
    let store = Counting::new("count-cursor-grouping");
    let next = |by: Vec<GroupKey>| {
        store
            .count(&counting(by).with_limit(1))
            .next
            .expect("a second group")
    };
    let single = next(vec![field("status")]);
    assert_eq!(single.retained_count_id(), None);
    let retained = next(vec![field("status"), field("aliases")]);
    assert!(retained.retained_count_id().is_some());
    let tags = next(vec![GroupKey::tag()]);

    let by_status = "the field `status`";
    let by_both = "the field `status`, then the field `aliases`";
    for (cursor, by, minted, asked) in [
        (&single, vec![GroupKey::tag()], by_status, "tags"),
        (
            &single,
            vec![field("aliases")],
            by_status,
            "the field `aliases`",
        ),
        (
            &single,
            vec![field("status"), field("aliases")],
            by_status,
            by_both,
        ),
        (
            &retained,
            vec![field("aliases"), field("status")],
            by_both,
            "the field `aliases`, then the field `status`",
        ),
        (
            &retained,
            vec![field("status"), GroupKey::tag()],
            by_both,
            "the field `status`, then tags",
        ),
        (&retained, vec![field("status")], by_both, by_status),
        (&single, Vec::new(), by_status, "nothing"),
        (&tags, vec![field("tag")], "tags", "the field `tag`"),
    ] {
        let params = counting(by).with_after(cursor.clone());
        let refused = match store.snapshot().count(&params, &declared()) {
            Ok(counted) => panic!("{params:?} continued to {:?}", counted.tallies),
            Err(refused) => refused,
        };
        assert_eq!(
            refused.to_string(),
            format!(
                "the cursor continues a count grouped by {minted}, and the request groups by \
                 {asked}; retry without the cursor to start again at the first page"
            )
        );
    }
}

// ---- the plan bars ----

impl Counting {
    fn plans(&self, params: &CountParams) -> Vec<CountPlan> {
        self.snapshot()
            .count_plans(params, &declared())
            .expect("the plans of a count")
    }

    /// `params` continuing after the tally `group`, with a cursor minted in
    /// the reading a first page of it answers from.
    fn resumed(&self, params: &CountParams, group: &[Option<&str>]) -> CountParams {
        let reading = self.count(params).snapshot;
        params.clone().with_after(Cursor::new(
            reading,
            CursorKey::tally(params.by.iter().cloned(), group.iter().copied().map(entry)),
        ))
    }

    /// Drop `index` on the writer, which is what a negative control judges the
    /// same bar against.
    fn drop_index(&mut self, index: &str) {
        induced_failure::execute_out_of_band(&mut self.store, &format!("DROP INDEX {index}"))
            .unwrap_or_else(|problem| panic!("dropping {index}: {problem}"));
    }
}

/// The plan the store reported for one statement, in the harness's shape.
fn plan(emitted: &CountPlan) -> QueryPlan {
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

/// The one plan `plans` holds for `statement`.
fn plan_of(plans: &[CountPlan], statement: CountStatement) -> QueryPlan {
    let matching: Vec<&CountPlan> = plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Count(statement))
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "the count runs {statement:?} {} times: {plans:?}",
        matching.len()
    );
    plan(matching[0])
}

/// `plan` with every row's detail rewritten by `edit`: a plan a control
/// judges in place of the one SQLite reported.
fn rewritten(plan: &QueryPlan, edit: impl Fn(&str) -> String) -> QueryPlan {
    QueryPlan::new(
        plan.sql(),
        plan.rows()
            .iter()
            .map(|row| PlanRow::new(row.id, row.parent, edit(&row.detail)))
            .collect(),
    )
}

/// Which test bars each statement the builder names. Exhaustive, so a
/// statement added to [`CountStatement`] does not compile until its author
/// names the bar.
fn statement_barred_by(statement: CountStatement) -> &'static str {
    match statement {
        CountStatement::Total => {
            "an_ungrouped_count_counts_the_documents_or_reaches_them_by_its_filters_seek"
        }
        CountStatement::UnvaluedLead(_) => {
            "an_unvalued_section_probes_each_document_for_its_leading_key_by_the_document"
        }
        CountStatement::ValuedLead(_) => {
            "a_valued_section_seeks_its_leading_index_from_the_pages_position"
        }
        CountStatement::ValuedWindow(_) => {
            "a_walked_valued_section_seeks_its_position_and_tests_each_document"
        }
        CountStatement::Standings
        | CountStatement::RankedGroups(_)
        | CountStatement::RankedLabels(_) => {
            "a_summary_walks_the_documents_once_and_reads_each_keys_groups_off_its_index"
        }
        CountStatement::UnknownFields => {
            "notes_without_frontmatter_have_their_rows_sought_once_a_request"
        }
    }
}

/// **Every statement the count builder names carries a bar, and one bar
/// judges each**: across the bars, the statements each judges cover the
/// enumeration's slots exactly once, and the two section bars each probe every
/// member a leading key is read from.
#[test]
fn the_count_bars_cover_every_statement_once_and_ungrouped_plans_use_indexes() {
    let per_bar: [Vec<CountStatement>; 6] = [
        vec![CountStatement::Total],
        LEAD_BARS
            .iter()
            .map(|bar| CountStatement::UnvaluedLead(bar.member))
            .collect(),
        LEAD_BARS
            .iter()
            .map(|bar| CountStatement::ValuedLead(bar.member))
            .collect(),
        LEAD_BARS
            .iter()
            .map(|bar| CountStatement::ValuedWindow(bar.member))
            .collect(),
        [
            CountStatement::Standings,
            CountStatement::RankedGroups(GroupMember::Field(FieldOrder::Raw)),
            CountStatement::RankedLabels(GroupMember::Field(FieldOrder::Typed)),
        ]
        .to_vec(),
        vec![CountStatement::UnknownFields],
    ];
    let mut slots: Vec<usize> = Vec::new();
    for statements in &per_bar {
        let mut reached: Vec<usize> = statements
            .iter()
            .map(|statement| statement.slot())
            .collect();
        reached.sort_unstable();
        reached.dedup();
        slots.extend(reached);
    }
    slots.sort_unstable();
    assert_eq!(slots, (0..COUNT_STATEMENTS).collect::<Vec<usize>>());
    for (slot, statement) in CountStatement::all().into_iter().enumerate() {
        assert_eq!(statement.slot(), slot, "{statement:?} claims another slot");
    }
    let probed: Vec<GroupMember> = LEAD_BARS.iter().map(|bar| bar.member).collect();
    assert_eq!(probed, GroupMember::ALL.to_vec());
    let bars: BTreeSet<&str> = per_bar
        .into_iter()
        .flatten()
        .map(statement_barred_by)
        .collect();
    assert_eq!(
        bars,
        [
            "an_unvalued_section_probes_each_document_for_its_leading_key_by_the_document",
            "a_valued_section_seeks_its_leading_index_from_the_pages_position",
            "an_ungrouped_count_counts_the_documents_or_reaches_them_by_its_filters_seek",
            "a_walked_valued_section_seeks_its_position_and_tests_each_document",
            "a_summary_walks_the_documents_once_and_reads_each_keys_groups_off_its_index",
            "notes_without_frontmatter_have_their_rows_sought_once_a_request",
        ]
        .into_iter()
        .collect()
    );

    // CountWork readings by name.
    let work = norn_store::CountWork {
        statements: 1,
        tallies_read: 2,
        full_scan_steps: 3,
        sorts: 4,
        vm_steps: 5,
    };
    assert_eq!(
        work.readings().collect::<Vec<_>>(),
        vec![
            ("count_statements", 1),
            ("count_tallies_read", 2),
            ("count_full_scan_steps", 3),
            ("count_sorts", 4),
            ("count_vm_steps", 5),
        ]
    );

    // Ungrouped total plan: index count unfiltered, rowid seek filtered.
    let counting_store = Counting::new("count-total-plan");
    let judge_whole = |plan: &QueryPlan| {
        plan.assert_no_table_scan();
        assert!(
            plan.rows().len() == 1
                && plan.rows()[0].scans().map(|name| plan.table_of(name)) == Some("documents")
                && plan.rows()[0].index().is_some(),
            "an unfiltered total is not one count of `documents` through an index: {:?}\n\
             emitted SQL: {}",
            plan.rows(),
            plan.sql()
        );
    };
    let judge_filtered = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        rows_of(plan, "d").assert_searches_through("documents", Access::RowId);
        rows_of(plan, "d").assert_search_constraint("documents", "(rowid=?)");
    };
    let whole = plan_of(
        &counting_store.plans(&counting(Vec::new())),
        CountStatement::Total,
    );
    judge_whole(&whole);
    let filtered = plan_of(
        &counting_store.plans(&counting(Vec::new()).with_predicates([Predicate::tag("draft")])),
        CountStatement::Total,
    );
    judge_filtered(&filtered);

    let unindexed = rewritten(&whole, |detail| {
        detail.split(" USING ").next().unwrap_or(detail).to_string()
    });
    failure_of("an unfiltered total that reads the table's rows", || {
        judge_whole(&unindexed)
    });
    let scanned = rewritten(&filtered, |detail| {
        detail.replace("SEARCH d USING INTEGER PRIMARY KEY (rowid=?)", "SCAN d")
    });
    failure_of("a filtered total that scans the documents", || {
        judge_filtered(&scanned)
    });
}

#[test]
fn a_path_part_narrows_a_count_through_the_path_index_its_roots_order_selects() {
    for (order, index, glob) in [
        (StoredPathOrder::Sensitive, "documents_path", "a*"),
        (
            StoredPathOrder::AsciiCaseInsensitive,
            "documents_path_nocase",
            "A*",
        ),
    ] {
        let label = |size: &str| format!("count-path-{size}-{}", order.as_str());
        let small = Counting::with_bulk_bodies_under(&label("small"), 25, "a body\n", order);
        let mut large = Counting::with_bulk_bodies_under(&label("large"), 150, "a body\n", order);
        let params = counting(vec![field("status")]).with_predicates([Predicate::path(glob)]);
        let judge = |counting_store: &Counting| {
            let plans = counting_store.plans(&params);
            let plan = plans
                .iter()
                .find(|plan| matches!(plan.statement, ReadStatement::Count(_)))
                .map(plan)
                .expect("a tally statement");
            plan.assert_no_full_scan();
            rows_of(&plan, "dg").assert_searches_through("documents", Access::Index(index));
            rows_of(&plan, "dg").assert_search_constraint("documents", "(path>? AND path<?)");
        };
        judge(&small);
        judge(&large);
        let (at_small, at_large) = (small.count(&params), large.count(&params));
        assert_eq!(at_small.tallies, at_large.tallies);
        assert_eq!(
            at_small.work, at_large.work,
            "a count narrowed by `{glob}` grew with the vault under {order:?}"
        );

        large.drop_index(index);
        failure_of(&format!("{index} dropped under {order:?}"), || {
            judge(&large)
        });
    }
}

/// One member a grouping's leading key is read from, and the index its valued
/// section seeks.
struct LeadBar {
    member: GroupMember,
    key: fn() -> GroupKey,
    /// A label of the member's first valued group, which a continuation
    /// resumes after.
    label: &'static str,
    index: &'static str,
    constraint: &'static str,
}

/// Each member a leading key is read from: raw over `status`, which is
/// declared as text; typed over `n`, which is declared a decimal; and the tag.
const LEAD_BARS: &[LeadBar] = &[
    LeadBar {
        member: GroupMember::Field(FieldOrder::Raw),
        key: || GroupKey::field("status"),
        label: "closed",
        index: "document_fields_raw",
        constraint: "(key=? AND raw>?)",
    },
    LeadBar {
        member: GroupMember::Field(FieldOrder::Typed),
        key: || GroupKey::field("n"),
        label: "3",
        index: "document_fields_typed",
        constraint: "(key=? AND typed>?)",
    },
    LeadBar {
        member: GroupMember::Tag,
        key: GroupKey::tag,
        label: "draft",
        index: "document_tags_folded_name",
        constraint: "(folded_name>?)",
    },
];

/// Judge the rows a member reached by its document reads under `alias`: a
/// field's rows by the primary key's `(document, key)` prefix, a tag's by its
/// `(document, ordinal)` index.
fn judge_by_document(plan: &QueryPlan, alias: &str, member: GroupMember) {
    let rows = rows_of(plan, alias);
    match member {
        GroupMember::Field(_) => {
            rows.assert_searches_through("document_fields", Access::PrimaryKey);
            rows.assert_search_constraint("document_fields", "(document=? AND key=?)");
        }
        GroupMember::Tag => {
            rows.assert_searches_through(
                "document_tags",
                Access::Index("document_tags_document_ordinal"),
            );
            rows.assert_search_constraint("document_tags", "(document=?)");
        }
    }
}

/// Whether `plan` sorts to group or order: a temporary B-tree for the
/// `GROUP BY` or the `ORDER BY`. A count's distinct-document tally keeps a
/// temporary B-tree per group of its own, which is not a sort of the page.
fn sorts_the_page(plan: &QueryPlan) -> bool {
    plan.rows().iter().any(|row| {
        row.detail.contains("TEMP B-TREE FOR GROUP BY")
            || row.detail.contains("TEMP B-TREE FOR ORDER BY")
    })
}

/// Judge a valued section no filter drives: a seek of the leading member's
/// value index from the page's position, and — grouped by one key — the
/// groups streamed off it in order, with no sort.
fn judge_valued(plan: &QueryPlan, bar: &LeadBar, single: bool) {
    plan.assert_no_full_scan();
    let lead = rows_of(plan, "g1");
    lead.assert_searches_through(bar.member.table(), Access::Index(bar.index));
    lead.assert_search_constraint(bar.member.table(), bar.constraint);
    assert!(
        !single || !sorts_the_page(plan),
        "a count grouped by one key sorted its groups: {:?}\nemitted SQL: {}",
        plan.rows(),
        plan.sql()
    );
}

/// Judge a valued section a filter drives: the matched documents by row id,
/// each reaching its leading values by the document, never through the
/// leading member's value index.
fn judge_valued_driven(plan: &QueryPlan, bar: &LeadBar) {
    plan.assert_no_full_scan();
    rows_of(plan, "d").assert_searches_through("documents", Access::RowId);
    judge_by_document(plan, "g1", bar.member);
    assert!(
        rows_of(plan, "g1")
            .rows()
            .iter()
            .all(|row| row.index() != Some(bar.index)),
        "a driven section reads its leading value index: {:?}\nemitted SQL: {}",
        plan.rows(),
        plan.sql()
    );
}

/// **A valued section seeks its leading member's index from the page's
/// position.** With no filter, the leading member's rows are one seek of its
/// value index — `(key, raw)`, `(key, typed)`, or the tag's `(folded_name)` — bound
/// below by the page's position, on a first page and a continuation alike;
/// grouped by one key the groups stream off that index in order and nothing
/// sorts. Every trailing member is reached by the document. With a filter
/// that keeps what it seeks within the page drive's budget, the matched
/// documents drive the section and reach their leading values by the document.
///
/// Controls: a continuation's plan rebuilt without its position bound fails;
/// each value index dropped, the section reads something else; the tag's
/// document index dropped, a trailing tag is reached some other way; a driven
/// plan rebuilt to read its leading value index fails.
#[test]
fn a_valued_section_seeks_its_leading_index_from_the_pages_position() {
    let mut counting_store = Counting::new("count-valued-plan");
    for bar in LEAD_BARS {
        let statement = CountStatement::ValuedLead(bar.member);
        let alone = counting(vec![(bar.key)()]);
        let resumed = counting_store.resumed(&alone, &[Some(bar.label)]);
        judge_valued(
            &plan_of(&counting_store.plans(&alone), statement),
            bar,
            true,
        );
        let continued = plan_of(&counting_store.plans(&resumed), statement);
        judge_valued(&continued, bar, true);

        let crossed = counting(vec![(bar.key)(), GroupKey::tag(), field("aliases")]);
        for params in [
            crossed.clone(),
            counting_store.resumed(&crossed, &[Some(bar.label), None, None]),
        ] {
            let plan = plan_of(&counting_store.plans(&params), statement);
            judge_valued(&plan, bar, false);
            judge_by_document(&plan, "g2", GroupMember::Tag);
            judge_by_document(&plan, "g3", GroupMember::Field(FieldOrder::Raw));
        }

        let driven = plan_of(
            &counting_store.plans(&alone.clone().with_predicates([Predicate::tag("draft")])),
            statement,
        );
        judge_valued_driven(&driven, bar);

        // Control: the continuation's position taken out of the seek.
        let bound = bar
            .constraint
            .trim_start_matches('(')
            .trim_end_matches(')')
            .rsplit(" AND ")
            .next()
            .expect("a constraint names its bound");
        let unbounded = rewritten(&continued, |detail| {
            detail
                .replace(&format!(" AND {bound}"), "")
                .replace(&format!(" ({bound})"), "")
        });
        failure_of("a continuation that seeks from no position", || {
            judge_valued(&unbounded, bar, true)
        });
        // Control: a driven section that reads its leading value index.
        let undriven = rewritten(&driven, |detail| {
            if detail.starts_with("SEARCH g1 ") {
                format!("SEARCH g1 USING INDEX {} {}", bar.index, bar.constraint)
            } else {
                detail.to_string()
            }
        });
        failure_of("a driven section that reads its value index", || {
            judge_valued_driven(&undriven, bar)
        });
    }

    for bar in LEAD_BARS {
        counting_store.drop_index(bar.index);
        let plans = counting_store.plans(&counting(vec![(bar.key)()]));
        failure_of(&format!("{} dropped", bar.index), || {
            judge_valued(
                &plan_of(&plans, CountStatement::ValuedLead(bar.member)),
                bar,
                true,
            )
        });
    }
    counting_store.drop_index("document_tags_document_ordinal");
    let plans = counting_store.plans(&counting(vec![field("status"), GroupKey::tag()]));
    failure_of("document_tags_document_ordinal dropped", || {
        judge_by_document(
            &plan_of(
                &plans,
                CountStatement::ValuedLead(GroupMember::Field(FieldOrder::Raw)),
            ),
            "g2",
            GroupMember::Tag,
        )
    });
}

/// Judge an unvalued section: each document probed for a value under the
/// leading key by the document, and one holding none probed the same way for
/// the key held at all — under the alias `h` where the section counts one key
/// apart, and `g1` where it groups by more — with no read of the leading key's
/// rows end to end, and no sort where it groups by one key. With no filter the section walks the documents — the one read of a
/// relation end to end it makes — and with one it reaches the matched
/// documents by row id and reads nothing end to end.
fn judge_unvalued(plan: &QueryPlan, member: GroupMember, driven: bool) {
    plan.assert_no_full_scan_of("document_fields");
    plan.assert_no_full_scan_of("document_tags");
    judge_by_document(plan, "m", member);
    let single = plan.rows().iter().all(|row| !row.detail.contains(" g2 "));
    if let GroupMember::Field(_) = member {
        let held = rows_of(plan, if single { "h" } else { "g1" });
        held.assert_searches_through("document_fields", Access::PrimaryKey);
        held.assert_search_constraint("document_fields", "(document=? AND key=? AND ordinal<?)");
    }
    assert!(
        !single || !sorts_the_page(plan),
        "one key's special groups were sorted: {:?}",
        plan.rows()
    );
    if driven {
        plan.assert_no_full_scan();
        rows_of(plan, "d").assert_searches_through("documents", Access::RowId);
    } else {
        assert!(
            plan.unbounded_steps()
                .iter()
                .all(|row| row.scans() == Some("d") && row.index().is_some()),
            "an unfiltered unvalued section reads more than the documents end to end: {:?}\n\
             emitted SQL: {}",
            plan.rows(),
            plan.sql()
        );
    }
}

/// **An unvalued section probes each document for its leading key by the
/// document.** Whether a document holds a value under the leading key is one
/// seek of that document's rows — the primary key's `(document, key)` prefix
/// for a field, the `(document, ordinal)` index for a tag — so no document
/// reads the leading key's rows, and nothing reads them end to end. Unfiltered,
/// the section walks the documents through an index, which is the price of
/// finding the documents holding no value; a filter that keeps what it seeks
/// drives it, and then nothing is read end to end. Trailing members are
/// reached by the document.
///
/// Controls: a field probe rebuilt to read the leading key's value index —
/// every row under the key, for every document — fails; the tag's document
/// index dropped, the tag probe reads something else; a driven plan rebuilt
/// to walk the documents fails.
#[test]
fn an_unvalued_section_probes_each_document_for_its_leading_key_by_the_document() {
    let mut counting_store = Counting::new("count-null-plan");
    for bar in LEAD_BARS {
        let statement = CountStatement::UnvaluedLead(bar.member);
        let alone = counting(vec![(bar.key)()]);
        judge_unvalued(
            &plan_of(&counting_store.plans(&alone), statement),
            bar.member,
            false,
        );
        let crossed = counting(vec![(bar.key)(), GroupKey::tag(), field("aliases")]);
        for params in [
            crossed.clone(),
            counting_store.resumed(&crossed, &[None, None, Some("x")]),
        ] {
            let plan = plan_of(&counting_store.plans(&params), statement);
            judge_unvalued(&plan, bar.member, false);
            judge_by_document(&plan, "g2", GroupMember::Tag);
            judge_by_document(&plan, "g3", GroupMember::Field(FieldOrder::Raw));
        }
        let driven = plan_of(
            &counting_store.plans(&alone.clone().with_predicates([Predicate::tag("draft")])),
            statement,
        );
        judge_unvalued(&driven, bar.member, true);

        // Control: a driven section that walks the documents.
        let walked = rewritten(&driven, |detail| {
            detail.replace(
                "SEARCH d USING INTEGER PRIMARY KEY (rowid=?)",
                "SCAN d USING COVERING INDEX documents_suffix_key",
            )
        });
        failure_of("a driven unvalued section that walks the documents", || {
            judge_unvalued(&walked, bar.member, true)
        });
        if let GroupMember::Field(_) = bar.member {
            // Control: the probe through the leading key's value index.
            let unkeyed = rewritten(
                &plan_of(&counting_store.plans(&alone), statement),
                |detail| {
                    if detail.starts_with("SEARCH m ") {
                        format!(
                            "SEARCH m USING COVERING INDEX {} {}",
                            bar.index, bar.constraint
                        )
                    } else {
                        detail.to_string()
                    }
                },
            );
            failure_of("a probe that reads the key's value index", || {
                judge_unvalued(&unkeyed, bar.member, false)
            });
        }
    }

    counting_store.drop_index("document_tags_document_ordinal");
    let plans = counting_store.plans(&counting(vec![GroupKey::tag()]));
    failure_of("document_tags_document_ordinal dropped", || {
        judge_unvalued(
            &plan_of(&plans, CountStatement::UnvaluedLead(GroupMember::Tag)),
            GroupMember::Tag,
            false,
        )
    });
}

// ---- the work bar ----

/// The groupings the work bar reads: a raw key, a typed key, the tag, three
/// keys crossed, and none.
fn work_groupings() -> [Vec<GroupKey>; 5] {
    [
        vec![field("status")],
        vec![field("n")],
        vec![GroupKey::tag()],
        vec![field("n"), GroupKey::tag(), field("aliases")],
        Vec::new(),
    ]
}

/// Judge a narrowed count by what SQLite counted running it over two vault
/// sizes: the same work at both, and no step through a loop no constraint
/// bounds.
fn judge_narrow(small: &Counting, large: &Counting, params: &CountParams) {
    let (small, large) = (small.count(params).work, large.count(params).work);
    assert_eq!(
        small, large,
        "a narrowed count's work grew with the vault: {params:?}"
    );
    assert_eq!(
        large.full_scan_steps, 0,
        "a narrowed count stepped through a full scan: {large:?} for {params:?}"
    );
}

/// **A narrowing part narrows a count's work to the documents it matches.**
/// Over the fixture and 50, then 500, more documents, a count narrowed to
/// the fixture's own documents — by a tag, by a field's value, and by a tag
/// beside an inequality — runs the same statements and the same VM steps at
/// both sizes, under every grouping, and steps through no full scan: every
/// statement is driven from the seek of a part that keeps what it seeks,
/// whatever excluding part stands beside it.
///
/// **An unfiltered grouped count is linear in the vault, and says so.** Its
/// unvalued section walks every document once, so its full-scan steps grow
/// by exactly one per document added; its valued section reads the leading
/// key's rows from the page's position, so its VM steps grow with them too.
/// An unfiltered ungrouped count is the b-tree's own count of `documents`,
/// which steps no row, so its readings stand still while the pages it counts
/// grow.
///
/// Control: `document_tags_folded_name` dropped on the larger vault, the tag
/// part reads its table end to end, and the narrowed bar fails.
#[test]
fn narrowing_and_every_driving_part_bound_count_work() {
    let table = driving_parts();
    assert_covers_every_driving_shape(&table);
    let with_narrowable = |label: &str, bulk: usize| {
        let mut counting_store = Counting::with_bulk(label, bulk);
        let mut request = counting_store.store.begin_request();
        write_documents(&mut request, &[narrowable()]);
        request
            .record_finding(&violation("narrowed.md"))
            .expect("recording a finding");
        counting_store
    };
    let small = with_narrowable("count-work-small", 30);
    let mut large = with_narrowable("count-work-large", 180);

    let narrowing = [
        vec![Predicate::tag("draft")],
        vec![Predicate::equal_to("status", "open")],
        vec![
            Predicate::tag("draft"),
            Predicate::not_equal_to("status", "closed"),
        ],
    ];
    for by in work_groupings() {
        for predicates in &narrowing {
            judge_narrow(
                &small,
                &large,
                &counting(by.clone()).with_predicates(predicates.clone()),
            );
        }
        let whole = counting(by.clone());
        let (at_small, at_large) = (small.count(&whole).work, large.count(&whole).work);
        if by.is_empty() {
            assert_eq!(
                (at_small.full_scan_steps, at_small.vm_steps),
                (at_large.full_scan_steps, at_large.vm_steps)
            );
        } else {
            assert_eq!(at_large.full_scan_steps - at_small.full_scan_steps, 150);
            assert!(at_large.vm_steps > at_small.vm_steps * 3);
        }
    }

    for (shape, part) in &table {
        for by in work_groupings() {
            let params = counting(by.clone()).with_predicates([part.clone()]);
            for plan in small.plans(&params) {
                if matches!(plan.statement, ReadStatement::Count(_)) {
                    assert!(
                        plan.filters
                            .iter()
                            .any(|filter| filter.slot() == shape.slot()),
                        "a {shape:?} part did not narrow {:?} under {by:?}: {:?}",
                        plan.statement,
                        plan.filters
                    );
                }
            }
            let (at_small, at_large) = (small.count(&params).work, large.count(&params).work);
            assert_eq!(at_small, at_large);
            assert_eq!(at_large.full_scan_steps, 0);
        }
    }

    large.drop_index("document_tags_folded_name");
    for by in work_groupings() {
        let tagged = counting(by).with_predicates([Predicate::tag("draft")]);
        failure_of("document_tags_folded_name dropped", || {
            judge_narrow(&small, &large, &tagged)
        });
    }
}

/// Whether `statement` is one a count runs: a tally statement, a probe the
/// conjunction's compilation runs, the offset-spelling probe a grouping or a
/// comparing part on a dated key runs, or the fingerprint read. A page of
/// document rows and a hydration are neither.
fn a_count_runs(statement: ReadStatement) -> bool {
    matches!(
        statement,
        ReadStatement::Count(_)
            | ReadStatement::CountResult(_)
            | ReadStatement::Find(
                FindStatement::KnownKey
                    | FindStatement::FieldUniverse
                    | FindStatement::BareDirectory
                    | FindStatement::MatchProbe
                    | FindStatement::OffsetSpellings
                    | FindStatement::PartCeiling
                    | FindStatement::PartPass
                    | FindStatement::TagDescendants
                    | FindStatement::DocumentSpan
            )
    )
}

/// **A count's work does not follow the body bytes of the documents it
/// counts.** Over the fixture beside 200 more documents of 64-byte bodies, and
/// beside the same 200 of 16 KiB bodies — the same documents, fields and tags,
/// so the same groups — every grouping the work bar reads, unfiltered and
/// narrowed by a tag and by a field's value, runs the same statements, reads
/// the same tallies and takes the same steps at both. **No count hydrates a
/// document**: every statement it runs is a tally statement, a probe its
/// conjunction's compilation runs, or the fingerprint read, never a page of
/// document rows nor a hydration.
///
/// What a tally costs follows the index entries it reads — the documents it
/// counts, and the leading key's rows a valued section pages — rather than the
/// groups alone, which the narrowing bar reads; this pair holds those fixed
/// and varies the bodies alone. The counters count a statement's steps and
/// not the bytes a step reads, so a statement reading a body by its row id
/// steps the same over both: that no statement reads one is
/// [`no_statement_a_count_runs_reads_a_documents_payload`]'s to hold.
fn payload_narrowing() -> Vec<Vec<Predicate>> {
    vec![
        Vec::new(),
        vec![Predicate::tag("draft")],
        vec![Predicate::equal_to("status", "open")],
        vec![
            Predicate::tag("draft"),
            Predicate::not_equal_to("status", "closed"),
        ],
        vec![Predicate::has("status")],
        vec![Predicate::missing("status")],
        vec![Predicate::before("n", "10")],
        vec![Predicate::equal_to("unnamed", "x")],
        vec![Predicate::path("notes")],
        vec![Predicate::path("*.md")],
        vec![Predicate::matches("body")],
    ]
}

#[test]
fn count_ignores_body_bytes_never_reads_payload_and_plans_retained_results() {
    let short = Counting::with_bulk_bodies("count-bodies-short", 60, &"b".repeat(64));
    let long = Counting::with_bulk_bodies("count-bodies-long", 60, &"b".repeat(4 * 1024));
    let narrowing = [
        Vec::new(),
        vec![Predicate::tag("bulk")],
        vec![Predicate::equal_to("status", "filed")],
    ];
    for by in work_groupings() {
        for predicates in &narrowing {
            let params = counting(by.clone()).with_predicates(predicates.clone());
            let (at_short, at_long) = (short.count(&params), long.count(&params));
            assert_eq!(at_short.tallies, at_long.tallies, "{params:?}");
            assert_eq!(at_short.work, at_long.work);
            let plans = long.plans(&params);
            assert!(plans.iter().all(|plan| a_count_runs(plan.statement)));
        }
    }

    // Payload authorizer check across all statement kinds and probes.
    let mut shapes: Vec<CountParams> = Vec::new();
    for by in work_groupings() {
        for predicates in payload_narrowing() {
            shapes.push(counting(by.clone()).with_predicates(predicates));
        }
    }
    for bar in LEAD_BARS {
        let alone = counting(vec![(bar.key)()]);
        shapes.push(short.resumed(&alone, &[Some(bar.label)]));
        let crossed = counting(vec![(bar.key)(), GroupKey::tag(), field("aliases")]);
        shapes.push(short.resumed(&crossed, &[Some(bar.label), None, None]));
        shapes.push(short.resumed(&crossed, &[None, None, Some("x")]));
        shapes.push(
            counting(vec![(bar.key)()])
                .with_limit(1)
                .with_predicates([Predicate::tag("bulk")]),
        );
    }
    for predicates in payload_narrowing() {
        let keys = vec![field("status"), field("n"), GroupKey::tag()];
        shapes.push(counting(keys).with_predicates(predicates).summarized());
    }
    let mut reached: Vec<ReadStatement> = Vec::new();
    for params in &shapes {
        for emitted in short.plans(params) {
            reached.push(emitted.statement);
            reads_of(&emitted.plan).assert_reads_none_of(DOCUMENT_PAYLOAD);
        }
    }
    for statement in CountStatement::all() {
        assert!(reached.contains(&ReadStatement::Count(statement)));
    }
    for probe in [
        FindStatement::KnownKey,
        FindStatement::FieldUniverse,
        FindStatement::BareDirectory,
        FindStatement::MatchProbe,
    ] {
        assert!(reached.contains(&ReadStatement::Find(probe)));
    }

    let hydrated = short
        .snapshot()
        .find_plans(
            &FindParams::new(vault()).with_columns([Column::fields(), Column::body()]),
            &declared(),
        )
        .expect("the plans of a find");
    let rows = hydrated
        .iter()
        .find(|emitted| emitted.statement == ReadStatement::Find(FindStatement::HydrateDocuments))
        .expect("a find hydrates its rows");
    let rows = reads_of(&rows.plan);
    assert!(rows.reads("documents", "body") && rows.reads("documents", "frontmatter"));
    failure_of("a hydration of the body and the fields", || {
        rows.assert_reads_none_of(DOCUMENT_PAYLOAD)
    });

    // Retained result plans seek tuple primary key and census actual population.
    use norn_store::{COUNT_RESULT_STATEMENTS, CountResultStatement as R};
    let params = counting(vec![field("status"), field("n")]).with_limit(2);
    let plans = short.plans(&params);
    let mut seen = BTreeSet::new();
    for emitted in &plans {
        if let ReadStatement::CountResult(statement) = emitted.statement {
            seen.insert(statement.slot());
            assert!(emitted.plan.reads.iter().all(|read| {
                !DOCUMENT_PAYLOAD.contains(&(read.table.as_str(), read.column.as_str()))
            }));
            if statement == R::Insert {
                assert_eq!(emitted.executions, 65);
            }
        }
    }
    assert_eq!(seen, (0..COUNT_RESULT_STATEMENTS).collect());
    for (slot, statement) in R::all().into_iter().enumerate() {
        assert_eq!(slot, statement.slot());
    }
    let first = short.count(&params);
    let continuation = params.with_after(first.next.unwrap());
    let resumed = short.plans(&continuation);
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].statement, ReadStatement::CountResult(R::Page));
    let judge = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        rows_of(plan, "result").assert_searches_through("result", Access::PrimaryKey);
        rows_of(plan, "result").assert_search_constraint("result", "(tuple>?)");
        assert!(!sorts_the_page(plan));
    };
    let actual = plan(&resumed[0]);
    judge(&actual);
    let mutant = rewritten(&actual, |detail| {
        detail.replace("SEARCH result USING PRIMARY KEY (tuple>?)", "SCAN result")
    });
    failure_of("result page without tuple seek", || judge(&mutant));
}

/// The valued continuation with most documents kept by both parts. The
/// distinct numeric values leave nearly one group per matched document.
fn broad_continuation(store: &Counting) -> CountParams {
    let params = counting(vec![field("n")])
        .with_predicates([
            Predicate::equal_to("status", "filed"),
            Predicate::tag("bulk"),
        ])
        .with_limit(5);
    let first = store.count(&params);
    params.with_after(first.next.expect("more distinct groups"))
}

/// The matched-document shape, forced independently of the page's choice:
/// every matched document reaches its values before grouping and sorting.
fn forced_matched_work(store: &Counting) -> norn_store::CountWork {
    use norn_db::rusqlite::StatementStatus;
    let connection =
        norn_db::connect_read_only(&store._scratch.database()).expect("the fixture's database");
    let mut statement = connection.prepare(
        "SELECT MIN(g1.raw), COUNT(DISTINCT d.id)
         FROM documents AS d CROSS JOIN document_fields AS g1
           ON g1.document = d.id AND g1.key = 'n' AND +g1.typed >= ?1
         WHERE d.id IN (SELECT fv.document FROM document_fields AS fv WHERE fv.key = 'status' AND fv.raw = 'filed')
           AND d.id IN (SELECT tg.document FROM document_tags AS tg WHERE tg.folded_name = 'bulk')
         GROUP BY g1.typed HAVING COALESCE(g1.typed, 0) > ?1 ORDER BY g1.typed LIMIT 6",
    ).expect("the forced matched shape");
    let position = decimal_order().sort_key("4").expect("a numeric position");
    let tallies = statement
        .query_map([position], |_| Ok(()))
        .expect("running the control")
        .collect::<Result<Vec<_>, _>>()
        .expect("reading the control");
    norn_store::CountWork {
        statements: 1,
        tallies_read: tallies.len() as u64,
        full_scan_steps: statement.get_status(StatementStatus::FullscanStep) as u64,
        sorts: statement.get_status(StatementStatus::Sort) as u64,
        vm_steps: statement.get_status(StatementStatus::VmStep) as u64,
    }
}

/// Walked valued section: broadly filtered continuation costs its page,
/// seeks its position and tests each document, small parts drive immediately,
/// and a walk finishes each leading group before resuming.
#[test]
fn walked_valued_section_plan_continuation_small_part_and_group_completion() {
    let small = Counting::with_bulk("count-broad-small", 128);
    let large = Counting::with_bulk("count-broad-large", 512);

    // 1. Broadly filtered continuation costs its page (control grows >3x).
    let judge_eq = |s: norn_store::CountWork, l: norn_store::CountWork| {
        assert_eq!(s.vm_steps, l.vm_steps);
    };
    let control = (forced_matched_work(&small), forced_matched_work(&large));
    assert!(control.1.vm_steps > control.0.vm_steps * 3);
    failure_of("a continuation forced from the matched set", || {
        judge_eq(control.0, control.1)
    });
    let work = (
        small.count(&broad_continuation(&small)).work,
        large.count(&broad_continuation(&large)).work,
    );
    judge_eq(work.0, work.1);

    // 2. Walked valued section seeks its leading index and tests each document.
    let judge_walked = |plan: &QueryPlan, bar: &LeadBar| {
        plan.assert_no_full_scan();
        rows_of(plan, "g1").assert_searches_through(bar.member.table(), Access::Index(bar.index));
        let constraint = match bar.member {
            GroupMember::Field(FieldOrder::Raw) => "(key=? AND raw>? AND raw<?)",
            GroupMember::Field(FieldOrder::Typed) => "(key=? AND typed>? AND typed<?)",
            GroupMember::Tag => "(folded_name>? AND folded_name<?)",
        };
        rows_of(plan, "g1").assert_search_constraint(bar.member.table(), constraint);
        judge_by_document(plan, "fv", GroupMember::Field(FieldOrder::Raw));
        rows_of(plan, "tg").assert_searches_through(
            "document_tags",
            Access::Index("document_tags_document_ordinal"),
        );
        rows_of(plan, "tg").assert_search_constraint("document_tags", "(document=?)");
        assert!(!sorts_the_page(plan));
    };
    for bar in LEAD_BARS {
        let params = counting(vec![(bar.key)()]).with_limit(1).with_predicates([
            Predicate::equal_to("status", "filed"),
            Predicate::tag("bulk"),
        ]);
        let label = if bar.member == GroupMember::Tag {
            "a"
        } else {
            bar.label
        };
        let continued = small.resumed(&params, &[Some(label)]);
        let plans = small.plans(&continued);
        let window = plans
            .iter()
            .find(|p| p.statement == ReadStatement::Count(CountStatement::ValuedWindow(bar.member)))
            .expect("a walk reads its window");
        judge_valued(&plan(window), bar, true);
        assert!(window.filters.is_empty());
        reads_of(&window.plan).assert_reads_none_of(DOCUMENT_PAYLOAD);
        let walked = plans
            .iter()
            .find(|p| p.statement == ReadStatement::Count(CountStatement::ValuedLead(bar.member)))
            .map(plan)
            .expect("a walked tally section");
        judge_walked(&walked, bar);
        let scanned = rewritten(&walked, |detail| {
            if detail.starts_with("SEARCH g1 ") {
                "SCAN g1".to_string()
            } else {
                detail.to_string()
            }
        });
        failure_of("a walked section scanning its leading rows", || {
            judge_walked(&scanned, bar)
        });
        for alias in ["fv", "tg"] {
            let set = rewritten(&walked, |detail| {
                if detail.starts_with(&format!("SEARCH {alias} ")) {
                    format!("SEARCH {alias} USING INDEX wrong_value_index (value=?)")
                } else {
                    detail.to_string()
                }
            });
            failure_of("a walked part reading its whole matched set", || {
                judge_walked(&set, bar)
            });
        }
    }

    // 3. A small part drives immediately before any window or document span.
    let small_part = counting(vec![field("n")]).with_limit(2).with_predicates([
        Predicate::tag("draft"),
        Predicate::equal_to("status", "open"),
    ]);
    judge_narrow(&small, &large, &small_part);
    for store in [&small, &large] {
        let plans = store.plans(&small_part);
        let valued = plan_of(
            &plans,
            CountStatement::ValuedLead(GroupMember::Field(FieldOrder::Typed)),
        );
        judge_valued_driven(&valued, &LEAD_BARS[1]);
        assert!(!plans.iter().any(|plan| matches!(
            plan.statement,
            ReadStatement::Count(CountStatement::ValuedWindow(_))
                | ReadStatement::Find(FindStatement::DocumentSpan)
        )));
    }

    // 4. A window inside a repeated leading value finishes the whole group.
    let documents = (0..192)
        .map(|at| {
            tagged(
                document(&format!("walk/{at:04}.md"), &format!("hash-{at}"), "body\n")
                    .with_frontmatter(
                        Some(map(vec![
                            (
                                "n",
                                texts(&[&format!("{:02}", at / 24), &(at / 24).to_string()]),
                            ),
                            (
                                "status",
                                string(if at % 4 == 0 { "closed" } else { "filed" }),
                            ),
                            ("aliases", string(&format!("a{}", at % 3))),
                        ])),
                        &declared(),
                    ),
                &[
                    if at % 2 == 0 { "Work" } else { "work" },
                    &format!("g{}", at / 24),
                ],
            )
        })
        .collect();
    let group_store = Counting::with_documents("count-walk-groups", documents);
    for by in [
        vec![field("n")],
        vec![GroupKey::tag()],
        vec![field("n"), field("aliases")],
    ] {
        let params = counting(by.clone()).with_predicates([
            Predicate::equal_to("status", "filed"),
            Predicate::tag("work"),
        ]);
        let whole = group_store.count(&params.clone().with_limit(1000)).tallies;
        if by == vec![field("n")] {
            assert_eq!(
                whole,
                (0..8)
                    .map(|at| tally(
                        &[Some(&if at == 0 {
                            "0".to_string()
                        } else {
                            format!("{at:02}")
                        })],
                        18
                    ))
                    .collect::<Vec<_>>()
            );
        }
        for limit in [1, 3] {
            assert_eq!(drained(&group_store, &params, limit), whole);
        }
    }
}

/// After an empty window a part within the doubled budget drives the rest of
/// the page, and a single-key continuation skips its whole position group.
#[test]
fn budget_switch_and_dominant_position_group_skip() {
    // 1. Part within doubled budget drives the rest of the page.
    {
        let fixture = |label: &str, bulk| {
            let mut store = Counting::with_bulk(label, bulk);
            let documents = (10000..10009)
                .map(|at| {
                    tagged(
                        document(&format!("late/{at}.md"), &format!("hash-{at}"), "body\n")
                            .with_frontmatter(
                                Some(map(vec![
                                    ("status", string("filed")),
                                    ("n", string(&at.to_string())),
                                ])),
                                &declared(),
                            ),
                        &["small"],
                    )
                })
                .collect::<Vec<_>>();
            write_documents(&mut store.store.begin_request(), &documents);
            store
        };
        let small = fixture("count-later-driver-small", 128);
        let large = fixture("count-later-driver-large", 512);
        let params = counting(vec![field("n")]).with_limit(1).with_predicates([
            Predicate::equal_to("status", "filed"),
            Predicate::tag("small"),
        ]);
        let params = small.resumed(&params, &[Some("50")]);
        judge_narrow(&small, &large, &params);
        assert_eq!(
            small.count(&params).tallies,
            vec![tally(&[Some("10000")], 1)]
        );
        for store in [&small, &large] {
            let plans = store.plans(&params);
            let valued = plans
                .iter()
                .filter(|plan| {
                    plan.statement
                        == ReadStatement::Count(CountStatement::ValuedLead(GroupMember::Field(
                            FieldOrder::Typed,
                        )))
                })
                .map(plan)
                .collect::<Vec<_>>();
            assert_eq!(valued.len(), 2, "one window, then the matched set");
            valued[0].assert_no_full_scan();
            rows_of(&valued[0], "g1")
                .assert_searches_through("document_fields", Access::Index("document_fields_typed"));
            rows_of(&valued[0], "g1")
                .assert_search_constraint("document_fields", "(key=? AND typed>? AND typed<?)");
            assert!(!sorts_the_page(&valued[0]));
            judge_valued_driven(&valued[1], &LEAD_BARS[1]);
            assert!(
                plans
                    .iter()
                    .any(|plan| plan.statement == ReadStatement::Find(FindStatement::DocumentSpan))
            );
        }
    }

    // 2. Single-key continuation skips its whole dominant position group.
    {
        let fixture = |label: &str, size: usize| {
            let documents = (0..size)
                .map(|at| {
                    let value = if at < size - 16 {
                        0
                    } else {
                        at - (size - 16) + 1
                    };
                    tagged(
                        document(
                            &format!("dominant/{at:05}.md"),
                            &format!("hash-{at}"),
                            "body\n",
                        )
                        .with_frontmatter(
                            Some(map(vec![
                                ("status", string("filed")),
                                ("n", string(&value.to_string())),
                            ])),
                            &declared(),
                        ),
                        &["bulk"],
                    )
                })
                .collect();
            Counting::with_documents(label, documents)
        };
        let small = fixture("count-position-group-small", 128);
        let large = fixture("count-position-group-large", 512);
        let params = counting(vec![field("n")]).with_limit(5).with_predicates([
            Predicate::equal_to("status", "filed"),
            Predicate::tag("bulk"),
        ]);
        let params = small.resumed(&params, &[Some("0")]);
        let (at_small, at_large) = (small.count(&params), large.count(&params));
        let expected = (1..=5)
            .map(|at| tally(&[Some(&at.to_string())], 1))
            .collect::<Vec<_>>();
        assert_eq!(at_small.tallies, expected);
        assert_eq!(at_large.tallies, expected);
        assert_eq!(at_small.work, at_large.work);
        assert_eq!(at_large.work.full_scan_steps, 0);
        for store in [&small, &large] {
            let plans = store.plans(&params);
            assert!(plans.iter().any(|plan| matches!(
                plan.statement,
                ReadStatement::Count(CountStatement::ValuedWindow(_))
            )));
            judge_valued(
                &plan_of(
                    &plans,
                    CountStatement::ValuedLead(GroupMember::Field(FieldOrder::Typed)),
                ),
                &LEAD_BARS[1],
                true,
            );
        }
    }
}

/// Null section scales with its matches (not the vault) even when the valued
/// section walks, and drives from a small part in either predicate order.
#[test]
fn null_section_scales_with_matches_and_small_part_in_either_order() {
    use norn_db::rusqlite::StatementStatus;

    // 1. Broad fixed match in null section while vault grows 4x (512 -> 2048).
    {
        let fixture = |label: &str, vault: usize| {
            let documents = (0..vault - 7)
                .map(|at| {
                    let matched = at < 160;
                    let mut fields =
                        vec![("status", string(if matched { "kept" } else { "other" }))];
                    if matched && at >= 32 {
                        fields.push(("n", string(&(at - 32).to_string())));
                    }
                    tagged(
                        document(
                            &format!("fixed/{at:05}.md"),
                            &format!("hash-{at}"),
                            "body\n",
                        )
                        .with_frontmatter(Some(map(fields)), &declared()),
                        &[if matched { "kept" } else { "other" }],
                    )
                })
                .collect();
            Counting::with_documents(label, documents)
        };
        let small = fixture("count-null-fixed-small", 512);
        let large = fixture("count-null-fixed-large", 2048);
        let params = counting(vec![field("n")]).with_limit(5).with_predicates([
            Predicate::equal_to("status", "kept"),
            Predicate::tag("kept"),
        ]);
        let judge = |small: norn_store::CountWork, large: norn_store::CountWork| {
            assert_eq!(small, large, "a fixed null match grew with the vault");
        };
        let control = |store: &Counting| {
            let connection = norn_db::connect_read_only(&store._scratch.database())
                .expect("the fixture's database");
            let mut statement = connection
                .prepare(
                    "SELECT COUNT(DISTINCT d.id) FROM documents AS d
                 WHERE NOT EXISTS (SELECT 1 FROM document_fields AS m
                     WHERE m.document = d.id AND m.key = 'n' AND +m.typed IS NOT NULL)
                   AND EXISTS (SELECT 1 FROM document_fields AS fv
                     WHERE fv.document = d.id AND fv.key = 'status' AND +fv.raw = 'kept')
                   AND EXISTS (SELECT 1 FROM document_tags AS tg
                     WHERE tg.document = d.id AND +tg.folded_name = 'kept')
                 HAVING COUNT(*) > 0 LIMIT 6",
                )
                .expect("the walked null control");
            let tallies = statement
                .query_map([], |row| row.get::<_, i64>(0))
                .expect("running the control")
                .collect::<Result<Vec<_>, _>>()
                .expect("reading the control");
            assert_eq!(tallies, vec![32]);
            norn_store::CountWork {
                statements: 1,
                tallies_read: tallies.len() as u64,
                full_scan_steps: statement.get_status(StatementStatus::FullscanStep) as u64,
                sorts: statement.get_status(StatementStatus::Sort) as u64,
                vm_steps: statement.get_status(StatementStatus::VmStep) as u64,
            }
        };
        let controls = (control(&small), control(&large));
        assert!(controls.1.vm_steps > controls.0.vm_steps * 3);
        failure_of("a null section walking the vault", || {
            judge(controls.0, controls.1)
        });
        let (at_small, at_large) = (small.count(&params), large.count(&params));
        assert_eq!(at_small.tallies, at_large.tallies);
        assert_eq!(at_small.tallies.first(), Some(&tally(&[None], 32)));
        judge(at_small.work, at_large.work);
        assert_eq!(at_large.work.full_scan_steps, 0);
        for store in [&small, &large] {
            let plans = store.plans(&params);
            assert!(plans.iter().any(|plan| matches!(
                plan.statement,
                ReadStatement::Count(CountStatement::ValuedWindow(_))
            )));
            judge_unvalued(
                &plan_of(
                    &plans,
                    CountStatement::UnvaluedLead(GroupMember::Field(FieldOrder::Typed)),
                ),
                GroupMember::Field(FieldOrder::Typed),
                true,
            );
        }
    }

    // 2. Null section drives from small part in either predicate order (384 -> 1536).
    {
        let fixture = |label: &str, vault: usize| {
            let documents = (0..vault - 7)
                .map(|at| {
                    let mut fields = vec![("status", string("filed"))];
                    if at < 32 {
                        fields.push(("n", string(&at.to_string())));
                    }
                    tagged(
                        document(
                            &format!("parts/{at:05}.md"),
                            &format!("hash-{at}"),
                            "body\n",
                        )
                        .with_frontmatter(Some(map(fields)), &declared()),
                        &[if at < 64 { "small" } else { "other" }],
                    )
                })
                .collect();
            Counting::with_documents(label, documents)
        };
        let small = fixture("count-null-parts-small", 384);
        let large = fixture("count-null-parts-large", 1536);
        let judge =
            |small, large| assert_eq!(small, large, "a null driver followed the broad part");
        let control = |store: &Counting| {
            let connection = norn_db::connect_read_only(&store._scratch.database())
                .expect("the fixture's database");
            let mut statement = connection
                .prepare(
                    "SELECT COUNT(DISTINCT d.id) FROM documents AS d
                 WHERE NOT EXISTS (SELECT 1 FROM document_fields AS m
                     WHERE m.document = d.id AND m.key = 'n' AND +m.typed IS NOT NULL)
                   AND d.id IN (SELECT fv.document FROM document_fields AS fv
                     WHERE fv.key = 'status' AND fv.raw = 'filed')
                   AND EXISTS (SELECT 1 FROM document_tags AS tg
                     WHERE tg.document = d.id AND +tg.folded_name = 'small')
                 HAVING COUNT(*) > 0 LIMIT 6",
                )
                .expect("the broad-first null control");
            let rows = statement
                .query_map([], |row| row.get::<_, i64>(0))
                .expect("running the control")
                .collect::<Result<Vec<_>, _>>()
                .expect("reading the control");
            assert_eq!(rows, vec![32]);
            statement.get_status(StatementStatus::VmStep) as u64
        };
        let controls = (control(&small), control(&large));
        assert!(controls.1 > controls.0 * 3);
        failure_of("a null section driven by its first broad part", || {
            judge(controls.0, controls.1)
        });
        for predicates in [
            vec![
                Predicate::equal_to("status", "filed"),
                Predicate::tag("small"),
            ],
            vec![
                Predicate::tag("small"),
                Predicate::equal_to("status", "filed"),
            ],
        ] {
            let params = counting(vec![field("n")])
                .with_limit(5)
                .with_predicates(predicates);
            let (at_small, at_large) = (small.count(&params), large.count(&params));
            assert_eq!(at_small.tallies, at_large.tallies);
            assert_eq!(at_small.tallies.first(), Some(&tally(&[None], 32)));
            judge(at_small.work.vm_steps, at_large.work.vm_steps);
            assert_eq!(at_small.work, at_large.work);
            assert_eq!(at_large.work.full_scan_steps, 0);
            for store in [&small, &large] {
                let null = plan_of(
                    &store.plans(&params),
                    CountStatement::UnvaluedLead(GroupMember::Field(FieldOrder::Typed)),
                );
                judge_unvalued(&null, GroupMember::Field(FieldOrder::Typed), true);
                rows_of(&null, "tg").assert_searches_through(
                    "document_tags",
                    Access::Index("document_tags_folded_name"),
                );
            }
        }
    }
}

#[test]
fn count_retention_capacity_quota_and_inspection_have_distinct_outcomes() {
    use norn_store::CountRetentionPolicy;
    use std::time::{Duration, Instant};
    let mut store = Counting::with_bulk("count-retention-policy", 64);
    // Policy is set before handles are minted; reopen the fixture's store reader.
    drop(store.reader);
    store
        .store
        .set_count_retention(CountRetentionPolicy {
            max_results: 1,
            ..CountRetentionPolicy::default()
        })
        .expect("policy before reader");
    store.reader = Arc::new(store.store.open_reader().reader.unwrap());
    let params = counting(vec![field("status"), field("n")]).with_limit(2);
    let now = Instant::now();
    // Explaining a discarded report consumes no retained slot.
    for _ in 0..3 {
        store.plans(&params);
    }
    let first = store
        .snapshot()
        .count_with_time(&params, &declared(), now)
        .unwrap();
    assert!(first.next.as_ref().unwrap().retained_count_id().is_some());
    let other = params.clone().with_predicates([Predicate::tag("bulk")]);
    let fallback = store
        .snapshot()
        .count_with_time(&other, &declared(), now)
        .unwrap();
    let legacy = fallback.next.unwrap();
    assert!(legacy.retained_count_id().is_none());
    let continuation = other.with_after(legacy);
    assert!(matches!(
        store
            .snapshot()
            .count_with_time(&continuation, &declared(), now),
        Err(PageRefusal::CountResultCapacity {
            retry_after_millis: Some(_)
        })
    ));
    write_documents(
        &mut store.store.begin_request(),
        &[document("moved.md", "moved", "body")],
    );
    let late = now + Duration::from_secs(601);
    let admitted = store
        .snapshot()
        .count_with_time(&continuation, &declared(), late)
        .unwrap();
    assert!(
        admitted
            .next
            .as_ref()
            .unwrap()
            .retained_count_id()
            .is_some()
    );
    assert_eq!(admitted.moved, vec![norn_wire::Moved::Generation]);
    assert_eq!(
        admitted.tallies,
        vec![
            tally(&[Some("filed"), Some("2")], 1),
            tally(&[Some("filed"), Some("3")], 1)
        ]
    );

    drop(store);
    let mut store = Counting::with_bulk("count-quota-policy", 64);
    drop(store.reader);
    store
        .store
        .set_count_retention(CountRetentionPolicy {
            max_result_bytes: Some(8192),
            ..CountRetentionPolicy::default()
        })
        .unwrap();
    store.reader = Arc::new(store.store.open_reader().reader.unwrap());
    // Wide keys exceed the configured relation quota; the source remains readable.
    let wide = (0..32)
        .map(|at| {
            document(&format!("wide/{at}.md"), &format!("wide-{at}"), "body").with_frontmatter(
                Some(map(vec![
                    ("status", string(&format!("{at}-{}", "x".repeat(4096)))),
                    ("n", string("1")),
                ])),
                &declared(),
            )
        })
        .collect::<Vec<_>>();
    write_documents(&mut store.store.begin_request(), &wide);
    let fallback = store.count(&params);
    assert!(
        fallback
            .next
            .as_ref()
            .unwrap()
            .retained_count_id()
            .is_none()
    );
    assert_eq!(
        store
            .snapshot()
            .count(&params.with_after(fallback.next.unwrap()), &declared())
            .unwrap_err(),
        PageRefusal::CountResultStorageFull
    );
    assert_eq!(store.count(&counting(Vec::new())).tallies[0].count, 103);
}

#[test]
fn single_page_multi_key_count_stays_inline_without_temp_db_and_spills_past_limit() {
    use std::time::{Duration, Instant};

    let store = Counting::with_bulk("count-inline-multi-key", 8);
    let budget = norn_store::ReadBudget::new(norn_store::ReadBudgetPolicy::default());
    let reader = Arc::new(store.store.reader_pool(&budget));
    let params = counting(vec![GroupKey::field("status"), GroupKey::field("n")]);

    // Single-page multi-key count fits within limit=50: returns all tallies in
    // exact tuple order without opening a temporary SQLite builder or reader.
    let before = budget.census();
    let inline = reader
        .acquire(
            norn_store::ReadNeed::SourceAndScratch,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap()
        .unwrap()
        .establish()
        .unwrap()
        .count(&params.clone().with_limit(50), &declared())
        .unwrap();
    let after_inline = budget.census();
    assert!(inline.next.is_none());
    assert!(!inline.tallies.is_empty());
    assert_eq!(
        after_inline.connections_opened - before.connections_opened,
        1,
        "single-page inline multi-key count should open only the source connection, not scratch DBs"
    );
    // `count_plans` matches `count` and lists no CountResult statements when inline.
    let inline_plans = store.plans(&params.clone().with_limit(50));
    assert!(
        inline_plans
            .iter()
            .all(|plan| !matches!(plan.statement, ReadStatement::CountResult(_))),
        "inline multi-key count_plans should not run CountResult statements: {inline_plans:?}"
    );

    // Deferred scratch setup in `count_plans` appears after the source
    // statement that triggers the spill and before `Insert`.
    let spilled_plans = store.plans(&params.clone().with_limit(2));
    let first_create = spilled_plans
        .iter()
        .position(|plan| {
            matches!(
                plan.statement,
                ReadStatement::CountResult(norn_store::CountResultStatement::Create)
            )
        })
        .expect("spilled multi-key count creates a temporary result");
    let first_insert = spilled_plans
        .iter()
        .position(|plan| {
            matches!(
                plan.statement,
                ReadStatement::CountResult(norn_store::CountResultStatement::Insert)
            )
        })
        .expect("spilled multi-key count inserts rows");
    let first_source = spilled_plans
        .iter()
        .position(|plan| {
            matches!(
                plan.statement,
                ReadStatement::Count(
                    norn_store::CountStatement::UnvaluedLead(_)
                        | norn_store::CountStatement::ValuedLead(_)
                )
            )
        })
        .expect("spilled multi-key count runs a source query");
    assert!(
        first_source < first_create && first_create < first_insert,
        "deferred scratch setup must follow its triggering source scan and precede Insert: {spilled_plans:?}"
    );

    // Same query with limit=2 exceeds inline capacity and spills cleanly to a
    // retained result whose drained pages match the inline tallies exactly.
    let mut drained = Vec::new();
    let mut page_req = params.with_limit(2);
    loop {
        let page = reader
            .acquire(
                norn_store::ReadNeed::SourceAndScratch,
                Instant::now() + Duration::from_secs(5),
            )
            .unwrap()
            .unwrap()
            .establish()
            .unwrap()
            .count(&page_req, &declared())
            .unwrap();
        if drained.is_empty() {
            assert!(
                page.next
                    .as_ref()
                    .and_then(|cursor| cursor.retained_count_id())
                    .is_some(),
                "multi-page count should spill to a retained result"
            );
        }
        drained.extend(page.tallies);
        match page.next {
            Some(next) => page_req = page_req.with_after(next),
            None => break,
        }
    }
    assert_eq!(drained, inline.tallies);
}

fn assert_linear_drain(small: u64, large: u64, label: &str) {
    assert!(
        large <= small * 5,
        "four times the tallies exceeded linear drain work: {label}: {small} -> {large}"
    );
}
