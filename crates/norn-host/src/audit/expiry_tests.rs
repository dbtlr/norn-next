#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories and the registry file.

use std::path::Path;

use norn_config::registry::{AuditMaxAge, AuditSettings};
use norn_store::audit::{Capture, Change, Ending, Mark, Outcome, mint_record_id};
use norn_wire::{AuditDetail, RootIdentity, Verb};

use super::super::tests::{Machine, begin, chmod, copy_directory, record, tear};
use super::*;
use crate::Registration;

const DAY: Duration = Duration::from_secs(86_400);

/// Save `count` finished records that started `age` ago.
fn finished(host: &AuditHistories, of: &Registration, count: usize, age: Duration) {
    let started = SystemTime::now() - age;
    host.record(of, |history, _| {
        for _ in 0..count {
            finished_at(history, started);
        }
        Ok(())
    })
    .unwrap();
}

fn finished_at(history: &mut History, started: SystemTime) {
    let id = mint_record_id().unwrap();
    let change = Change {
        id: &id,
        started,
        command: Verb::Set,
        forced: false,
        root: &RootIdentity::from_device_and_inode(1, 2),
        build: "0.0.0+test",
        approval: None,
        skipped: &[],
        targets: &[],
    };
    history.begin(&change, Capture::Metadata).unwrap();
    let ending = Ending {
        ended: started,
        outcome: Outcome::Complete,
        cause: None,
        results: &[],
        folders_made: &[],
        folders_removed: &[],
    };
    history.finish(&id, &ending).unwrap();
}

/// Set the age limit of `of`, as the registry file holds it.
fn limit(machine: &Machine, of: &Registration, days: Option<i64>) {
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let mut settings = registry.audit(&of.name).unwrap();
        settings.max_age_days = days.map(|days| AuditMaxAge::new(days).unwrap());
        registry.set_audit(&of.name, settings);
        Ok(())
    })
    .unwrap();
}

fn records(file: &Path) -> i64 {
    let connection = norn_db::rusqlite::Connection::open(file).unwrap();
    connection
        .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
        .unwrap()
}

/// Run a whole pass, without its pauses.
pub(in crate::audit) fn pass(host: &AuditHistories) {
    assert!(lock(&host.expiry.pass).is_none(), "a pass is running");
    let mut steps = 0;
    host.expire_step();
    while lock(&host.expiry.pass).is_some() {
        assert!(steps < 5_000, "the pass does not end");
        steps += 1;
        host.expire_step();
    }
}

/// **A live history goes by the registry's limit and an archive by its own**,
/// attached or not, and one without a limit keeps everything.
#[test]
fn a_pass_deletes_what_each_limit_leaves_out() {
    let machine = Machine::new("expiry-pass");
    let [limited, unlimited, archived] =
        ["limited", "unlimited", "archived"].map(|name| machine.register(name));
    let host = machine.host();
    for vault in [&limited, &unlimited, &archived] {
        finished(&host, vault, 3, DAY * 3);
        finished(&host, vault, 2, DAY);
    }
    limit(&machine, &limited, Some(2));
    limit(&machine, &archived, Some(2));
    let files = [&limited, &unlimited, &archived].map(|vault| machine.file(vault));
    archive(&machine, &host, &archived);
    // Another vault's setting under the same name reaches no archive.
    let again = machine.register("archived");
    limit(&machine, &again, Some(1));

    let restarted = machine.host();
    pass(&restarted);
    assert_eq!(files.each_ref().map(|file| records(file)), [2, 5, 2]);
    assert!(restarted.expiry_due() > Instant::now() + INTERVAL / 2);

    // A lower limit reaches the live one alone, at the next pass.
    limit(&machine, &limited, None);
    limit(&machine, &unlimited, Some(2));
    pass(&restarted);
    assert_eq!(files.each_ref().map(|file| records(file)), [2, 2, 2]);
}

/// Unregister `of` as a host does, without the rest of a retirement.
fn archive(machine: &Machine, host: &AuditHistories, of: &Registration) {
    let history = machine.named(of);
    norn_config::registry::mutate(&machine.dirs, |registry| {
        host.archive(registry, of, &|_| Vec::new()).unwrap();
        registry.remove(&of.name);
        Ok(())
    })
    .unwrap();
    host.release(&history);
}

/// **A limit raised or removed between two batches saves the rest**, and a
/// history archived between them is no longer the vault's.
#[test]
fn each_batch_goes_by_the_limit_in_force_then() {
    enum Between {
        Raised,
        Removed,
        Archived,
    }
    for between in [Between::Raised, Between::Removed, Between::Archived] {
        let machine = Machine::new("expiry-between");
        let notes = machine.register("notes");
        let host = machine.host();
        finished(&host, &notes, 1200, DAY * 3);
        limit(&machine, &notes, Some(1));
        let file = machine.file(&notes);
        while records(&file) == 1200 {
            host.expire_step();
        }
        let left = records(&file);
        assert!(left > 0, "one batch took everything");
        match between {
            Between::Raised => limit(&machine, &notes, Some(30)),
            Between::Removed => limit(&machine, &notes, None),
            Between::Archived => {
                limit(&machine, &notes, None);
                archive(&machine, &host, &notes);
            }
        }
        while lock(&host.expiry.pass).is_some() {
            host.expire_step();
        }
        pass(&host);
        assert_eq!(records(&file), left);
    }
}

/// **A write that comes beside a batch waits for that one alone**: no batch
/// begins before the write ends, and the same is so of a recovery.
#[test]
fn no_batch_begins_beside_a_change_or_a_recovery() {
    let machine = Machine::new("expiry-turns");
    let notes = machine.register("notes");
    let host = machine.host();
    finished(&host, &notes, 1200, DAY * 3);
    limit(&machine, &notes, Some(1));
    let file = machine.file(&notes);
    while records(&file) == 1200 {
        host.expire_step();
    }
    let left = records(&file);
    for recovery in [false, true] {
        let turn = match recovery {
            true => host.turns.recovery(&notes.name).unwrap(),
            false => host.turns.change(&notes.name).unwrap(),
        };
        for _ in 0..5 {
            assert_eq!(host.expire_step(), BackgroundUnit::Ran { owed: false });
        }
        assert_eq!(records(&file), left);
        drop(turn);
    }
    while lock(&host.expiry.pass).is_some() {
        host.expire_step();
    }
    assert_eq!(records(&file), 0);
}

/// **A write costs the same with a limit and without one**: its commits and
/// its rows.
#[test]
fn a_limit_adds_nothing_to_a_write() {
    let machine = Machine::new("expiry-cost");
    let notes = machine.register("notes");
    let host = machine.host();
    let cost = || {
        host.record(&notes, |history, _| {
            let before = (history.commits(), history.rows_changed());
            finished_at(history, SystemTime::now());
            Ok((
                history.commits() - before.0,
                history.rows_changed() - before.1,
            ))
        })
        .unwrap()
    };
    let without = cost();
    finished(&host, &notes, 50, DAY * 3);
    limit(&machine, &notes, Some(1));
    assert_eq!(cost(), without);
    pass(&host);
    assert_eq!(cost(), without);
}

/// **An expiry leaves a history that refuses as it is**, whatever for, live
/// or archived: no file of it changes, comes or goes.
#[test]
fn a_history_that_refuses_is_left_alone() {
    type Arrange = fn(&Path);
    let arrangements: [(&str, Arrange); 5] = [
        ("damaged", |file| {
            let kept = std::fs::metadata(file).unwrap().len();
            std::fs::write(file, vec![0xa5; usize::try_from(kept).unwrap()]).unwrap();
        }),
        ("lost", |file| {
            std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
        }),
        ("remembered", |file| {
            let cause = norn_store::audit::LastingCause::Damaged;
            History::remember_refusal(file, cause, "met").unwrap();
        }),
        ("newer", |file| {
            let connection = norn_db::rusqlite::Connection::open(file).unwrap();
            connection
                .execute(
                    "UPDATE meta SET value = 99 WHERE key = 'store_schema_version'",
                    [],
                )
                .unwrap();
        }),
        ("open to others", |file| chmod(file, 0o644)),
    ];
    for (label, arrange) in arrangements {
        for archived in [false, true] {
            let machine = Machine::new("expiry-refused");
            let notes = machine.register("notes");
            let file = {
                let host = machine.host();
                finished(&host, &notes, 3, DAY * 3);
                limit(&machine, &notes, Some(1));
                let file = machine.file(&notes);
                if archived {
                    archive(&machine, &host, &notes);
                }
                file
            };
            arrange(&file);
            let before = everything(&machine);
            let host = machine.host();
            pass(&host);
            assert!(everything(&machine) == before, "{label}, {archived}");
        }
    }
}

fn everything(machine: &Machine) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let audit = machine.dirs.audit_dir();
    let mut found = Vec::new();
    let mut folders = vec![audit];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => folders.push(path),
                false => found.push((path.clone(), std::fs::read(&path).unwrap())),
            }
        }
    }
    found.sort();
    found
}

/// **A cause that passes is met once more in the same pass**, not an hour
/// later.
#[test]
fn a_cause_that_passes_costs_no_whole_interval() {
    let machine = Machine::new("expiry-passing");
    let notes = machine.register("notes");
    finished(&machine.host(), &notes, 3, DAY * 3);
    limit(&machine, &notes, Some(1));
    let file = machine.file(&notes);
    chmod(&file, 0o644);
    let host = machine.host();
    for _ in 0..2 {
        host.expire_step();
    }
    let wait = host.expiry_due().saturating_duration_since(Instant::now());
    assert!(
        !wait.is_zero() && wait <= BACKGROUND_RETRY_AFTER,
        "{wait:?}"
    );
    chmod(&file, 0o600);
    while lock(&host.expiry.pass).is_some() {
        host.expire_step();
    }
    assert_eq!(records(&file), 0);
}

/// Damage a batch meets deep inside ends the pass there. It refuses a live
/// vault's writes from then on, as a write that met it would, and nothing is
/// put beside an archive.
#[test]
fn damage_met_by_a_batch_is_remembered_for_a_live_history() {
    for archived in [false, true] {
        let machine = Machine::new("expiry-deep");
        let notes = machine.register("notes");
        let file = {
            let host = machine.host();
            finished(&host, &notes, 400, DAY * 3);
            limit(&machine, &notes, Some(1));
            let file = machine.file(&notes);
            if archived {
                archive(&machine, &host, &notes);
            }
            file
        };
        tear(&file);
        let host = machine.host();
        pass(&host);
        assert!(records(&file) > 0, "the torn page was read past");
        let marked = file.parent().unwrap().with_extension("damaged").exists();
        assert_eq!(marked, !archived);
        if !archived {
            assert_eq!(record(&host, &notes), Err(norn_wire::AuditFault::Damaged));
        }
    }
}

/// **Two registrations of one history leave it alone**: whose limit it has is
/// not known. So does a registry file that does not answer.
#[test]
fn an_unknown_limit_deletes_nothing() {
    let machine = Machine::new("expiry-shared");
    let notes = machine.register("notes");
    let host = machine.host();
    finished(&host, &notes, 3, DAY * 3);
    let (file, history) = (machine.file(&notes), machine.named(&notes));
    limit(&machine, &notes, Some(1));
    let other = machine.register("other");
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let settings = AuditSettings::new(
            AuditDetail::Metadata,
            AuditMaxAge::new(1).ok(),
            Some(history.clone()),
        );
        registry.set_audit(&other.name, settings);
        Ok(())
    })
    .unwrap();
    pass(&host);
    assert_eq!(records(&file), 3);

    let registry = machine.dirs.config_dir().join("registry.toml");
    let kept = std::fs::read(&registry).unwrap();
    std::fs::write(&registry, "not a registry = [").unwrap();
    pass(&host);
    assert_eq!(records(&file), 3);
    std::fs::write(&registry, kept).unwrap();
    norn_config::registry::mutate(&machine.dirs, |registry| {
        registry.remove(&other.name);
        Ok(())
    })
    .unwrap();
    pass(&host);
    assert_eq!(records(&file), 0);
}

/// A copy put in the history's place while a pass runs is not written to.
#[test]
fn a_history_replaced_between_two_batches_is_looked_at_again() {
    let machine = Machine::new("expiry-replaced");
    let notes = machine.register("notes");
    finished(&machine.host(), &notes, 1200, DAY * 3);
    limit(&machine, &notes, Some(1));
    let file = machine.file(&notes);
    let directory = file.parent().unwrap();
    let backup = machine.scratch.join("backup");
    copy_directory(directory, &backup);
    let host = machine.host();
    while lock(&host.expiry.pass)
        .as_ref()
        .and_then(|pass| pass.now.as_ref())
        .is_none_or(|now| now.resume == Some(i64::MIN))
    {
        host.expire_step();
    }
    std::fs::remove_dir_all(directory).unwrap();
    copy_directory(&backup, directory);
    let before = std::fs::read(&file).unwrap();
    host.expire_step();
    assert!(std::fs::read(&file).unwrap() == before);
    while lock(&host.expiry.pass).is_some() {
        host.expire_step();
    }
    pass(&host);
    assert_eq!(records(&file), 0);
}

/// A pending record and a mark stand whatever their age, and the history is
/// whole to a recovery's check.
#[test]
fn what_is_pending_outlives_the_limit() {
    let machine = Machine::new("expiry-pending");
    let notes = machine.register("notes");
    let host = machine.host();
    finished(&host, &notes, 2, DAY * 3);
    host.record(&notes, |history, _| {
        let mark = Mark::Recovery {
            cause: None,
            log_missing: false,
            unsaved: Vec::new(),
        };
        history.mark(SystemTime::now() - DAY * 5, &mark)?;
        begin(history)
    })
    .unwrap();
    limit(&machine, &notes, Some(1));
    pass(&host);
    let (file, history) = (machine.file(&notes), machine.named(&notes));
    assert_eq!(records(&file), 1);
    History::check(&file, &history, false).unwrap();
}

/// What an expiry costs a write that runs beside it, on a release build and a
/// disposable history.
///
/// ```sh
/// cargo test --release -p norn-host --lib -- --ignored --nocapture expiry_release_probe
/// ```
#[test]
#[ignore = "a release-build measurement, run by hand"]
fn expiry_release_probe() {
    use std::sync::atomic::{AtomicBool, Ordering};

    const RECORDS: usize = 100_000;

    fn report(label: &str, samples: &mut [Duration]) {
        samples.sort();
        let at = |share: usize| samples[(samples.len() - 1) * share / 100].as_secs_f64() * 1000.0;
        eprintln!(
            "{label}: n={} median {:.2} ms, p95 {:.2} ms, longest {:.2} ms",
            samples.len(),
            at(50),
            at(95),
            at(100)
        );
    }

    let machine = Machine::new("expiry-probe");
    let notes = machine.register("notes");
    let host = machine.host();
    finished(&host, &notes, 1, DAY * 3);
    let (file, history) = (machine.file(&notes), machine.named(&notes));
    // Copies of one saved record with two targets each, in one transaction.
    let connection = norn_db::rusqlite::Connection::open(&file).unwrap();
    connection
        .execute_batch(&format!(
            "BEGIN;
             CREATE TEMP TABLE n (i INTEGER PRIMARY KEY);
             WITH RECURSIVE c (i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < {RECORDS})
               INSERT INTO n SELECT i FROM c;
             INSERT INTO entries (position, at_ms) SELECT i, at_ms + i FROM n, entries
               WHERE position = 1;
             INSERT INTO records SELECT i, randomblob(16), ended_ms, command, forced, root, build,
                    detail, outcome, cause, skipped, folders_made, folders_removed, observed_ms,
                    approval
               FROM n, records WHERE position = 1;
             INSERT INTO targets SELECT i, o.v, 'projects/area-' || (i % 40) || '/note-' || i ||
                    '-' || o.v || '.md', NULL, NULL, 'edit', NULL, randomblob(32), randomblob(32),
                    'wrote', NULL
               FROM n, (SELECT 0 AS v UNION ALL SELECT 1) AS o;
             COMMIT;"
        ))
        .unwrap();
    drop(connection);
    History::check(&file, &history, false).unwrap();
    assert_eq!(records(&file), RECORDS as i64);

    let write = |host: &AuditHistories| {
        let began = Instant::now();
        let _turn = host.turns.change(&notes.name).unwrap();
        finished(host, &notes, 1, Duration::ZERO);
        began.elapsed()
    };
    let mut alone: Vec<_> = (0..200).map(|_| write(&host)).collect();
    report("a write with no limit set", &mut alone);

    let began = Instant::now();
    let shown =
        History::read_at_rest(&file, &history, |reader| reader.summary(SystemTime::now())).unwrap();
    eprintln!(
        "a summary of {} records: {:.2} ms",
        shown.records,
        began.elapsed().as_secs_f64() * 1000.0
    );

    limit(&machine, &notes, Some(1));
    let done = AtomicBool::new(false);
    let (mut batches, mut beside) = (Vec::new(), Vec::new());
    let mut most = 0;
    let began = Instant::now();
    std::thread::scope(|scope| {
        let writes = scope.spawn(|| {
            let mut took = Vec::new();
            while !done.load(Ordering::SeqCst) {
                took.push(write(&host));
                std::thread::sleep(Duration::from_millis(15));
            }
            took
        });
        let mut pass = lock(&host.expiry.pass).take();
        loop {
            // As the lane runs it, with a wait for a write cut short.
            let now = SystemTime::now();
            let deleting = pass.as_ref().is_some_and(|pass| pass.now.is_some());
            let start = Instant::now();
            let before = pass
                .as_ref()
                .and_then(|pass| pass.now.as_ref())
                .map(|now| now.open.rows_changed());
            let next = host.step(&mut pass, now);
            let after = pass
                .as_ref()
                .and_then(|pass| pass.now.as_ref())
                .map(|now| now.open.rows_changed());
            if let (Some(before), Some(after)) = (before, after)
                && deleting
                && after > before
            {
                batches.push(start.elapsed());
                most = most.max(after - before);
            }
            match (pass.is_some(), next) {
                (false, _) => break,
                (true, Next::After(wait)) => std::thread::sleep(wait.min(PAUSE * 4)),
                (true, Next::AtOnce) => {}
            }
        }
        done.store(true, Ordering::SeqCst);
        beside = writes.join().unwrap();
    });
    eprintln!(
        "{RECORDS} records gone in {:.1} s, at most {most} rows a batch",
        began.elapsed().as_secs_f64()
    );
    report("a batch, its log folded in", &mut batches);
    report("a write beside it", &mut beside);
    assert_eq!(records(&file), 200 + beside.len() as i64);
}

/// **An expiry beside an open handle takes none of the host's locks away**,
/// whichever of the two was opened first. The system drops them all when any
/// descriptor of the file closes, and another process would then take the
/// shared memory for abandoned and empty it under the host.
#[cfg(target_os = "linux")]
#[test]
fn an_expiry_keeps_the_locks_of_the_host() {
    use std::os::unix::fs::MetadataExt;
    for written_first in [true, false] {
        let machine = Machine::new("expiry-locks");
        let notes = machine.register("notes");
        finished(&machine.host(), &notes, 3, DAY * 3);
        limit(&machine, &notes, Some(1));
        let host = machine.host();
        if written_first {
            record(&host, &notes).unwrap();
        }
        // Begin the pass, and look, which opens the history.
        host.expire_step();
        host.expire_step();
        assert!(lock(&host.expiry.pass).as_ref().unwrap().now.is_some());
        if !written_first {
            record(&host, &notes).unwrap();
        }
        let shared = machine.file(&notes).with_file_name("history.sqlite3-shm");
        let inode = format!(":{}", std::fs::metadata(shared).unwrap().ino());
        let locked = || {
            (0..20).any(|_| {
                std::fs::read_to_string("/proc/locks")
                    .unwrap()
                    .lines()
                    .any(|line| line.split_whitespace().any(|word| word.ends_with(&inode)))
            })
        };
        assert!(locked(), "opened, written first: {written_first}");
        while lock(&host.expiry.pass).is_some() {
            host.expire_step();
        }
        assert!(locked(), "ended, written first: {written_first}");
        record(&host, &notes).unwrap();
        assert!(!lock(&host.slot(&machine.named(&notes))).expiring);
        assert_eq!(records(&machine.file(&notes)), 2);
    }
}

/// **An archive whose log holds a header and no more goes on expiring**: a
/// host that is killed as its first batch begins leaves one.
#[test]
fn a_log_without_a_frame_stops_no_expiry() {
    let machine = Machine::new("expiry-header");
    let notes = machine.register("notes");
    let host = machine.host();
    finished(&host, &notes, 3, DAY * 3);
    limit(&machine, &notes, Some(1));
    let file = machine.file(&notes);
    let beside = |suffix: &str| file.with_file_name(format!("history.sqlite3{suffix}"));
    record(&host, &notes).unwrap();
    let kept = ["-wal", "-shm"].map(|suffix| std::fs::read(beside(suffix)).unwrap());
    archive(&machine, &host, &notes);
    drop(host);
    for (suffix, bytes) in ["-wal", "-shm"].into_iter().zip(kept) {
        let length = if suffix == "-wal" { 32 } else { bytes.len() };
        std::fs::write(beside(suffix), &bytes[..length]).unwrap();
        super::super::tests::chmod(&beside(suffix), 0o600);
    }
    let began = Instant::now();
    let listed = machine
        .host()
        .archives(&norn_wire::AuditArchivesParams::new())
        .unwrap();
    assert!(matches!(
        listed.archives[0].contents,
        norn_wire::ArchiveContents::Readable { .. }
    ));
    assert!(began.elapsed() < Duration::from_secs(2), "it waited");
    pass(&machine.host());
    assert_eq!(records(&file), 1, "the pending one");
}

/// **A vault given a limit and unregistered while a pass looks at its history
/// leaves an archive that expires.** The look had read that there was no limit,
/// and would keep everything until the host stops.
#[test]
fn a_look_from_before_the_limit_keeps_no_archive_for_good() {
    let machine = Machine::new("expiry-late-look");
    let notes = machine.register("notes");
    let host = machine.host();
    finished(&host, &notes, 3, DAY * 10);
    let file = machine.file(&notes);
    let history = machine.named(&notes);
    // The first step lists the histories, and the next one looks at this.
    host.expire_step();
    std::thread::scope(|scope| {
        let slot = host.slot(&history);
        let mut held = lock(&slot);
        let look = scope.spawn(|| host.expire_step());
        // Time enough to read the registry and wait for the history.
        std::thread::sleep(Duration::from_millis(300));
        limit(&machine, &notes, Some(1));
        let days = Some(AuditMaxAge::new(1).unwrap());
        let open = held.open.as_mut().expect("the history is open");
        open.archive(&notes.name, &notes.root, days).unwrap();
        host.expiry.archived(&history);
        norn_config::registry::mutate(&machine.dirs, |registry| {
            registry.remove(&notes.name);
            Ok(())
        })
        .unwrap();
        drop(held);
        look.join().unwrap();
    });
    host.release(&history);
    while lock(&host.expiry.pass).is_some() {
        host.expire_step();
    }
    pass(&host);
    assert_eq!(records(&file), 0);
}
