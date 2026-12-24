//! A count's summary: the total and each key's own breakdown, held against
//! hand-counted numbers, against the ordinary counts it stands for, and
//! against the work it may cost.

use super::*;
use crate::common::{dated_order, unread_block};
use norn_store::{
    Change, DEFAULT_SUMMARY_GROUPS, DerivedFinding, IncrementProvenance, MAX_PAGE, ReadBound,
    STANDING_KEYS,
};
use norn_wire::{
    AnswerAdvisory, ComparedBy, CountReport, CountSummary, DateSummary, FindingKind, KeySummary,
};

const DATED_SCHEMA: &str = "summary-schema";

/// `status` and `project` declared as text, `due` declared a date. `when` is
/// left undeclared.
fn dated() -> ContentModel {
    ContentModel::under(DATED_SCHEMA)
        .declare("status")
        .declare("project")
        .declare_field("due", FieldDeclaration::date(dated_order()))
}

/// A store under [`dated`] holding `documents`, `(path, fields)` each.
fn dated_store(
    label: &str,
    documents: Vec<(String, Vec<(&str, FrontmatterValue)>)>,
) -> (Scratch, Store, Arc<SnapshotReader>) {
    let scratch = Scratch::new(label);
    let mut store = scratch.open();
    store
        .begin_request()
        .pin_vault_schema(DATED_SCHEMA.as_bytes(), DATED_SCHEMA)
        .unwrap();
    let facts: Vec<_> = documents
        .into_iter()
        .map(|(at, fields)| {
            document(&at, &format!("hash-{at}"), "body\n")
                .with_frontmatter(Some(map(fields)), &dated())
        })
        .collect();
    write_documents(&mut store.begin_request(), &facts);
    let reader = Arc::new(store.open_reader().reader.unwrap());
    (scratch, store, reader)
}

/// One of every shape a summary counts:
///
/// | path | status | project | due |
/// |---|---|---|---|
/// | `a.md` | `draft` | `[p, q]` | `2026-03-04Z` |
/// | `b.md` | `draft` | `[p]` | `2026-03-04` |
/// | `c.md` | `done` | `[p, p]` | `2026-01-09` |
/// | `d.md` | `done` | `[]` | `soon` |
/// | `e.md` | | null | `[2026-02-01, soon]` |
/// | `f.md` | null | `q` | `[2026-12-31, null]` |
/// | `g.md` | `"null"` | `p` | `[]` |
/// | `h.md` | `"null"` | | |
/// | `i.md` | unreadable | | |
/// | `j.md` | `draft` | | null |
///
/// `when` holds what `due` does on `a.md` to `c.md`.
fn known(label: &str) -> (Scratch, Store, Arc<SnapshotReader>) {
    use FrontmatterValue::{Null, Sequence};
    let row = |at: &str, fields: Vec<(&'static str, FrontmatterValue)>| (at.to_string(), fields);
    let (scratch, mut store, reader) = dated_store(
        label,
        vec![
            row(
                "a.md",
                vec![
                    ("status", string("draft")),
                    ("project", texts(&["p", "q"])),
                    ("due", string("2026-03-04Z")),
                    ("when", string("2026-03-04Z")),
                ],
            ),
            row(
                "b.md",
                vec![
                    ("status", string("draft")),
                    ("project", texts(&["p"])),
                    ("due", string("2026-03-04")),
                    ("when", string("2026-03-04")),
                ],
            ),
            row(
                "c.md",
                vec![
                    ("status", string("done")),
                    ("project", texts(&["p", "p"])),
                    ("due", string("2026-01-09")),
                    ("when", string("2026-01-09")),
                ],
            ),
            row(
                "d.md",
                vec![
                    ("status", string("done")),
                    ("project", texts(&[])),
                    ("due", string("soon")),
                ],
            ),
            row(
                "e.md",
                vec![("project", Null), ("due", texts(&["2026-02-01", "soon"]))],
            ),
            row(
                "f.md",
                vec![
                    ("status", Null),
                    ("project", string("q")),
                    ("due", Sequence(vec![string("2026-12-31"), Null])),
                ],
            ),
            row(
                "g.md",
                vec![
                    ("status", string("null")),
                    ("project", string("p")),
                    ("due", texts(&[])),
                ],
            ),
            row("h.md", vec![("status", string("null"))]),
            row("i.md", vec![("status", string("draft"))]),
            row("j.md", vec![("status", string("draft")), ("due", Null)]),
        ],
    );
    let mut finding = unread_block("i.md");
    finding.kind = FindingKind::UnreadableDocument;
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Unreadable {
                path: crate::common::path("i.md"),
            }],
            &[DerivedFinding {
                facts: finding,
                replaces: None,
                bytes_hash: None,
            }],
            &dated(),
        )
        .unwrap();
    (scratch, store, reader)
}

fn established(reader: &Arc<SnapshotReader>) -> Snapshot {
    reader.try_take().unwrap().establish().unwrap()
}

/// The summary in `counted`, which holds no tally and no cursor beside it.
fn summary_of(counted: Counted) -> CountSummary {
    assert!(counted.tallies.is_empty() && counted.next.is_none() && counted.moved.is_empty());
    let (_, _, report) = counted.into_report();
    match report {
        CountReport::Summary(summary) => summary,
        other => panic!("a summary answered {other:?}"),
    }
}

fn groups(values: &[(&str, u64)]) -> Vec<Tally> {
    values
        .iter()
        .map(|(value, count)| tally(&[Some(value)], *count))
        .collect()
}

fn dates(earliest: &str, latest: &str, not_a_date: u64) -> DateSummary {
    DateSummary::new(Some(earliest.into()), Some(latest.into()), not_a_date)
}

/// **Every number of a summary, counted by hand.** The total counts each
/// document once, the unreadable one too, and each key's groups are its own.
/// A limit cuts the value groups alone and says how many it left out; the
/// date range and the special groups are whatever they were.
#[test]
fn a_summary_answers_the_total_and_each_keys_own_groups_and_dates() {
    let (_scratch, _store, reader) = known("summary-known");
    let params = counting(vec![field("status"), field("project"), field("due")]).summarized();
    let count = |params: &CountParams| established(&reader).count(params, &dated()).unwrap();
    let due = |shown: &[(&str, u64)], omitted| {
        KeySummary::new(field("due"), 2, 2, groups(shown), omitted).with_dates(dates(
            "2026-01-09",
            "2026-12-31",
            3,
        ))
    };
    let counted = count(&params);
    // A date stating an offset stands in one order with ones stating none, and
    // in one group where they read as one instant, as the field's own count.
    assert_eq!(
        counted.advisories,
        [AnswerAdvisory::mixed_offset("due", ComparedBy::Group)]
    );
    assert!(counted.unsatisfied.is_empty());
    assert_eq!(
        summary_of(counted),
        CountSummary::new(
            10,
            [
                KeySummary::new(
                    field("status"),
                    2,
                    0,
                    groups(&[("draft", 3), ("done", 2), ("null", 2)]),
                    0
                ),
                KeySummary::new(field("project"), 3, 1, groups(&[("p", 4), ("q", 2)]), 0),
                due(
                    &[
                        ("2026-03-04", 2),
                        ("2026-01-09", 1),
                        ("2026-02-01", 1),
                        ("2026-12-31", 1),
                    ],
                    0
                ),
            ]
        )
    );
    assert_eq!(
        summary_of(count(&params.clone().with_limit(1))),
        CountSummary::new(
            10,
            [
                KeySummary::new(field("status"), 2, 0, groups(&[("draft", 3)]), 2),
                KeySummary::new(field("project"), 3, 1, groups(&[("p", 4)]), 1),
                due(&[("2026-03-04", 2)], 3),
            ]
        )
    );

    // Narrowed to the documents holding a part, by a seek and by a test. The
    // label of the shared instant is the one those documents write.
    for predicates in [
        vec![Predicate::path("a.md")],
        vec![
            Predicate::has("when"),
            Predicate::equal_to("project", "q"),
            Predicate::not_equal_to("status", "done"),
        ],
    ] {
        assert_eq!(
            summary_of(count(&params.clone().with_predicates(predicates))),
            CountSummary::new(
                1,
                [
                    KeySummary::new(field("status"), 0, 0, groups(&[("draft", 1)]), 0),
                    KeySummary::new(field("project"), 0, 0, groups(&[("p", 1), ("q", 1)]), 0),
                    KeySummary::new(field("due"), 0, 0, groups(&[("2026-03-04Z", 1)]), 0)
                        .with_dates(dates("2026-03-04Z", "2026-03-04Z", 0)),
                ]
            )
        );
    }

    // Filters on a summarised field itself, one of which walks.
    for (part, expected) in [
        (
            Predicate::missing("due"),
            KeySummary::new(field("due"), 2, 0, [], 0).with_dates(DateSummary::new(None, None, 0)),
        ),
        (Predicate::has("due"), {
            let mut has = due(
                &[
                    ("2026-03-04", 2),
                    ("2026-01-09", 1),
                    ("2026-02-01", 1),
                    ("2026-12-31", 1),
                ],
                0,
            );
            has.missing = 0;
            has
        }),
    ] {
        let part = counting(vec![field("due")])
            .with_predicates([part])
            .summarized();
        assert_eq!(summary_of(count(&part)).keys, [expected]);
    }

    // A field no schema declares a date has no range, whatever it holds.
    let when = summary_of(count(&counting(vec![field("when")]).summarized()));
    assert_eq!(
        when.keys,
        [KeySummary::new(
            field("when"),
            6,
            0,
            groups(&[("2026-01-09", 1), ("2026-03-04", 1), ("2026-03-04Z", 1)]),
            0
        )]
    );
}

/// **No match is a summary of zeros, a part that cannot be applied among
/// them, and an unknown key is reported while the rest answers.** A key named
/// twice is broken down once, and a tag has no group of unusable values.
#[test]
fn an_empty_match_an_unknown_key_and_a_repeated_one_each_answer_every_named_key() {
    let (_scratch, _store, reader) = known("summary-empty");
    let count = |params: &CountParams| established(&reader).count(params, &dated()).unwrap();
    let asked = counting(vec![field("status"), field("due")]).summarized();
    let zeros = CountSummary::new(
        0,
        [
            KeySummary::new(field("status"), 0, 0, [], 0),
            KeySummary::new(field("due"), 0, 0, [], 0).with_dates(DateSummary::new(None, None, 0)),
        ],
    );
    let none = count(
        &asked
            .clone()
            .with_predicates([Predicate::path("nowhere/**")]),
    );
    assert!(none.unsatisfied.is_empty());
    assert_eq!(summary_of(none), zeros);
    let unapplied = count(
        &asked
            .clone()
            .with_predicates([Predicate::equal_to("stauts", "draft")]),
    );
    assert_eq!(
        unapplied.unsatisfied,
        [Unsatisfied::unknown_predicate_key(
            "stauts",
            vec!["status".to_string()]
        )]
    );
    assert_eq!(summary_of(unapplied), zeros);

    let mixed = count(
        &counting(vec![
            field("stauts"),
            field("status"),
            GroupKey::tag(),
            field("status"),
        ])
        .summarized(),
    );
    assert_eq!(
        mixed.unsatisfied,
        [Unsatisfied::unknown_group_key(
            "stauts",
            vec!["status".to_string()]
        )]
    );
    assert_eq!(
        summary_of(mixed),
        CountSummary::new(
            10,
            [
                KeySummary::new(field("stauts"), 9, 0, [], 0),
                KeySummary::new(
                    field("status"),
                    2,
                    0,
                    groups(&[("draft", 3), ("done", 2), ("null", 2)]),
                    0
                ),
                KeySummary::new(GroupKey::tag(), 9, 0, [], 0),
            ]
        )
    );
}

/// `summary` of one key as the ordinary count grouped by it alone answers:
/// its special groups, then its values by size, ties in the count's order.
fn expected_of(store: &Counting, params: &CountParams, key: &GroupKey, limit: usize) -> KeySummary {
    let alone = CountParams::new(vault())
        .with_by([key.clone()])
        .with_predicates(params.predicates.clone());
    let mut values = drained(store, &alone, 7);
    let mut special = |entry: GroupEntry| {
        let at = values
            .iter()
            .position(|tally| tally.group == [entry.clone()]);
        at.map_or(0, |at| values.remove(at).count)
    };
    let (missing, unusable) = (special(GroupEntry::missing()), special(UNUSABLE));
    values.sort_by_key(|tally| std::cmp::Reverse(tally.count));
    let omitted = values.len().saturating_sub(limit);
    values.truncate(limit);
    KeySummary::new(key.clone(), missing, unusable, values, omitted as u64)
}

/// **Each breakdown is the ordinary count of its key alone, ranked and cut,
/// and the total the count grouped by nothing**, whatever stands beside it,
/// over documents pairing every shape of one key with every shape of
/// another: at limits of one, about the groups there are, and past them,
/// under parts that drive the read, test it and leave it whole.
#[test]
fn each_breakdown_is_its_keys_own_count_ranked_and_the_total_the_ungrouped_count() {
    let store = mixed_store("summary-independent", &mixed_corpus());
    let keys = [
        field("status"),
        field("n"),
        GroupKey::tag(),
        field("aliases"),
    ];
    for predicates in [
        Vec::new(),
        vec![Predicate::tag("idea")],
        vec![Predicate::path("mixed/00*.md")],
        vec![Predicate::has("status")],
        vec![Predicate::missing("n")],
        vec![Predicate::not_equal_to("status", "draft")],
        vec![Predicate::tag("work"), Predicate::has("n")],
    ] {
        for limit in [1, 2, 3, 7, 8, 100] {
            let asked = counting(keys.to_vec())
                .with_predicates(predicates.clone())
                .with_limit(limit)
                .summarized();
            let whole = summary_of(store.count(&asked));
            let total = store.count(&counting(Vec::new()).with_predicates(predicates.clone()));
            assert_eq!(whole.total, total.tallies[0].count, "{predicates:?}");
            assert_eq!(whole.keys.len(), keys.len());
            for (key, answered) in keys.iter().zip(&whole.keys) {
                assert_eq!(
                    *answered,
                    expected_of(&store, &asked, key, limit as usize),
                    "{key:?} at {limit} under {predicates:?}"
                );
                // Alone, it says the same.
                let mut alone = asked.clone();
                alone.by = vec![key.clone()];
                assert_eq!(
                    summary_of(store.count(&alone)).keys.as_slice(),
                    std::slice::from_ref(answered),
                    "{key:?} alone under {predicates:?}"
                );
            }
        }
    }
}

/// **The range is the first and the last date a sort by the field answers**,
/// under a filter and without one.
#[test]
fn the_date_range_is_the_ends_of_a_sort_by_the_field() {
    let days: BTreeMap<String, String> = (0..40)
        .map(|at: usize| {
            let (month, day) = (at * 7 % 12 + 1, at * 11 % 28 + 1);
            (
                format!("{}/{at:02}.md", ["x", "y"][at % 2]),
                format!("2026-{month:02}-{day:02}"),
            )
        })
        .collect();
    let (_scratch, _store, reader) = dated_store(
        "summary-range",
        days.iter()
            .map(|(at, day)| (at.clone(), vec![("due", string(day))]))
            .collect(),
    );
    for predicates in [Vec::new(), vec![Predicate::path("y/**")]] {
        let end = |direction| {
            let params = FindParams::new(vault())
                .with_predicates(predicates.clone())
                .with_sort(Sort::new(SortKey::field("due"), direction))
                .with_limit(1);
            let found = established(&reader).find(&params, &dated()).unwrap();
            days[found.rows[0].path.as_str()].clone()
        };
        let asked = counting(vec![field("due")])
            .with_predicates(predicates.clone())
            .with_limit(1)
            .summarized();
        let summary = summary_of(established(&reader).count(&asked, &dated()).unwrap());
        assert_eq!(
            summary.keys[0].dates,
            Some(dates(
                &end(Direction::Ascending),
                &end(Direction::Descending),
                0
            ))
        );
    }
}

/// **A key with a group per document shows the limit's groups and counts the
/// rest**: ten without a limit, and at the ceiling every one a summary may
/// hold. Past it, at none, without a key and with a cursor it is refused.
#[test]
fn a_summary_counts_the_groups_it_leaves_out_and_refuses_past_its_ceiling() {
    let store = Counting::with_bulk("summary-cardinality", 1100);
    let titles = |params: &CountParams| {
        let summary = summary_of(store.count(params));
        assert_eq!(summary.total, 1107);
        let key = summary.keys.into_iter().next().unwrap();
        (key.groups, key.groups_omitted)
    };
    // `aliases` holds x and y twice each, and one value per bulk document.
    let asked = counting(vec![field("aliases")]).summarized();
    let (shown, omitted) = titles(&asked);
    assert_eq!(
        (shown.len(), omitted),
        (DEFAULT_SUMMARY_GROUPS, 1102 - DEFAULT_SUMMARY_GROUPS as u64)
    );
    assert_eq!(
        shown[..4],
        groups(&[("x", 2), ("y", 2), ("b0", 1), ("b1", 1)])
    );
    let most = u32::try_from(MAX_PAGE).unwrap();
    for (limit, left) in [(1, 1101), (2, 1100), (most, 1102 - u64::from(most))] {
        let (shown, omitted) = titles(&asked.clone().with_limit(limit));
        assert_eq!((shown.len() as u32, omitted), (limit, left));
    }
    let halved = counting(vec![field("aliases"), field("n")])
        .with_limit(most / 2)
        .summarized();
    assert_eq!(titles(&halved).0.len(), MAX_PAGE / 2);

    let refusal = |params: &CountParams| {
        store
            .snapshot()
            .count(params, &declared())
            .expect_err("a refused summary")
    };
    let bounded = |keys, limit| PageRefusal::OutOfBound {
        bound: ReadBound::SummaryGroups { keys, limit },
        given: keys * limit,
    };
    let past = refusal(&halved.clone().with_limit(most / 2 + 1));
    assert_eq!(past, bounded(2, MAX_PAGE / 2 + 1));
    assert!(past.to_string().contains("at most 1024 groups in all"));
    assert_eq!(refusal(&asked.clone().with_limit(0)), bounded(1, 0));
    assert_eq!(
        refusal(&counting(Vec::new()).summarized()),
        PageRefusal::EmptySummary
    );
    let cursor = store
        .count(&counting(vec![field("aliases")]).with_limit(1))
        .next
        .unwrap();
    assert_eq!(
        refusal(&asked.with_after(cursor)),
        PageRefusal::SummaryNotPaged
    );
}

/// **A summary reads one instant**: a document edited and one added after its
/// total was read are in none of its groups, and in the next summary's.
#[test]
fn an_edit_between_a_summarys_statements_is_not_seen() {
    let (_scratch, mut store, reader) = known("summary-instant");
    let asked = counting(vec![field("status"), field("due")]).summarized();
    let before = summary_of(established(&reader).count(&asked, &dated()).unwrap());
    let snapshot = established(&reader);
    let edited = std::rc::Rc::new(std::cell::Cell::new(false));
    let landed = std::rc::Rc::clone(&edited);
    induced_failure::before_next_summary_groups(move || {
        let facts = ["a.md", "new.md"].map(|at| {
            document(at, "hash-edited", "body\n").with_frontmatter(
                Some(map(vec![
                    ("status", string("edited")),
                    ("due", string("2020-01-01")),
                ])),
                &dated(),
            )
        });
        write_documents(&mut store.begin_request(), &facts);
        landed.set(true);
    });
    let during = summary_of(snapshot.count(&asked, &dated()).unwrap());
    assert!(edited.get(), "the edit landed inside the summary");
    assert_eq!(during, before);
    drop(snapshot);
    let after = summary_of(established(&reader).count(&asked, &dated()).unwrap());
    assert_eq!(after.total, before.total + 1);
    assert_eq!(
        after.keys[1].dates.as_ref().unwrap().earliest.as_deref(),
        Some("2020-01-01")
    );
}

/// **A summary walks the documents once whatever keys it names, and reads
/// each key's groups off that key's index.** Unfiltered, its full scan grows
/// by one step a document and its statements not at all; narrowed, it costs
/// the documents its parts match at any vault size. Naming a key adds that
/// key's cost and never multiplies another's.
///
/// Control: with the key's value index dropped, its groups are no index's.
#[test]
fn a_summary_walks_the_documents_once_and_reads_each_keys_groups_off_its_index() {
    let small = Counting::with_bulk("summary-work-small", 30);
    let mut large = Counting::with_bulk("summary-work-large", 180);
    let keys = || vec![field("status"), field("n"), GroupKey::tag()];
    let whole = counting(keys()).summarized();

    let judge = |plans: &[CountPlan]| {
        let standings = plan_of(plans, CountStatement::Standings);
        // The documents are scanned once, inside a co-routine and off an
        // index, and every key's probe of one seeks its rows by the document,
        // or its own row where it holds no projection.
        let (scans, probes): (Vec<&str>, Vec<&str>) = standings
            .rows()
            .iter()
            .map(|row| row.detail.as_str())
            .filter(|detail| detail.starts_with("SCAN ") || detail.starts_with("SEARCH "))
            .partition(|detail| detail.starts_with("SCAN "));
        let documents = scans.iter().filter(|scan| scan.starts_with("SCAN d "));
        assert_eq!((documents.count(), scans.len()), (1, 2), "{scans:?}");
        let covered = scans.iter().any(|scan| scan.contains("COVERING INDEX"));
        assert!(covered, "{scans:?}");
        let own_row = "SEARCH readable USING INTEGER PRIMARY KEY (rowid=?)";
        assert!(probes.len() >= keys().len(), "{probes:?}");
        for probe in probes {
            assert!(probe.contains("(document=?") || probe == own_row, "{probe}");
        }
        for bar in LEAD_BARS {
            let ranked = plan_of(plans, CountStatement::RankedGroups(bar.member));
            ranked.assert_no_full_scan();
            rows_of(&ranked, "g1")
                .assert_searches_through(bar.member.table(), Access::Index(bar.index));
            assert!(!sorts_the_page(&ranked), "{:?}", ranked.rows());
            if bar.member != GroupMember::Field(FieldOrder::Raw) {
                let labels = plan_of(plans, CountStatement::RankedLabels(bar.member));
                labels.assert_no_full_scan();
                rows_of(&labels, "g1")
                    .assert_searches_through(bar.member.table(), Access::Index(bar.index));
            }
        }
    };
    judge(&small.plans(&whole));

    let (at_small, at_large) = (small.count(&whole).work, large.count(&whole).work);
    assert_eq!(at_large.full_scan_steps - at_small.full_scan_steps, 150);
    assert_eq!(at_large.statements, at_small.statements);
    assert_eq!(at_large.tallies_read - at_small.tallies_read, 150);

    // Each key adds its own: three together cost no more than one by one.
    let alone: u64 = keys()
        .into_iter()
        .map(|key| large.count(&counting(vec![key]).summarized()).work.vm_steps)
        .sum();
    assert!(at_large.vm_steps < alone);

    for predicates in [
        vec![Predicate::tag("draft")],
        vec![
            Predicate::equal_to("status", "open"),
            Predicate::not_equal_to("n", "10"),
        ],
    ] {
        judge_narrow(
            &small,
            &large,
            &whole.clone().with_predicates(predicates.clone()),
        );
        let driven = small.plans(&whole.clone().with_predicates(predicates));
        let standings = plan_of(&driven, CountStatement::Standings);
        rows_of(&standings, "d").assert_searches_through("documents", Access::RowId);
    }

    large.drop_index("document_fields_raw");
    failure_of("document_fields_raw dropped", || {
        judge(&large.plans(&whole))
    });
}

/// **Parts that only exclude test each document once, not each value it
/// holds.** None of them drives, and a list's every value would otherwise ask
/// each part again, at a cost of the list's length.
#[test]
fn excluding_parts_are_tested_once_a_document_whatever_its_list_holds() {
    let items: Vec<String> = (0..40).map(|at| format!("item{at:02}")).collect();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    let documents = (0..200)
        .map(|at| {
            let fields = vec![("status", string("open")), ("aliases", texts(&items))];
            document(&format!("lists/{at:03}.md"), &format!("hash-{at}"), "b\n")
                .with_frontmatter(Some(map(fields)), &declared())
        })
        .collect();
    let store = Counting::with_documents("summary-excluding", documents);
    let excluding = vec![
        Predicate::not_equal_to("status", "done"),
        Predicate::missing("n"),
    ];
    let asked = counting(vec![field("aliases")])
        .with_predicates(excluding.clone())
        .summarized();
    // Each part alone adds what a test of every document costs, far below the
    // forty values a document holds.
    let one = asked.clone().with_predicates(excluding[..1].to_vec());
    let (both, one) = (store.count(&asked).work, store.count(&one).work);
    let values = 200 * 40;
    assert!(
        both.vm_steps - one.vm_steps < values,
        "a second part cost {} steps over {values} values",
        both.vm_steps - one.vm_steps
    );
    let read = plan_of(
        &store.plans(&asked),
        CountStatement::ValuedLead(GroupMember::Field(FieldOrder::Raw)),
    );
    rows_of(&read, "g1").assert_searches_through("document_fields", Access::PrimaryKey);
}

/// **Which notes have unknown fields is learned once a request, not once a
/// key.** A note with no block holds no projection, as one whose block did not
/// read holds none, and only its own row tells the two apart. Beside a part
/// that only excludes, every statement of the request walks every note: one
/// walk seeks each such row, and the others seek none, whatever keys are asked.
///
/// A note with an empty block stands in the same groups and holds a projection,
/// so what the first costs beyond the second is what telling costs: the same
/// under three keys as under one, and the same for each note at either size.
#[test]
fn notes_without_frontmatter_have_their_rows_sought_once_a_request() {
    let sizes = [100_u64, 400];
    let build = |label: &str, frontmatter: Option<FrontmatterValue>| {
        sizes.map(|size| {
            let documents = (0..size)
                .map(|at| {
                    let (path, hash) = (format!("plain/{at:04}.md"), format!("hash-{at}"));
                    let facts = document(&path, &hash, "b\n")
                        .with_frontmatter(frontmatter.clone(), &declared());
                    tagged(facts, &["plain"])
                })
                .collect();
            Counting::with_documents(&format!("{label}-{size}"), documents)
        })
    };
    let bare = build("summary-no-block", None);
    let empty = build("summary-empty-block", Some(map(Vec::new())));
    let one = || vec![field("status")];
    let three = || vec![field("status"), field("n"), GroupKey::tag()];
    let telling = |by: Vec<GroupKey>, parts: &[Predicate]| {
        let asked = counting(by).with_predicates(parts.to_vec()).summarized();
        let [small, large] = [0, 1].map(|at| {
            let (bare, empty) = (bare[at].count(&asked), empty[at].count(&asked));
            assert_eq!(bare.summary, empty.summary, "{asked:?}");
            bare.work.vm_steps - empty.work.vm_steps
        });
        assert_eq!(large * sizes[0], small * sizes[1], "{asked:?}");
        small
    };
    let sought = telling(one(), &[]);
    assert!(sought > 0, "a note with no block has its row sought");
    for part in [
        Predicate::missing("status"),
        Predicate::not_equal_to("status", "open"),
    ] {
        let part = [part];
        for by in [one(), three()] {
            let plans = bare[0].plans(&counting(by).with_predicates(part.clone()).summarized());
            let seeks: usize = plans
                .iter()
                .map(|emitted| {
                    let plan = plan(emitted);
                    let rows = plan.rows().iter();
                    rows.filter(|row| row.detail.starts_with("SEARCH readable "))
                        .count()
                })
                .sum();
            assert_eq!(seeks, 1, "{part:?}: seeks of a note's own row");
            let learning = plan_of(&plans, CountStatement::UnknownFields);
            let scans = learning.unbounded_steps();
            assert!(
                scans.len() == 1 && scans[0].index() == Some("documents_change_feed"),
                "one walk, off the index holding each projection's hash: {scans:?}"
            );
            rows_of(&learning, "readable").assert_searches_through("documents", Access::RowId);
        }
        assert_eq!(telling(three(), &part), telling(one(), &part), "{part:?}");
    }
}

/// **More keys than one walk reads are walked for in turn, and each still
/// answers.**
#[test]
fn keys_past_one_walks_worth_each_answer() {
    let names: Vec<String> = (0..STANDING_KEYS + 3).map(|at| format!("k{at}")).collect();
    let held: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), string("v")))
        .collect();
    let (_scratch, _store, reader) = dated_store(
        "summary-many-keys",
        vec![("a.md".to_string(), held), ("b.md".to_string(), Vec::new())],
    );
    let asked = counting(names.iter().map(|name| field(name)).collect()).summarized();
    let plans = established(&reader).count_plans(&asked, &dated()).unwrap();
    let walks = plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Count(CountStatement::Standings))
        .count();
    assert_eq!(walks, 2);
    let summary = summary_of(established(&reader).count(&asked, &dated()).unwrap());
    let expected = names
        .iter()
        .map(|name| KeySummary::new(field(name), 1, 0, groups(&[("v", 1)]), 0));
    assert_eq!(summary, CountSummary::new(2, expected));
}
