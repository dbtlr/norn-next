use std::time::SystemTime;

use norn_wire::{ApprovedTime, AuditFault, AuditMaxAge};

use super::super::tests::{Fixture, WROTE, change, ending, moment, root, targets};
use super::super::{
    Capture, Cause, CauseKind, KnownOutcome, Mark, Outcome, Unwritten, mint_record_id,
};
use super::*;

/// An approval told from others by `random`, of a plan that read the clock.
fn approval(random: u8) -> Approval {
    let time = ApprovedTime::new(63_934_567_890_123, -330).unwrap();
    Approval::of([random; 8], [0; 8], [7; 32], Some(time))
}

/// Save a change that carried `approval`, pending unless `outcome` ends it.
fn attempted(
    history: &mut History,
    approval: Option<&Approval>,
    started: SystemTime,
    outcome: Option<Outcome>,
) -> RecordId {
    let id = mint_record_id().unwrap();
    let (root, targets) = (root(), targets());
    let change = Change {
        started,
        approval,
        ..change(&id, &root, &targets)
    };
    history.begin(&change, Capture::Metadata).unwrap();
    if let Some(outcome) = outcome {
        history.finish(&id, &ending(outcome, &WROTE)).unwrap();
    }
    id
}

fn found(history: &History, approval: &Approval) -> Attempt {
    history
        .attempt(approval, &root(), AgeCutoff::NOTHING_PASSES)
        .unwrap()
}

fn answering(attempt: Attempt) -> RecordId {
    match attempt {
        Attempt::Ended(record) => record.id,
        other => panic!("{other:?}"),
    }
}

/// **The newest record that may have written answers**, with every target. One
/// that was refused or failed counts as a call that never ran, wherever it
/// stands, and another approval of the same plan finds nothing.
#[test]
fn the_newest_record_that_may_have_written_answers() {
    let fixture = Fixture::new("attempt-newest");
    let mut history = fixture.create();
    let sent = approval(1);
    assert_eq!(found(&history, &sent), Attempt::None);
    attempted(&mut history, Some(&sent), moment(1), Some(Outcome::Failed));
    assert_eq!(found(&history, &sent), Attempt::None);
    for outcome in [
        Outcome::Complete,
        Outcome::Unchanged,
        Outcome::Interrupted,
        Outcome::Unknown,
    ] {
        let id = attempted(&mut history, Some(&sent), moment(2), Some(outcome));
        attempted(&mut history, Some(&sent), moment(3), Some(Outcome::Failed));
        let refused = mint_record_id().unwrap();
        let (root, targets) = (root(), targets());
        let refused = Change {
            approval: Some(&sent),
            ..change(&refused, &root, &targets)
        };
        let cause = Cause::of(CauseKind::Drifted);
        history
            .save_unwritten(
                &refused,
                Capture::Metadata,
                moment(4),
                Unwritten::Refused,
                &cause,
            )
            .unwrap();
        let Attempt::Ended(record) = found(&history, &sent) else {
            panic!("{outcome:?}");
        };
        assert_eq!((record.id, record.outcome.as_str()), (id, outcome.as_str()));
        assert_eq!(record.targets.len(), 2);
        assert_eq!(record.approval, sent.without_time());
    }
    assert_eq!(found(&history, &approval(2)), Attempt::None);
}

/// **A pending record answers before any that ended**, since its files may have
/// been written.
#[test]
fn a_pending_record_is_never_a_call_that_did_not_run() {
    let fixture = Fixture::new("attempt-pending");
    let mut history = fixture.create();
    let sent = approval(1);
    let pending = attempted(&mut history, Some(&sent), moment(1), None);
    attempted(
        &mut history,
        Some(&sent),
        moment(2),
        Some(Outcome::Complete),
    );
    assert_eq!(found(&history, &sent), Attempt::Pending(pending));
}

/// **A record counts under its own root and within the age limit alone.** One
/// that is past the limit does not hide an older-placed one that is not.
#[test]
fn another_root_and_an_old_record_do_not_count() {
    let fixture = Fixture::new("attempt-root");
    let mut history = fixture.create();
    let sent = approval(1);
    let day = 86_400_000;
    let kept = attempted(
        &mut history,
        Some(&sent),
        moment(3 * day),
        Some(Outcome::Complete),
    );
    attempted(
        &mut history,
        Some(&sent),
        moment(0),
        Some(Outcome::Complete),
    );
    let at = |days| {
        let limit = AuditMaxAge::new(1).unwrap();
        let cutoff = AgeCutoff::of(Some(limit), moment(days * day));
        history.attempt(&sent, &root(), cutoff).unwrap()
    };
    assert_eq!(answering(at(4)), kept);
    assert_eq!(at(5), Attempt::None);
    let elsewhere = RootIdentity::from_device_and_inode(7, 43);
    assert_eq!(
        history.attempt(&sent, &elsewhere, AgeCutoff::NOTHING_PASSES),
        Ok(Attempt::None)
    );
}

/// **The time an approval holds is stored nowhere**, and the approval is found
/// with it and without it. One of another version is not looked for.
#[test]
fn the_time_of_an_approval_is_not_stored() {
    let fixture = Fixture::new("attempt-time");
    let mut history = fixture.create();
    let sent = approval(1);
    let bare = sent.without_time().unwrap();
    let id = attempted(
        &mut history,
        Some(&sent),
        moment(1),
        Some(Outcome::Complete),
    );
    assert_eq!(answering(found(&history, &sent)), id);
    assert_eq!(answering(found(&history, &bare)), id);
    let stored = String::from_utf8_lossy(&fixture.bytes()).into_owned();
    assert!(stored.contains(bare.as_str()) && !stored.contains(sent.as_str()));
    let foreign = Approval::new("a2_AAAA").unwrap();
    let asked = history.attempt(&foreign, &root(), AgeCutoff::NOTHING_PASSES);
    assert_eq!(asked, Ok(Attempt::None));
}

/// **A history that says it may lack records never says that none is there**,
/// until its mark is past the age limit, as every record from before it is then.
/// A record that is there still answers. A recovery from a cause that passes
/// lost nothing, and neither did a change of settings.
#[test]
fn a_history_that_may_lack_records_says_so() {
    let day = 86_400_000;
    let recovery = |cause, log_missing, unsaved| Mark::Recovery {
        cause,
        log_missing,
        unsaved,
    };
    let known = || {
        vec![KnownOutcome {
            id: mint_record_id().unwrap(),
            outcome: Outcome::Complete,
        }]
    };
    let gap = Mark::Gap {
        earlier: super::super::mint_history_id().unwrap(),
        cause: AuditFault::Lost,
        files: "/s/a".to_owned(),
        unsaved: Vec::new(),
    };
    for (label, mark, lost) in [
        ("gap", gap, true),
        (
            "damaged",
            recovery(Some(AuditFault::Damaged), false, Vec::new()),
            true,
        ),
        (
            "lost",
            recovery(Some(AuditFault::Lost), false, Vec::new()),
            true,
        ),
        ("log", recovery(None, true, Vec::new()), true),
        (
            "unsaved",
            recovery(Some(AuditFault::Busy), false, known()),
            true,
        ),
        (
            "busy",
            recovery(Some(AuditFault::Busy), false, Vec::new()),
            false,
        ),
        ("no-cause", recovery(None, false, Vec::new()), false),
    ] {
        let fixture = Fixture::new(&format!("attempt-loss-{label}"));
        let mut history = fixture.create();
        let (sent, other) = (approval(1), approval(2));
        history.mark(moment(2 * day), &mark).unwrap();
        // Many marks of another recovery hide none.
        history
            .mark(moment(2 * day), &recovery(None, false, Vec::new()))
            .unwrap();
        let expected = match lost {
            true => Attempt::MayBeLost,
            false => Attempt::None,
        };
        assert_eq!(found(&history, &sent), expected, "{label}");
        let limited = |days| {
            let limit = AuditMaxAge::new(1).unwrap();
            let cutoff = AgeCutoff::of(Some(limit), moment(days * day));
            history.attempt(&sent, &root(), cutoff).unwrap()
        };
        assert_eq!(limited(3), expected, "{label}");
        assert_eq!(limited(4), Attempt::None, "{label}");
        let complete = Some(Outcome::Complete);
        let id = attempted(&mut history, Some(&sent), moment(2 * day), complete);
        assert_eq!(answering(found(&history, &sent)), id, "{label}");
        assert_eq!(found(&history, &other), expected, "{label}");
    }
}

/// Add `count` complete records at once, one in ten with an approval of its
/// own, and as many calls refused under `sent`.
fn fill(history: &History, count: i64, sent: &Approval) {
    let connection = history.database.connection();
    let from: i64 = connection
        .query_row(
            "SELECT coalesce(max(position), 0) FROM entries",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let sent = sent.without_time().unwrap();
    connection
        .execute_batch(&format!(
            "BEGIN;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {count} * 2)
             INSERT INTO entries (position, at_ms) SELECT {from} + i, i FROM n;
             INSERT INTO records (position, id, ended_ms, command, forced, root, build, detail,
                                  outcome, approval)
               SELECT position, randomblob(16), 1, 'set', 0, '{root}', 'b', 'metadata',
                      iif(position % 2, 'failed', 'complete'),
                      iif(position % 2, '{sent}',
                          iif(position % 20 = 0, 'a1_' || hex(randomblob(32)), NULL))
                 FROM entries WHERE position > {from};
             COMMIT;",
            root = word(&root()),
        ))
        .unwrap();
}

/// **A lookup costs the same on a short history and a long one**, found or
/// not, by the operations SQLite runs. Calls that were refused under the same
/// approval add nothing.
#[test]
fn a_lookup_costs_the_same_on_a_short_history_and_a_long_one() {
    let costs = [10, 100_000].map(|length| {
        let fixture = Fixture::new("attempt-cost");
        let mut history = fixture.create();
        let (sent, never) = (approval(1), approval(2));
        fill(&history, length, &sent);
        let id = attempted(
            &mut history,
            Some(&sent),
            moment(1),
            Some(Outcome::Complete),
        );
        fill(&history, length, &sent);
        [&sent, &never].map(|asked| {
            let reader = Reader::over(history.database.connection());
            let found = reader
                .attempt(asked, &root(), AgeCutoff::NOTHING_PASSES)
                .unwrap();
            match asked == &sent {
                true => assert_eq!(answering(found), id),
                false => assert_eq!(found, Attempt::None),
            }
            reader.steps()
        })
    });
    assert!(costs[0].iter().all(|steps| *steps > 0));
    assert_eq!(costs[0], costs[1]);
}

/// How long a lookup takes on a short history and on a long one, on a release
/// build and a disposable database.
///
/// ```sh
/// cargo test --release -p norn-store --lib -- --ignored --nocapture attempt_release_probe
/// ```
///
/// Each sample is checked for its answer before its time counts, and stands
/// beside the operations SQLite ran to find it.
#[test]
#[ignore = "a release-build measurement, run by hand"]
fn attempt_release_probe() {
    for length in [10, 1_000_000] {
        let fixture = Fixture::new("attempt-probe");
        let mut history = fixture.create();
        let (sent, never) = (approval(1), approval(2));
        let id = attempted(
            &mut history,
            Some(&sent),
            moment(1),
            Some(Outcome::Complete),
        );
        fill(&history, length, &sent);
        for asked in [&sent, &never] {
            let mut took: Vec<_> = (0..500)
                .map(|_| {
                    let start = std::time::Instant::now();
                    let found = found(&history, asked);
                    let took = start.elapsed();
                    match asked == &sent {
                        true => assert_eq!(answering(found), id),
                        false => assert_eq!(found, Attempt::None),
                    }
                    took
                })
                .collect();
            took.sort();
            let reader = Reader::over(history.database.connection());
            reader
                .attempt(asked, &root(), AgeCutoff::NOTHING_PASSES)
                .unwrap();
            eprintln!(
                "lookup, {} records, {}: median {:?}, p95 {:?}, {} operations",
                2 * length,
                if asked == &sent { "found" } else { "not found" },
                took[took.len() / 2],
                took[took.len() * 95 / 100],
                reader.steps()
            );
        }
    }
}

/// **A write with no approval costs what it did**: the same commits and rows,
/// and no row in the index an approval is found by. One with an approval
/// changes no more rows either.
#[test]
fn a_write_without_an_approval_costs_what_it_did() {
    let fixture = Fixture::new("attempt-write-cost");
    let mut history = fixture.create();
    let sent = approval(1);
    for approval in [None, Some(&sent)] {
        let (commits, rows) = (history.commits(), history.rows_changed());
        attempted(&mut history, approval, moment(1), Some(Outcome::Complete));
        // An entry, a record and two targets, then the record and both targets,
        // and the history's ID out and in again with each commit.
        assert_eq!(history.commits() - commits, 2);
        assert_eq!(history.rows_changed() - rows, 7 + 4);
        let indexed: i64 = history
            .database
            .connection()
            .query_row(
                "SELECT count(*) FROM records INDEXED BY records_approval
                  WHERE approval IS NOT NULL AND outcome <> 'refused' AND outcome <> 'failed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(indexed, i64::from(approval.is_some()));
    }
}
