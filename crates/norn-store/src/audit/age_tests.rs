#![allow(clippy::disallowed_methods)] // Harness scaffolding: observing a history's files.

use std::time::Duration;

use super::super::archive::summary_sql;
use super::super::tests::{
    Fixture, RECOVERY, WROTE, begin, change, ending, moment, root, targets, vault_root,
};
use super::super::{
    AuditDetail, AuditSettings, Capture, Mark, Outcome, PendingRecord, Target, TargetResult,
    TargetText, VaultName, mint_record_id,
};
use super::*;

const DAY: Duration = Duration::from_secs(86_400);

fn days(days: i64) -> Option<AuditMaxAge> {
    Some(AuditMaxAge::new(days).unwrap())
}

/// Save a finished record that started at `started`.
fn finished(history: &mut History, started: SystemTime) {
    let id = mint_record_id().unwrap();
    let (root, targets) = (root(), targets());
    let mut change = change(&id, &root, &targets);
    change.started = started;
    history.begin(&change, Capture::Metadata).unwrap();
    history
        .finish(&id, &ending(Outcome::Complete, &WROTE))
        .unwrap();
}

fn count(history: &History, table: &str) -> i64 {
    let sql = format!("SELECT count(*) FROM {table}");
    let connection = history.database.connection();
    connection.query_row(&sql, [], |row| row.get(0)).unwrap()
}

/// Delete everything past `limit` at `now`, and answer how many records went.
fn expire_all(history: &mut History, governing: Governing, now: SystemTime) -> u64 {
    let (mut gone, mut resume) = (0, None);
    loop {
        let expired = history.expire(governing, now, resume, || ()).unwrap();
        gone += expired.records;
        resume = expired.resume;
        if resume.is_none() {
            return gone;
        }
    }
}

/// **A record is past the limit one millisecond after it, and not at it**, by
/// the function and by the predicate, for the smallest and the largest limit,
/// and wherever the clock stands or jumps to.
#[test]
fn a_record_passes_its_limit_a_millisecond_after_it() {
    for limit in [1, 36_500] {
        let fixture = Fixture::new("age-boundary");
        let mut history = fixture.create();
        finished(&mut history, moment(0));
        let at = moment(0) + DAY * u32::try_from(limit).unwrap();
        let after = at + Duration::from_millis(1);
        let governing = Governing::Registration(days(limit));
        // A clock that jumps ahead, back, and to just before the limit.
        for (now, passes) in [
            (after, true),
            (moment(0), false),
            (SystemTime::UNIX_EPOCH, false),
            (at - Duration::from_millis(1), false),
            (at, false),
            (after, true),
        ] {
            let cutoff = AgeCutoff::of(days(limit), now);
            assert_eq!(cutoff.passes(moment(0)), passes, "{limit} days");
            let found: bool = history
                .database
                .connection()
                .query_row(
                    &format!(
                        "SELECT {PAST_THE_LIMIT} FROM entries LEFT JOIN records USING (position)"
                    ),
                    named_params! {":cutoff": cutoff.bound()},
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, passes, "{limit} days, in a statement");
        }
        assert_eq!(expire_all(&mut history, governing, at), 0);
        assert_eq!(expire_all(&mut history, governing, after), 1);
        for table in ["entries", "records", "targets"] {
            assert_eq!(count(&history, table), 0, "{table}");
        }
    }
}

/// **With no limit nothing is ever past it**, and the predicate negated keeps
/// every row, a mark's among them.
#[test]
fn no_limit_keeps_everything() {
    let fixture = Fixture::new("age-none");
    let mut history = fixture.create();
    finished(&mut history, moment(0));
    history.mark(moment(0), &RECOVERY).unwrap();
    let ages = moment(0) + DAY * 40_000;
    assert_eq!(
        expire_all(&mut history, Governing::Registration(None), ages),
        0
    );
    for limit in [None, days(36_500)] {
        let kept: i64 = history
            .database
            .connection()
            .query_row(
                &format!(
                    "SELECT count(*) FROM entries LEFT JOIN records USING (position)
                      WHERE NOT {PAST_THE_LIMIT}"
                ),
                named_params! {":cutoff": AgeCutoff::of(limit, moment(0)).bound()},
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kept, 2);
    }
}

/// **A pending record and a mark outlive every limit**, and what is left is a
/// history a check finds whole.
#[test]
fn pending_records_and_marks_are_never_deleted() {
    let fixture = Fixture::new("age-kept");
    let mut history = fixture.create();
    finished(&mut history, moment(0));
    history.mark(moment(0), &RECOVERY).unwrap();
    let pending = begin(&mut history);
    finished(&mut history, moment(2));
    let ages = moment(0) + DAY * 40_000;
    let governing = Governing::Registration(days(1));
    assert_eq!(expire_all(&mut history, governing, ages), 2);
    assert_eq!(count(&history, "entries"), 2);
    let left: Vec<PendingRecord> = history.pending().unwrap();
    assert_eq!(left[0].id, pending);
    // Settled, it is a record like any other.
    history
        .settle(&pending, moment(9), &[super::super::Observed::Absent; 2])
        .unwrap();
    assert_eq!(expire_all(&mut history, governing, ages), 1);
    drop(history);
    History::check(&fixture.path(), &fixture.id, false).unwrap();
}

/// **A batch is bounded by its rows, and the next one goes on where it
/// stopped.** A limit raised, or removed, between the two keeps the rest.
#[test]
fn a_limit_raised_between_two_batches_keeps_the_rest() {
    for raised in [days(100), None] {
        let fixture = Fixture::new("age-batches");
        let mut history = fixture.create();
        for index in 0..600 {
            finished(&mut history, moment(index));
        }
        let now = moment(0) + DAY * 3;
        let first = history
            .expire(Governing::Registration(days(1)), now, None, || ())
            .unwrap();
        // An entry, a record and two targets each.
        assert_eq!((first.records, first.rows), (250, BATCH_ROWS));
        assert!(first.resume.is_some());
        let next = history
            .expire(Governing::Registration(raised), now, first.resume, || ())
            .unwrap();
        assert_eq!(next, Expired::default());
        assert_eq!(count(&history, "records"), 350);
        let governing = Governing::Registration(days(1));
        assert_eq!(expire_all(&mut history, governing, now), 350);
    }
}

/// Text counts by its size, and a record larger than a batch is one batch.
#[test]
fn a_batch_is_bounded_by_the_text_it_overwrites() {
    let fixture = Fixture::new("age-text");
    let mut history = fixture.create();
    let secret = b"a sentence nobody else writes ";
    let mut large = |_| TargetText {
        before: Some(secret.repeat(1024 * 1024 / secret.len())),
        after: Some(secret.repeat(1024 * 1024 / secret.len())),
    };
    for _ in 0..3 {
        let id = mint_record_id().unwrap();
        history
            .begin(&change(&id, &root(), &targets()), Capture::Full(&mut large))
            .unwrap();
        history
            .finish(&id, &ending(Outcome::Complete, &WROTE))
            .unwrap();
    }
    let holds = |fixture: &Fixture| {
        let bytes = fixture.bytes();
        bytes.windows(secret.len()).any(|found| found == secret)
    };
    assert!(holds(&fixture));
    let now = moment(0) + DAY * 3;
    let governing = Governing::Registration(days(1));
    let batch = history.expire(governing, now, None, || ()).unwrap();
    // The record, its two targets and the note that its text is left.
    assert_eq!((batch.records, batch.rows), (1, 5));
    assert_eq!(count(&history, "texts"), 6);
    assert_eq!(expire_all(&mut history, governing, now), 2);
    assert_eq!(
        (count(&history, "texts"), count(&history, "texts_left")),
        (0, 0)
    );
    // Overwritten in the database and gone from its log once that is folded.
    assert!(history.empty_log().unwrap());
    assert!(!holds(&fixture));
}

/// **An archive goes by the limit saved in it**, and one with none, or one
/// that cannot be read, loses nothing.
#[test]
fn an_archive_goes_by_its_saved_limit() {
    let fixture = Fixture::new("age-saved");
    let mut history = fixture.create();
    finished(&mut history, moment(0));
    let now = moment(0) + DAY * 8;
    let looked = |now| {
        History::expirable_at_rest(&fixture.path(), &fixture.id, Governing::Saved, now).unwrap()
    };
    assert_eq!(looked(now), Expirable::KeptForever);
    assert_eq!(expire_all(&mut history, Governing::Saved, now), 0);

    let (name, moved) = (VaultName::new("moved").unwrap(), vault_root("/srv/moved"));
    history.archive(&name, &moved, days(8)).unwrap();
    assert_eq!(looked(now), Expirable::NoneNow);
    assert_eq!(looked(now + DAY), Expirable::Some);
    history.archive(&name, &moved, days(7)).unwrap();
    assert_eq!(looked(now), Expirable::Some);

    let set = |history: &History, days: i64| {
        history
            .database
            .connection()
            .execute(
                "UPDATE meta SET value = ?1 WHERE key = 'max_age_days'",
                [days],
            )
            .unwrap();
    };
    set(&history, 0);
    let refused = history
        .expire(Governing::Saved, now, None, || ())
        .unwrap_err();
    assert!(
        matches!(refused, AuditError::Refused(DurableRefusal::Damaged { .. })),
        "{refused:?}"
    );
    History::check(&fixture.path(), &fixture.id, false).expect_err("no limit is 0 days");
    assert_eq!(count(&history, "records"), 1);
    set(&history, 7);
    assert_eq!(expire_all(&mut history, Governing::Saved, now), 1);

    // One archived again without a limit has none.
    history.archive(&name, &moved, None).unwrap();
    assert_eq!(looked(now), Expirable::KeptForever);
}

/// A limit saved for an unregistration that did not happen goes with the next
/// change of settings.
#[test]
fn a_change_of_settings_takes_back_a_saved_limit() {
    let fixture = Fixture::new("age-taken-back");
    let mut history = fixture.create();
    let name = VaultName::new("notes").unwrap();
    let archive = |history: &mut History| {
        history
            .archive(&name, &vault_root("/srv/notes"), days(1))
            .unwrap();
    };
    let saved = |history: &History| saved_limit(history.database.connection()).unwrap();
    archive(&mut history);
    history.mark(moment(0), &RECOVERY).unwrap();
    assert_eq!(saved(&history), days(1));
    let settings = |limit| AuditSettings::new(AuditDetail::Metadata, limit, None);
    let mark = Mark::Settings {
        from: settings(days(1)),
        to: settings(days(365)),
    };
    history.mark(moment(0), &mark).unwrap();
    assert_eq!(saved(&history), None);
}

/// **An archive is summarized from its indexes**, leaves out what is past its
/// limit, and no file of it changes.
#[test]
fn a_summary_counts_what_the_limit_keeps() {
    let fixture = Fixture::new("age-summary");
    let mut history = fixture.create();
    let summary = |now| {
        History::read_at_rest(&fixture.path(), &fixture.id, |reader| reader.summary(now)).unwrap()
    };
    let empty = summary(moment(0));
    assert_eq!(
        (empty.records, empty.started_ms, empty.max_age),
        (0, None, None)
    );
    assert_eq!(empty.vault.as_str(), "notes");
    assert_eq!(empty.created_ms, milliseconds(moment(0)));

    history.mark(moment(0), &RECOVERY).unwrap();
    for day in [3, 0, 1] {
        finished(&mut history, moment(0) + DAY * day);
    }
    let (name, moved) = (VaultName::new("moved").unwrap(), vault_root("/srv/moved"));
    history.archive(&name, &moved, days(7)).unwrap();
    // Its shared memory takes a read mark, as beside any reader.
    let stored = || {
        ["", "-wal"].map(|suffix| {
            let mut file = fixture.path().into_os_string();
            file.push(suffix);
            std::fs::read(file).unwrap()
        })
    };
    let before = stored();
    let ends = |first: u32, last: u32| {
        Some((
            milliseconds(moment(0) + DAY * first),
            milliseconds(moment(0) + DAY * last),
        ))
    };
    let all = summary(moment(0) + DAY * 7);
    assert_eq!((all.records, all.started_ms), (3, ends(0, 3)));
    assert_eq!((all.vault, all.root), (name, moved));
    assert_eq!((all.max_age, all.last_position), (days(7), 4));
    let later = summary(moment(1) + DAY * 7);
    assert_eq!((later.records, later.started_ms), (2, ends(1, 3)));
    let gone = summary(moment(1) + DAY * 10);
    assert_eq!((gone.records, gone.started_ms), (0, None));
    assert!(stored() == before, "a look changed the history");

    // Its deletion changes no answer but the place it never gives out again.
    let now = moment(1) + DAY * 7;
    let shown = summary(now);
    assert_eq!(expire_all(&mut history, Governing::Saved, now), 1);
    assert_eq!(summary(now), shown);
}

/// The table itself is read by neither: a deletion's rows and a summary's
/// come through an index.
#[test]
fn an_index_answers_a_batch_and_a_summary() {
    let fixture = Fixture::new("age-plans");
    let history = fixture.create();
    for sql in [oldest("position"), summary_sql()] {
        let connection = history.database.connection();
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let blanks = vec![rusqlite::types::Null; statement.parameter_count()];
        let steps: Vec<String> = statement
            .query_map(rusqlite::params_from_iter(blanks), |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let whole = |step: &String| {
            step.starts_with("SCAN") && !step.contains("INDEX") && !step.contains("CONSTANT")
                // One row for each table that numbers its own.
                && !step.contains("sqlite_sequence")
        };
        assert!(!steps.iter().any(whole), "{sql}: {steps:?}");
        assert!(
            steps.iter().any(|step| step.contains("entries_at")),
            "{steps:?}"
        );
    }
}

/// **A record with much text is gone at once, and its text goes in bounded
/// batches**, whatever the limit is by then. The history is whole at every
/// stop between them, and one opened again goes on.
#[test]
fn a_large_records_text_follows_it_in_batches() {
    let fixture = Fixture::new("age-large");
    let mut history = fixture.create();
    let one = targets().remove(0);
    let many: Vec<_> = (0..40)
        .map(|index| Target {
            path: super::super::tests::document(&format!("n{index}.md")),
            ..one.clone()
        })
        .collect();
    let id = mint_record_id().unwrap();
    let mut text = |_| TargetText {
        before: Some(vec![b'a'; 100 * 1024]),
        after: Some(vec![b'b'; 100 * 1024]),
    };
    history
        .begin(&change(&id, &root(), &many), Capture::Full(&mut text))
        .unwrap();
    history
        .finish(&id, &ending(Outcome::Complete, &[TargetResult::Wrote; 40]))
        .unwrap();
    finished(&mut history, moment(1));
    let now = moment(0) + DAY * 3;
    let governing = Governing::Registration(days(1));
    let whole = |history: History| {
        drop(history);
        History::check(&fixture.path(), &fixture.id, false).unwrap();
        fixture.open()
    };

    let first = history.expire(governing, now, None, || ()).unwrap();
    assert_eq!((first.records, first.rows), (1, 43));
    let mut history = whole(history);
    assert_eq!(
        (count(&history, "records"), count(&history, "texts")),
        (1, 40)
    );
    // The limit is taken away, and the text goes all the same.
    let unlimited = Governing::Registration(None);
    let expirable = |of| History::expirable_at_rest(&fixture.path(), &fixture.id, of, now).unwrap();
    assert_eq!(expirable(unlimited), Expirable::Some);
    let (mut resume, mut left) = (None, 40);
    while left > 0 {
        let batch = history.expire(unlimited, now, resume, || ()).unwrap();
        let now_left = count(&history, "texts");
        assert!((1..=5).contains(&(left - now_left)), "{left} to {now_left}");
        assert_eq!(batch.records, 0);
        left = now_left;
        resume = batch.resume;
        assert!(resume.is_some(), "a record may follow");
        history = whole(history);
    }
    assert_eq!(expirable(unlimited), Expirable::KeptForever);
    assert_eq!(expire_all(&mut history, unlimited, now), 0);
    assert_eq!(count(&history, "records"), 1);
    assert_eq!(expire_all(&mut history, governing, now), 1);
    whole(history);
}

/// **A text without its target is damage**, unless its record is being
/// deleted.
#[test]
fn a_check_finds_a_text_nobody_deletes() {
    let fixture = Fixture::new("age-orphan");
    let mut history = fixture.create();
    finished(&mut history, moment(0));
    let put = |history: &History, sql: &str| {
        history.database.connection().execute_batch(sql).unwrap();
    };
    put(&history, "INSERT INTO texts VALUES (7, 0, NULL, NULL)");
    drop(history);
    let check = || History::check(&fixture.path(), &fixture.id, false);
    let refused = check().unwrap_err();
    assert!(refused.to_string().contains("no target"), "{refused}");
    put(&fixture.open(), "INSERT INTO texts_left VALUES (7)");
    check().unwrap();
    put(&fixture.open(), "INSERT INTO texts_left VALUES (1)");
    assert!(
        check().is_err(),
        "a record that stands is not being deleted"
    );
}
