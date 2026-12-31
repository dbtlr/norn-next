//! The store's periodic verification through a [`VerificationSource`]: the
//! read-only checks over one snapshot of a read connection of their own, then
//! a copy of the store written through another read-only connection, and the
//! full-text check — the one check that writes — on the copy. Nothing in it
//! holds the store's writer.
//!
//! What it reports is what the whole verification a from-zero build closes
//! with reports: the same verdict on a sound store, and the same damage,
//! named the same way, on a store damaged in each way the verification looks
//! for. It can be stopped from another thread wherever it is, a stopped
//! verification reaches no verdict, and its copy is gone on every way out.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::common::{
    Scratch, document, document_with_every_fact, path, path_names_no_document_in_class,
    record_death, unread_block, violation, write_document,
};
use norn_store::{
    Provenance, Store, StoreError, StoredPathOrder, Verification, VerificationPoint,
    induced_failure,
};
use norn_testkit::cpu::thread_time;
use norn_wire::{FindingKind, Severity};

/// Where a source minted from the store at `scratch` writes its copy: beside
/// the store, in the directory that holds it.
fn copy_of(scratch: &Scratch) -> PathBuf {
    scratch.database().with_extension("verification-copy")
}

/// Whether anything of a copy at `copy` is left: the file or a journal's.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and finding the verification's copy.
fn copy_left(copy: &Path) -> bool {
    ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
        let mut name = copy.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name).exists()
    })
}

/// The source's verdict as the whole verification spells one. A stop is a
/// failure of the case: nothing here stops it.
fn verified_through_a_source(store: &Store) -> Result<(), StoreError> {
    match store.verification_source().verify(|_| {}) {
        Verification::Sound => Ok(()),
        Verification::Failed(error) => Err(error),
        Verification::Interrupted => panic!("a verification nothing stopped was stopped"),
    }
}

/// A store holding a document with every fact, a death, a link-health
/// finding, a rule finding citing a set, and a content finding beside a
/// quarantined place: every table a check of the verification reads holds a
/// row for an arrangement to damage.
fn a_store_with_a_row_for_every_check(scratch: &Scratch) -> Store {
    let mut store = scratch.open();
    let subject = path("docs/norn/glossary.md");
    let mut request = store.begin_request();
    write_document(
        &mut request,
        &document_with_every_fact(subject.as_str(), "hash-1"),
    );
    record_death(&mut request, &path("gone.md"), Provenance::HealPrune);
    request
        .record_finding(&path_names_no_document_in_class(
            subject.as_str(),
            "glossary",
            "glossary/",
            &[subject.as_str()],
            1,
        ))
        .expect("recording a link-health finding");
    let mut citing = unread_block("a.md");
    citing.kind = FindingKind::NotOneOf;
    citing.severity = Severity::Warning;
    citing.target = Some("status".to_string());
    citing.rules = ["open".to_string(), "tasks".to_string()]
        .into_iter()
        .collect();
    citing.value = Some("someday".to_string());
    request
        .record_finding(&citing)
        .expect("recording a rule finding");
    request
        .record_finding(&violation("q.md"))
        .expect("recording a content finding");
    store
}

/// Each way the whole verification's own cases damage a store, one per
/// check and each damaging nothing a second check reads, so the first
/// failure is the one failure; `true` where the check that meets it is the
/// full-text check, which the source runs on its copy.
const DAMAGE: &[(&str, bool)] = &[
    (
        "INSERT INTO documents_fts (rowid, body) VALUES (99999, 'a body no document holds')",
        true,
    ),
    (
        "DROP TRIGGER documents_fts_delete; DELETE FROM documents",
        true,
    ),
    (
        "PRAGMA foreign_keys = OFF;
         INSERT INTO document_trigrams (trigram, document) VALUES ('zzz', 999999999);
         PRAGMA foreign_keys = ON",
        false,
    ),
    ("UPDATE documents SET frontmatter = 'not json'", false),
    ("UPDATE links SET family = 'embed'", false),
    ("UPDATE document_tags SET source = 'inferred'", false),
    ("UPDATE tombstones SET provenance = 'rebuild-drop'", false),
    ("UPDATE findings SET severity = 'urgent'", false),
    ("UPDATE finding_rules SET position = 3", false),
    (
        "UPDATE finding_rules SET rule = 'closed' WHERE rule = 'tasks'",
        false,
    ),
    ("UPDATE rule_sets SET rules = 'other'", false),
    (
        "INSERT INTO tombstones (
             path, last_content_hash, provenance, generation, recorded_at,
             suffix_key, path_key
         ) VALUES (
             'docs/norn/glossary.md', 'hash-0', 'heal-prune', 1, 0,
             'glossary/norn/docs/', 'docs/norn/glossary.md'
         )",
        false,
    ),
    (
        "INSERT INTO content_quarantines (path, content_hash) VALUES ('elsewhere.md', 'hash-1')",
        false,
    ),
    (
        "UPDATE documents SET body_hash = 'not the hash of anything'",
        false,
    ),
    (
        "UPDATE documents SET frontmatter_projection_hash = 'not the hash of anything'",
        false,
    ),
];

/// **The verification through a source reports what the whole verification
/// reports.** On a sound store both are sound; on a store damaged in each way
/// the verification's own cases damage one, both report the same damage in
/// the same words — the full-text check's on the copy included — and the
/// copy is gone afterwards either way.
#[test]
fn a_source_reports_exactly_what_the_whole_verification_reports() {
    let scratch = Scratch::new("through-source-sound");
    let store = a_store_with_a_row_for_every_check(&scratch);
    store.verify_integrity().expect("a store just written to");
    verified_through_a_source(&store).expect("a source over a sound store");
    assert!(
        !copy_left(&copy_of(&scratch)),
        "a sound verification left its copy"
    );

    for (index, (arrange, full_text)) in DAMAGE.iter().enumerate() {
        let scratch = Scratch::new(&format!("through-source-{index}"));
        let mut store = a_store_with_a_row_for_every_check(&scratch);
        induced_failure::execute_out_of_band(&mut store, arrange)
            .unwrap_or_else(|error| panic!("`{arrange}` was refused: {error:?}"));

        let whole = store.verify_integrity();
        assert!(
            matches!(whole, Err(StoreError::Damaged { .. })),
            "`{arrange}`: the whole verification reported {whole:?}"
        );
        let through = verified_through_a_source(&store);
        assert_eq!(
            format!("{through:?}"),
            format!("{whole:?}"),
            "`{arrange}`: the source reported otherwise than the whole"
        );
        if *full_text {
            assert!(
                format!("{through:?}").contains("full-text index"),
                "{through:?}"
            );
        }
        assert!(
            !copy_left(&copy_of(&scratch)),
            "`{arrange}`: the copy was left"
        );
    }
}

/// **Chunked verification releases WAL snapshots between checks and between
/// sub-fingerprint pages so checkpoints can advance.** Writes committed while
/// the first 256-doc sub-fingerprint chunk holds its snapshot become
/// checkpointable as soon as the second chunk opens a newer snapshot.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: invoking PASSIVE WAL checkpoint directly.
fn chunked_verification_releases_wal_snapshot_so_checkpoints_advance() {
    let scratch = Scratch::new("source-chunked-wal");
    let mut store = scratch.open();
    let docs: Vec<_> = (0..300)
        .map(|i| document(&format!("doc-{i:04}.md"), "hash-1", "body text\n"))
        .collect();
    crate::common::write_documents(&mut store.begin_request(), &docs);

    let source = store.verification_source();
    let (at_first_chunk, first_chunk_reached) = mpsc::channel();
    let (resume_first, first_resumed) = mpsc::channel::<()>();
    let (at_second_chunk, second_chunk_reached) = mpsc::channel();
    let (resume_second, second_resumed) = mpsc::channel::<()>();

    let verifying = thread::spawn(move || {
        let mut rows_seen = 0usize;
        source.verify(move |at| {
            if at == VerificationPoint::Row {
                rows_seen += 1;
                if rows_seen == 1 {
                    at_first_chunk.send(()).unwrap();
                    first_resumed.recv_timeout(Duration::from_secs(30)).unwrap();
                } else if rows_seen == 257 {
                    at_second_chunk.send(()).unwrap();
                    second_resumed
                        .recv_timeout(Duration::from_secs(30))
                        .unwrap();
                }
            }
        })
    });

    // Wait for chunk 1 to hold its snapshot, then commit new writes into the WAL.
    first_chunk_reached
        .recv_timeout(Duration::from_secs(15))
        .expect("verification to enter first sub-fingerprint chunk");
    let extra: Vec<_> = (0..20)
        .map(|i| document(&format!("added-{i:04}.md"), "hash-2", "updated body\n"))
        .collect();
    crate::common::write_documents(&mut store.begin_request(), &extra);

    // Let chunk 1 finish and chunk 2 open a fresh snapshot past those writes.
    resume_first.send(()).unwrap();
    second_chunk_reached
        .recv_timeout(Duration::from_secs(15))
        .expect("verification to enter second sub-fingerprint chunk");

    // Because chunk 1 released its WAL read mark, a passive checkpoint now
    // advances through every frame written during chunk 1.
    let checker = norn_db::rusqlite::Connection::open(scratch.database()).unwrap();
    let (busy, log, checkpointed): (i64, i64, i64) = checker
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    drop(checker);
    resume_second.send(()).unwrap();

    let verdict = verifying.join().unwrap();
    assert!(
        matches!(verdict, Verification::Sound),
        "chunked verification verdict: {verdict:?}"
    );
    assert_eq!(
        busy, 0,
        "passive checkpoint should not be blocked after chunk 1 released its snapshot"
    );
    assert_eq!(
        checkpointed, log,
        "every WAL frame written during chunk 1 should checkpoint once chunk 2 advances"
    );
}

/// The full-text config starts at format version 4, and any damaged config is
/// reported as damage through both the whole verification and a source.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: reading the config table as written.
fn full_text_config_version_is_pinned_and_damage_caught() {
    let scratch = Scratch::new("fts-config-as-written");
    let _store = a_store_with_a_row_for_every_check(&scratch);
    let connection = norn_db::rusqlite::Connection::open(scratch.database()).unwrap();
    let rows: Vec<(String, i64)> = connection
        .prepare("SELECT k, v FROM documents_fts_config ORDER BY k")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, vec![("version".to_string(), 4)]);
    drop(connection);

    for (index, damage) in [
        "UPDATE documents_fts_config SET v = 3 WHERE k = 'version'",
        "UPDATE documents_fts_config SET v = 'four' WHERE k = 'version'",
        "DELETE FROM documents_fts_config",
    ]
    .iter()
    .enumerate()
    {
        let scratch = Scratch::new(&format!("fts-config-{index}"));
        let mut store = a_store_with_a_row_for_every_check(&scratch);
        induced_failure::execute_out_of_band(&mut store, damage)
            .unwrap_or_else(|error| panic!("`{damage}` was refused: {error:?}"));

        let whole = store.verify_integrity();
        assert!(
            matches!(whole, Err(StoreError::Damaged { .. })),
            "`{damage}`: the whole verification reported {whole:?}"
        );
        let through = verified_through_a_source(&store);
        assert!(
            matches!(through, Err(StoreError::Damaged { .. })),
            "`{damage}`: the source reported {through:?}"
        );
        assert!(format!("{through:?}").contains("full-text"), "{through:?}");
    }
}

/// A store replaced at `scratch`'s path by a rebuild, holding one document,
/// then damaged behind the store's back by `damage`.
fn replaced_and_damaged(store: Store, damage: &str) -> Store {
    let mut rebuilt = store
        .discard_and_reopen(StoredPathOrder::Sensitive)
        .expect("a rebuild of the store");
    write_document(
        &mut rebuilt.begin_request(),
        &document("x.md", "hash-1", "a body\n"),
    );
    induced_failure::execute_out_of_band(&mut rebuilt, damage).expect("damaging the rebuilt store");
    rebuilt
}

/// A source is bound to the store lifetime it was minted from: replacement
/// before verification, before read-only checks (even with a damaged rebuild),
/// or between checks and the copy is refused and never reported as damage.
#[test]
fn a_source_over_a_replaced_store_is_refused_at_every_stage() {
    {
        let scratch = Scratch::new("source-replaced");
        let store = a_store_with_a_row_for_every_check(&scratch);
        let source = store.verification_source();
        let _rebuilt = store
            .discard_and_reopen(StoredPathOrder::Sensitive)
            .expect("a rebuild of the store");
        let Verification::Failed(error) = source.verify(|_| {}) else {
            panic!("a source over a replaced store reached a verdict");
        };
        assert_eq!(error.damage(), None, "{error:?}");
    }

    {
        let scratch = Scratch::new("source-replaced-before-checks");
        let store = a_store_with_a_row_for_every_check(&scratch);
        let source = store.verification_source();
        let _rebuilt = replaced_and_damaged(store, "UPDATE documents SET body_hash = 'not a hash'");
        let Verification::Failed(error) = source.verify(|_| {}) else {
            panic!("a source over a replaced store reached a verdict");
        };
        assert_eq!(error.damage(), None, "{error:?}");
    }

    {
        let scratch = Scratch::new("source-replaced-at-copy");
        let store = a_store_with_a_row_for_every_check(&scratch);
        let source = store.verification_source();
        let (entered, entry) = mpsc::channel();
        let (resume, resumed) = mpsc::channel::<()>();
        let verifying = thread::spawn(move || {
            source.verify(move |at| {
                if at == VerificationPoint::Copy {
                    entered.send(()).unwrap();
                    resumed.recv_timeout(Duration::from_secs(30)).unwrap();
                }
            })
        });
        entry
            .recv_timeout(Duration::from_secs(15))
            .expect("the verification to reach its copy");
        let _rebuilt = replaced_and_damaged(
            store,
            "INSERT INTO documents_fts (rowid, body) VALUES (99999, 'a body no document holds')",
        );
        resume.send(()).unwrap();
        let Verification::Failed(error) = verifying.join().unwrap() else {
            panic!("a source over a replaced store reached a verdict");
        };
        assert_eq!(error.damage(), None, "{error:?}");
    }
}

/// **A write commits wherever the verification is.** Held with its snapshot
/// open, before its copy and with its copy written, the verification lets a
/// write commit each time, and reads none of it: the damage each write leaves
/// is where only the snapshot already taken looks — a row the read-only
/// checks read, or the index the copy's check reads.
#[test]
fn a_write_commits_wherever_the_verification_is() {
    // Damages a column checked only inside the frontmatter-and-vocabularies
    // snapshot so a hold inside that snapshot verifies snapshot isolation while
    // later snapshots can still advance for WAL checkpoints.
    const A_ROW: &str = "UPDATE document_tags SET source = 'inferred'";
    const THE_INDEX: &str =
        "INSERT INTO documents_fts (rowid, body) VALUES (99999, 'a body no document holds')";
    for (held_at, nth, damage) in [
        // Check #4 sits inside the frontmatter-and-vocabularies snapshot after
        // its first statement established the WAL read mark, so the write
        // commits concurrently while this check group stays on its snapshot.
        (VerificationPoint::Check, 4, A_ROW),
        (VerificationPoint::Copy, 1, A_ROW),
        (VerificationPoint::CopyCheck, 1, THE_INDEX),
    ] {
        let scratch = Scratch::new("source-writer");
        let mut store = a_store_with_a_row_for_every_check(&scratch);
        let source = store.verification_source();
        let (entered, entry) = mpsc::channel();
        let (resume, resumed) = mpsc::channel::<()>();
        let verifying = thread::spawn(move || {
            let mut seen = 0;
            source.verify(move |at| {
                if at == held_at {
                    seen += 1;
                    if seen == nth {
                        entered.send(()).unwrap();
                        resumed.recv_timeout(Duration::from_secs(30)).unwrap();
                    }
                }
            })
        });
        entry.recv_timeout(Duration::from_secs(15)).unwrap();
        write_document(
            &mut store.begin_request(),
            &document("arrived.md", "hash-2", "a body\n"),
        );
        induced_failure::execute_out_of_band(&mut store, damage)
            .expect("a write while the verification is held");
        resume.send(()).unwrap();
        let verdict = verifying.join().unwrap();
        assert!(
            matches!(verdict, Verification::Sound),
            "held at {held_at:?}: the verification read past its snapshot: {verdict:?}"
        );
        assert!(matches!(
            store.verification_source().verify(|_| {}),
            Verification::Failed(StoreError::Damaged { .. })
        ));
    }
}

/// **A stopped verification reaches no verdict**, wherever the stop finds
/// it: before it opens, at any point of its read-only checks or the rows it
/// recomputes, before its copy, or before the copy's check. The store is
/// damaged where only the copy's check looks, so a verification that ran on
/// past the stop would report damage; and the copy is gone however it ended.
#[test]
fn a_stopped_verification_reaches_no_verdict_wherever_it_stops() {
    let scratch = Scratch::new("source-stopped");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    for at in 0..8 {
        write_document(
            &mut request,
            &document(&format!("{at}.md"), "hash-1", "a body\n"),
        );
    }
    induced_failure::execute_out_of_band(
        &mut store,
        "INSERT INTO documents_fts (rowid, body) VALUES (99999, 'a body no document holds')",
    )
    .unwrap();
    let mut points = Vec::new();
    let verdict = store.verification_source().verify(|at| points.push(at));
    assert!(matches!(
        verdict,
        Verification::Failed(StoreError::Damaged { .. })
    ));
    for kind in [
        VerificationPoint::Check,
        VerificationPoint::Row,
        VerificationPoint::Copy,
        VerificationPoint::CopyCheck,
    ] {
        assert!(
            points.contains(&kind),
            "the verification met no {kind:?} point"
        );
    }

    let source = store.verification_source();
    source.stop_handle().stop();
    assert!(matches!(source.verify(|_| {}), Verification::Interrupted));

    for stop_at in 1..=points.len() {
        let source = store.verification_source();
        let stop = source.stop_handle();
        let mut reached = 0;
        let mut after = 0;
        let verdict = source.verify(|_| {
            reached += 1;
            if reached > stop_at {
                after += 1;
            }
            if reached == stop_at {
                stop.stop();
            }
        });
        assert!(
            matches!(verdict, Verification::Interrupted),
            "stopped at {:?}, point {stop_at} of {}: {verdict:?}",
            points[stop_at - 1],
            points.len()
        );
        assert_eq!(
            after, 0,
            "the verification went on past a stop at {stop_at}"
        );
        assert!(
            !copy_left(&copy_of(&scratch)),
            "a stop at {stop_at} left the copy"
        );
    }

    // An unwind with the copy written also removes the copy.
    let source = store.verification_source();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        source.verify(|at| {
            if at == VerificationPoint::CopyCheck {
                panic!("an unwind with the copy written");
            }
        })
    }));
    assert!(unwound.is_err());
    assert!(!copy_left(&copy_of(&scratch)), "the unwind left the copy");
}

/// How much of its thread's time each of the three statements a stop is aimed
/// at uses in a verification of `store` that nothing stops: the page check,
/// the copy and the copy's full-text check, each from the point before it to
/// the point after it.
///
/// **The thread's time, not the time that passed.** A busy machine makes a
/// verification wait to run, and a wall clock would count the wait as the
/// statement's length.
fn unstopped_steps(store: &Store) -> [(VerificationPoint, usize, Duration); 3] {
    let mut marks = Vec::new();
    assert!(matches!(
        store
            .verification_source()
            .verify(|at| marks.push((at, thread_time()))),
        Verification::Sound
    ));
    let ended = thread_time();
    let at = |kind: VerificationPoint| marks.iter().position(|(seen, _)| *seen == kind).unwrap();
    let page_check = marks[1].1 - marks[0].1;
    let copy = marks[at(VerificationPoint::CopyCheck)].1 - marks[at(VerificationPoint::Copy)].1;
    let copy_check = ended - marks[at(VerificationPoint::CopyCheck)].1;
    [
        (VerificationPoint::Check, 1, page_check),
        (VerificationPoint::Copy, 1, copy),
        (VerificationPoint::CopyCheck, 1, copy_check),
    ]
}

/// How many unstopped verifications a statement's work is taken from.
const BASELINES: usize = 3;

/// A store large enough that each step of its verification takes a while,
/// and the work of each statement a stop is aimed at ([`unstopped_steps`]).
///
/// **The work is the least of several runs.** The same statement costs more
/// of its thread's time on a busy machine, never less, so the least is the
/// nearest reading of the work itself. One high reading would let a
/// statement that ran to its end pass for one cut short.
fn a_store_with_long_steps(
    scratch: &Scratch,
) -> (Store, [(VerificationPoint, usize, Duration); 3]) {
    let mut store = scratch.open();
    let body = "a body long enough to fill pages of the database\n".repeat(128);
    let mut written = 0usize;
    let mut steps = [(VerificationPoint::Check, 1, Duration::ZERO); 3];
    // Stop growing as soon as every step takes at least 30 ms of CPU time.
    // Optimized SQLite 3.55 can still copy 6,000 documents in under 30 ms,
    // so leave room for another 6,000 on fast machines.
    for _ in 0..8 {
        let mut request = store.begin_request();
        let docs: Vec<_> = (written..written + 1_500)
            .map(|at| document(&format!("{at}.md"), "hash-1", &body))
            .collect();
        for chunk in docs.chunks(500) {
            crate::common::write_documents(&mut request, chunk);
        }
        written += 1_500;
        request.finish();
        steps = unstopped_steps(&store);
        for _ in 1..BASELINES {
            for (least, (_, _, took)) in steps.iter_mut().zip(unstopped_steps(&store)) {
                least.2 = least.2.min(took);
            }
        }
        if steps
            .iter()
            .all(|&(_, _, took)| took >= Duration::from_millis(30))
        {
            return (store, steps);
        }
    }
    for (kind, _, took) in steps {
        assert!(
            took >= Duration::from_millis(30),
            "the statement after {kind:?} used {took:?}, too little to be stopped inside"
        );
    }
    (store, steps)
}

/// A part of the text SQLite records as it begins the statement that follows
/// the first point of `kind`: the page check, the copy or the copy's
/// full-text check.
fn statement_after(kind: VerificationPoint) -> &'static str {
    match kind {
        VerificationPoint::Check => "PRAGMA integrity_check",
        VerificationPoint::Copy => "VACUUM INTO",
        VerificationPoint::CopyCheck => "'integrity-check'",
        VerificationPoint::Row => unreachable!("no stop is aimed at a row"),
    }
}

/// One stop of a verification from another thread, sent once the statement
/// it is aimed at had begun.
struct Stopped {
    /// How long after the verification passed the statement's point the stop
    /// had been sent. The statement cannot have worked for longer than this
    /// before the stop, and a busy machine wakes the stopper late.
    asked: Duration,
    /// How much of its thread's time the verification used from the
    /// statement's point until it returned.
    worked: Duration,
    /// How long that took to pass, for the reader of a failure.
    passed: Duration,
    verdict: Verification,
}

/// Stop a verification of `store` from this thread, `after` SQLite begins the
/// statement that follows the `nth` point of `kind`.
///
/// **The stopper waits for the statement itself.** A point comes before its
/// statement, and before the copy's full-text check the copy is opened first,
/// which takes a while. A stop sent then is met before the statement begins
/// and shows nothing of a stop in flight. The statement record says when
/// SQLite began it, so the record must be on and this process must run
/// nothing else.
fn stopped_inside(store: &Store, kind: VerificationPoint, nth: usize, after: Duration) -> Stopped {
    let source = store.verification_source();
    let stop = source.stop_handle();
    let (entered, entry) = mpsc::channel();
    let verifying = thread::spawn(move || {
        let mut seen = 0;
        let verdict = source.verify(move |at| {
            if at == kind {
                seen += 1;
                if seen == nth {
                    // Forget what began before the point, so the record
                    // holds only what the verification begins from here.
                    induced_failure::statements_begun();
                    entered.send((Instant::now(), thread_time())).unwrap();
                }
            }
        });
        (verdict, thread_time(), Instant::now())
    });
    let (began, working) = entry.recv_timeout(Duration::from_secs(15)).unwrap();
    let begun = statement_after(kind);
    // A statement another one runs for itself is recorded behind `-- `.
    let recorded = || {
        induced_failure::statements_begun()
            .iter()
            .any(|sql| !sql.starts_with("-- ") && sql.contains(begun))
    };
    let in_flight = loop {
        if recorded() {
            break true;
        }
        if verifying.is_finished() {
            // The verification can begin the statement and end between the
            // reading above and this check, so what it left is read once
            // more. A statement found here ended before any stop was sent.
            break recorded();
        }
        thread::sleep(Duration::from_micros(200));
    };
    thread::sleep(after);
    stop.stop();
    // Read once the stop is sent: a stopper that lost its processor just
    // before sending it sent it late, and must read as late.
    let asked = began.elapsed();
    let (verdict, worked, returned) = verifying.join().unwrap();
    assert!(
        in_flight,
        "the verification ended with {verdict:?} and never began the statement after {kind:?}"
    );
    Stopped {
        asked,
        worked: worked - working,
        passed: returned.duration_since(began),
        verdict,
    }
}

/// How many times a stop that was sent too late to judge is arranged again.
const STOP_ARRANGEMENTS: usize = 5;

/// **A stop meets the statement in flight**: the page check, the copy and the
/// copy's full-text check alike. Stopped from another thread once each has
/// begun, the verification returns without a verdict having done far less
/// than the statement's work, and the copy is gone.
///
/// **The work is the verification thread's own time.** After a stop that
/// thread usually runs for under a millisecond, but on a busy machine it can
/// wait hundreds of milliseconds to run at all, and the thread that joins it
/// can wake later still. Time that passed would charge the stop for both.
///
/// **A stop sent too late to judge is arranged again.** The stopper can wake
/// much later than it meant to, even after the statement has ended. A
/// statement that ran on is then no evidence against the stop, so that run is
/// not judged. A machine that wakes the stopper late every time fails the
/// case by naming that. A stop sent within a quarter of the statement's work
/// of its point is always judged, and its bound is the one a stop on time
/// has.
///
/// The statement record is process-wide, so the case runs alone in a child.
#[test]
fn a_stop_from_another_thread_interrupts_the_statement_in_flight() {
    const CHILD: &str = "NORN_VERIFICATION_STOP_CHILD";
    const COMPLETED: &str = "verification stop completed";
    if std::env::var_os(CHILD).is_none() {
        let child = Command::new(std::env::current_exe().expect("this suite's executable"))
            .args([
                "--exact",
                "verification::a_stop_from_another_thread_interrupts_the_statement_in_flight",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .expect("running the isolated stop");
        assert!(
            child.status.success(),
            "the stop failed:\n{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(
            String::from_utf8_lossy(&child.stdout).contains(COMPLETED),
            "the isolated child did not complete the stop:\n{}",
            String::from_utf8_lossy(&child.stdout)
        );
        return;
    }

    induced_failure::record_statements_begun();
    let scratch = Scratch::new("source-interrupted");
    let (store, steps) = a_store_with_long_steps(&scratch);
    for (kind, nth, took) in steps {
        let mut late = Vec::new();
        loop {
            let stopped = stopped_inside(&store, kind, nth, took / 10);
            assert!(
                !copy_left(&copy_of(&scratch)),
                "{kind:?}: the stop left the copy"
            );
            // A stop that did not interrupt the statement returns only once
            // the statement has done its work, about `took`; an interrupted
            // one has done the work before the stop and the stop's cleanup.
            let cut_short = matches!(stopped.verdict, Verification::Interrupted)
                && stopped.worked < took * 3 / 4;
            if cut_short {
                break;
            }
            let in_time = stopped.asked <= took / 4;
            assert!(
                !in_time || matches!(stopped.verdict, Verification::Interrupted),
                "{kind:?}: {:?}",
                stopped.verdict
            );
            assert!(
                !in_time,
                "a stop {:?} after the point of the statement after {kind:?}, which works for \
                 {took:?}, returned after {:?} of work, {:?} after that point",
                stopped.asked, stopped.worked, stopped.passed
            );
            late.push(stopped.asked);
            assert!(
                late.len() < STOP_ARRANGEMENTS,
                "the stop for the statement after {kind:?}, which works for {took:?}, was sent \
                 {late:?} after its point: this machine woke the stopper too late every time, \
                 which says nothing of the stop"
            );
        }
    }
    induced_failure::stop_recording_statements();
    report_completion(COMPLETED);
}

#[allow(clippy::disallowed_macros)] // Machine-consumed child completion signal.
fn report_completion(marker: &str) {
    println!("{marker}");
}

/// Verification copy lifecycle: leftover files cleared before copy/discard,
/// obstructed copy refused (not damage) without blocking discard/rebuild,
/// discards remove copies, and non-UTF-8 directories verify cleanly.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and finding the verification's copy.
fn copy_lifecycle_leftover_obstruction_discard_and_non_utf8_dir() {
    {
        let scratch = Scratch::new("source-leftover");
        let store = a_store_with_a_row_for_every_check(&scratch);
        let copy = copy_of(&scratch);
        let mut journal = copy.as_os_str().to_os_string();
        journal.push("-journal");
        std::fs::write(&copy, b"not a database").unwrap();
        std::fs::write(&journal, b"not a journal").unwrap();
        verified_through_a_source(&store).expect("a sound store with a leftover copy beside it");
        assert!(!copy_left(&copy));

        std::fs::write(&copy, b"not a database").unwrap();
        store
            .verification_source()
            .discard_copy()
            .expect("clearing a leftover copy");
        assert!(!copy_left(&copy));

        std::fs::write(&copy, b"not a database").unwrap();
        let path = store.path().to_path_buf();
        store.close().unwrap();
        Store::discard_at(&path).expect("discarding the derived state");
        assert!(!copy_left(&copy));
    }

    {
        let scratch = Scratch::new("source-copy-obstructed");
        let store = a_store_with_a_row_for_every_check(&scratch);
        std::fs::create_dir_all(copy_of(&scratch).join("occupied")).unwrap();
        let Verification::Failed(error) = store.verification_source().verify(|_| {}) else {
            panic!("a verification whose copy was refused reached a verdict");
        };
        assert_eq!(error.damage(), None, "{error:?}");

        let rebuilt = store
            .discard_and_reopen(StoredPathOrder::Sensitive)
            .expect("a rebuild over an obstructed copy");
        drop(rebuilt);

        let store = scratch.open();
        store.discard().expect("a discard over an obstructed copy");
        assert!(!scratch.database().exists());
    }

    {
        let scratch = Scratch::new("source-discard");
        let copy = copy_of(&scratch);

        let store = a_store_with_a_row_for_every_check(&scratch);
        std::fs::write(&copy, b"not a database").unwrap();
        store.discard().expect("discarding the store");
        assert!(!copy_left(&copy));

        let store = scratch.open();
        std::fs::write(&copy, b"not a database").unwrap();
        let rebuilt = store
            .discard_and_reopen(StoredPathOrder::Sensitive)
            .expect("a rebuild of the store");
        assert!(!copy_left(&copy));
        drop(rebuilt);

        std::fs::write(scratch.database(), b"not a database").unwrap();
        std::fs::write(&copy, b"not a database").unwrap();
        let reopened = scratch.open();
        assert!(matches!(
            reopened.open_outcome(),
            norn_store::OpenOutcome::RebuiltFromZero(_)
        ));
        assert!(!copy_left(&copy));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::unix::ffi::OsStrExt;

        let scratch = norn_testkit::scratch::Scratch::new("norn-store-source-not-utf8");
        let database = scratch
            .join(std::ffi::OsStr::from_bytes(b"derived-\xff"))
            .join("store.sqlite3");
        let mut store = Store::open(
            &database,
            StoredPathOrder::Sensitive,
            crate::common::DERIVATION,
        )
        .expect("opening a store");
        write_document(
            &mut store.begin_request(),
            &document("a.md", "hash-1", "a body\n"),
        );
        verified_through_a_source(&store).expect("a sound store");
        induced_failure::execute_out_of_band(
            &mut store,
            "INSERT INTO documents_fts (rowid, body) VALUES (99999, 'a body no document holds')",
        )
        .expect("damaging the full-text index");
        let error = verified_through_a_source(&store).expect_err("a damaged store");
        assert!(error.damage().is_some(), "{error:?}");
    }
}
