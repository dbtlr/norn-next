#![allow(clippy::disallowed_methods)] // Harness scaffolding: observing a history's files.

use std::time::{Duration, Instant, SystemTime};

use super::super::tests::{
    Fixture, RECOVERY, WROTE, begin, change, ending, moment, root, targets, vault_root,
};
use super::super::{
    Capture, Mark, Observed, Outcome, TargetResult, TargetText, Unwritten, mint_history_id,
    mint_record_id,
};
use super::*;

const NO_LIMIT: AgeCutoff = AgeCutoff::NOTHING_PASSES;
const MANY: usize = 1024;

/// Every row of a small history, as a test judges it without the reader.
struct Stored {
    position: i64,
    at: i64,
    mark: Option<String>,
    id: Option<Vec<u8>>,
    outcome: Option<String>,
    paths: Vec<String>,
}

fn stored(connection: &Connection) -> Vec<Stored> {
    let mut targets = connection
        .prepare(
            "SELECT path FROM targets WHERE position = ?1 UNION ALL
             SELECT earlier_path FROM targets WHERE position = ?1 AND earlier_path IS NOT NULL
             UNION ALL
             SELECT outside_path FROM targets WHERE position = ?1 AND outside_path IS NOT NULL",
        )
        .unwrap();
    let mut entries = connection
        .prepare(
            "SELECT entries.position, at_ms, mark, id, outcome
               FROM entries LEFT JOIN records USING (position) ORDER BY entries.position",
        )
        .unwrap();
    let mut rows = entries.query([]).unwrap();
    let mut found = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        let position = row.get(0).unwrap();
        found.push(Stored {
            position,
            at: row.get(1).unwrap(),
            mark: row.get(2).unwrap(),
            id: row.get(3).unwrap(),
            outcome: row.get(4).unwrap(),
            paths: targets
                .query_map([position], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect(),
        });
    }
    found
}

/// The contract, stated over one row at a time.
fn selects(asked: &Selected, cutoff: AgeCutoff, row: &Stored) -> bool {
    if row.at < asked.range.0 || row.at > asked.range.1 {
        return false;
    }
    if let Some(mark) = &row.mark {
        return !asked.narrows() || mark == "gap" || mark == "recovery";
    }
    let outcome = row.outcome.as_deref().unwrap();
    let on_path = |path: &String| {
        let path = path.trim_end_matches('/');
        row.paths.iter().any(|at| {
            at == path
                || at
                    .strip_prefix(path)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    (outcome == "pending" || row.at >= cutoff.bound())
        && (asked.outcomes.is_empty() || asked.outcomes.iter().any(|one| one.as_str() == outcome))
        && asked.path.as_ref().is_none_or(on_path)
        && asked
            .record
            .as_ref()
            .is_none_or(|id| row.id.as_deref() == Some(&id.to_bytes()[..]))
}

/// Fill `history` with `count` more entries, made by SQL. The `n`th starts at
/// `n` seconds, but one in eleven ran on a clock that was set back. Its folder
/// is `n` modulo 40 and its outcome mostly `complete`. Every 97th is a mark.
fn fill(history: &History, count: i64) {
    history
        .database
        .connection()
        .execute_batch(&format!(
            "BEGIN;
             CREATE TEMP TABLE n AS
               WITH RECURSIVE c (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c WHERE i < {count})
               SELECT i FROM c;
             INSERT INTO entries (position, at_ms, mark, facts)
               SELECT i, (CASE WHEN i % 11 = 0 THEN i - 7 ELSE i END) * 1000,
                      CASE i % 388 WHEN 97 THEN 'gap' WHEN 194 THEN 'root'
                                   WHEN 291 THEN 'recovery' WHEN 0 THEN 'later' END,
                      CASE WHEN i % 97 = 0 THEN '{{}}' END
                 FROM n;
             INSERT INTO records (position, id, ended_ms, command, forced, root, build, detail,
                                  outcome)
               SELECT i, randomblob(16), i * 1000, 'set', 0, '{root}', 'b', 'metadata',
                      CASE WHEN i % 1000 = 7 THEN 'failed' WHEN i % 50 = 3 THEN 'refused'
                           WHEN i % 5000 = 13 THEN 'pending' ELSE 'complete' END
                 FROM n WHERE i % 97 <> 0;
             INSERT INTO targets (position, ordinal, path, earlier_path, change, before_hash,
                                  after_hash)
               SELECT i, 0,
                      CASE WHEN i % 1000 = 21 THEN 'rare/note.md'
                           ELSE 'area-' || (i % 40) || '/note-' || (i % 5000) || '.md' END,
                      CASE WHEN i % 100 = 9 THEN 'inbox/draft-' || i || '.md' END,
                      'edit', zeroblob(32), zeroblob(32)
                 FROM n WHERE i % 97 <> 0;
             DROP TABLE n;
             COMMIT;
             ANALYZE;",
            root = "0".repeat(32)
        ))
        .unwrap();
}

fn at_seconds(seconds: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.unsigned_abs())
}

/// The selections a history of `count` filled entries is asked for.
fn selections(count: i64, record: RecordId) -> Vec<(&'static str, Selected)> {
    let all = Selected::default;
    let path = |path: &str| Some(path.to_owned());
    let (third, half) = (count / 3 * 1000, count / 2 * 1000);
    vec![
        ("everything", all()),
        (
            "since the middle",
            Selected {
                range: (half, i64::MAX),
                ..all()
            },
        ),
        (
            "until the middle",
            Selected {
                range: (i64::MIN, half),
                ..all()
            },
        ),
        (
            "one moment",
            Selected {
                range: (third, third + 9_000),
                ..all()
            },
        ),
        (
            "no time",
            Selected {
                range: (half, half - 1),
                ..all()
            },
        ),
        (
            "a rare file",
            Selected {
                path: path("rare/note.md"),
                ..all()
            },
        ),
        (
            "a folder",
            Selected {
                path: path("area-7"),
                ..all()
            },
        ),
        (
            "a folder with its slash",
            Selected {
                path: path("area-7/"),
                ..all()
            },
        ),
        (
            "earlier names",
            Selected {
                path: path("inbox"),
                ..all()
            },
        ),
        (
            "the start of a name",
            Selected {
                path: path("area"),
                ..all()
            },
        ),
        (
            "a record",
            Selected {
                record: Some(record.clone()),
                ..all()
            },
        ),
        (
            "complete",
            Selected {
                outcomes: vec![AuditOutcome::Complete],
                ..all()
            },
        ),
        (
            "two rare outcomes",
            Selected {
                outcomes: vec![AuditOutcome::Pending, AuditOutcome::Failed],
                ..all()
            },
        ),
        (
            "no such outcome",
            Selected {
                outcomes: vec![AuditOutcome::Unknown],
                ..all()
            },
        ),
        (
            "a folder's refusals before the middle",
            Selected {
                range: (i64::MIN, half),
                path: path("area-3"),
                outcomes: vec![AuditOutcome::Refused],
                ..all()
            },
        ),
        (
            "a record that is on no such path",
            Selected {
                path: path("nowhere"),
                record: Some(record),
                ..all()
            },
        ),
        (
            "two filters that nothing matches",
            Selected {
                path: path("area-4"),
                outcomes: vec![AuditOutcome::Refused],
                ..all()
            },
        ),
    ]
}

fn some_record(history: &History) -> RecordId {
    let sql = "SELECT id FROM records WHERE position >= 500 LIMIT 1";
    let connection = history.database.connection();
    let id: [u8; 16] = connection.query_row(sql, [], |row| row.get(0)).unwrap();
    RecordId::from_bytes(id)
}

/// Every page of a selection, one after another.
fn paged(
    reader: &Reader<'_>,
    asked: &Selected,
    cutoff: AgeCutoff,
    order: Order,
    limit: usize,
) -> Vec<i64> {
    let (mut span, mut all) = (Span::ALL, Vec::new());
    loop {
        let page = reader.positions(asked, cutoff, span, order, limit).unwrap();
        assert!(page.len() <= limit);
        let Some(last) = page.last() else {
            return all;
        };
        match order {
            Order::NewestFirst => span.through = last - 1,
            Order::OldestFirst => span.after = *last,
        }
        all.extend(page);
    }
}

/// **Each filter, alone and with others, selects exactly what the contract
/// says**, in both orders, by any page length and under an age limit, also
/// where the clock was set back and where entries were deleted.
#[test]
fn every_selection_is_what_the_contract_says() {
    let fixture = Fixture::new("read-oracle");
    let history = fixture.create();
    fill(&history, 6_000);
    let connection = history.database.connection();
    connection
        .execute_batch(
            "DELETE FROM entries WHERE position BETWEEN 900 AND 2400 OR position % 13 = 0",
        )
        .unwrap();
    let rows = stored(connection);
    let reader = Reader::over(connection);
    let limited = AgeCutoff::of(AuditMaxAge::new(1).ok(), at_seconds(86_400 + 4_000));
    for (name, asked) in selections(6_000, some_record(&history)) {
        for cutoff in [NO_LIMIT, limited] {
            let expected: Vec<i64> = rows
                .iter()
                .filter(|row| selects(&asked, cutoff, row))
                .map(|row| row.position)
                .collect();
            for limit in [1, 7, MANY, 1_000_000] {
                if limit == 1 && expected.len() > 200 {
                    continue;
                }
                let oldest = paged(&reader, &asked, cutoff, Order::OldestFirst, limit);
                assert_eq!(oldest, expected, "{name}, oldest first, {limit} a page");
                let mut newest = paged(&reader, &asked, cutoff, Order::NewestFirst, limit);
                newest.reverse();
                assert_eq!(newest, expected, "{name}, newest first, {limit} a page");
            }
            let count = reader.count(&asked, cutoff, Span::ALL).unwrap();
            assert_eq!(count, expected.len() as u64, "{name}");
        }
    }
    assert_eq!(
        reader.last_position().unwrap(),
        rows.last().unwrap().position
    );
    let pending = rows
        .iter()
        .filter(|row| row.outcome.as_deref() == Some("pending"));
    assert_eq!(
        reader.pending_positions().unwrap(),
        pending.map(|row| row.position).collect::<Vec<_>>()
    );
}

/// **A time range far from the end of the order is found on a long history**,
/// by going on from where it lies, also where the clock was set back.
#[test]
fn a_time_range_deep_in_a_long_history_is_found() {
    let fixture = Fixture::new("read-deep");
    let history = fixture.create();
    fill(&history, 120_000);
    let connection = history.database.connection();
    let rows = stored(connection);
    let reader = Reader::over(connection);
    let folder = Some("area-7".to_owned());
    for (range, path) in [
        ((i64::MIN, 60_000_000), None),
        ((i64::MIN, 60_000_000), folder.clone()),
        ((30_000_000, i64::MAX), folder),
        ((70_000_500, 70_000_600), None),
    ] {
        let asked = Selected {
            range,
            path,
            ..Selected::default()
        };
        let expected = rows.iter().filter(|row| selects(&asked, NO_LIMIT, row));
        let expected: Vec<i64> = expected.map(|row| row.position).collect();
        for order in [Order::NewestFirst, Order::OldestFirst] {
            let mut found = paged(&reader, &asked, NO_LIMIT, order, 4_000);
            if order == Order::NewestFirst {
                found.reverse();
            }
            assert!(found == expected, "{asked:?}, {order:?}");
        }
    }
}

/// **An empty history and an end of the order are no special case.**
#[test]
fn an_empty_history_has_an_empty_page() {
    let fixture = Fixture::new("read-empty");
    let mut history = fixture.create();
    let ask = |history: &History, span| {
        Reader::over(history.database.connection())
            .positions(&Selected::default(), NO_LIMIT, span, Order::NewestFirst, 10)
            .unwrap()
    };
    assert_eq!(ask(&history, Span::ALL), Vec::<i64>::new());
    begin(&mut history);
    let nothing = Vec::<i64>::new();
    assert_eq!(ask(&history, Span::ALL), [1]);
    assert_eq!(
        ask(
            &history,
            Span {
                after: 0,
                through: 0
            }
        ),
        nothing
    );
    assert_eq!(
        ask(
            &history,
            Span {
                after: 1,
                through: i64::MAX
            }
        ),
        nothing
    );
    assert_eq!(
        ask(
            &history,
            Span {
                after: 5,
                through: 2
            }
        ),
        nothing
    );
}

/// **A filter whose matches are near, or few, reads a bounded number of rows
/// on a history of any length**, and not a tenth of what a history ten times as
/// long has more. It says nothing of the selections it leaves out: a long time
/// range that ends far back, a path with many old targets, and filters that
/// seldom match together. The work of those can grow with the history.
#[test]
fn the_work_of_a_near_or_rare_match_does_not_follow_the_length_of_the_history() {
    let work = |count: i64| {
        let fixture = Fixture::new("read-work");
        let history = fixture.create();
        fill(&history, count);
        let recent = Selected {
            range: ((count - 50) * 1000, i64::MAX),
            ..Selected::default()
        };
        let mut asked = selections(count, some_record(&history));
        // What these select, or go over, grows with the history.
        asked.retain(|(name, _)| {
            !name.contains("middle") && !name.contains("rare") && !name.contains("nothing")
        });
        asked.push(("the last minute", recent));
        asked
            .into_iter()
            .map(|(name, asked)| {
                let reader = Reader::over(history.database.connection());
                reader
                    .positions(&asked, NO_LIMIT, Span::ALL, Order::NewestFirst, 100)
                    .unwrap();
                (name, reader.rows_read(), reader.steps())
            })
            .collect::<Vec<_>>()
    };
    for (short, long) in work(10_000).into_iter().zip(work(100_000)) {
        let (name, rows, steps) = short;
        assert!(
            long.1 <= rows + 8_000,
            "{name}: {rows} rows, then {}",
            long.1
        );
        assert!(
            long.2 <= steps + 300_000,
            "{name}: {steps} steps, then {}",
            long.2
        );
    }
}

/// A record and a mark come back with everything that was saved, and words of
/// a later build come back as they stand.
#[test]
fn an_entry_is_shown_as_it_was_saved() {
    let fixture = Fixture::new("read-entry");
    let mut history = fixture.create();
    let finished = begin(&mut history);
    let cause = super::super::Cause::of(super::super::CauseKind::Io).with_os_error(28);
    let folders = [norn_wire::FolderPath::new("archive").unwrap()];
    let mut ended = ending(
        Outcome::Interrupted,
        &[TargetResult::Wrote, TargetResult::NotWritten],
    );
    ended.cause = Some(&cause);
    ended.folders_made = &folders;
    history.finish(&finished, &ended).unwrap();
    let settled = begin(&mut history);
    history
        .settle(&settled, moment(20), &[Observed::Planned, Observed::Absent])
        .unwrap();
    let gap = Mark::Gap {
        earlier: mint_history_id().unwrap(),
        cause: norn_wire::AuditFault::Lost,
        files: "/data/audit/x".to_owned(),
        unsaved: Vec::new(),
    };
    history.mark(moment(30), &gap).unwrap();
    let told = |position, limit| {
        let reader = Reader::over(history.database.connection());
        let targets = Targets {
            limit,
            ..Targets::default()
        };
        serde_json::to_value(reader.entry(position, targets, None).unwrap()).unwrap()
    };
    let hash = |digit: &str| format!("sha256:{}", format!("0{digit}").repeat(32));
    let first = told(1, 10);
    let time = |after| UtcTime::from_unix_ms(super::super::milliseconds(moment(after))).to_string();
    assert_eq!(
        first,
        serde_json::json!({
            "type": "record", "id": finished, "position": 1, "started": time(1),
            "ended": time(9), "command": "set", "forced": true, "outcome": "interrupted",
            "cause": {"kind": "io", "os_error": 28}, "root": root(), "build": "0.0.0+test",
            "detail": "metadata", "skipped": {"no_declared_fix": 5, "tie": 2},
            "folders_made": ["archive"], "holds_text": false, "target_count": 2,
            "targets": [
                {"path": "plans/spring.md", "change": "edit", "fields": ["status", "due"],
                 "before_hash": hash("1"), "after_hash": hash("2"), "result": "wrote"},
                {"path": "archive/old.md", "earlier_path": "old.md", "change": "move",
                 "before_hash": hash("3"), "after_hash": hash("3"), "result": "not_written"},
            ],
        })
    );
    let second = told(2, 1);
    assert_eq!(second["settled"], time(20));
    assert_eq!(second["target_count"], 2);
    assert_eq!(second["targets"].as_array().unwrap().len(), 1);
    assert_eq!(second["targets"][0]["observed"], "planned");
    assert!(second.get("ended").is_none());
    let mark = told(3, 10);
    assert_eq!(
        (&mark["mark"], &mark["at"]),
        (&"gap".into(), &time(30).into())
    );
    assert_eq!(mark["facts"]["files"], "/data/audit/x");
    assert_eq!(told(4, 10), serde_json::Value::Null);

    history
        .database
        .connection()
        .execute_batch(
            "UPDATE records SET command = 'tidy_up', skipped = '{\"boredom\": 1}',
                    outcome = 'postponed', cause = '{\"kind\": \"moon\", \"phase\": [1, null]}'
              WHERE position = 1;
             UPDATE entries SET mark = 'renamed', facts = '{\"by\": 1.0}' WHERE position = 3;",
        )
        .unwrap();
    let later = told(1, 10);
    assert_eq!(later["command"], "tidy_up");
    assert_eq!(later["skipped"]["boredom"], 1);
    assert_eq!(later["outcome"], "postponed");
    assert_eq!(
        later["cause"],
        serde_json::json!({"kind": "moon", "phase": [1, null]})
    );
    assert_eq!(told(3, 10)["mark"], "renamed");
}

/// **No text leaves a history unasked, and what is cut says so**: within one
/// text, within all of them together, and where a file held none.
#[test]
fn text_is_read_only_within_its_budget() {
    let fixture = Fixture::new("read-text");
    let mut history = fixture.create();
    let id = mint_record_id().unwrap();
    let mut text = |ordinal| match ordinal {
        0 => TargetText {
            before: None,
            after: Some("né".repeat(10).into_bytes()),
        },
        _ => TargetText {
            before: Some(vec![0xff; 7]),
            after: Some(Vec::new()),
        },
    };
    history
        .begin(&change(&id, &root(), &targets()), Capture::Full(&mut text))
        .unwrap();
    // Nothing was staged for it, so it holds none, whatever its level.
    history
        .save_unwritten(
            &change(&mint_record_id().unwrap(), &root(), &targets()),
            Capture::Full(&mut |_| TargetText::default()),
            moment(3),
            Unwritten::Refused,
            &super::super::Cause::of(super::super::CauseKind::Drifted),
        )
        .unwrap();
    let reader = Reader::over(history.database.connection());
    let targets = Targets {
        limit: 10,
        ..Targets::default()
    };
    let read = |position, budget: Option<TextBudget>| {
        let entry = reader.entry(position, targets, budget.as_mut_of()).unwrap();
        let Some(AuditEntry::Record(record)) = entry else {
            panic!("a record");
        };
        *record
    };
    let unasked = read(1, None);
    assert!(unasked.holds_text);
    assert!(
        unasked
            .targets
            .iter()
            .all(|t| t.before.is_none() && t.after.is_none())
    );
    assert!(!read(2, Some(TextBudget::WHOLE)).holds_text);
    let whole = read(1, Some(TextBudget::WHOLE)).targets;
    assert_eq!(whole[0].before, None);
    assert_eq!(whole[0].after.as_ref().unwrap().text, "né".repeat(10));
    assert!(whole[1].before.as_ref().unwrap().encoding.is_some());
    assert_eq!(whole[1].after, Some(AuditText::head(b"", 0)));
    // Five bytes end inside a character.
    let cut = read(1, Some(TextBudget::new(5, 9))).targets;
    let texts = [&cut[0].after, &cut[1].before, &cut[1].after].map(|text| text.clone().unwrap());
    assert_eq!((texts[0].text.as_str(), texts[0].byte_length), ("nén", 30));
    assert_eq!(texts[1].byte_length, 7);
    assert!(texts[0].is_truncated() && texts[1].is_truncated() && !texts[2].is_truncated());
    let none = read(1, Some(TextBudget::new(5, 0))).targets;
    assert_eq!(none[0].after.as_ref().unwrap().text, "");
    assert!(none[0].after.as_ref().unwrap().is_truncated());
}

trait AsMutOf {
    fn as_mut_of(&self) -> Option<&'static mut TextBudget>;
}

impl AsMutOf for Option<TextBudget> {
    fn as_mut_of(&self) -> Option<&'static mut TextBudget> {
        self.map(|budget| Box::leak(Box::new(budget)))
    }
}

/// **A record with more targets than are shown keeps those the path names**,
/// in the order of the plan, and its rest is read from any of them on.
#[test]
fn a_cut_list_of_targets_keeps_the_ones_asked_for() {
    let fixture = Fixture::new("read-targets");
    let mut history = fixture.create();
    let planned: Vec<_> = (0..20)
        .map(|index| {
            let mut target = targets().remove(0);
            target.path = DocumentPath::new(format!("notes/{index:02}.md")).unwrap();
            if index == 13 {
                target.earlier_path = Some(DocumentPath::new("old/thirteen.md").unwrap());
            }
            target
        })
        .collect();
    let id = mint_record_id().unwrap();
    history
        .begin(&change(&id, &root(), &planned), Capture::Metadata)
        .unwrap();
    let reader = Reader::over(history.database.connection());
    let shown = |from, named| -> Vec<String> {
        let targets = match named {
            None => reader.targets(1, Targets { from, limit: 3 }, None).unwrap(),
            Some(_) => match reader.listed(&[1], 3, named).unwrap().remove(0) {
                AuditEntry::Record(record) => record.targets,
                other => panic!("{other:?}"),
            },
        };
        targets
            .iter()
            .map(|target| target.path.to_string())
            .collect()
    };
    let notes = |numbers: [&str; 3]| numbers.map(|number| format!("notes/{number}.md"));
    assert_eq!(shown(0, None), notes(["00", "01", "02"]));
    assert_eq!(shown(17, None), notes(["17", "18", "19"]));
    assert_eq!(shown(0, Some("old")), notes(["00", "01", "13"]));
    assert_eq!(shown(0, Some("notes/07.md")), notes(["00", "01", "07"]));
    assert_eq!(shown(0, Some("elsewhere")), notes(["00", "01", "02"]));
}

/// Fill `history` with `records` records of `targets` targets each: most in
/// `notes`, the last twenty of each in `zeta`, one of them moved from `from`,
/// and all of the second record's in `old`.
fn fill_wide(history: &History, records: i64, targets: i64) {
    let connection = history.database.connection();
    connection
        .execute_batch(&format!(
            "BEGIN;
             CREATE TEMP TABLE n AS
               WITH RECURSIVE c (i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM c WHERE i < {most})
               SELECT i FROM c;
             INSERT INTO entries (position, at_ms) SELECT i, i * 1000 FROM n
              WHERE i BETWEEN 1 AND {records};
             INSERT INTO records (position, id, ended_ms, command, forced, root, build, detail,
                                  outcome)
               SELECT i, randomblob(16), i * 1000, 'set', 0, '{root}', 'b', 'metadata',
                      CASE i % 7 WHEN 3 THEN 'failed' ELSE 'complete' END
                 FROM n WHERE i BETWEEN 1 AND {records};
             INSERT INTO targets (position, ordinal, path, earlier_path, change)
               SELECT place.i, n.i,
                      CASE WHEN place.i = 2 THEN 'old/' WHEN n.i >= {targets} - 20 THEN 'zeta/'
                           ELSE 'notes/' END || printf('%05d.md', n.i),
                      CASE WHEN n.i = {targets} - 1 AND place.i <> 2 THEN 'from/here.md' END,
                      'edit'
                 FROM n AS place CROSS JOIN n
                WHERE place.i BETWEEN 1 AND {records} AND n.i < {targets};
             DROP TABLE n;
             COMMIT;",
            most = records.max(targets),
            root = "0".repeat(32)
        ))
        .unwrap();
}

/// The paths a wide history is asked for, and a time from which.
fn wide_selections(targets: i64) -> Vec<(String, i64)> {
    let last = format!("zeta/{:05}.md", targets - 1);
    let named = [
        "notes",
        "notes/00000.md",
        "zeta",
        &last,
        "old",
        "old/00007.md",
        "from",
        "from/here.md",
        "nowhere",
    ];
    let mut asked: Vec<_> = named.map(|path| (path.to_owned(), i64::MIN)).into();
    asked.push(("old".to_owned(), 30_000));
    asked
}

/// **A record with thousands of targets is found and shown as any other**: by
/// a file or a folder, wherever in it that stands, and with the targets the
/// path names before the others.
#[test]
fn wide_records_are_found_and_shown_by_path() {
    const TARGETS: i64 = 1_500;
    let fixture = Fixture::new("read-wide");
    let history = fixture.create();
    fill_wide(&history, 40, TARGETS);
    let connection = history.database.connection();
    let rows = stored(connection);
    let reader = Reader::over(connection);
    for (path, since) in wide_selections(TARGETS) {
        for outcomes in [Vec::new(), vec![AuditOutcome::Failed]] {
            let asked = Selected {
                range: (since, i64::MAX),
                path: Some(path.clone()),
                outcomes,
                ..Selected::default()
            };
            let expected = rows.iter().filter(|row| selects(&asked, NO_LIMIT, row));
            let expected: Vec<i64> = expected.map(|row| row.position).collect();
            for limit in [1, 7, 100] {
                let mut newest = paged(&reader, &asked, NO_LIMIT, Order::NewestFirst, limit);
                newest.reverse();
                assert_eq!(newest, expected, "{asked:?}, {limit} a page");
                let oldest = paged(&reader, &asked, NO_LIMIT, Order::OldestFirst, limit);
                assert_eq!(oldest, expected, "{asked:?}, oldest first");
            }
        }
        let places = [1, 2, 3, 40];
        for limit in [1, 20, 25] {
            for (place, entry) in places
                .into_iter()
                .zip(reader.listed(&places, limit, Some(&path)).unwrap())
            {
                let AuditEntry::Record(record) = entry else {
                    panic!("a record");
                };
                assert_eq!(record.target_count, 1_500);
                let every = Targets {
                    from: 0,
                    limit: MANY * 2,
                };
                let every = reader.targets(place, every, None).unwrap();
                let named = |target: &AuditTarget| {
                    let of = |at: &str| at == path || at.starts_with(&format!("{path}/"));
                    of(target.path.as_str())
                        || target
                            .earlier_path
                            .as_ref()
                            .is_some_and(|at| of(at.as_str()))
                };
                let (asked_for, others): (Vec<_>, Vec<_>) =
                    (0..every.len()).partition(|place| named(&every[*place]));
                let mut shown: Vec<_> = asked_for.into_iter().chain(others).take(limit).collect();
                shown.sort_unstable();
                let shown: Vec<_> = shown.into_iter().map(|at| every[at].clone()).collect();
                assert_eq!(record.targets, shown, "{path} in {place}, {limit} shown");
            }
        }
    }
}

/// **The targets a list shows of a record are read by one statement**, wherever
/// in it those the path names stand.
#[test]
fn a_list_reads_the_targets_of_a_record_at_once() {
    let fixture = Fixture::new("read-at-once");
    let history = fixture.create();
    fill_wide(&history, 40, 60);
    let connection = history.database.connection();
    let reader = Reader::over(connection);
    let places: Vec<i64> = (1..=40).collect();
    let shown = reader.listed(&places, 20, Some("zeta")).unwrap();
    assert_eq!(shown.len(), 40);
    let runs = |sql| {
        let statement = connection.prepare_cached(sql).unwrap();
        statement.get_status(StatementStatus::Run)
    };
    let ran = runs(TARGETS_SQL) + runs(CHOSEN_TARGETS_SQL);
    assert!(ran <= 40, "{ran} statements for 40 records");
}

/// **The work of a page follows what it reads and not every target of every
/// record**: a path in wide records, one old record that names a folder, and a
/// folder whose many records are old each stay far below going over it all.
/// A page whose matches are near does not pay for looking far.
#[test]
fn a_path_is_found_without_going_over_every_target() {
    let page = |history: &History, asked: &Selected| {
        let reader = Reader::over(history.database.connection());
        let found = reader
            .positions(asked, NO_LIMIT, Span::ALL, Order::NewestFirst, 100)
            .unwrap();
        reader.listed(&found, 20, asked.path.as_deref()).unwrap();
        (found.len(), reader.steps())
    };
    let wide = Fixture::new("read-wide-work");
    let history = wide.create();
    let (records, targets) = (60, 6_000);
    fill_wide(&history, records, targets);
    for (path, since) in wide_selections(targets) {
        // Every record holds many targets of these, near its start.
        let dense = path == "notes";
        let asked = Selected {
            range: (since, i64::MAX),
            path: Some(path.clone()),
            ..Selected::default()
        };
        let (_, steps) = page(&history, &asked);
        let all = (records * targets).unsigned_abs();
        // Going over one target takes several steps.
        let bound = if dense { all / 3 } else { 2 * all };
        assert!(
            steps < bound,
            "{path} since {since}: {steps} steps, {all} targets"
        );
    }

    let long = Fixture::new("read-old-folder");
    let history = long.create();
    let count = 400_000;
    fill(&history, count);
    history
        .database
        .connection()
        .execute(
            "UPDATE targets SET path = 'old/' || path WHERE position <= ?1",
            [count / 4],
        )
        .unwrap();
    let within = |since: i64, path: &str| Selected {
        range: (since, i64::MAX),
        path: Some(path.to_owned()),
        ..Selected::default()
    };
    let (near, near_steps) = page(&history, &within(i64::MIN, "area-7"));
    assert!(near > 90 && near_steps < 400_000, "{near}, {near_steps}");
    // A quarter of the history is in the folder, and all of it is old.
    let (found, any_time) = page(&history, &within(i64::MIN, "old"));
    assert_eq!(found, 100);
    // Only the marks that are always shown.
    let (found, since) = page(&history, &within(count / 2 * 1000, "old"));
    assert!(found > 0 && found < 101, "{found}");
    let all = count.unsigned_abs();
    assert!(any_time < 24 * all, "{any_time} steps");
    assert!(since < 24 * all, "{since} steps");
    // A few new records in it leave as far to go to the others.
    let connection = history.database.connection();
    connection
        .execute(
            "UPDATE targets SET path = 'old/' || path WHERE position > ?1",
            [count - 5],
        )
        .unwrap();
    let (found, beyond) = page(&history, &within(i64::MIN, "old"));
    assert_eq!(found, 100);
    assert!(beyond < 24 * all, "{beyond} steps");
}

/// **Everything one look answers is one moment of the history**, though a
/// writer goes on beside it, and the writer does not wait.
#[test]
fn a_look_is_one_snapshot_and_makes_no_writer_wait() {
    let fixture = Fixture::new("read-snapshot");
    let mut history = fixture.create();
    let first = begin(&mut history);
    let path = fixture.path();
    History::read_at_rest(&path, &fixture.id, |reader| {
        let began = Instant::now();
        history
            .finish(&first, &ending(Outcome::Complete, &WROTE))
            .unwrap();
        history.mark(moment(5), &RECOVERY).unwrap();
        assert!(began.elapsed() < Duration::from_secs(2));
        let found = reader.positions(
            &Selected::default(),
            NO_LIMIT,
            Span::ALL,
            Order::NewestFirst,
            10,
        )?;
        assert_eq!(found, [1]);
        assert_eq!(reader.pending_positions()?, [1]);
        Ok(())
    })
    .unwrap();
    let after = History::read_at_rest(&path, &fixture.id, |reader| {
        Ok((
            reader.last_position()?,
            reader.pending_positions()?,
            reader.told()?,
        ))
    });
    let told = Told {
        vault: VaultName::new("notes").unwrap(),
        root: vault_root("/srv/notes"),
        max_age: None,
    };
    assert_eq!(after.unwrap(), (2, Vec::new(), told));
    assert!(history.stands().unwrap());
    begin(&mut history);
}

/// The time of a page by path over records with very many targets. A
/// measurement as the one below is.
#[test]
#[ignore = "a release-build measurement, run by hand"]
fn audit_read_wide_release_probe() {
    let (records, targets) = (99, 50_000);
    let fixture = Fixture::new("read-wide-probe");
    let history = fixture.create();
    fill_wide(&history, records, targets);
    let reader = Reader::over(history.database.connection());
    let mut asked: Vec<_> = wide_selections(targets)
        .into_iter()
        .map(|(path, since)| (Some(path), since))
        .collect();
    asked.push((None, i64::MIN));
    for (path, since) in asked {
        for limit in [1, 100] {
            let selected = Selected {
                range: (since, i64::MAX),
                path: path.clone(),
                ..Selected::default()
            };
            let mut took: Vec<_> = (0..5)
                .map(|_| {
                    let start = Instant::now();
                    let found = reader
                        .positions(&selected, NO_LIMIT, Span::ALL, Order::NewestFirst, limit)
                        .unwrap();
                    let middle = start.elapsed();
                    let shown = reader.listed(&found, 20, path.as_deref()).unwrap();
                    (start.elapsed(), middle, shown.len())
                })
                .collect();
            took.sort();
            let (whole, finding, shown) = took[2];
            eprintln!(
                "{path:?} since {since}, {limit} a page: {shown} in {whole:.1?}, found in {finding:.1?}"
            );
        }
    }
}

/// The time and the work of each filter's first page by history length, and
/// of going through all of it. A measurement, not a bar: run it alone with
/// `cargo test --release -p norn-store --lib -- --ignored --nocapture
/// audit_read_release_probe`.
///
/// Each answer is held to its expected length before its time counts.
#[test]
#[ignore = "a release-build measurement, run by hand"]
fn audit_read_release_probe() {
    for count in [1_000_i64, 100_000, 1_000_000] {
        let fixture = Fixture::new("read-probe");
        let history = fixture.create();
        fill(&history, count);
        let connection = history.database.connection();
        let limited = AgeCutoff::of(AuditMaxAge::new(1).ok(), at_seconds(86_400));
        eprintln!("{count} entries");
        connection
            .execute(
                "UPDATE targets SET path = 'old/' || path WHERE position <= ?1 AND path LIKE
                   'area-%'",
                [count / 2],
            )
            .unwrap();
        let mut asked = selections(count, some_record(&history));
        for (name, since) in [
            ("an old folder since the middle", count / 2 * 1000),
            ("an old folder, any time", i64::MIN),
        ] {
            let asked_for = Selected {
                range: (since, i64::MAX),
                path: Some("old".to_owned()),
                ..Selected::default()
            };
            asked.push((name, asked_for));
        }
        for (name, asked) in asked {
            let mut took = Vec::new();
            let (mut rows, mut steps, mut found) = (0, 0, 0);
            for _ in 0..7 {
                let reader = Reader::over(connection);
                let start = Instant::now();
                let page = reader
                    .positions(&asked, limited, Span::ALL, Order::NewestFirst, 101)
                    .unwrap();
                took.push(start.elapsed());
                (rows, steps, found) = (reader.rows_read(), reader.steps(), page.len());
            }
            took.sort();
            let reader = Reader::over(connection);
            let start = Instant::now();
            let all = reader.count(&asked, limited, Span::ALL).unwrap();
            assert_eq!(found as u64, all.min(101), "{name}");
            eprintln!(
                "  {name}: {found} of {all}, median {:.2} ms, worst {:.2} ms, {rows} rows, \
                 {steps} steps; counted in {:.1} ms",
                took[3].as_secs_f64() * 1000.0,
                took[6].as_secs_f64() * 1000.0,
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}
