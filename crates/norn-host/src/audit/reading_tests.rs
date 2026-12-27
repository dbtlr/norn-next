#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories and the registry file.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use norn_config::registry::AuditSettings;
use norn_store::audit::{
    Capture, Change, ChangeKind, Ending, LastingCause, Mark, Outcome, Target, TargetResult,
    TargetText, mint_record_id,
};
use norn_testkit::scratch::Scratch;
use norn_wire::{
    ArchiveContents, AuditArchivesParams, AuditDetail, AuditExportParams, AuditFault, AuditMoment,
    AuditOutcome, AuditPurgeParams, AuditPurgeRefusal, AuditRecord, DocumentPath, FolderPath,
    ReasonCode, RecordId, RootIdentity, VaultAddress, Verb,
};

use super::super::tests::{Machine, begin, chmod, copy_directory, record};
use super::*;

pub(in crate::audit) const DAY: Duration = Duration::from_secs(86_400);

pub(in crate::audit) fn of(vault: &Registration) -> AuditSelection {
    AuditSelection::of_vault(VaultAddress::name(vault.name.clone()))
}

fn target(path: &str) -> Target {
    Target {
        path: DocumentPath::new(path).unwrap(),
        outside: None,
        earlier_path: None,
        change: ChangeKind::Edit,
        fields: vec!["status".to_owned()],
        before: None,
        after: None,
    }
}

/// Save a record that started at `started`, of an edit of each of `paths`,
/// and finish it where `outcome` says how.
pub(in crate::audit) fn change(
    history: &mut History,
    started: SystemTime,
    paths: &[&str],
    outcome: Option<Outcome>,
    text: Option<&str>,
) -> RecordId {
    let id = mint_record_id().unwrap();
    let targets: Vec<_> = paths.iter().map(|path| target(path)).collect();
    let mut texts = |_| TargetText {
        before: Some(b"before".to_vec()),
        after: text.map(|text| text.as_bytes().to_vec()),
    };
    let capture = match text {
        None => Capture::Metadata,
        Some(_) => Capture::Full(&mut texts),
    };
    let change = Change {
        id: &id,
        started,
        command: Verb::Set,
        forced: false,
        root: &RootIdentity::from_device_and_inode(1, 2),
        build: "0.0.0+test",
        approval: None,
        skipped: &[],
        targets: &targets,
    };
    history.begin(&change, capture).unwrap();
    if let Some(outcome) = outcome {
        finish(history, &id, outcome, paths.len());
    }
    id
}

pub(in crate::audit) fn finish(
    history: &mut History,
    id: &RecordId,
    outcome: Outcome,
    targets: usize,
) {
    let ending = Ending {
        ended: SystemTime::now(),
        outcome,
        cause: None,
        results: &vec![TargetResult::Wrote; targets],
        folders_made: &[],
        folders_removed: &[],
    };
    history.finish(id, &ending).unwrap();
}

/// Save `count` complete records of now.
pub(in crate::audit) fn changes(host: &AuditHistories, of: &Registration, count: usize) {
    host.record(of, |history, _| {
        for index in 0..count {
            let path = format!("area-{}/note.md", index % 3);
            change(
                history,
                SystemTime::now(),
                &[&path],
                Some(Outcome::Complete),
                None,
            );
        }
        Ok(())
    })
    .unwrap();
}

pub(in crate::audit) fn limit(machine: &Machine, of: &Registration, days: Option<i64>) {
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let mut settings: AuditSettings = registry.audit(&of.name).unwrap();
        settings.max_age_days = days.map(|days| AuditMaxAge::new(days).unwrap());
        registry.set_audit(&of.name, settings);
        Ok(())
    })
    .unwrap();
}

/// Unregister `of` as a host does, and answer the archive it leaves.
pub(in crate::audit) fn archive(
    machine: &Machine,
    host: &AuditHistories,
    of: &Registration,
) -> HistoryId {
    let history = machine.named(of);
    norn_config::registry::mutate(&machine.dirs, |registry| {
        host.archive(registry, of, &|_| Vec::new()).unwrap();
        registry.remove(&of.name);
        Ok(())
    })
    .unwrap();
    host.release(&history);
    history
}

#[allow(clippy::result_large_err)] // The refusal is what many cases look at.
fn asked(
    host: &AuditHistories,
    vault: Option<&Registration>,
    params: &AuditParams,
) -> Result<AuditReport, ErrorEnvelope> {
    host.query(vault, params)
}

fn positions(report: &AuditReport) -> Vec<u64> {
    report.entries.iter().map(AuditEntry::position).collect()
}

/// Every entry `selection` selects, by pages of `limit`.
pub(in crate::audit) fn all_pages(
    host: &AuditHistories,
    vault: Option<&Registration>,
    selection: &AuditSelection,
    limit: u32,
) -> Vec<AuditEntry> {
    let mut params = AuditParams::new(selection.clone()).with_limit(limit);
    let mut all = Vec::new();
    loop {
        let page = host.query(vault, &params).unwrap();
        assert!(page.entries.len() <= limit as usize);
        assert!(!page.entries.is_empty() || page.next.is_none());
        all.extend(page.entries);
        match page.next {
            Some(next) => params.after = Some(next),
            None => return all,
        }
    }
}

fn refusal_in(refused: Result<AuditReport, ErrorEnvelope>) -> AuditReadRefusal {
    match refused.unwrap_err().detail() {
        ErrorDetail::AuditReadRefused { refused, .. } => refused.clone(),
        other => panic!("{other:?}"),
    }
}

fn record_of(entry: &AuditEntry) -> &AuditRecord {
    match entry {
        AuditEntry::Record(record) => record,
        other => panic!("{other:?}"),
    }
}

/// **A page ends where its limit says and the last one says that it is the
/// last**, also where it is full, where there is none, and at the smallest and
/// the largest limit.
#[test]
fn pages_meet_and_the_last_one_says_so() {
    let machine = Machine::new("read-pages");
    let notes = machine.register("notes");
    let host = machine.host();
    let page = |limit, after: Option<Cursor>| {
        let mut params = AuditParams::new(of(&notes)).with_limit(limit);
        params.after = after;
        asked(&host, Some(&notes), &params)
    };
    // No history yet, and none is made by asking.
    let nothing = page(5, None).unwrap();
    assert_eq!((nothing.history, nothing.entries.len()), (None, 0));
    assert_eq!(machine.on_disk(), 0);

    changes(&host, &notes, 10);
    let first = page(5, None).unwrap();
    assert_eq!(first.history, Some(machine.named(&notes)));
    assert_eq!(positions(&first), [10, 9, 8, 7, 6]);
    let second = page(5, first.next.clone()).unwrap();
    assert_eq!(positions(&second), [5, 4, 3, 2, 1]);
    assert_eq!(second.next, None, "a full last page has no next");
    for limit in [1, 3, 10, 1024] {
        let all = all_pages(&host, Some(&notes), &of(&notes), limit);
        let places: Vec<_> = all.iter().map(AuditEntry::position).collect();
        assert_eq!(places, (1..=10).rev().collect::<Vec<_>>(), "{limit} a page");
    }
    for refused in [0, 1025] {
        let error = page(refused, None).unwrap_err();
        assert_eq!(error.code(), &ReasonCode::RequestOutOfBound);
    }

    // Records added later do not move the page.
    changes(&host, &notes, 3);
    assert_eq!(page(5, first.next).unwrap(), second);
    // An empty selection is one empty page.
    let mut none = of(&notes);
    none.path = Some("nowhere".to_owned());
    let page = asked(&host, Some(&notes), &AuditParams::new(none)).unwrap();
    assert!(page.entries.is_empty() && page.next.is_none());
}

/// **A cursor continues the query it came from and no other**: neither other
/// filters nor another history, though the same query may be written another
/// way.
#[test]
fn a_cursor_belongs_to_its_query_and_its_history() {
    let machine = Machine::new("read-cursor");
    let [notes, work] = ["notes", "work"].map(|name| machine.register(name));
    let host = machine.host();
    for vault in [&notes, &work] {
        changes(&host, vault, 6);
    }
    let filtered = |outcomes: &[AuditOutcome]| {
        let mut selection = of(&notes);
        selection.outcomes = outcomes.to_vec();
        selection
    };
    let both = [AuditOutcome::Complete, AuditOutcome::Failed];
    let first = AuditParams::new(filtered(&both)).with_limit(2);
    let cursor = asked(&host, Some(&notes), &first).unwrap().next.unwrap();
    let again = [
        AuditOutcome::Failed,
        AuditOutcome::Complete,
        AuditOutcome::Failed,
    ];
    let same = AuditParams::new(filtered(&again)).with_after(cursor.clone());
    let went_on = asked(&host, Some(&notes), &same).unwrap();
    assert_eq!(positions(&went_on), [4, 3, 2, 1]);

    let mut timed = filtered(&both);
    timed.until = Some(AuditMoment::new("9999-01-01").unwrap());
    let mut of_work = of(&work);
    of_work.outcomes = both.to_vec();
    let new = machine.register("new");
    for (vault, selection) in [
        (&notes, of(&notes)),
        (&notes, filtered(&both[..1])),
        (&notes, timed),
        (&work, of_work),
        (&new, of(&new)),
    ] {
        let params = AuditParams::new(selection).with_after(cursor.clone());
        let refused = asked(&host, Some(vault), &params).unwrap_err();
        assert_eq!(refused.code(), &ReasonCode::RequestCursorNotTaken);
    }
    let documents = Cursor::new(
        Snapshot::new(machine.named(&notes).as_str(), 0, None, None),
        CursorKey::repair_document("a.md"),
    );
    let params = AuditParams::new(of(&notes)).with_after(documents);
    let refused = asked(&host, Some(&notes), &params).unwrap_err();
    assert_eq!(refused.code(), &ReasonCode::RequestCursorNotTaken);
}

/// **Between two pages a record may be settled, expire or be deleted**: a page
/// shows what stands when it is read, repeats nothing and leaves out nothing
/// that is still there.
#[test]
fn what_changes_between_two_pages_is_shown_as_it_stands() {
    let machine = Machine::new("read-between");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = SystemTime::now() - DAY * 5;
    let left = host
        .record(&notes, |history, _| {
            for _ in 0..3 {
                change(history, old, &["old.md"], Some(Outcome::Complete), None);
            }
            let left = change(history, old, &["left.md"], None, None);
            for _ in 0..3 {
                change(
                    history,
                    SystemTime::now(),
                    &["new.md"],
                    Some(Outcome::Complete),
                    None,
                );
            }
            Ok(left)
        })
        .unwrap();
    let first = AuditParams::new(of(&notes)).with_limit(2);
    let page = asked(&host, Some(&notes), &first).unwrap();
    assert_eq!(positions(&page), [7, 6]);
    let next = AuditParams::new(of(&notes)).with_after(page.next.unwrap());
    let rest = || asked(&host, Some(&notes), &next).unwrap();
    assert_eq!(positions(&rest()), [5, 4, 3, 2, 1]);
    assert_eq!(record_of(&rest().entries[1]).outcome, "pending");

    host.record(&notes, |history, _| {
        finish(history, &left, Outcome::Failed, 1);
        Ok(())
    })
    .unwrap();
    assert_eq!(record_of(&rest().entries[1]).outcome, "failed");
    // A limit hides at once what it leaves out, deleted or not.
    limit(&machine, &notes, Some(2));
    assert_eq!(positions(&rest()), [5]);
    limit(&machine, &notes, None);
    assert_eq!(positions(&rest()), [5, 4, 3, 2, 1]);
    host.record(&notes, |history, _| {
        history.expire(
            norn_store::audit::Governing::Registration(AuditMaxAge::new(2).ok()),
            SystemTime::now(),
            None,
            || (),
        )
    })
    .unwrap();
    assert_eq!(positions(&rest()), [5]);
}

/// **An archive is read by its ID alone, and by its own age limit.** A live
/// history is never read that way, a name used again never reaches the
/// archive, and one that is purged is none.
#[test]
fn an_archive_is_read_by_its_id_and_nothing_else() {
    let machine = Machine::new("read-archive");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = SystemTime::now() - DAY * 5;
    host.record(&notes, |history, _| {
        change(history, old, &["old.md"], Some(Outcome::Complete), None);
        change(
            history,
            SystemTime::now(),
            &["a.md"],
            Some(Outcome::Complete),
            None,
        );
        Ok(())
    })
    .unwrap();
    limit(&machine, &notes, Some(2));
    let live = AuditParams::new(AuditSelection::of_archive(machine.named(&notes)));
    let AuditReadRefusal::Live { vaults, .. } = refusal_in(asked(&host, None, &live)) else {
        panic!("a live history was read by its ID");
    };
    assert_eq!(vaults, std::slice::from_ref(&notes.name));
    let before = all_pages(&host, Some(&notes), &of(&notes), 10);

    let history = archive(&machine, &host, &notes);
    for host in [&host, &machine.host()] {
        let selection = AuditSelection::of_archive(history.clone());
        let read = all_pages(host, None, &selection, 10);
        assert_eq!(read, before, "the archive answers as the vault did");
        assert_eq!(read.len(), 1);
    }
    let again = machine.register("notes");
    let empty = asked(&host, Some(&again), &AuditParams::new(of(&again))).unwrap();
    assert_eq!((empty.history, empty.entries.len()), (None, 0));

    let archived = AuditParams::new(AuditSelection::of_archive(history.clone()));
    let unknown = AuditSelection::of_archive(HistoryId::from_bytes([9; 16]));
    let unknown = refusal_in(asked(&host, None, &AuditParams::new(unknown)));
    assert!(matches!(unknown, AuditReadRefusal::Unknown { .. }));
    History::mark_purged(&history_file(&machine.dirs, &history)).unwrap();
    let purged = refusal_in(asked(&host, None, &archived));
    assert_eq!(purged, AuditReadRefusal::unknown(history));
}

/// **A history answers while its vault's writes are refused**, where it can be
/// read at all, and a cause it cannot be read for is told with what to do.
#[test]
fn a_history_that_refuses_writes_still_answers() {
    let machine = Machine::new("read-refusing");
    let notes = machine.register("notes");
    changes(&machine.host(), &notes, 4);
    let directory = machine.dirs.history_dir(&machine.named(&notes));
    let params = AuditParams::new(of(&notes));
    let shows = |host: &AuditHistories| {
        let shown = asked(host, Some(&notes), &params).unwrap();
        assert_eq!(positions(&shown), [4, 3, 2, 1]);
    };
    // No handle opens before the registry's change is known to be on the disk.
    let host = machine.host();
    chmod(machine.dirs.config_dir(), 0o300);
    assert_eq!(record(&host, &notes), Err(AuditFault::Io));
    shows(&host);
    chmod(machine.dirs.config_dir(), 0o700);
    // Something else holds the history.
    let writer = norn_db::rusqlite::Connection::open(machine.file(&notes)).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(record(&host, &notes), Err(AuditFault::Busy));
    shows(&host);
    writer.execute_batch("ROLLBACK").unwrap();
    drop(writer);
    chmod(&directory, 0o755);
    let refused = asked(&host, Some(&notes), &params).unwrap_err();
    assert!(
        refused.message().contains("mode 0700"),
        "{}",
        refused.message()
    );
    let AuditReadRefusal::Unreadable { vault, cause, .. } = refusal_in(Err(refused)) else {
        panic!("another refusal");
    };
    assert_eq!(
        (vault, cause),
        (Some(notes.name.clone()), AuditFault::NotPermitted)
    );
    chmod(&directory, 0o700);
    record(&host, &notes).unwrap();
    assert_eq!(
        asked(&host, Some(&notes), &params).unwrap().entries.len(),
        5
    );
}

/// **A look at an archive remembers nothing against it**, and damage a write
/// would meet is refused to a reader too, from then on, for a vault's history.
#[test]
fn only_a_vaults_history_is_remembered_as_damaged() {
    let machine = Machine::new("read-damage");
    let [notes, work] = ["notes", "work"].map(|name| machine.register(name));
    let host = machine.host();
    for vault in [&notes, &work] {
        changes(&host, vault, 300);
    }
    let history = archive(&machine, &host, &work);
    let file = history_file(&machine.dirs, &history);
    let backup = Scratch::new("norn-host-audit-read-backup");
    copy_directory(file.parent().unwrap(), &backup.join("copy"));
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[4096..].fill(0xa5);
    std::fs::write(&file, bytes).unwrap();
    let archived = AuditParams::new(AuditSelection::of_archive(history)).with_limit(1024);
    let refused = refusal_in(asked(&host, None, &archived));
    assert!(matches!(
        refused,
        AuditReadRefusal::Unreadable {
            cause: AuditFault::Damaged,
            vault: None,
            ..
        }
    ));
    assert_eq!(History::remembered_refusal(&file), Ok(None));
    std::fs::copy(backup.join("copy").join("history.sqlite3"), &file).unwrap();
    assert_eq!(asked(&host, None, &archived).unwrap().entries.len(), 300);

    // The vault's own directory goes while the host runs.
    std::fs::remove_dir_all(machine.dirs.history_dir(&machine.named(&notes))).unwrap();
    let params = AuditParams::new(of(&notes));
    for host in [&host, &machine.host()] {
        let refused = refusal_in(asked(host, Some(&notes), &params));
        assert!(matches!(
            refused,
            AuditReadRefusal::Unreadable {
                cause: AuditFault::Lost,
                ..
            }
        ));
        assert_eq!(record(host, &notes), Err(AuditFault::Lost));
    }
}

/// **The list, a query and an export agree on which archive may be read**: one
/// found damaged before is read once its sound backup is back, one that is
/// still damaged is not, and one that lost every file is lost and not unknown.
#[test]
fn an_archive_is_read_on_the_terms_of_the_list() {
    let machine = Machine::new("read-remembered");
    let notes = machine.register("notes");
    let host = machine.host();
    changes(&host, &notes, 300);
    let history = archive(&machine, &host, &notes);
    let file = history_file(&machine.dirs, &history);
    let selection = AuditSelection::of_archive(history.clone());
    let answers = |host: &AuditHistories| {
        let cause = |error: ErrorEnvelope| match refusal_in(Err(error)) {
            AuditReadRefusal::Unreadable { cause, .. } => cause,
            other => panic!("{other:?}"),
        };
        let mut listed = host.archives(&AuditArchivesParams::new()).unwrap().archives;
        let listed = match listed.remove(0).contents {
            ArchiveContents::Readable { records, .. } => Ok(records),
            ArchiveContents::Unreadable { cause, .. } => Err(cause),
            other => panic!("{other:?}"),
        };
        let params = AuditParams::new(selection.clone()).with_limit(1024);
        let queried = asked(host, None, &params)
            .map(|report| report.entries.len() as u64)
            .map_err(cause);
        let exported = host
            .export(None, &AuditExportParams::Begin(selection.clone()))
            .map(|report| report.entries)
            .map_err(cause);
        assert_eq!((&queried, &exported), (&listed, &listed));
        listed
    };
    assert_eq!(answers(&host), Ok(300));
    let sound = std::fs::read(&file).unwrap();
    History::remember_refusal(&file, LastingCause::Damaged, "met").unwrap();
    for host in [&host, &machine.host()] {
        assert_eq!(answers(host), Ok(300), "its files are whole");
        let mut bytes = sound.clone();
        bytes[4096..].fill(0xa5);
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(answers(host), Err(AuditFault::Damaged));
        std::fs::write(&file, &sound).unwrap();
        assert_eq!(answers(host), Ok(300), "its backup is back");
    }
    assert!(History::remembered_refusal(&file).unwrap().is_some());
    History::forget_refusal(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(answers(&machine.host()), Err(AuditFault::Lost));
}

/// **A list carries no text and says where some is held.** Naming the record
/// gives it, whole where it is short and cut where it is long.
#[test]
fn text_is_answered_for_a_named_record_alone() {
    const PRIVATE: &str = "zanzibar-body";
    let machine = Machine::new("read-text");
    let notes = machine.register("notes");
    let host = machine.host();
    let long = PRIVATE.repeat(10_000);
    let (short, long_one, plain) = host
        .record(&notes, |history, _| {
            let at = SystemTime::now();
            let done = Some(Outcome::Complete);
            Ok((
                change(history, at, &["a.md"], done, Some(PRIVATE)),
                change(history, at, &["b.md"], done, Some(&long)),
                change(history, at, &["c.md"], done, None),
            ))
        })
        .unwrap();
    let list = asked(&host, Some(&notes), &AuditParams::new(of(&notes))).unwrap();
    let told = serde_json::to_string(&list).unwrap();
    assert!(
        !told.contains(PRIVATE) && !told.contains("before\""),
        "{told}"
    );
    let holds: Vec<_> = list
        .entries
        .iter()
        .map(|entry| record_of(entry).holds_text)
        .collect();
    assert_eq!(holds, [false, true, true]);
    let named = |id: &RecordId| {
        let mut selection = of(&notes);
        selection.record = Some(id.clone());
        let page = asked(&host, Some(&notes), &AuditParams::new(selection)).unwrap();
        assert_eq!(page.entries.len(), 1);
        record_of(&page.entries[0]).targets[0].clone()
    };
    let text = named(&short);
    assert_eq!(text.before.unwrap().text, "before");
    assert_eq!(text.after.unwrap().text, PRIVATE);
    let cut = named(&long_one).after.unwrap();
    assert_eq!(cut.text.len(), norn_store::BODY_ROW_CEILING);
    assert_eq!(cut.byte_length, long.len() as u64);
    assert_eq!(named(&plain).after, None);
}

/// **A day and a time without an offset are read where the host runs**, and
/// both ends of a range are part of it.
#[test]
fn a_range_includes_both_its_ends() {
    let machine = Machine::new("read-range");
    let notes = machine.register("notes");
    let host = machine.host();
    let noon = SystemTime::UNIX_EPOCH + Duration::from_millis(1_797_854_400_000);
    host.record(&notes, |history, _| {
        for offset in [0, 1, 2] {
            let at = noon + Duration::from_millis(offset);
            change(history, at, &["a.md"], Some(Outcome::Complete), None);
        }
        history.mark(noon + DAY, &GAP)?;
        Ok(())
    })
    .unwrap();
    let range = |since: &str, until: &str| {
        let mut selection = of(&notes);
        selection.path = Some("a.md".to_owned());
        selection.since = Some(AuditMoment::new(since).unwrap());
        selection.until = Some(AuditMoment::new(until).unwrap());
        positions(&asked(&host, Some(&notes), &AuditParams::new(selection)).unwrap())
    };
    assert_eq!(range("2026-12-21T12:00Z", "2026-12-21T12:00Z"), [1]);
    assert_eq!(
        range("2026-12-21T12:00:00.001Z", "2026-12-21T12:00:00.002Z"),
        [3, 2]
    );
    // The mark is in the range, whatever the path.
    assert_eq!(range("2026-12-21T12:00:00.002Z", "2026-12-23"), [4, 3]);
    assert_eq!(range("2026-12-20", "2026-12-23"), [4, 3, 2, 1]);
    assert_eq!(range("2026-12-23", "2026-12-20"), Vec::<u64>::new());
}

pub(in crate::audit) const GAP: Mark = Mark::Recovery {
    cause: None,
    log_missing: false,
    unsaved: Vec::new(),
};

/// **No write waits for a look that runs**, on a history that was open and on
/// one that was not, and a look that opened the handle closes it.
#[test]
fn a_write_goes_on_beside_a_look() {
    for open in [true, false] {
        let machine = Machine::new("read-beside");
        let notes = machine.register("notes");
        let host = machine.host();
        changes(&host, &notes, 3);
        let history = machine.named(&notes);
        if !open {
            lock(&host.slot(&history)).close();
        }
        let readable = Readable {
            history: history.clone(),
            vault: Some(notes.name.clone()),
            limit: None,
        };
        let seen = host.read_once(&readable, |reader| {
            let began = std::time::Instant::now();
            std::thread::scope(|scope| {
                scope
                    .spawn(|| record(&host, &notes).unwrap())
                    .join()
                    .unwrap();
            });
            assert!(began.elapsed() < Duration::from_secs(2), "the write waited");
            reader.last_position()
        });
        assert_eq!(seen, Ok(3), "a look is one moment");
        assert_eq!(lock(&host.slot(&history)).open.is_some(), open);
        // What was written beside it is there, and the next one too.
        record(&host, &notes).unwrap();
        assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 10).len(), 5);
        drop(host);
        assert!(History::check(&machine.file(&notes), &history, false).is_ok());
    }
}

/// **No write waits for two looks that overlap either**: the one that opened
/// the handle ends first and closes nothing under the other.
#[test]
fn a_write_goes_on_beside_two_overlapping_looks() {
    let machine = Machine::new("read-overlap");
    let notes = machine.register("notes");
    let host = machine.host();
    changes(&host, &notes, 3);
    let history = machine.named(&notes);
    lock(&host.slot(&history)).close();
    let readable = Readable {
        history: history.clone(),
        vault: Some(notes.name.clone()),
        limit: None,
    };
    let (joined, second_reads) = std::sync::mpsc::channel();
    let (end, second_ends) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let (mut second, mut second_ends) = (None, Some(second_ends));
        let mut began = std::time::Instant::now();
        host.read_once(&readable, |_| {
            let (host, readable, joined) = (&host, &readable, joined.clone());
            let ends = second_ends.take().unwrap();
            second = Some(scope.spawn(move || {
                host.read_once(readable, |reader| {
                    joined.send(()).unwrap();
                    let _ = ends.recv_timeout(Duration::from_secs(5));
                    reader.last_position()
                })
            }));
            second_reads.recv_timeout(Duration::from_secs(20)).unwrap();
            began = std::time::Instant::now();
            Ok(())
        })
        .unwrap();
        record(&host, &notes).unwrap();
        assert!(began.elapsed() < Duration::from_secs(2), "one waited");
        let _ = end.send(());
        assert_eq!(second.unwrap().join().unwrap(), Ok(3));
    });
    assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 10).len(), 4);
}

/// Whether `running` ends while its caller holds what it could wait for.
fn ends_soon<T>(running: &std::thread::ScopedJoinHandle<'_, T>) -> bool {
    let began = std::time::Instant::now();
    while !running.is_finished() && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    running.is_finished()
}

/// **The registry file is never held for a look at an archive**, by a batch of
/// its expiry or by a purge of it: other vaults' first writes need the file.
/// Both are done once the look has ended.
#[test]
fn a_look_at_an_archive_holds_up_no_other_vault() {
    let machine = Machine::new("read-registry");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = SystemTime::now() - DAY * 5;
    host.record(&notes, |history, _| {
        for _ in 0..3 {
            change(history, old, &["a.md"], Some(Outcome::Complete), None);
        }
        Ok(())
    })
    .unwrap();
    limit(&machine, &notes, Some(2));
    let history = archive(&machine, &host, &notes);
    let file = history_file(&machine.dirs, &history);
    let readable = Readable {
        history: history.clone(),
        vault: None,
        limit: None,
    };
    let free = || {
        let began = std::time::Instant::now();
        norn_config::registry::mutate(&machine.dirs, |_| Ok(())).unwrap();
        assert!(began.elapsed() < Duration::from_secs(2), "the file is held");
    };
    // The pass has found the archive, so its next step is a batch.
    host.expire_step();
    host.expire_step();
    let unread = AuditPurgeParams::new(history.clone(), None);
    let proposed = host.purge(&unread, &mut |_| panic!("a preview took the registrations"));
    let approval = approval_of(&proposed.unwrap_err());
    let alone = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (host, history, alone) = (&host, &history, &alone);
        let purge = host
            .read_once(&readable, |reader| {
                let step = scope.spawn(|| host.expire_step());
                assert!(ends_soon(&step), "a batch waited for the look");
                free();
                let approved = AuditPurgeParams::new(history.clone(), Some(approval.clone()));
                let mark = scope.spawn({
                    let approved = approved.clone();
                    move || matches!(host.mark_unless_read(&approved), Ok(None))
                });
                assert!(ends_soon(&mark), "an approval waited for the look");
                assert!(mark.join().unwrap(), "it went on under the look");
                let purge = scope.spawn(move || {
                    let alone = &mut |take| alone.store(take, Ordering::SeqCst);
                    host.purge(&approved, alone)
                });
                std::thread::sleep(Duration::from_millis(100));
                assert!(!purge.is_finished(), "the purge went on under the look");
                assert!(!alone.load(Ordering::SeqCst), "it holds the registrations");
                free();
                reader.last_position()?;
                Ok(purge)
            })
            .unwrap();
        purge.join().unwrap().unwrap();
    });
    assert!(alone.into_inner(), "it was deleted beside other changes");
    assert!(!file.exists());
}

/// **A look that has begun to read an archive ends before a purge marks it**,
/// and one that comes after the mark is refused before it reads.
#[test]
fn a_purge_cuts_off_no_look_that_has_begun() {
    let machine = Machine::new("read-purge-window");
    for index in 0..12 {
        let notes = machine.register(&format!("notes-{index}"));
        let host = machine.host();
        changes(&host, &notes, 1);
        let history = archive(&machine, &host, &notes);
        let readable = Readable {
            history: history.clone(),
            vault: None,
            limit: None,
        };
        let refused = host.purge(&AuditPurgeParams::new(history.clone(), None), &mut |_| ());
        let approved = AuditPurgeParams::new(history, Some(approval_of(&refused.unwrap_err())));
        let purged = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let looks = scope.spawn(|| {
                while !purged.load(Ordering::SeqCst) {
                    let mut begun = false;
                    let looked = host.read_once(&readable, |reader| {
                        begun = true;
                        reader.last_position()
                    });
                    assert!(!begun || looked.is_ok(), "cut off: {looked:?}");
                    // The purge waits for one look and not for all of them.
                    std::thread::sleep(Duration::from_micros(300));
                }
            });
            let answer = host.purge(&approved, &mut |_| ());
            purged.store(true, Ordering::SeqCst);
            looks.join().unwrap();
            answer.unwrap();
        });
    }
}

/// The token of a purge that was refused for want of one.
fn approval_of(refused: &ErrorEnvelope) -> String {
    match refused.detail() {
        ErrorDetail::AuditPurgeRefused {
            refused: AuditPurgeRefusal::Unapproved { approval, .. },
            ..
        } => approval.clone(),
        other => panic!("{other:?}"),
    }
}

/// **A batch that met a look is done later**, with nothing lost of it.
#[test]
fn a_batch_that_met_a_look_is_done_later() {
    let machine = Machine::new("read-batch-later");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = SystemTime::now() - DAY * 5;
    host.record(&notes, |history, _| {
        for at in [old, old, SystemTime::now()] {
            change(history, at, &["a.md"], Some(Outcome::Complete), None);
        }
        Ok(())
    })
    .unwrap();
    limit(&machine, &notes, Some(2));
    let history = archive(&machine, &host, &notes);
    let count = || {
        let file = history_file(&machine.dirs, &history);
        History::read_at_rest(&file, &history, |reader| {
            reader.count(&Selected::default(), AgeCutoff::NOTHING_PASSES, Span::ALL)
        })
    };
    host.expire_step();
    host.expire_step();
    let readable = Readable {
        history: history.clone(),
        vault: None,
        limit: None,
    };
    std::thread::scope(|scope| {
        host.read_once(&readable, |_| {
            let step = scope.spawn(|| host.expire_step());
            assert!(ends_soon(&step), "a batch waited for the look");
            Ok(())
        })
        .unwrap();
    });
    assert_eq!(count(), Ok(3), "the batch ran under the look");
    for _ in 0..5 {
        host.expire_step();
    }
    assert_eq!(count(), Ok(1));
}

/// **A list shows a bounded part of the folders a record made and removed**,
/// and the record shows all of them where it is named, as an export does.
#[test]
fn a_list_bounds_the_folders_of_a_record() {
    let machine = Machine::new("read-folders");
    let notes = machine.register("notes");
    let host = machine.host();
    let folders =
        |what: &str| -> Vec<String> { (0..45).map(|index| format!("{what}/{index:02}")).collect() };
    let (made, removed) = (folders("made"), folders("removed"));
    let paths = |of: &[String]| -> Vec<FolderPath> {
        of.iter()
            .map(|path| FolderPath::new(path.as_str()).unwrap())
            .collect()
    };
    let mut id = None;
    host.record(&notes, |history, _| {
        let begun = change(history, SystemTime::now(), &["a.md"], None, None);
        let ending = Ending {
            ended: SystemTime::now(),
            outcome: Outcome::Complete,
            cause: None,
            results: &[TargetResult::Wrote],
            folders_made: &paths(&made),
            folders_removed: &paths(&removed),
        };
        history.finish(&begun, &ending).unwrap();
        id = Some(begun);
        Ok(())
    })
    .unwrap();
    let listed = all_pages(&host, Some(&notes), &of(&notes), 10);
    let listed = record_of(&listed[0]);
    assert_eq!(listed.folders_made, made[..20]);
    assert_eq!(listed.folders_removed, removed[..20]);
    let mut selection = of(&notes);
    selection.record = id;
    let named = all_pages(&host, Some(&notes), &selection, 10);
    let named = record_of(&named[0]);
    assert_eq!(named.folders_made, made);
    assert_eq!(named.folders_removed, removed);
    let begin = norn_wire::AuditExportParams::Begin(of(&notes));
    let export = host.export(Some(&notes), &begin).unwrap();
    let whole = serde_json::to_string(&export).unwrap();
    assert!(whole.contains("made/44") && whole.contains("removed/44"));
}

/// **A look leaves this process every lock it holds on an open history.** The
/// system drops them all when any descriptor of a file closes, and another
/// process could then fold the log in, or delete it, under the writer.
#[cfg(target_os = "linux")]
#[test]
fn a_look_keeps_the_locks_of_the_open_handle() {
    use std::os::unix::fs::MetadataExt;

    let machine = Machine::new("read-locks");
    let notes = machine.register("notes");
    let host = machine.host();
    changes(&host, &notes, 3);
    let file = machine.file(&notes);
    let files = ["", "-shm"].map(|suffix| {
        let name = format!("history.sqlite3{suffix}");
        let found = std::fs::metadata(file.with_file_name(name)).unwrap();
        format!(":{}", found.ino())
    });
    let listed = || -> Vec<String> {
        std::fs::read_to_string("/proc/locks")
            .unwrap()
            .lines()
            .filter(|line| {
                let mut words = line.split_whitespace();
                words.any(|word| files.iter().any(|file| word.ends_with(file.as_str())))
            })
            .map(|line| line.split_once(' ').unwrap().1.to_owned())
            .collect()
    };
    // The system lists the locks of every process a part at a time, so one
    // that changes meanwhile can show another twice or not at all.
    let held = || loop {
        let [once, again] = [(); 2].map(|()| listed());
        if once == again {
            break once;
        }
    };
    let before = held();
    assert!(!before.is_empty(), "the open history holds no lock");
    assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 2).len(), 3);
    assert_eq!(held(), before, "a query took a lock away");
    let begin = norn_wire::AuditExportParams::Begin(of(&notes));
    host.export(Some(&notes), &begin).unwrap();
    assert_eq!(held(), before, "an export took a lock away");
}

/// **A recovery is not disturbed by a look**: none opens or closes a handle
/// beside it, and the history still answers.
#[test]
fn a_look_leaves_the_handles_alone_while_a_recovery_runs() {
    let machine = Machine::new("read-recovery");
    let notes = machine.register("notes");
    let host = machine.host();
    changes(&host, &notes, 2);
    let history = machine.named(&notes);
    for open in [true, false] {
        let turn = host.turns.recovery(&notes.name).unwrap();
        if !open {
            lock(&host.slot(&history)).close();
        }
        assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 10).len(), 2);
        assert_eq!(lock(&host.slot(&history)).open.is_some(), open);
        drop(turn);
    }
}

/// **Commits to a log that was taken from its name are not lost to a look**:
/// the handle closes only once the look has ended, and folds them in.
#[test]
fn a_deleted_log_is_folded_in_after_the_looks_beside_it() {
    let machine = Machine::new("read-deleted-log");
    let notes = machine.register("notes");
    let host = machine.host();
    changes(&host, &notes, 3);
    let file = machine.file(&notes);
    let readable = Readable {
        history: machine.named(&notes),
        vault: Some(notes.name.clone()),
        limit: None,
    };
    std::thread::scope(|scope| {
        let write = host
            .read_once(&readable, |reader| {
                let log = file.with_file_name("history.sqlite3-wal");
                std::fs::remove_file(log).unwrap();
                let write = scope.spawn(|| record(&host, &notes));
                std::thread::sleep(Duration::from_millis(100));
                assert!(!write.is_finished(), "the handle closed under a look");
                reader.last_position()?;
                Ok(write)
            })
            .unwrap();
        write.join().unwrap().unwrap();
    });
    assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 10).len(), 4);
}

/// **A query of an archive beside the deletion of its old records answers
/// whole pages of what is kept**, never damage and never a changed row.
#[test]
fn an_archive_is_queried_beside_its_expiry() {
    let machine = Machine::new("read-expiring");
    let notes = machine.register("notes");
    let host = machine.host();
    let old = SystemTime::now() - DAY * 5;
    host.record(&notes, |history, _| {
        for index in 0..4_000 {
            let at = if index % 10 == 0 {
                SystemTime::now()
            } else {
                old
            };
            let path = format!("area-{}/{}.md", index % 7, "x".repeat(200));
            change(history, at, &[&path], Some(Outcome::Complete), None);
        }
        Ok(())
    })
    .unwrap();
    limit(&machine, &notes, Some(2));
    let history = archive(&machine, &host, &notes);
    let selection = AuditSelection::of_archive(history.clone());
    let kept = all_pages(&host, None, &selection, 1024);
    assert_eq!(kept.len(), 400);
    let rows = || {
        History::read_at_rest(&history_file(&machine.dirs, &history), &history, |reader| {
            reader.count(&Selected::default(), AgeCutoff::NOTHING_PASSES, Span::ALL)
        })
    };
    std::thread::scope(|scope| {
        let expiry = scope.spawn(|| {
            // A step that meets a look comes back later, and a pass that has
            // ended leaves the next one far off.
            let began = std::time::Instant::now();
            while host.expiry_due() < std::time::Instant::now() + Duration::from_secs(60) {
                assert!(began.elapsed() < Duration::from_secs(60), "no batch ran");
                host.expire_step();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let mut looks = 0;
        while !expiry.is_finished() || looks < 5 {
            assert!(all_pages(&host, None, &selection, 100) == kept);
            looks += 1;
        }
    });
    assert_eq!(rows(), Ok(400), "nothing was deleted beside the queries");
    assert_eq!(
        History::remembered_refusal(&history_file(&machine.dirs, &history)),
        Ok(None)
    );
}

/// The detail level changes nothing about a record that stores none.
#[test]
fn a_pending_record_is_shown_as_pending() {
    let machine = Machine::new("read-pending");
    let notes = machine.register("notes");
    let host = machine.host();
    let id = host.record(&notes, |history, _| begin(history)).unwrap();
    let page = asked(&host, Some(&notes), &AuditParams::new(of(&notes))).unwrap();
    let shown = record_of(&page.entries[0]);
    assert_eq!((&shown.id, shown.outcome.as_str()), (&id, "pending"));
    assert_eq!((shown.ended, shown.detail), (None, AuditDetail::Metadata));
}

/// Break the second record of the history at `file` in a way that only reading
/// it finds. No handle may hold the history.
fn break_a_target(file: &std::path::Path) {
    let connection = norn_db::rusqlite::Connection::open(file).unwrap();
    let sql = "UPDATE targets SET fields = '[' WHERE position = 2";
    assert_eq!(connection.execute(sql, []).unwrap(), 1);
}

/// **Damage that a query or an export meets refuses the next write**, in this
/// host and in a later one, until a backup is put back and recovered.
#[test]
fn damage_a_look_meets_refuses_later_writes() {
    type Look = fn(&AuditHistories, &Registration, &RecordId);
    let looks: [Look; 4] = [
        |host, notes, _| {
            host.query(Some(notes), &AuditParams::new(of(notes)))
                .unwrap_err();
        },
        |host, notes, id| {
            let mut named = of(notes);
            named.record = Some(id.clone());
            host.query(Some(notes), &AuditParams::new(named))
                .unwrap_err();
        },
        |host, notes, _| {
            let mut broken = of(notes);
            broken.path = Some("b.md".to_owned());
            host.export(Some(notes), &AuditExportParams::Begin(broken))
                .unwrap_err();
        },
        |host, notes, _| {
            // The first part is sound, and the second is not.
            let mut first = of(notes);
            first.path = Some("a.md".to_owned());
            let begun = host.export(Some(notes), &AuditExportParams::Begin(first));
            let mut place = begun.unwrap().next.unwrap();
            place.path = None;
            host.export(None, &AuditExportParams::Resume(place))
                .unwrap_err();
        },
    ];
    for (index, look) in looks.into_iter().enumerate() {
        let machine = Machine::new("read-damage");
        let notes = machine.register("notes");
        let long = "x".repeat(1024 * 1024);
        let id = machine
            .host()
            .record(&notes, |history, _| {
                let now = SystemTime::now();
                let done = Some(Outcome::Complete);
                change(history, now, &["a.md"], done, Some(&long));
                let broken = change(history, now, &["b.md"], done, None);
                change(history, now, &["a.md"], done, None);
                Ok(broken)
            })
            .unwrap();
        let file = machine.file(&notes);
        let good = std::fs::read(&file).unwrap();
        break_a_target(&file);
        let host = machine.host();
        look(&host, &notes, &id);
        let marked = file.parent().unwrap().with_extension("damaged");
        assert!(marked.exists(), "look {index} remembered nothing");
        for host in [&host, &machine.host()] {
            assert_eq!(record(host, &notes), Err(AuditFault::Damaged), "{index}");
        }
        std::fs::write(&file, good).unwrap();
        host.recover(&notes, &|_| Vec::new(), || Ok(())).unwrap();
        assert!(!marked.exists());
        record(&host, &notes).unwrap();
        assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 10).len(), 5);
    }
}

/// **Only a look that reads what is in the files remembers damage**: none of
/// an archive, and none that a recovery came beside, which decides itself.
#[test]
fn a_look_beside_a_recovery_or_at_an_archive_remembers_nothing() {
    let machine = Machine::new("read-no-memory");
    let notes = machine.register("notes");
    let host = machine.host();
    changes(&host, &notes, 1);
    let history = machine.named(&notes);
    let marked = machine
        .file(&notes)
        .parent()
        .unwrap()
        .with_extension("damaged");
    let damage = || DurableRefusal::Damaged {
        detail: "met by a test".to_owned(),
    };
    let mut readable = Readable {
        history: history.clone(),
        vault: Some(notes.name.clone()),
        limit: None,
    };
    let mut turn = None;
    let met = host.read_once(&readable, |_| {
        turn = Some(host.turns.recovery(&notes.name).unwrap());
        Err::<(), _>(damage())
    });
    assert_eq!((met, marked.exists()), (Err(damage()), false));
    drop(turn);
    // One that has begun and ended since.
    let met = host.read_once(&readable, |_| {
        lock(&host.slot(&history)).recoveries += 1;
        Err::<(), _>(damage())
    });
    assert_eq!((met, marked.exists()), (Err(damage()), false));
    archive(&machine, &host, &notes);
    readable.vault = None;
    let met = host.read_once(&readable, |_| Err::<(), _>(damage()));
    assert_eq!((met, marked.exists()), (Err(damage()), false));
}

/// **An archive put back from a backup without its shared-memory file is
/// read**, by the list, a query, an export and the installation check alike,
/// and its files stay as they are. What was remembered against it, or not,
/// makes no difference. A vault's own is left for the open that writes.
#[test]
fn an_archive_is_read_without_its_shared_memory_file() {
    for remembered in [false, true] {
        let machine = Machine::new("read-no-shm");
        let notes = machine.register("notes");
        let host = machine.host();
        changes(&host, &notes, 3);
        let directory = machine.file(&notes).parent().unwrap().to_owned();
        let backup = machine.scratch.join("backup");
        copy_directory(&directory, &backup);
        std::fs::remove_file(backup.join("history.sqlite3-shm")).unwrap();
        assert!(
            std::fs::metadata(backup.join("history.sqlite3-wal"))
                .unwrap()
                .len()
                > 0
        );
        let history = archive(&machine, &host, &notes);
        std::fs::remove_dir_all(&directory).unwrap();
        copy_directory(&backup, &directory);
        if remembered {
            let file = history_file(&machine.dirs, &history);
            History::remember_refusal(&file, LastingCause::Damaged, "found earlier").unwrap();
        }
        let bytes = || -> BTreeMap<String, Vec<u8>> {
            std::fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap())
                .map(|entry| {
                    let name = entry.file_name().into_string().unwrap();
                    (name, std::fs::read(entry.path()).unwrap())
                })
                .collect()
        };
        let stood = bytes();
        let host = machine.host();
        assert_eq!(
            super::super::judge_archive(&machine.dirs, &history),
            Ok(norn_store::audit::DurableStanding::Current)
        );
        let listed = host.archives(&AuditArchivesParams::new()).unwrap();
        assert!(
            matches!(
                &listed.archives[0].contents,
                ArchiveContents::Readable { records: 3, .. }
            ),
            "{listed:?}"
        );
        let selection = AuditSelection::of_archive(history.clone());
        assert_eq!(all_pages(&host, None, &selection, 10).len(), 3);
        let exported = host.export(None, &AuditExportParams::Begin(selection));
        assert_eq!(exported.unwrap().entries, 3);
        assert!(bytes() == stood, "a look changed the archive's files");
        if !remembered {
            // The same files under a vault's name are for a write to open.
            let judged = super::super::judge_at_rest(&machine.dirs, &history);
            assert!(matches!(judged, Err(DurableRefusal::Environment { .. })));
        }
    }
}

/// **The last of the looks that overlap closes the handle the first opened**,
/// since a vault that is not in use never rests. A change's handle stays.
#[test]
fn the_last_look_closes_the_handle() {
    let machine = Machine::new("reading-last-look");
    let notes = machine.register("notes");
    changes(&machine.host(), &notes, 3);
    let host = machine.host();
    let history = machine.named(&notes);
    let readable = || Readable {
        history: history.clone(),
        vault: Some(notes.name.clone()),
        limit: None,
    };
    let is_open = || lock(&host.slot(&history)).open.is_some();
    let (joined, ended) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // Begins while the first reads, and ends after it.
            joined.wait();
            host.read_once(&readable(), |_| {
                joined.wait();
                ended.wait();
                Ok(())
            })
            .unwrap();
        });
        host.read_once(&readable(), |_| {
            joined.wait();
            joined.wait();
            Ok(())
        })
        .unwrap();
        assert!(is_open(), "the other still reads beside it");
        ended.wait();
    });
    assert!(!is_open());
    changes(&host, &notes, 1);
    host.read_once(&readable(), |_| Ok(())).unwrap();
    assert!(is_open());
    host.rest(&notes.name);
    assert!(!is_open());
}
