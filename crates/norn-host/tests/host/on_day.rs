//! **The day filter through the host, end to end**: which notes an `on` part
//! keeps on a real vault, and that `today` is one day for a whole operation,
//! read off a clock each case sets.

use std::path::Path;

use norn_config::schema::LocalTimestamp;
use norn_host::SetClock;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuthoredPlan, AuthoredValue, CalendarDay, CountParams,
    Cursor, Direction, ErrorEnvelope, FieldChange, FindParams, GroupKey, OnDay, Operation,
    OperationKind, PlanDocument, Predicate, ReasonCode, RepairParams, ResolvedPlan, SearchParams,
    SetParams, Sort, SortKey, ValidateParams, ValidateReport, VaultAddress, WriteTarget,
};

use crate::attach;

/// `due` is a date, and `when` is declared nothing. Every note is missing the
/// one field the rule requires, so a validate and a repair see each.
const SCHEMA: &str = "version: 1\nfields:\n  due: {type: date}\nrules:\n  all:\n    match: {path: '**'}\n    required:\n      status: {default: open}\n";

/// The notes, each holding `value` under both keys, and the days it stands on.
const NOTES: &[(&str, &str, &[&str])] = &[
    ("day.md", "2026-12-21", &["2026-12-21"]),
    ("east.md", "2026-12-21T00:30:00+02:00", &["2026-12-21"]),
    ("impossible.md", "2026-02-30", &[]),
    ("last.md", "2026-12-21T23:59:59", &["2026-12-21"]),
    ("leap.md", "2028-02-29", &["2028-02-29"]),
    (
        "list.md",
        "[2026-12-21T09:00:00Z, 2026-12-22]",
        &["2026-12-21", "2026-12-22"],
    ),
    ("maybe.md", "2026-12-21 maybe", &[]),
    ("midnight.md", "2026-12-21T00:00:00", &["2026-12-21"]),
    ("next.md", "2026-12-22T00:00:00", &["2026-12-22"]),
    ("null.md", "", &[]),
    ("number.md", "20261221", &[]),
    ("padded.md", "\"  2026-12-21 \"", &["2026-12-21"]),
    ("utc.md", "2026-12-20T22:30:00Z", &["2026-12-20"]),
];

const DAYS: [&str; 5] = [
    "2026-12-20",
    "2026-12-21",
    "2026-12-22",
    "2026-03-02",
    "2028-02-29",
];

fn day(text: &str) -> CalendarDay {
    text.parse().expect("a calendar day")
}

/// The notes standing on `asked`, in path order.
fn standing_on(asked: &str) -> Vec<String> {
    NOTES
        .iter()
        .filter(|(_, _, days)| days.contains(&asked))
        .map(|(at, ..)| (*at).to_string())
        .collect()
}

/// `year-month-day hour:minute` where the offset is `offset` hours.
fn local(date: &str, hour: u8, minute: u8, offset: i16) -> LocalTimestamp {
    let mut parts = date
        .split('-')
        .map(|part| part.parse::<i32>().expect("a number"));
    let mut next = || parts.next().expect("a part");
    let (year, month, day) = (next(), next(), next());
    LocalTimestamp::new(
        year,
        u8::try_from(month).expect("a month"),
        u8::try_from(day).expect("a day"),
        hour,
        minute,
        0,
        offset * 60,
    )
    .expect("a local time")
}

struct Serving {
    _sandbox: Sandbox,
    vault: attach::Vault,
    host: attach::ServingHost,
    clock: SetClock,
}

/// A vault of `notes` under [`SCHEMA`], beside a note holding neither key and
/// one that does not read, served by a host whose clock stands at `now`.
fn serving(label: &str, notes: &[(&str, String)], now: LocalTimestamp) -> Serving {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    let at = root.join("vault");
    std::fs::create_dir_all(at.join(".norn")).expect("the control directory");
    std::fs::write(at.join(".norn/schema.yaml"), SCHEMA).expect("the schema");
    for (path, text) in notes {
        std::fs::write(at.join(path), text).expect("a note");
    }
    std::fs::write(at.join("absent.md"), "---\ntitle: none\n---\nharbor\n").expect("a note");
    std::fs::write(
        at.join("broken.md"),
        b"---\nwhen: 2026-12-21\ndue: 2026-12-21\n---\n\xff\xfe harbor\n",
    )
    .expect("a note that does not read");
    let vault = attach::Vault::adopt(&root);
    let clock = SetClock::at(now);
    let policy = norn_host::ProductionPolicy::new(64, 64).expect("a policy");
    let host = vault.host_composed(policy, |ops| ops.with_clock(clock.clone()));
    Serving {
        _sandbox: sandbox,
        vault,
        host,
        clock,
    }
}

/// [`NOTES`], served.
fn known_answers(label: &str, now: LocalTimestamp) -> Serving {
    let notes: Vec<(&str, String)> = NOTES
        .iter()
        .map(|(at, value, _)| {
            (
                *at,
                format!("---\nwhen: {value}\ndue: {value}\n---\nharbor\n"),
            )
        })
        .collect();
    serving(label, &notes, now)
}

/// Notes on the two days either side of midnight: six on each, `a` before `b`.
fn either_side_of_midnight(label: &str) -> Serving {
    let notes: Vec<(String, String)> = (0..6)
        .flat_map(|at| {
            [("2026-12-21", "a"), ("2026-12-22", "b")].map(|(date, side)| {
                (
                    format!("{side}{at}.md"),
                    format!(
                        "---\ndue: {date}T0{at}:00:00\nrank: r{at}\nside: {side}{at}\n---\nharbor\n"
                    ),
                )
            })
        })
        .collect();
    let notes: Vec<(&str, String)> = notes
        .iter()
        .map(|(at, text)| (at.as_str(), text.clone()))
        .collect();
    serving(label, &notes, local("2026-12-21", 23, 59, -5))
}

impl Serving {
    fn address(&self) -> VaultAddress {
        VaultAddress::name(self.vault.name().clone())
    }

    fn finding(&self, parts: impl IntoIterator<Item = Predicate>) -> FindParams {
        FindParams::new(self.address()).with_predicates(parts)
    }

    /// The paths and cursor of one page of a find, and the clock readings it
    /// took.
    fn found(&self, params: &FindParams) -> (Vec<String>, Option<Cursor>, u64) {
        let (report, reads) = self.reading_the_clock(|| {
            self.host
                .find(params)
                .unwrap_or_else(|refused| panic!("a find of {params:?}: {refused:?}"))
                .answer
        });
        assert!(report.unsatisfied.is_empty(), "{:?}", report.unsatisfied);
        let page = report.report.page;
        let paths = page.rows.iter().map(|row| row.path.to_string()).collect();
        (paths, page.next, reads)
    }

    fn paths(&self, parts: impl IntoIterator<Item = Predicate>) -> Vec<String> {
        self.found(&self.finding(parts)).0
    }

    /// The paths and cursor of one page of the findings of `params`.
    fn validated(&self, params: &ValidateParams) -> (Vec<String>, Option<Cursor>, u64) {
        let (report, reads) = self.reading_the_clock(|| {
            self.host
                .validate(params)
                .unwrap_or_else(|refused| panic!("a validate of {params:?}: {refused:?}"))
                .answer
                .report
        });
        let ValidateReport::Findings { page, .. } = report else {
            panic!("a page answered a summary");
        };
        let paths = page.rows.iter().map(|row| row.path.to_string()).collect();
        (paths, page.next, reads)
    }

    fn searched(&self, params: &SearchParams) -> (Vec<String>, Option<Cursor>, u64) {
        let (report, reads) = self.reading_the_clock(|| {
            self.host
                .search(params)
                .unwrap_or_else(|refused| panic!("a search of {params:?}: {refused:?}"))
                .answer
                .report
        });
        let mut paths: Vec<String> = report
            .page
            .rows
            .iter()
            .map(|row| row.path.to_string())
            .collect();
        paths.sort();
        (paths, report.page.next, reads)
    }

    /// One page of a count: each tally's first member and count.
    fn counted(&self, params: &CountParams) -> (Vec<(String, u64)>, Option<Cursor>, u64) {
        let (report, reads) = self.reading_the_clock(|| {
            self.host
                .count(params)
                .unwrap_or_else(|refused| panic!("a count of {params:?}: {refused:?}"))
                .answer
                .report
        });
        let page = report.page().expect("a page of tallies");
        let tallies = page
            .rows
            .iter()
            .map(|tally| {
                let member = tally
                    .group
                    .first()
                    .map_or(String::new(), |entry| match entry {
                        norn_wire::GroupEntry::Value { value, .. } => value.clone(),
                        other => format!("{other:?}"),
                    });
                (member, tally.count)
            })
            .collect();
        (tallies, page.next.clone(), reads)
    }

    /// What `run` answers, and how many readings the host's read account took
    /// of the clock for it.
    fn reading_the_clock<T>(&self, run: impl FnOnce() -> T) -> (T, u64) {
        let before = self.host.read_evidence();
        let answered = run();
        (
            answered,
            self.host.read_evidence().since(before).clock_reads,
        )
    }

    fn cross_midnight(&self) {
        self.clock.set(local("2026-12-22", 0, 1, -5));
    }

    fn text(&self, at: &str) -> String {
        std::fs::read_to_string(self.vault.path().join(at)).expect("a note")
    }

    /// Wait until a find of `parts` answers `expected`.
    fn eventually(&self, parts: &[Predicate], expected: &[&str]) {
        wait_until(
            "the vault to take the change in",
            attach::read_budget(attach::READY_LIMIT),
            || match self.host.find(&self.finding(parts.to_vec())) {
                Ok(answered) => {
                    let paths: Vec<String> = answered
                        .answer
                        .report
                        .page
                        .rows
                        .iter()
                        .map(|row| row.path.to_string())
                        .collect();
                    if paths == expected {
                        Observed::Met(())
                    } else {
                        Observed::pending(format!("{paths:?}"))
                    }
                }
                Err(refused) => Observed::pending(format!("{refused:?}")),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
    }
}

fn today(key: &str) -> Predicate {
    Predicate::on(key, OnDay::Today)
}

fn report(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ApplyReport {
    answered
        .expect("the write is answered")
        .wait()
        .expect("the write answers a report")
        .report
}

fn previewed(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ResolvedPlan {
    match report(answered) {
        ApplyReport::Previewed { plan, .. } => plan,
        other => panic!("a preview answered {other:?}"),
    }
}

/// The documents a resolved plan writes.
fn written(plan: &ResolvedPlan) -> Vec<String> {
    let mut paths: Vec<String> = plan
        .transitions
        .iter()
        .map(|transition| transition.path.to_string())
        .collect();
    paths.sort();
    paths
}

/// **A day keeps the notes holding a date written on it, and nothing else**,
/// on a key declared a date and on one declared nothing, by find, count,
/// validate and search alike, whatever time and zone the host stands in — and
/// an explicit day reads no clock. A note that does not read stands on no day.
#[test]
fn an_explicit_day_keeps_the_same_notes_by_every_read_in_every_zone() {
    let vault = known_answers("on-day-known", local("2026-12-21", 12, 0, 0));
    let _lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    for (date, hour, offset) in [
        ("2026-12-21", 12, 0),
        ("2026-12-21", 1, 14),
        ("2026-12-22", 23, -12),
    ] {
        vault.clock.set(local(date, hour, 0, offset));
        for key in ["when", "due"] {
            for asked in DAYS {
                let part = || [Predicate::on(key, day(asked))];
                let expected = standing_on(asked);
                let (found, next, reads) = vault.found(&vault.finding(part()));
                assert_eq!((found, reads), (expected.clone(), 0), "{key} {asked}");
                assert_eq!(next, None);
                let (validated, _, reads) =
                    vault.validated(&ValidateParams::new(vault.address()).with_predicates(part()));
                assert_eq!((validated, reads), (expected.clone(), 0), "{key} {asked}");
                let (searched, _, reads) = vault.searched(
                    &SearchParams::new(vault.address(), "harbor").with_predicates(part()),
                );
                assert_eq!((searched, reads), (expected.clone(), 0), "{key} {asked}");
                let (counted, _, reads) =
                    vault.counted(&CountParams::new(vault.address()).with_predicates(part()));
                assert_eq!(
                    (counted, reads),
                    (vec![(String::new(), expected.len() as u64)], 0),
                    "{key} {asked}"
                );
            }
        }
    }

    // A cursor of an explicit day records none.
    let first = vault
        .finding([Predicate::on("due", day("2026-12-21"))])
        .with_limit(1);
    let next = vault.found(&first).1.expect("a second page");
    assert_eq!(next.today(), None);

    // Comparisons read what they read before: equality by instant on a
    // declared date and by text on an undeclared key, and ranges likewise.
    assert_eq!(
        vault.paths([Predicate::equal_to("due", "2026-12-21")]),
        ["day.md", "midnight.md", "padded.md"]
    );
    assert_eq!(
        vault.paths([Predicate::equal_to("when", "2026-12-21")]),
        ["day.md"]
    );
    assert_eq!(
        vault.paths([Predicate::equal_to("due", "2026-12-20T22:30:00Z")]),
        ["east.md", "utc.md"]
    );
    assert_eq!(
        vault.paths([Predicate::before("due", "2026-12-21")]),
        ["east.md", "utc.md"]
    );
    assert_eq!(
        vault.paths([Predicate::after("due", "2026-12-21T23:00:00")]),
        ["last.md", "leap.md", "list.md", "next.md"]
    );

    // A key nothing names is reported, and matches nothing.
    let unknown = vault
        .host
        .find(&vault.finding([Predicate::on("duw", day("2026-12-21"))]))
        .expect("an answer")
        .answer;
    assert_eq!(unknown.unsatisfied.len(), 1, "{:?}", unknown.unsatisfied);
    assert_eq!(unknown.report.page.rows, []);
}

/// **`today` is the host's local day**, though UTC stands on another: the day
/// before where the host is west, and the day after where it is east. Each
/// request reads the clock once, however many parts ask.
#[test]
fn today_is_the_hosts_local_day_on_either_side_of_utc() {
    let vault = known_answers("on-day-local", local("2026-12-21", 22, 0, -5));
    let _lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    // 03:00 on December 22 in UTC, and 16:00 on December 21.
    for (now, expected) in [
        (local("2026-12-21", 22, 0, -5), "2026-12-21"),
        (local("2026-12-22", 1, 0, 9), "2026-12-22"),
    ] {
        vault.clock.set(now);
        let (found, _, reads) = vault.found(&vault.finding([today("due"), today("when")]));
        assert_eq!((found, reads), (standing_on(expected), 1));
    }
}

/// **`today` keeps its first page's day past midnight**, by every read that
/// pages: a find by path and by field, a validate, a search, a count read live
/// and one read off its retained result. The first page reads the clock once
/// and records the day; each page after reads the clock never, and the pages
/// together are the first day's whole answer.
#[test]
fn a_paged_today_keeps_its_day_past_midnight() {
    let vault = either_side_of_midnight("on-day-midnight");
    let _lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    let monday: Vec<String> = (0..6).map(|at| format!("a{at}.md")).collect();
    let address = || vault.address();

    /// Drain a request whose first page is read before midnight.
    fn drained<P, R: Clone>(
        vault: &Serving,
        first: P,
        after: impl Fn(&P, Cursor) -> P,
        page: impl Fn(&P) -> (Vec<R>, Option<Cursor>, u64),
    ) -> Vec<R> {
        vault.clock.set(local("2026-12-21", 23, 59, -5));
        let (mut rows, mut next, reads) = page(&first);
        assert_eq!(reads, 1);
        vault.cross_midnight();
        let mut pages = 1;
        while let Some(cursor) = next {
            assert_eq!(cursor.today(), Some(day("2026-12-21")));
            let (more, then, reads) = page(&after(&first, cursor));
            assert_eq!(reads, 0, "a continuation read the clock");
            rows.extend(more);
            next = then;
            pages += 1;
        }
        assert!(pages > 1, "the request answered one page");
        rows
    }

    let find = vault.finding([today("due")]).with_limit(2);
    let by_field = find
        .clone()
        .with_sort(Sort::new(SortKey::field("due"), Direction::Descending));
    let continued = |params: &FindParams, cursor| params.clone().with_after(cursor);
    assert_eq!(
        drained(&vault, find.clone(), continued, |params| vault
            .found(params)),
        monday
    );
    assert_eq!(
        drained(&vault, by_field, continued, |params| vault.found(params)),
        monday.iter().rev().cloned().collect::<Vec<_>>()
    );
    assert_eq!(
        drained(
            &vault,
            ValidateParams::new(address())
                .with_predicates([today("due")])
                .with_limit(2),
            |params, cursor| params.clone().with_after(cursor),
            |params| vault.validated(params),
        ),
        monday
    );
    let mut searched = drained(
        &vault,
        SearchParams::new(address(), "harbor")
            .with_predicates([today("due")])
            .with_limit(2),
        |params, cursor| params.clone().with_after(cursor),
        |params| vault.searched(params),
    );
    searched.sort();
    assert_eq!(searched, monday);

    let sides: Vec<(String, u64)> = (0..6).map(|at| (format!("a{at}"), 1)).collect();
    for (by, retained) in [
        (vec![GroupKey::field("side")], false),
        (vec![GroupKey::field("side"), GroupKey::field("rank")], true),
    ] {
        let first = CountParams::new(address())
            .with_predicates([today("due")])
            .with_by(by)
            .with_limit(2);
        vault.clock.set(local("2026-12-21", 23, 59, -5));
        let cursor = vault.counted(&first).1.expect("a second page");
        assert_eq!(cursor.retained_count_id().is_some(), retained);
        // The retained result's binding covers the day `today` was read as, so
        // the same day named continues the same result.
        let named = first
            .clone()
            .with_predicates([Predicate::on("due", day("2026-12-21"))])
            .with_after(cursor);
        let continued = vault.counted(&named).1.expect("a third page");
        assert_eq!(continued.retained_count_id().is_some(), retained);
        assert_eq!(continued.today(), None);
        assert_eq!(
            drained(
                &vault,
                first,
                |params, cursor| params.clone().with_after(cursor),
                |params| vault.counted(params),
            ),
            sides
        );
    }

    // Past midnight, a request with no cursor is the new day's.
    let (fresh, _, reads) = vault.found(&vault.finding([today("due")]));
    assert_eq!(reads, 1);
    assert_eq!(
        fresh,
        (0..6).map(|at| format!("b{at}.md")).collect::<Vec<_>>()
    );
}

/// **A summary reads `today` as its host's day, off one clock reading**, and
/// is not paged: with a cursor it is refused as a summary whether or not the
/// cursor recorded a day.
#[test]
fn a_summary_reads_today_once_and_continues_no_cursor() {
    let vault = either_side_of_midnight("on-day-summary");
    let _lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    let asked = CountParams::new(vault.address())
        .with_by([GroupKey::field("due"), GroupKey::field("side")])
        .with_predicates([today("due")])
        .with_limit(1);
    let summary = |params: &CountParams| {
        let (report, reads) =
            vault.reading_the_clock(|| vault.host.count(params).unwrap().answer.report);
        let summary = report.summary().expect("a summary").clone();
        let dates = summary.keys[0].dates.clone().expect("a date field");
        (summary.total, dates.earliest, dates.latest, reads)
    };
    let named = |text: &str| Some(text.to_owned());
    let before = summary(&asked.clone().summarized());
    vault.cross_midnight();
    let after = summary(&asked.clone().summarized());
    assert_eq!(
        [before, after],
        ["2026-12-21", "2026-12-22"].map(|date| (
            6,
            named(&format!("{date}T00:00:00")),
            named(&format!("{date}T05:00:00")),
            1
        ))
    );

    let recorded = vault.counted(&asked).1.expect("a second page");
    assert!(recorded.today().is_some());
    let unrecorded = vault
        .counted(&asked.clone().with_predicates([]))
        .1
        .expect("a second page");
    for cursor in [recorded, unrecorded] {
        let refused = vault
            .host
            .count(&asked.clone().with_after(cursor).summarized())
            .expect_err("a summary continued a cursor");
        assert_eq!(*refused.code(), ReasonCode::RequestPartNotTaken);
    }
}

/// **`today` with a cursor that recorded no day is refused, reading neither
/// clock nor vault**, and a cursor minted for `today` continues its own day
/// named outright and no other.
#[test]
fn a_cursor_and_a_request_that_differ_on_today() {
    let vault = either_side_of_midnight("on-day-mismatch");
    let _lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    let named = |text: &str| {
        vault
            .finding([Predicate::on("due", day(text))])
            .with_limit(2)
    };
    let asking = vault.finding([today("due")]).with_limit(2);

    let unrecorded = vault.found(&named("2026-12-21")).1.expect("a second page");
    let before = vault.host.read_evidence();
    let refused = vault
        .host
        .find(&asking.clone().with_after(unrecorded))
        .expect_err("a cursor with no day continued `today`");
    assert_eq!(*refused.code(), ReasonCode::RequestCursorNotTaken);
    assert!(
        refused.message().contains("did not ask for `today`"),
        "{refused:?}"
    );
    assert_eq!(vault.host.read_evidence().since(before).clock_reads, 0);

    // A cursor of other rows keeps the refusal it has without `today`.
    let tally = vault
        .counted(
            &CountParams::new(vault.address())
                .with_by([GroupKey::field("side")])
                .with_limit(1),
        )
        .1
        .expect("a second page");
    let refused = vault
        .host
        .find(&asking.clone().with_after(tally))
        .expect_err("a tally's cursor continued a find");
    assert!(refused.message().contains("tallies"), "{refused:?}");

    // The recorded day is December 21: the same day named reads on, and
    // another day is another query.
    let recorded = vault.found(&asking).1.expect("a second page");
    let (same, next, _) = vault.found(&named("2026-12-21").with_after(recorded.clone()));
    assert_eq!(same, ["a2.md", "a3.md"]);
    assert_eq!(next.expect("a third page").today(), None);
    let refused = vault
        .host
        .find(&named("2026-12-22").with_after(recorded))
        .expect_err("a cursor continued another day");
    assert_eq!(*refused.code(), ReasonCode::RequestCursorNotTaken);
    assert!(refused.message().contains("another query"), "{refused:?}");
}

/// **An approved plan writes the notes it was previewed with, though midnight
/// passed**: a filtered `set` and an authored plan previewed before midnight
/// and applied after write the first day's notes, read the clock once at the
/// preview and never at the apply, and a repair's batches walk one day. A
/// filtered write that asks for `today` and no plan is answered for the day it
/// runs on, reading the clock once whatever else of it needs one.
#[test]
fn a_reviewed_plan_and_a_repair_keep_their_day_past_midnight() {
    let vault = either_side_of_midnight("on-day-plans");
    let _lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    let setting = |mode, value: &str| {
        SetParams::new(
            vault.address(),
            mode,
            WriteTarget::matching([today("due")]),
            vec![FieldChange::set("seen", AuthoredValue::string(value))],
        )
    };
    let monday: Vec<String> = (0..6).map(|at| format!("a{at}.md")).collect();
    let tuesday: Vec<String> = (0..6).map(|at| format!("b{at}.md")).collect();
    let apply = |plan: ResolvedPlan| {
        report(vault.host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan),
        )))
    };

    // Two changes are two targets, and one reading.
    let two = SetParams::new(
        vault.address(),
        ApplyMode::Preview,
        WriteTarget::matching([today("due")]),
        vec![
            FieldChange::set("seen", AuthoredValue::string("set")),
            FieldChange::set("by", AuthoredValue::string("set")),
        ],
    );
    let (plan, reads) = vault.reading_the_clock(|| previewed(vault.host.set(two)));
    assert_eq!((written(&plan), reads), (monday.clone(), 1));
    assert!(
        !serde_json::to_string(&plan)
            .expect("a plan")
            .contains("today"),
        "a resolved plan holds no selection"
    );

    let authored = PlanDocument::operations(AuthoredPlan::new(
        vault.address(),
        vec![Operation::new(OperationKind::set_frontmatter(
            WriteTarget::matching([today("due")]),
            "planned",
            AuthoredValue::string("yes"),
        ))],
    ));
    let authored = previewed(
        vault
            .host
            .apply(ApplyParams::new(ApplyMode::Preview, authored)),
    );
    assert_eq!(written(&authored), monday);

    let account = vault.host.evidence();
    let before = vault.host.read_evidence();
    vault.cross_midnight();
    assert!(matches!(apply(plan), ApplyReport::Applied { .. }));
    assert_eq!(vault.host.evidence().since(account).clock_reads, 0);
    assert_eq!(vault.host.read_evidence().since(before).clock_reads, 0);
    for at in &monday {
        assert!(vault.text(at).contains("seen: set"), "{at}");
    }
    for at in &tuesday {
        assert!(!vault.text(at).contains("seen"), "{at}");
    }

    // Asked to write without a review, the day is the one it runs on.
    let account = vault.host.evidence();
    assert!(matches!(
        report(vault.host.set(setting(ApplyMode::Apply, "direct"))),
        ApplyReport::Applied { .. }
    ));
    assert_eq!(vault.host.evidence().since(account).clock_reads, 1);
    for at in &tuesday {
        assert!(vault.text(at).contains("seen: direct"), "{at}");
    }
    assert!(!vault.text("a0.md").contains("direct"));

    // A target `today` empties is refused naming the day it was read as.
    vault.clock.set(local("2027-01-01", 9, 0, -5));
    let refused = vault
        .host
        .set(setting(ApplyMode::Preview, "none"))
        .and_then(|pending| pending.wait().map(|_| ()))
        .expect_err("no note is due on January 1");
    assert_eq!(*refused.code(), ReasonCode::VaultPlanRefused);
    let told = serde_json::to_string(&refused).expect("a refusal");
    assert!(
        told.contains("2027-01-01") && !told.contains("today"),
        "{told}"
    );

    // A repair in batches of one: previewed before midnight, continued and
    // applied after.
    vault.clock.set(local("2026-12-21", 23, 59, -5));
    let repairing = |mode| {
        RepairParams::new(vault.address(), mode)
            .with_predicates([today("due")])
            .with_limit(1)
    };
    let (first, reads) =
        vault.reading_the_clock(|| previewed(vault.host.repair(repairing(ApplyMode::Preview))));
    assert_eq!((written(&first), reads), (vec!["a0.md".to_string()], 1));
    vault.cross_midnight();
    let cursor = first
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.cursor.clone())
        .expect("more to repair");
    assert_eq!(cursor.today(), Some(day("2026-12-21")));
    let (second, reads) = vault.reading_the_clock(|| {
        previewed(
            vault
                .host
                .repair(repairing(ApplyMode::Preview).with_after(*cursor)),
        )
    });
    assert_eq!((written(&second), reads), (vec!["a1.md".to_string()], 0));
    assert!(matches!(apply(first), ApplyReport::Applied { .. }));
    assert!(vault.text("a0.md").contains("status: open"));
    assert!(!vault.text("b0.md").contains("status"));
}

/// **The day follows an edit, a schema change and a rebuild from zero**, and a
/// key named `on` is a key like another.
#[test]
fn a_day_follows_edits_reloads_and_a_build_from_zero() {
    let vault = known_answers("on-day-changes", local("2026-12-21", 12, 0, 0));
    let lease = attach::attach_and_wait(&vault.host, vault.vault.name());
    let leap = [Predicate::on("due", day("2028-02-29"))];
    vault.eventually(&leap, &["leap.md"]);

    std::fs::write(
        vault.vault.path().join("maybe.md"),
        "---\ndue: 2028-02-29T23:00:00-11:00\non: 2028-02-29\n---\nharbor\n",
    )
    .expect("an edit");
    std::fs::write(
        vault.vault.path().join("leap.md"),
        "---\ndue: 2028-02-28\n---\n",
    )
    .expect("an edit");
    vault.eventually(&leap, &["maybe.md"]);
    assert_eq!(
        vault.paths([Predicate::on("on", day("2028-02-29"))]),
        ["maybe.md"]
    );
    assert_eq!(
        vault.paths([Predicate::equal_to("on", "2028-02-29")]),
        ["maybe.md"]
    );

    // Declared text, `due` keeps the same notes on a day.
    let monday = [Predicate::on("due", day("2026-12-21"))];
    let expected = vault.paths(monday.clone());
    std::fs::write(
        vault.vault.path().join(".norn/schema.yaml"),
        SCHEMA.replace("{type: date}", "{type: text}"),
    )
    .expect("a schema");
    wait_until(
        "the reload to pin the new schema",
        attach::reload_budget(attach::READY_LIMIT),
        || match vault.host.reload(vault.vault.name()) {
            Ok(_) => Observed::Met(()),
            Err(refused) => Observed::pending(format!("{refused:?}")),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    vault.eventually(&monday, &expected);
    vault.eventually(&leap, &["maybe.md"]);
    let when = vault.paths([Predicate::on("when", day("2026-12-21"))]);

    // A build from zero over the edited files answers as the store kept up to
    // date did.
    drop(lease);
    let Serving {
        _sandbox,
        vault: served,
        host,
        clock,
    } = vault;
    drop(host);
    std::fs::remove_file(served.database()).expect("discarding the store");
    let host = served.host();
    let rebuilt = Serving {
        _sandbox,
        vault: served,
        host,
        clock,
    };
    let _lease = attach::attach_and_wait(&rebuilt.host, rebuilt.vault.name());
    assert_eq!(rebuilt.paths(monday), expected);
    assert_eq!(rebuilt.paths(leap), ["maybe.md"]);
    assert_eq!(
        rebuilt.paths([Predicate::on("when", day("2026-12-21"))]),
        when
    );
}
