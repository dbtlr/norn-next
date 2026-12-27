#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories.

use std::time::Duration;

use norn_store::audit::{Governing, History, Observed, Outcome};
use norn_wire::{AuditMaxAge, AuditMoment, AuditOutcome, RecordId};
use serde_json::{Value, json};

use super::super::history_file;
use super::super::reading::tests::{
    DAY, GAP, all_pages, archive, change, changes, finish, limit, of,
};
use super::super::tests::{Machine, begin, copy_directory};
use super::*;

/// One part, and where the next begins.
#[allow(clippy::result_large_err)] // The refusal is what several cases look at.
fn go_on(
    host: &AuditHistories,
    part: &AuditExportReport,
) -> Option<Result<AuditExportReport, ErrorEnvelope>> {
    let place = part.next.clone()?;
    Some(host.export(None, &AuditExportParams::Resume(place)))
}

fn started(
    host: &AuditHistories,
    vault: Option<&Registration>,
    selection: &AuditSelection,
) -> AuditExportReport {
    host.export(vault, &AuditExportParams::Begin(selection.clone()))
        .unwrap()
}

/// The rest of an export after `part`, with what `between` does before each
/// further part.
#[allow(clippy::result_large_err)]
fn rest(
    host: &AuditHistories,
    mut part: AuditExportReport,
    mut between: impl FnMut(),
) -> Result<String, ErrorEnvelope> {
    let mut text = std::mem::take(&mut part.text);
    loop {
        between();
        match go_on(host, &part) {
            None => return Ok(text),
            Some(next) => {
                part = next?;
                text.push_str(&part.text);
            }
        }
    }
}

/// The lines of a whole export: its first, its entries and its last.
fn lines(text: &str) -> (Value, Vec<AuditEntry>, Value) {
    assert!(text.ends_with('\n'));
    let mut lines: Vec<&str> = text.lines().collect();
    let last = serde_json::from_str(lines.pop().unwrap()).unwrap();
    let head = serde_json::from_str(lines.remove(0)).unwrap();
    let entries = lines
        .into_iter()
        .map(|line| serde_json::from_str(line).unwrap());
    (head, entries.collect(), last)
}

pub(in crate::audit) fn whole(
    host: &AuditHistories,
    vault: Option<&Registration>,
    selection: &AuditSelection,
) -> (Value, Vec<AuditEntry>, Value) {
    lines(&rest(host, started(host, vault, selection), || ()).unwrap())
}

fn is_expired(refused: &ErrorEnvelope) -> bool {
    matches!(
        refused.detail(),
        norn_wire::ErrorDetail::AuditReadRefused {
            refused: AuditReadRefusal::Expired { .. },
            ..
        }
    )
}

/// **An export is the pages of the same selection, record for record**, the
/// other way round: nothing, one page, many, each filter, and matches far
/// apart. Its last line has their number.
#[test]
fn an_export_equals_the_pages_of_its_selection() {
    let machine = Machine::new("export-pages");
    let notes = machine.register("notes");
    let host = machine.host();
    let (head, entries, end) = whole(&host, Some(&notes), &of(&notes));
    assert_eq!((head["history"].clone(), entries.len()), (Value::Null, 0));
    assert_eq!(end, json!({"type": "end", "entries": 0}));
    assert_eq!(machine.on_disk(), 0, "an export made a history");

    changes(&host, &notes, 1_500);
    let rare = host
        .record(&notes, |history, _| {
            let at = std::time::SystemTime::now();
            history.mark(at, &GAP)?;
            begin(history)?;
            Ok(change(
                history,
                at,
                &["rare.md"],
                Some(Outcome::Failed),
                None,
            ))
        })
        .unwrap();
    changes(&host, &notes, 1_500);
    let with = |fill: &dyn Fn(&mut AuditSelection)| {
        let mut selection = of(&notes);
        fill(&mut selection);
        selection
    };
    for (count, selection) in [
        (3_003, with(&|_| ())),
        (1_001, with(&|asked| asked.path = Some("area-1".to_owned()))),
        (2, with(&|asked| asked.path = Some("rare.md".to_owned()))),
        (2, with(&|asked| asked.record = Some(rare.clone()))),
        (
            3,
            with(&|asked| {
                asked.outcomes = vec![AuditOutcome::Failed, AuditOutcome::Pending];
            }),
        ),
        (
            0,
            with(&|asked| asked.until = Some(AuditMoment::new("2001-01-01").unwrap())),
        ),
        (
            3_003,
            with(&|asked| asked.since = Some(AuditMoment::new("2001-01-01").unwrap())),
        ),
    ] {
        let mut pages = all_pages(&host, Some(&notes), &selection, 1024);
        pages.reverse();
        let (head, entries, end) = whole(&host, Some(&notes), &selection);
        assert!(entries == pages, "{selection:?}");
        assert_eq!(entries.len(), count, "{selection:?}");
        assert_eq!(end, json!({"type": "end", "entries": count}));
        assert_eq!(head["history"], json!(machine.named(&notes)));
        assert_eq!(
            (&head["type"], &head["version"]),
            (&json!("export"), &json!(1))
        );
        assert_eq!(
            (&head["vault"], &head["archived"]),
            (&json!("notes"), &json!(false))
        );
    }
    // The archive holds the same, and says whose it was.
    let live = whole(&host, Some(&notes), &of(&notes)).1;
    let history = archive(&machine, &host, &notes);
    let archived = AuditSelection::of_archive(history);
    let (head, entries, _) = whole(&machine.host(), None, &archived);
    // The unregistration settled what was pending.
    assert_eq!(entries.len(), live.len());
    assert_eq!(
        (&head["vault"], &head["archived"]),
        (&json!("notes"), &json!(true))
    );
}

/// **An export holds the whole of what a record stores**, however long, and a
/// part stays bounded: one text longer than a part, and more targets than a
/// list shows.
#[test]
fn an_export_writes_every_target_and_the_whole_text() {
    let machine = Machine::new("export-text");
    let notes = machine.register("notes");
    let host = machine.host();
    let long = "é\"\u{1}".repeat(400_000);
    let paths: Vec<String> = (0..3_000).map(|index| format!("many/{index}.md")).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    host.record(&notes, |history, _| {
        let at = std::time::SystemTime::now();
        let done = Some(Outcome::Complete);
        change(history, at, &["a.md", "b.md", "c.md"], done, Some(&long));
        change(history, at, &paths, done, None);
        change(history, at, &["d.md"], done, Some(""));
        Ok(())
    })
    .unwrap();
    let mut part = started(&host, Some(&notes), &of(&notes));
    let (mut text, mut parts) = (String::new(), 0);
    loop {
        parts += 1;
        // One target's two texts at most beyond the bound of a part.
        assert!(
            part.text.len() < PART + 4 * long.len(),
            "{}",
            part.text.len()
        );
        text.push_str(&part.text);
        match go_on(&host, &part) {
            Some(next) => part = next.unwrap(),
            None => break,
        }
    }
    assert!(parts >= 4, "{parts} parts");
    let (_, entries, end) = lines(&text);
    assert_eq!(end["entries"], 3);
    let records: Vec<_> = entries
        .iter()
        .map(|entry| match entry {
            AuditEntry::Record(record) => record,
            other => panic!("{other:?}"),
        })
        .collect();
    for record in &records {
        assert_eq!(record.targets.len() as u64, record.target_count);
    }
    for target in &records[0].targets {
        assert!(target.after.as_ref().unwrap().text == long);
        assert_eq!(target.before.as_ref().unwrap().text, "before");
    }
    let named: Vec<_> = records[1]
        .targets
        .iter()
        .map(|target| target.path.as_str())
        .collect();
    assert_eq!(named, paths);
    assert_eq!(records[2].targets[0].after.as_ref().unwrap().byte_length, 0);
}

/// Enough text that each such record is a part of its own.
fn filling() -> String {
    "x".repeat(PART)
}

/// A history whose first record fills a part, with what `then` adds.
fn with_a_first_part<T>(
    host: &AuditHistories,
    notes: &Registration,
    then: impl FnOnce(&mut History) -> T,
) -> T {
    host.record(notes, |history, _| {
        let at = std::time::SystemTime::now();
        change(
            history,
            at,
            &["first.md"],
            Some(Outcome::Complete),
            Some(&filling()),
        );
        Ok(then(history))
    })
    .unwrap()
}

/// **An export decides when it starts which records belong to it.** One that
/// was pending then is written as it stands when it is reached, whether or not
/// it still matches, and one that did not match stays out. What is added later
/// is not part of it, and the number is right.
#[test]
fn the_selection_is_fixed_when_the_export_starts() {
    let machine = Machine::new("export-fixed");
    let notes = machine.register("notes");
    let host = machine.host();
    let now = std::time::SystemTime::now;
    let [ended, settled] = with_a_first_part(&host, &notes, |history| {
        [(); 2].map(|()| change(history, now(), &["left.md"], None, None))
    });
    let with = |outcomes: &[AuditOutcome]| {
        let mut selection = of(&notes);
        selection.outcomes = outcomes.to_vec();
        started(&host, Some(&notes), &selection)
    };
    let all = with(&[]);
    let pending = with(&[AuditOutcome::Pending, AuditOutcome::Complete]);
    let complete = with(&[AuditOutcome::Complete, AuditOutcome::Unknown]);
    host.record(&notes, |history, _| {
        finish(history, &ended, Outcome::Complete, 1);
        history.settle(&settled, now(), &[Observed::Other])?;
        change(history, now(), &["later.md"], Some(Outcome::Complete), None);
        Ok(())
    })
    .unwrap();
    let outcomes = |part| {
        let (_, entries, end) = lines(&rest(&host, part, || ()).unwrap());
        assert_eq!(end["entries"], entries.len());
        entries
            .iter()
            .map(|entry| match entry {
                AuditEntry::Record(record) => record.outcome.clone(),
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(outcomes(all), ["complete", "complete", "unknown"]);
    assert_eq!(outcomes(pending), ["complete", "complete", "unknown"]);
    assert_eq!(outcomes(complete), ["complete"]);
}

/// **A line that began while its record was pending ends as one**, though the
/// record gets its outcome before the line is whole.
#[test]
fn a_line_never_mixes_two_states_of_its_record() {
    let machine = Machine::new("export-line");
    let notes = machine.register("notes");
    let host = machine.host();
    let id: RecordId = host
        .record(&notes, |history, _| {
            let at = std::time::SystemTime::now();
            Ok(change(
                history,
                at,
                &["a.md", "b.md", "c.md"],
                None,
                Some(&filling()),
            ))
        })
        .unwrap();
    let first = started(&host, Some(&notes), &of(&notes));
    assert!(
        first.next.as_ref().unwrap().within.is_some(),
        "the line is whole"
    );
    host.record(&notes, |history, _| {
        finish(history, &id, Outcome::Complete, 3);
        Ok(())
    })
    .unwrap();
    let (_, entries, _) = lines(&rest(&host, first, || ()).unwrap());
    let AuditEntry::Record(record) = &entries[0] else {
        panic!("a record");
    };
    assert_eq!(
        (record.outcome.as_str(), record.targets.len()),
        ("pending", 3)
    );
    assert!(record.targets.iter().all(|target| target.result.is_none()));
}

fn expire(host: &AuditHistories, notes: &Registration) {
    host.record(notes, |history, _| {
        let limit = Governing::Registration(AuditMaxAge::new(2).ok());
        history.expire(limit, std::time::SystemTime::now(), None, || ())
    })
    .unwrap();
}

/// **A selected record that the age limit deletes first fails the export, in
/// words that say so**, and one that was hidden already does not. A limit that
/// only hides a record later takes nothing from an export that runs.
#[test]
fn a_record_deleted_before_it_is_reached_fails_the_export() {
    let machine = Machine::new("export-expired");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = std::time::SystemTime::now() - DAY * 5;
    with_a_first_part(&host, &notes, |history| {
        for _ in 0..3 {
            change(history, old, &["old.md"], Some(Outcome::Complete), None);
        }
    });
    let hidden_later = started(&host, Some(&notes), &of(&notes));
    let deleted = started(&host, Some(&notes), &of(&notes));
    limit(&machine, &notes, Some(2));
    let (_, entries, _) = lines(&rest(&host, hidden_later, || ()).unwrap());
    assert_eq!(
        entries.len(),
        4,
        "what was selected is written while it is there"
    );

    let hidden_before = started(&host, Some(&notes), &of(&notes));
    expire(&host, &notes);
    let refused = rest(&host, deleted, || ()).unwrap_err();
    assert!(is_expired(&refused), "{refused:?}");
    let told = refused.message();
    assert!(
        told.contains("age limit") && told.contains("Begin the export again"),
        "{told}"
    );
    let (head, entries, end) = lines(&rest(&host, hidden_before, || ()).unwrap());
    assert_eq!((entries.len(), &end["entries"]), (1, &json!(1)));
    assert_eq!(head["max_age_days"], 2);
}

/// **A line cut by a deletion fails too**: the record its first half is of is
/// gone.
#[test]
fn a_record_deleted_inside_its_line_fails_the_export() {
    let machine = Machine::new("export-cut");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = std::time::SystemTime::now() - DAY * 5;
    host.record(&notes, |history, _| {
        let done = Some(Outcome::Complete);
        Ok(change(
            history,
            old,
            &["a.md", "b.md"],
            done,
            Some(&filling()),
        ))
    })
    .unwrap();
    let first = started(&host, Some(&notes), &of(&notes));
    assert!(first.next.as_ref().unwrap().within.is_some());
    expire(&host, &notes);
    assert!(is_expired(&rest(&host, first, || ()).unwrap_err()));
}

/// **An export of an archive goes on beside its expiry, part by part**, and
/// holds the archive's lock between none of them: each batch runs. It ends
/// whole or says that a record was deleted, and never meets damage.
#[test]
fn an_archive_is_exported_beside_its_expiry() {
    let machine = Machine::new("export-expiring");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = std::time::SystemTime::now() - DAY * 5;
    host.record(&notes, |history, _| {
        for index in 0..3_000 {
            let new = index % 10 == 0;
            let at = if new {
                std::time::SystemTime::now()
            } else {
                old
            };
            let text = "y".repeat(2_000);
            change(history, at, &["a.md"], Some(Outcome::Complete), Some(&text));
        }
        Ok(())
    })
    .unwrap();
    let before = started(&host, Some(&notes), &of(&notes));
    limit(&machine, &notes, Some(2));
    let history = archive(&machine, &host, &notes);
    let archived = AuditSelection::of_archive(history.clone());
    let kept = started(&host, None, &archived);
    let mut steps = 0;
    let kept = rest(&host, kept, || {
        for _ in 0..20 {
            host.expire_step();
            steps += 1;
        }
    });
    let (_, entries, end) = lines(&kept.unwrap());
    assert_eq!((entries.len(), &end["entries"]), (300, &json!(300)));
    // One that selected them all before the limit was set.
    assert!(steps > 0 && is_expired(&rest(&host, before, || ()).unwrap_err()));
    let file = history_file(&machine.dirs, &history);
    assert_eq!(History::remembered_refusal(&file), Ok(None));
    assert!(History::check(&file, &history, false).is_ok());
}

/// **A purge does not wait for the rest of an export**, which then says that
/// the history is gone, and an unregistration leaves one its records.
#[test]
fn an_export_outlives_an_unregistration_and_not_a_purge() {
    let machine = Machine::new("export-purge");
    let notes = machine.register("notes");
    let host = machine.host();
    with_a_first_part(&host, &notes, |history| {
        change(
            history,
            std::time::SystemTime::now(),
            &["b.md"],
            Some(Outcome::Complete),
            None,
        );
    });
    let [one, other] = [(); 2].map(|()| started(&host, Some(&notes), &of(&notes)));
    let history = archive(&machine, &host, &notes);
    let (_, entries, _) = lines(&rest(&host, one, || ()).unwrap());
    assert_eq!(entries.len(), 2);
    History::mark_purged(&history_file(&machine.dirs, &history)).unwrap();
    let refused = rest(&host, other, || ()).unwrap_err();
    assert!(
        refused.message().contains("purged"),
        "{}",
        refused.message()
    );
}

/// **No write waits for an export**: between two parts nothing of it is held,
/// and an export begun again after one that was left holds every entry once.
#[test]
fn an_abandoned_export_leaves_nothing_behind() {
    let machine = Machine::new("export-abandoned");
    let notes = machine.register("notes");
    let host = machine.host();
    with_a_first_part(&host, &notes, |_| ());
    changes(&host, &notes, 1);
    let left = started(&host, Some(&notes), &of(&notes));
    assert!(left.next.is_some());
    let began = std::time::Instant::now();
    changes(&host, &notes, 20);
    assert!(began.elapsed() < Duration::from_secs(5));
    drop(left);
    for host in [&host, &machine.host()] {
        let (_, entries, _) = whole(host, Some(&notes), &of(&notes));
        let places: Vec<_> = entries.iter().map(AuditEntry::position).collect();
        assert_eq!(places, (1..=22).collect::<Vec<_>>());
    }
}

/// The time of a whole export by the length of the history, and of a warm
/// write's two commits alone, beside queries and beside an export. A
/// measurement, not a bar: run it alone with `cargo test --release -p
/// norn-host --lib -- --ignored --nocapture audit_export_release_probe`.
///
/// Each export is held to the number of its entries before its time counts,
/// and each write to its two commits.
#[test]
#[ignore = "a release-build measurement, run by hand"]
fn audit_export_release_probe() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Instant;

    for count in [1_000_i64, 100_000, 1_000_000] {
        let machine = Machine::new("export-probe");
        let notes = machine.register("notes");
        let host = machine.host();
        changes(&host, &notes, 1);
        host.record(&notes, |history, _| {
            norn_store::induced_failure::execute_in_audit_history(
                history,
                &format!(
                    "BEGIN;
                     CREATE TEMP TABLE n AS WITH RECURSIVE c (i) AS
                       (SELECT 2 UNION ALL SELECT i + 1 FROM c WHERE i < {count})
                       SELECT i FROM c;
                     INSERT INTO entries (position, at_ms)
                       SELECT i, at_ms + i FROM n, (SELECT at_ms FROM entries LIMIT 1);
                     INSERT INTO records SELECT i, randomblob(16), ended_ms, command, forced,
                            root, build, detail, outcome, cause, skipped, folders_made,
                            folders_removed, observed_ms, approval
                       FROM n, (SELECT * FROM records WHERE position = 1);
                     INSERT INTO targets (position, ordinal, path, change, fields, before_hash,
                            after_hash, result)
                       SELECT i, 0, 'area-' || (i % 40) || '/note-' || (i % 5000) || '.md',
                              'edit', '[\"status\"]', randomblob(32), randomblob(32), 'wrote'
                         FROM n;
                     DROP TABLE n; COMMIT"
                ),
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        let start = Instant::now();
        let mut part = started(&host, Some(&notes), &of(&notes));
        let (mut bytes, mut parts, mut longest) = (part.text.len(), 1, start.elapsed());
        loop {
            let one = Instant::now();
            let Some(next) = go_on(&host, &part) else {
                break;
            };
            part = next.unwrap();
            longest = longest.max(one.elapsed());
            (bytes, parts) = (bytes + part.text.len(), parts + 1);
        }
        assert_eq!(part.entries, count.unsigned_abs());
        eprintln!(
            "{count} records: export {:.3} s, {parts} parts, {:.1} MB, longest part {:.1} ms",
            start.elapsed().as_secs_f64(),
            bytes as f64 / 1e6,
            longest.as_secs_f64() * 1000.0
        );

        let write = |label: &str| {
            let mut took: Vec<Duration> = (0..100)
                .map(|_| {
                    let commits = || {
                        host.record(&notes, |history, _| Ok(history.commits()))
                            .unwrap()
                    };
                    let before = commits();
                    let start = Instant::now();
                    changes(&host, &notes, 1);
                    let took = start.elapsed();
                    assert_eq!(commits() - before, 2);
                    took
                })
                .collect();
            took.sort();
            eprintln!(
                "  warm write {label}: median {:.2} ms, p95 {:.2} ms",
                took[50].as_secs_f64() * 1000.0,
                took[95].as_secs_f64() * 1000.0
            );
        };
        write("alone");
        let beside = |label: &str, work: &(dyn Fn() + Sync)| {
            let (stop, rounds) = (AtomicBool::new(false), AtomicU64::new(0));
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        work();
                        rounds.fetch_add(1, Ordering::Relaxed);
                    }
                });
                write(label);
                stop.store(true, Ordering::Relaxed);
            });
            assert!(rounds.load(Ordering::Relaxed) > 0, "{label} did nothing");
        };
        let mut folder = of(&notes);
        folder.path = Some("area-7".to_owned());
        let query = norn_wire::AuditParams::new(folder);
        beside("beside queries", &|| {
            host.query(Some(&notes), &query).unwrap();
        });
        // Part after part, begun again at the end.
        let running = std::sync::Mutex::new(started(&host, Some(&notes), &of(&notes)));
        beside("beside an export", &|| {
            let mut part = running.lock().unwrap();
            *part = match go_on(&host, &part) {
                Some(next) => next.unwrap(),
                None => started(&host, Some(&notes), &of(&notes)),
            };
        });
    }
}

/// **An export whose last selected entry is no longer that entry fails**: a
/// backup put back gives its place to the recovery's mark, to a new record, or
/// to nothing yet.
#[test]
fn an_export_does_not_go_on_in_a_backup_put_back() {
    for after in ["the mark", "a record", "nothing"] {
        let machine = Machine::new("export-backup");
        let notes = machine.register("notes");
        let host = machine.host();
        with_a_first_part(&host, &notes, |_| ());
        drop(host);
        let directory = machine.file(&notes).parent().unwrap().to_owned();
        let backup = machine.scratch.join("backup");
        copy_directory(&directory, &backup);
        let host = machine.host();
        let more = if after == "the mark" { 1 } else { 2 };
        changes(&host, &notes, more);
        let first = started(&host, Some(&notes), &of(&notes));
        assert!(first.next.is_some());
        drop(host);
        std::fs::remove_dir_all(&directory).unwrap();
        copy_directory(&backup, &directory);
        let host = machine.host();
        if after != "nothing" {
            host.recover(&notes, &|_| Vec::new(), || Ok(())).unwrap();
        }
        if after == "a record" {
            changes(&host, &notes, 3);
        }
        let refused = rest(&host, first, || ()).unwrap_err();
        assert!(is_expired(&refused), "{after}: {refused:?}");
        assert!(refused.message().contains("a backup"), "{refused:?}");
        let (_, entries, end) = whole(&host, Some(&notes), &of(&notes));
        assert_eq!(end["entries"], entries.len());
    }
}

/// The history of `notes` as it stands with no host over it, to be put back.
struct Backup {
    directory: std::path::PathBuf,
    copy: std::path::PathBuf,
}

impl Backup {
    fn of(machine: &Machine, notes: &Registration) -> Self {
        let directory = machine.file(notes).parent().unwrap().to_owned();
        let copy = machine.scratch.join("backup");
        copy_directory(&directory, &copy);
        Backup { directory, copy }
    }

    fn put_back(&self) {
        std::fs::remove_dir_all(&self.directory).unwrap();
        copy_directory(&self.copy, &self.directory);
    }
}

/// **A mark that takes the place of another ends an export too**, though a
/// record it selected is gone and the number is the same.
#[test]
fn an_export_does_not_take_one_mark_for_another() {
    let machine = Machine::new("export-marks");
    let notes = machine.register("notes");
    let host = machine.host();
    with_a_first_part(&host, &notes, |_| ());
    drop(host);
    let backup = Backup::of(&machine, &notes);
    let mark = |host: &AuditHistories| {
        let mark = norn_store::audit::Mark::Recovery {
            cause: None,
            log_missing: false,
            unsaved: Vec::new(),
        };
        host.record(&notes, |history, _| history.mark(SystemTime::now(), &mark))
            .unwrap();
    };
    let host = machine.host();
    changes(&host, &notes, 1);
    mark(&host);
    let first = started(&host, Some(&notes), &of(&notes));
    drop(host);
    backup.put_back();
    let host = machine.host();
    host.recover(&notes, &|_| Vec::new(), || Ok(())).unwrap();
    // Not at the moment the other was made.
    std::thread::sleep(Duration::from_millis(5));
    mark(&host);
    let refused = rest(&host, first, || ()).unwrap_err();
    assert!(is_expired(&refused), "{refused:?}");
}

/// **One line never holds two states of a record.** The last record may end
/// while the export runs. One that had ended does not become pending again, or
/// end in another way, except by a backup put back.
#[test]
fn an_export_goes_on_while_its_last_record_ends_and_not_back() {
    let machine = Machine::new("export-ends");
    let notes = machine.register("notes");
    let host = machine.host();
    let paths = ["a.md", "b.md", "c.md"];
    let id = host
        .record(&notes, |history, _| {
            let at = SystemTime::now();
            Ok(change(history, at, &paths, None, Some(&filling())))
        })
        .unwrap();
    drop(host);
    let backup = Backup::of(&machine, &notes);
    let host = machine.host();
    let pending = started(&host, Some(&notes), &of(&notes));
    host.record(&notes, |history, _| {
        finish(history, &id, Outcome::Complete, paths.len());
        Ok(())
    })
    .unwrap();
    let went_on = go_on(&host, &pending).unwrap().unwrap();
    assert!(went_on.next.is_some());
    let (_, entries, _) = lines(&rest(&host, pending, || ()).unwrap());
    assert_eq!(entries.len(), 1);
    let ended = started(&host, Some(&notes), &of(&notes));
    drop(host);

    backup.put_back();
    let host = machine.host();
    for settled in [false, true] {
        if settled {
            host.recover(&notes, &|_| vec![Observed::Other; 3], || Ok(()))
                .unwrap();
        }
        for part in [&went_on, &ended] {
            let refused = go_on(&host, part).unwrap().unwrap_err();
            assert!(is_expired(&refused), "settled {settled}: {refused:?}");
        }
    }
}

/// **A line does not go on in another state of its record**, also where the
/// last entry is a mark that was saved while the record was pending: a backup
/// put back makes the record pending again, and a recovery then settles it anew.
#[test]
fn a_split_line_ends_in_the_state_it_began_in() {
    let machine = Machine::new("export-split-line");
    let notes = machine.register("notes");
    let host = machine.host();
    let paths = ["a.md", "b.md", "c.md"];
    let at = SystemTime::now();
    let id = host
        .record(&notes, |history, _| {
            let id = change(history, at, &paths, None, Some(&filling()));
            let root = notes.root.clone();
            let mark = norn_store::audit::Mark::Root {
                from: root.clone(),
                to: root,
            };
            history.mark(at, &mark)?;
            Ok(id)
        })
        .unwrap();
    drop(host);
    let backup = Backup::of(&machine, &notes);
    let host = machine.host();
    let mut until = of(&notes);
    let day = UtcTime::from_unix_ms(norn_store::audit::milliseconds(at)).to_string();
    until.until = Some(AuditMoment::new(&day).unwrap());
    let pending = started(&host, Some(&notes), &until);
    host.record(&notes, |history, _| {
        finish(history, &id, Outcome::Complete, paths.len());
        Ok(())
    })
    .unwrap();
    // Its line began while it was pending, so it ends as a pending one.
    let (_, entries, _) = lines(&rest(&host, pending, || ()).unwrap());
    assert_eq!(entries.len(), 2);
    let ended = started(&host, Some(&notes), &until);
    assert!(ended.next.as_ref().unwrap().within.is_some());
    drop(host);
    backup.put_back();
    let host = machine.host();
    for settled in [false, true] {
        if settled {
            host.recover(&notes, &|_| vec![Observed::Other; 3], || Ok(()))
                .unwrap();
        }
        let refused = rest(&host, ended.clone(), || ()).unwrap_err();
        assert!(is_expired(&refused), "settled {settled}: {refused:?}");
    }
}
