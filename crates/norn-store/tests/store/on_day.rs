//! The day part: which documents hold a date written on a calendar day, by
//! every read that filters, and what finding them costs.

use std::sync::Arc;

use crate::common::{Scratch, dated_order, document, violation, write_documents};
use norn_store::{
    ContentModel, FieldDeclaration, FrontmatterValue, LexicalQuery, PageRefusal, ReadFilter,
    Snapshot, SnapshotReader, Store, StoredPathOrder, Validation,
};
use norn_wire::{
    CalendarDay, CountParams, Direction, FindParams, GroupKey, OnDay, Predicate, Sort, SortKey,
    ValidateParams, VaultAddress, VaultName,
};

/// What each document's `when` and `due` hold, and the days it stands on.
/// Written by hand, so the filter is not judged by the reading it calls.
fn corpus() -> Vec<(&'static str, FrontmatterValue, &'static [&'static str])> {
    let text = |text: &str| FrontmatterValue::String(text.to_string());
    let list = |texts: &[&str]| {
        FrontmatterValue::Sequence(
            texts
                .iter()
                .map(|text| FrontmatterValue::String((*text).to_string()))
                .collect(),
        )
    };
    vec![
        ("day.md", text("2026-12-21"), &["2026-12-21"]),
        ("midnight.md", text("2026-12-21T00:00:00"), &["2026-12-21"]),
        ("last.md", text("2026-12-21T23:59:59"), &["2026-12-21"]),
        ("next.md", text("2026-12-22T00:00:00"), &["2026-12-22"]),
        ("before.md", text("2026-12-20T23:59:59"), &["2026-12-20"]),
        // One instant, written on two days.
        (
            "east.md",
            text("2026-12-21T00:30:00+02:00"),
            &["2026-12-21"],
        ),
        ("utc.md", text("2026-12-20T22:30:00Z"), &["2026-12-20"]),
        (
            "west.md",
            text("2026-12-21T23:30:00-08:00"),
            &["2026-12-21"],
        ),
        ("spaced.md", text("2026-12-21 08:15"), &["2026-12-21"]),
        ("padded.md", text(" 2026-12-21\n"), &["2026-12-21"]),
        ("wide.md", text("\u{3000}2026-12-21"), &["2026-12-21"]),
        ("leap.md", text("2028-02-29T12:00:00Z"), &["2028-02-29"]),
        ("respelled.md", text("2026-3-004"), &["2026-03-04"]),
        ("plus.md", text("+2026-3-04T01:02"), &["2026-03-04"]),
        ("march.md", text("2026-03-04"), &["2026-03-04"]),
        ("impossible.md", text("2026-02-30"), &[]),
        ("no-leap.md", text("2026-02-29"), &[]),
        ("hour.md", text("2026-12-21T24:00:00"), &[]),
        ("maybe.md", text("2026-12-21 maybe"), &[]),
        ("longer.md", text("2026-12-215"), &[]),
        ("shorter.md", text("2026-12-2"), &[]),
        ("word.md", text("today"), &[]),
        ("blank.md", text(" "), &[]),
        ("empty.md", text(""), &[]),
        (
            "list.md",
            list(&["2026-12-21", "2026-12-22T10:00:00Z", "soon"]),
            &["2026-12-21", "2026-12-22"],
        ),
        (
            "twice.md",
            list(&["2026-12-21", "2026-12-21T09:00:00"]),
            &["2026-12-21"],
        ),
        ("words.md", list(&["2026-12-21 maybe", "soon"]), &[]),
        ("null.md", FrontmatterValue::Null, &[]),
        (
            "null-in-list.md",
            FrontmatterValue::Sequence(vec![FrontmatterValue::Null, text("2026-12-21")]),
            &["2026-12-21"],
        ),
        ("number.md", FrontmatterValue::Int(20_261_221), &[]),
        (
            "map.md",
            FrontmatterValue::Map(vec![("at".to_string(), text("2026-12-21"))]),
            &[],
        ),
    ]
}

/// The days the corpus is asked for: every one it holds, and two it does not.
const DAYS: [&str; 7] = [
    "2026-12-21",
    "2026-12-20",
    "2026-12-22",
    "2028-02-29",
    "2026-03-04",
    "2026-03-02",
    "2026-02-28",
];

fn day(text: &str) -> CalendarDay {
    text.parse().expect("a calendar day")
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

/// `due` declared a date; `when` declared nothing.
fn declared() -> ContentModel {
    ContentModel::under("day-schema").declare_field("due", FieldDeclaration::date(dated_order()))
}

struct Dated {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
}

impl Dated {
    /// The corpus, a document holding neither key and one that does not read,
    /// each under a finding, beside `bulk` documents a year past every asked
    /// day, each on a day of its own among 300.
    fn new(label: &str, bulk: usize) -> Self {
        let scratch = Scratch::new(label);
        let mut store = Store::open(
            scratch.database(),
            StoredPathOrder::Sensitive,
            crate::common::DERIVATION,
        )
        .expect("opening a store");
        store
            .begin_request()
            .pin_vault_schema(b"day-schema", "day-schema")
            .expect("pinning the schema");
        let declared = declared();
        let holding = |at: &str, value: FrontmatterValue| {
            document(at, &format!("hash-{at}"), "harbor\n").with_frontmatter(
                Some(FrontmatterValue::Map(vec![
                    ("when".to_string(), value.clone()),
                    ("due".to_string(), value),
                ])),
                &declared,
            )
        };
        let mut documents: Vec<_> = corpus()
            .into_iter()
            .map(|(at, value, _)| holding(at, value))
            .collect();
        documents.push(document("absent.md", "hash-absent", "harbor\n"));
        documents.extend((0..bulk).map(|at| {
            holding(
                &format!("bulk/{at:05}.md"),
                FrontmatterValue::String(format!(
                    "2030-{:02}-{:02}T{:02}:00:00Z",
                    at % 300 / 28 + 1,
                    at % 300 % 28 + 1,
                    at % 24
                )),
            )
        }));
        let mut request = store.begin_request();
        write_documents(&mut request, &documents);
        for (at, ..) in corpus() {
            request
                .record_finding(&violation(at))
                .expect("recording a finding");
        }
        drop(request);
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Dated {
            _scratch: scratch,
            _store: store,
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

    /// The paths a find of `parts` in `sort` answers, drained at `limit`.
    fn found(&self, parts: &[Predicate], sort: Option<Sort>, limit: u32) -> Vec<String> {
        let mut request = FindParams::new(vault())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        if let Some(sort) = sort {
            request = request.with_sort(sort);
        }
        let mut paths = Vec::new();
        loop {
            let page = self
                .snapshot()
                .find(&request, &declared())
                .unwrap_or_else(|refusal| panic!("a find of {parts:?}: {refusal}"));
            assert_eq!(page.unsatisfied, []);
            assert_eq!(page.advisories, [], "a day assumes no offset");
            paths.extend(page.rows.iter().map(|row| row.path.as_str().to_string()));
            match page.next {
                Some(next) => request = request.with_after(next),
                None => return paths,
            }
        }
    }

    /// The paths of the findings a validate of `parts` answers, no kind named,
    /// so the page reads one arm per kind.
    fn validated(&self, parts: &[Predicate], limit: u32) -> Vec<String> {
        let mut request = ValidateParams::new(vault())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let mut paths = Vec::new();
        loop {
            let answer = self
                .snapshot()
                .validate(&request, &declared())
                .unwrap_or_else(|refusal| panic!("a validate of {parts:?}: {refusal}"))
                .answer;
            let Validation::Findings { rows, next, .. } = answer else {
                panic!("a page answered a summary");
            };
            paths.extend(rows.iter().map(|row| row.path.as_str().to_string()));
            match next {
                Some(next) => request = request.with_after(next),
                None => return paths,
            }
        }
    }

    fn counted(&self, parts: &[Predicate], by: &[GroupKey]) -> Vec<u64> {
        self.snapshot()
            .count(
                &CountParams::new(vault())
                    .with_predicates(parts.to_vec())
                    .with_by(by.to_vec()),
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("a count of {parts:?}: {refusal}"))
            .tallies
            .iter()
            .map(|tally| tally.count)
            .collect()
    }

    fn searched(&self, parts: &[Predicate]) -> Vec<String> {
        let mut paths: Vec<String> = self
            .snapshot()
            .search(
                &LexicalQuery::new("harbor")
                    .with_predicates(parts.to_vec())
                    .with_limit(200),
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("a search of {parts:?}: {refusal}"))
            .hits
            .iter()
            .map(|hit| hit.path.as_str().to_string())
            .collect();
        paths.sort();
        paths
    }
}

/// The corpus's documents on `asked`, in the answer's path order, which folds
/// no letter here.
fn standing_on(asked: &str) -> Vec<String> {
    let mut paths: Vec<String> = corpus()
        .into_iter()
        .filter(|(_, _, days)| days.contains(&asked))
        .map(|(at, ..)| at.to_string())
        .collect();
    paths.sort();
    paths
}

/// **A day part answers the documents holding a date written on the day, on a
/// key declared a date and on one declared nothing, by every read that filters
/// and by every way it drives.** A path page and a field page of one row walk
/// and then drive from what the day matched; one wide page drives at once; a
/// day beside an equality on the same documents is tested at each.
#[test]
fn a_day_part_answers_the_documents_written_on_the_day_by_every_read() {
    let dated = Dated::new("on-day-answers", 0);
    for key in ["when", "due"] {
        for asked in DAYS {
            let part = [Predicate::on(key, day(asked))];
            let expected = standing_on(asked);
            for limit in [1, 3, 200] {
                assert_eq!(
                    dated.found(&part, None, limit),
                    expected,
                    "{key} {asked} by {limit}"
                );
                let mut sorted = dated.found(
                    &part,
                    Some(Sort::new(SortKey::field("when"), Direction::Descending)),
                    limit,
                );
                sorted.sort();
                assert_eq!(sorted, expected, "{key} {asked} sorted by {limit}");
                assert_eq!(dated.validated(&part, limit), expected, "{key} {asked}");
            }
            assert_eq!(dated.counted(&part, &[]), [expected.len() as u64]);
            assert_eq!(dated.searched(&part), expected, "{key} {asked}");
            // Another part drives, and the day is tested at each document.
            let tested = [Predicate::path("*.md"), part[0].clone()];
            assert_eq!(dated.found(&tested, None, 2), expected, "{key} {asked}");
            // Two days are one document holding both.
            let both = [part[0].clone(), Predicate::on(key, day("2026-12-22"))];
            let held: Vec<String> = standing_on("2026-12-22")
                .into_iter()
                .filter(|at| expected.contains(at))
                .collect();
            assert_eq!(dated.found(&both, None, 2), held, "{key} {asked}");
        }
    }
    // Every group a day's documents stand in, each document once in it.
    assert_eq!(
        dated.counted(
            &[Predicate::on("when", day("2026-12-22"))],
            &[GroupKey::field("when")]
        ),
        [1, 1, 1, 1],
        "a list's two dates and its word, and the next midnight"
    );
}

/// **A day the host has not read is refused**, whatever the key: the store
/// holds no clock.
#[test]
fn the_store_refuses_a_day_it_would_need_a_clock_for() {
    let dated = Dated::new("on-day-today", 0);
    let refused = dated
        .snapshot()
        .find(
            &FindParams::new(vault()).with_predicates([Predicate::on("when", OnDay::Today)]),
            &declared(),
        )
        .expect_err("the store read a clock");
    assert!(
        matches!(refused, PageRefusal::UnknownPart { .. }),
        "{refused}"
    );
}

/// **A selective day costs what it matches, not the vault**, driving a path
/// page, a field's page and a validate of every kind, and drives each through
/// the raw values' index: over 300 and 3,000 documents on other days, each
/// read's steps grow by less than a tenth and none walks a relation whole
/// beyond what the smaller vault's does.
#[test]
fn a_selective_day_costs_what_it_matches() {
    let small = Dated::new("on-day-small", 300);
    let large = Dated::new("on-day-large", 3_000);
    let part = || [Predicate::on("when", day("2026-12-21"))];
    let steps = |dated: &Dated| {
        let find = |sort: Option<Sort>| {
            let mut request = FindParams::new(vault()).with_predicates(part());
            if let Some(sort) = sort {
                request = request.with_sort(sort);
            }
            let snapshot = dated.snapshot();
            let found = snapshot.find(&request, &declared()).expect("a find");
            assert_eq!(found.rows.len(), standing_on("2026-12-21").len());
            (found.work.page_vm_steps, found.work.page_full_scan_steps)
        };
        let validated = dated
            .snapshot()
            .validate(
                &ValidateParams::new(vault()).with_predicates(part()),
                &declared(),
            )
            .expect("a validate");
        [
            find(None),
            find(Some(Sort::new(
                SortKey::field("when"),
                Direction::Ascending,
            ))),
            (validated.work.vm_steps, validated.work.full_scan_steps),
        ]
    };
    for ((small, small_scan), (large, large_scan)) in steps(&small).into_iter().zip(steps(&large)) {
        assert!(
            large <= small + small / 10,
            "ten times the vault cost {large} steps against {small}"
        );
        assert_eq!(large_scan, small_scan);
    }

    let plans = large
        .snapshot()
        .find_plans(
            &FindParams::new(vault()).with_predicates(part()),
            &declared(),
        )
        .expect("the plans of a find");
    let page = plans.last().expect("a page statement");
    assert_eq!(page.filters, [ReadFilter::OnDay]);
    assert!(
        page.plan.steps.iter().any(|row| row
            .detail
            .contains("document_fields_raw (key=? AND raw>? AND raw<?)")),
        "{:?}",
        page.plan
    );
}
