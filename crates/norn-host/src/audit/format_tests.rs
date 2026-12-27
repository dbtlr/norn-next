//! A history of the first format, once this build writes the second: what
//! tells of it leaves it as it stands, and what needs its records migrates it
//! without loss (`docs/audit.md`, "Format").
#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories.

use std::collections::BTreeMap;
use std::time::Duration;

use norn_store::audit::DurableStanding::{Current, Older};
use norn_wire::{
    ArchiveContents, AuditArchivesParams, AuditEntry, AuditMaxAge, AuditParams, AuditPurgeParams,
    AuditPurgeRefusal, AuditReadRefusal, AuditSelection, ErrorDetail,
    VaultRecoverAuditReport as Report,
};

use super::expiry::tests::pass;
use super::export::tests::whole;
use super::reading::tests::{all_pages, changes, of};

use super::recovery::tests::{cause_of, recover};
use super::tests::{Machine, record};
use super::*;

const FORMAT_1: Result<DurableStanding, DurableRefusal> = Ok(Older { found: 1 });

/// How long before now each record of an archive started, oldest first.
const DAYS: [i64; 5] = [9, 8, 7, 1, 0];

/// Put a history of format 1 on `machine`, as the build that wrote that format
/// left it, with an age limit of three days where it is an archive.
fn of_format_1(machine: &Machine, limit: Option<i64>) -> HistoryId {
    let id = mint_history_id().unwrap();
    let now = norn_store::audit::milliseconds(SystemTime::now());
    let started = DAYS.map(|days| now - days * 86_400_000);
    norn_store::induced_failure::write_an_audit_history_of_format_1(
        &history_file(&machine.dirs, &id),
        &id,
        (
            &VaultName::new("gone").unwrap(),
            &norn_wire::VaultRoot::new("/srv/gone").unwrap(),
        ),
        limit.map(|days| AuditMaxAge::new(days).unwrap()),
        &started,
    )
    .unwrap();
    id
}

/// Every file in the directory of `history`.
fn bytes(machine: &Machine, history: &HistoryId) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(machine.dirs.history_dir(history))
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            (name, std::fs::read(entry.path()).unwrap())
        })
        .collect()
}

/// The path of each record's one target.
fn paths(entries: &[AuditEntry]) -> Vec<String> {
    let targets = entries.iter().filter_map(|entry| match entry {
        AuditEntry::Record(record) => Some(record.targets[0].path.to_string()),
        _ => None,
    });
    targets.collect()
}

#[allow(clippy::result_large_err)] // The refusal is what the cases look at.
fn purge(
    host: &AuditHistories,
    history: &HistoryId,
    approve: Option<String>,
) -> Result<(), AuditPurgeRefusal> {
    let params = AuditPurgeParams::new(history.clone(), approve);
    match host.purge(&params, &mut |_| ()) {
        Ok(_) => Ok(()),
        Err(refused) => match refused.detail() {
            ErrorDetail::AuditPurgeRefused { refused, .. } => Err(refused.clone()),
            other => panic!("{other:?}"),
        },
    }
}

fn token(host: &AuditHistories, history: &HistoryId) -> String {
    match purge(host, history, None) {
        Err(AuditPurgeRefusal::Unapproved { approval, .. }) => approval,
        other => panic!("{other:?}"),
    }
}

/// **The list, a purge's proposal and the check's judgment read an archive of
/// format 1 as it stands**, with its time range, its number of records and its
/// limit, and change none of its files. So it is where damage was remembered
/// and a backup put back since.
#[test]
fn an_older_archive_is_told_of_as_it_stands() {
    let machine = Machine::new("format-list");
    let (limited, forever) = (of_format_1(&machine, Some(3)), of_format_1(&machine, None));
    History::remember_refusal(
        &history_file(&machine.dirs, &forever),
        norn_store::audit::LastingCause::Damaged,
        "met",
    )
    .unwrap();
    let stood = [&limited, &forever].map(|history| bytes(&machine, history));
    let host = machine.host();
    let listed = host.archives(&AuditArchivesParams::new()).unwrap().archives;
    assert_eq!(listed.len(), 2);
    for archive in listed {
        let ArchiveContents::Readable {
            vault,
            records,
            oldest_unix_ms: Some(first),
            newest_unix_ms: Some(last),
            max_age_days,
            ..
        } = &archive.contents
        else {
            panic!("{archive:?}");
        };
        let days = (last - first) / 86_400_000;
        assert_eq!(vault.as_str(), "gone");
        match archive.history == limited {
            // The limit leaves out the old ones at once, deleted or not.
            true => assert_eq!((*records, days, max_age_days.unwrap().days()), (2, 1, 3)),
            false => assert_eq!((*records, days, *max_age_days), (5, 9, None)),
        }
    }
    for history in [&limited, &forever] {
        token(&host, history);
        assert_eq!(judge_archive(&machine.dirs, history), FORMAT_1);
    }
    assert!([&limited, &forever].map(|history| bytes(&machine, history)) == stood);
}

/// **A query and an export migrate an archive of format 1 and lose nothing.**
/// The first read of its records does it, whichever that is. A purge approved
/// before that goes on after it.
#[test]
fn an_older_archive_is_queried_and_exported() {
    for (remembered, by_query) in [(false, true), (false, false), (true, true)] {
        let machine = Machine::new("format-read");
        let history = of_format_1(&machine, None);
        let file = history_file(&machine.dirs, &history);
        if remembered {
            let cause = norn_store::audit::LastingCause::Damaged;
            History::remember_refusal(&file, cause, "met").unwrap();
        }
        let host = machine.host();
        let approval = token(&host, &history);
        let selection = AuditSelection::of_archive(history.clone());
        let newest_first: Vec<_> = (0..5).rev().map(|n| format!("notes/n{n}.md")).collect();
        let query = || {
            let entries = all_pages(&host, None, &selection, 2);
            assert_eq!(entries.len(), 6, "five records and a mark");
            assert_eq!(paths(&entries), newest_first);
        };
        let export = || {
            let (head, entries, end) = whole(&host, None, &selection);
            assert_eq!(head["vault"], "gone");
            assert_eq!((entries.len(), &end["entries"]), (6, &6.into()));
            let mut oldest_first = paths(&entries);
            oldest_first.reverse();
            assert_eq!(oldest_first, newest_first);
        };
        assert_eq!(judge_archive(&machine.dirs, &history), FORMAT_1);
        if by_query {
            query();
        } else {
            export();
        }
        assert_eq!(judge_archive(&machine.dirs, &history), Ok(Current));
        query();
        export();
        assert!(History::check(&file, &history, false).is_ok());
        assert_eq!(token(&host, &history), approval);
        purge(&host, &history, Some(approval)).unwrap();
        assert!(!file.exists());
    }
}

/// **The expiry deletes from an archive of format 1 by the limit saved in
/// it**, and leaves one with nothing to delete in its format.
#[test]
fn an_older_archive_expires() {
    let machine = Machine::new("format-expiry");
    let (limited, forever) = (of_format_1(&machine, Some(3)), of_format_1(&machine, None));
    let young = of_format_1(&machine, Some(30));
    let stood = [&forever, &young].map(|history| bytes(&machine, history));
    let host = machine.host();
    pass(&host);
    assert_eq!(judge_archive(&machine.dirs, &limited), Ok(Current));
    let connection =
        norn_db::rusqlite::Connection::open(history_file(&machine.dirs, &limited)).unwrap();
    let left: i64 = connection
        .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
        .unwrap();
    drop(connection);
    assert_eq!(left, 2);
    let selection = AuditSelection::of_archive(limited);
    let entries = all_pages(&host, None, &selection, 10);
    assert_eq!(paths(&entries), ["notes/n4.md", "notes/n3.md"]);
    assert!([&forever, &young].map(|history| bytes(&machine, history)) == stood);
}

/// **An archive that cannot be migrated refuses its records for the cause that
/// is in the way**, is listed all the same, and stands whole in its format. It
/// is read once the cause has passed.
#[test]
fn an_older_archive_that_cannot_be_migrated_stays_whole() {
    let machine = Machine::new("format-held");
    let history = of_format_1(&machine, None);
    let host = machine.host();
    let elsewhere =
        norn_db::rusqlite::Connection::open(history_file(&machine.dirs, &history)).unwrap();
    elsewhere.execute_batch("BEGIN IMMEDIATE").unwrap();
    let params = AuditParams::new(AuditSelection::of_archive(history.clone()));
    let refused = host.query(None, &params).unwrap_err();
    let ErrorDetail::AuditReadRefused {
        refused: AuditReadRefusal::Unreadable { cause, .. },
        ..
    } = refused.detail()
    else {
        panic!("{refused:?}");
    };
    assert_eq!(*cause, AuditFault::Busy);
    let listed = host.archives(&AuditArchivesParams::new()).unwrap().archives;
    assert!(
        matches!(
            &listed[0].contents,
            ArchiveContents::Readable { records: 5, .. }
        ),
        "{listed:?}"
    );
    elsewhere.execute_batch("ROLLBACK").unwrap();
    drop(elsewhere);
    assert_eq!(judge_archive(&machine.dirs, &history), FORMAT_1);
    assert_eq!(host.query(None, &params).unwrap().entries.len(), 6);
}

/// **A migration waits for whoever has the archive**: a read that runs, a
/// batch, or a purge that is about to mark it. Until that lets go, neither a
/// query nor the expiry has migrated anything, and then both go on.
#[test]
fn a_migration_waits_for_whoever_has_the_archive() {
    for by_expiry in [false, true] {
        let machine = Machine::new("format-waits");
        let history = of_format_1(&machine, Some(3));
        let host = machine.host();
        let slot = host.slot(&history);
        let held = lock(&slot);
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| match by_expiry {
                true => pass(&host),
                false => {
                    let selection = AuditSelection::of_archive(history.clone());
                    assert_eq!(all_pages(&host, None, &selection, 10).len(), 3);
                }
            });
            std::thread::sleep(Duration::from_millis(500));
            assert!(!waiting.is_finished(), "by expiry: {by_expiry}");
            assert_eq!(judge_archive(&machine.dirs, &history), FORMAT_1);
            drop(held);
            waiting.join().unwrap();
        });
        assert_eq!(judge_archive(&machine.dirs, &history), Ok(Current));
    }
}

/// **Readers, the expiry, the list and a purge meet one migration in any
/// order.** Each read answers every record it should or says that the archive
/// was purged, none calls it damaged, and nothing of it is left at the end.
#[test]
fn everything_that_meets_a_migration_goes_on() {
    for round in 0..12 {
        let machine = Machine::new("format-meet");
        let history = of_format_1(&machine, Some(3));
        let host = machine.host();
        let approval = token(&host, &history);
        let begin = std::sync::Barrier::new(5);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let params = AuditParams::new(AuditSelection::of_archive(history.clone()));
                    begin.wait();
                    for _ in 0..4 {
                        match host.query(None, &params) {
                            Ok(page) => {
                                assert_eq!(paths(&page.entries), ["notes/n4.md", "notes/n3.md"]);
                            }
                            Err(refused) => assert!(
                                matches!(
                                    refused.detail(),
                                    ErrorDetail::AuditReadRefused {
                                        refused: AuditReadRefusal::Unknown { .. },
                                        ..
                                    }
                                ),
                                "{refused:?}"
                            ),
                        }
                    }
                });
            }
            scope.spawn(|| {
                begin.wait();
                pass(&host);
            });
            scope.spawn(|| {
                begin.wait();
                for archive in host.archives(&AuditArchivesParams::new()).unwrap().archives {
                    assert!(
                        matches!(
                            &archive.contents,
                            ArchiveContents::Readable { records: 2, .. }
                        ),
                        "{archive:?}"
                    );
                }
            });
            scope.spawn(|| {
                begin.wait();
                std::thread::sleep(Duration::from_millis(2 * round));
                purge(&host, &history, Some(approval.clone())).unwrap();
            });
        });
        assert_eq!(machine.on_disk(), 0);
        let left: Vec<_> = std::fs::read_dir(machine.dirs.audit_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

/// A vault whose registration names a history of format 1.
fn live(machine: &Machine) -> Registration {
    let notes = machine.register("notes");
    let history = of_format_1(machine, None);
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let mut settings = registry.audit(&notes.name).unwrap();
        settings.history = Some(history);
        registry.set_audit(&notes.name, settings);
        Ok(())
    })
    .unwrap();
    notes
}

/// **A vault's history of format 1 is migrated by the first write, query or
/// export**, whichever comes first, and a status alone leaves it. Every record
/// stays.
#[test]
fn a_live_history_of_format_1_is_migrated_by_its_first_use() {
    type Use = fn(&AuditHistories, &Registration);
    let uses: [(&str, Use); 3] = [
        ("write", |host, notes| {
            record(host, notes).unwrap();
        }),
        ("query", |host, notes| {
            assert_eq!(all_pages(host, Some(notes), &of(notes), 10).len(), 6);
        }),
        ("export", |host, notes| {
            assert_eq!(whole(host, Some(notes), &of(notes)).1.len(), 6);
        }),
    ];
    for (label, first) in uses {
        let machine = Machine::new(&format!("format-live-{label}"));
        let notes = live(&machine);
        let history = machine.named(&notes);
        let stood = bytes(&machine, &history);
        let host = machine.host();
        let registry = norn_config::registry::read(&machine.dirs).unwrap();
        assert_eq!(host.trouble(&registry, &notes.name), None);
        assert_eq!(judge_at_rest(&machine.dirs, &history), FORMAT_1);
        assert!(bytes(&machine, &history) == stood);
        first(&host, &notes);
        assert_eq!(
            judge_at_rest(&machine.dirs, &history),
            Ok(Current),
            "{label}"
        );
        changes(&host, &notes, 1);
        let entries = all_pages(&host, Some(&notes), &of(&notes), 10);
        assert_eq!(entries.len(), 7 + usize::from(label == "write"), "{label}");
    }
}

/// **A recovery finds what is wrong in a history of format 1**, as it does in
/// one of this format, and leaves it as it stands. A sound one is recovered.
#[test]
fn a_damaged_history_of_format_1_is_not_recovered() {
    for (label, broken) in [
        ("sound", None),
        (
            "cause",
            Some("UPDATE records SET cause = '[' WHERE position = 2"),
        ),
        (
            "root",
            Some("UPDATE records SET root = 'elsewhere' WHERE position = 2"),
        ),
        (
            "target",
            Some("UPDATE targets SET change = 'melt' WHERE position = 2"),
        ),
    ] {
        let machine = Machine::new(&format!("format-recover-{label}"));
        let notes = live(&machine);
        let file = machine.file(&notes);
        if let Some(broken) = broken {
            let connection = norn_db::rusqlite::Connection::open(&file).unwrap();
            connection.execute_batch(broken).unwrap();
        }
        let history = machine.named(&notes);
        let found = recover(&machine.host(), &notes);
        match broken {
            None => {
                assert!(matches!(found, Ok(Report::Recovered { .. })), "{found:?}");
                assert_eq!(judge_at_rest(&machine.dirs, &history), Ok(Current));
            }
            Some(_) => {
                assert_eq!(cause_of(found), AuditFault::Damaged, "{label}");
                assert_eq!(
                    record(&machine.host(), &notes),
                    Err(AuditFault::Damaged),
                    "{label}"
                );
            }
        }
    }
}

/// **A live history that cannot be migrated says what is in the way**, and not
/// that it is old.
#[test]
fn a_live_history_that_cannot_be_migrated_says_why() {
    let machine = Machine::new("format-live-held");
    let notes = live(&machine);
    let elsewhere = norn_db::rusqlite::Connection::open(machine.file(&notes)).unwrap();
    elsewhere.execute_batch("BEGIN IMMEDIATE").unwrap();
    let host = machine.host();
    let refused = host
        .query(Some(&notes), &AuditParams::new(of(&notes)))
        .unwrap_err();
    assert!(
        matches!(
            refused.detail(),
            ErrorDetail::AuditReadRefused {
                refused: AuditReadRefusal::Unreadable {
                    cause: AuditFault::Busy,
                    ..
                },
                ..
            }
        ),
        "{refused:?}"
    );
    elsewhere.execute_batch("ROLLBACK").unwrap();
    drop(elsewhere);
    assert_eq!(all_pages(&host, Some(&notes), &of(&notes), 10).len(), 6);
}
