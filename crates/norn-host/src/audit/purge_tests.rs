#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories and the registry file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_config::registry::{AuditMaxAge, AuditSettings};
use norn_store::audit::LastingCause;
use norn_wire::{
    ArchiveContents, AuditArchive, AuditArchivesParams, AuditDetail, AuditFault, RecordId,
};

use super::super::tests::{Machine, begin, chmod, pending, record};
use super::super::{Changes, Owed};
use super::*;
use crate::Registration;

fn unseen(_: &norn_store::audit::PendingRecord) -> Vec<norn_store::audit::Observed> {
    Vec::new()
}

/// Take `of` out of the registry file as an unregistration does.
fn unregister(
    machine: &Machine,
    host: &AuditHistories,
    of: &Registration,
) -> Result<Option<norn_wire::ArchivedHistory>, DurableRefusal> {
    let archived = norn_config::registry::mutate(&machine.dirs, |registry| {
        let archived = host.archive(registry, of, &unseen);
        if archived.is_ok() {
            registry.remove(&of.name);
        }
        Ok(archived)
    })
    .unwrap()?;
    if let Some(archived) = &archived {
        host.release(&archived.history);
    }
    Ok(archived)
}

/// An archive holding `records` records that a stopped host left pending.
fn archived(machine: &Machine, name: &str, records: usize) -> HistoryId {
    let vault = machine.register(name);
    let host = machine.host();
    for _ in 0..records {
        record(&host, &vault).unwrap();
    }
    unregister(machine, &host, &vault).unwrap().unwrap().history
}

#[allow(clippy::result_large_err)] // The refusal is what most cases look at.
fn purge(
    host: &AuditHistories,
    history: &HistoryId,
    approve: Option<&str>,
) -> Result<AuditPurgeReport, AuditPurgeRefusal> {
    // Nothing but what the case made in its own directory is ever purged.
    let place = history_file(&host.dirs, history);
    let temporary = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    let base = std::fs::canonicalize(host.dirs.data_dir()).unwrap();
    assert!(base.starts_with(temporary) && place.starts_with(host.dirs.data_dir()));
    let params = AuditPurgeParams::new(history.clone(), approve.map(str::to_owned));
    host.purge(&params, &mut |_| ())
        .map_err(|refused| match refused.detail() {
            ErrorDetail::AuditPurgeRefused {
                history: named,
                refused,
                ..
            } => {
                assert_eq!(named, history);
                refused.clone()
            }
            other => panic!("{other:?}"),
        })
}

/// What a purge would delete, and the token that approves it.
fn proposed(host: &AuditHistories, history: &HistoryId) -> (ArchiveToPurge, String) {
    match purge(host, history, None) {
        Err(AuditPurgeRefusal::Unapproved {
            would_delete,
            approval,
            ..
        }) => (would_delete, approval),
        other => panic!("{other:?}"),
    }
}

fn listed(host: &AuditHistories) -> Vec<AuditArchive> {
    let page = host.archives(&AuditArchivesParams::new()).unwrap();
    assert_eq!(page.next, None);
    page.archives
}

/// Every file of the machine, by name.
fn files(machine: &Machine) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![machine.scratch.join("")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match std::fs::symlink_metadata(&path).unwrap().is_dir() {
                true => folders.push(path),
                false => {
                    let bytes = std::fs::read(&path).unwrap_or_default();
                    found.insert(path, bytes);
                }
            }
        }
    }
    found
}

fn of_no(history: &HistoryId, files: BTreeMap<PathBuf, Vec<u8>>) -> BTreeMap<PathBuf, Vec<u8>> {
    files
        .into_iter()
        .filter(|(path, _)| !path.to_string_lossy().contains(history.as_str()))
        .collect()
}

/// **A purge deletes one archive on its own approval, and nothing else.**
/// Without one, or with another's, nothing changes; used up, it approves
/// nothing.
#[test]
fn an_approved_purge_deletes_one_archive_alone() {
    let machine = Machine::new("purge");
    let kept = machine.register("kept");
    record(&machine.host(), &kept).unwrap();
    let [one, other] = [archived(&machine, "one", 2), archived(&machine, "other", 1)];
    let host = machine.host();
    let before = files(&machine);
    let (would_delete, approval) = proposed(&host, &one);
    let (_, others) = proposed(&host, &other);
    assert_ne!(approval, others);
    assert_eq!(
        proposed(&machine.host(), &one).1,
        approval,
        "it is the same"
    );
    let names: Vec<_> = would_delete.files.iter().map(|file| &file.name).collect();
    assert_eq!(names, ["history.sqlite3", &format!("{one}.anchor")]);
    for wrong in [
        "",
        "yes",
        "force",
        others.as_str(),
        &approval[..approval.len() - 1],
    ] {
        match purge(&host, &one, Some(wrong)) {
            Err(AuditPurgeRefusal::ApprovalStale { approval: now, .. }) => {
                assert_eq!(now, approval);
            }
            answered => panic!("{wrong:?}: {answered:?}"),
        }
    }
    assert!(files(&machine) == before, "a refusal changed a file");

    let deleted = match purge(&host, &one, Some(&approval)) {
        Ok(AuditPurgeReport::Purged { deleted, .. }) => deleted,
        answered => panic!("{answered:?}"),
    };
    assert_eq!(deleted, would_delete);
    let after = files(&machine);
    assert!(after == of_no(&one, before), "{:?}", after.keys());
    assert_eq!(listed(&host).len(), 1);
    for approve in [None, Some(approval.as_str())] {
        assert!(matches!(
            purge(&host, &one, approve),
            Err(AuditPurgeRefusal::Unknown { .. })
        ));
    }
    record(&host, &kept).unwrap();
}

/// **A token is good for the archive as it was shown.** What nothing but a
/// person changes makes it stale; a record that expires does not.
#[test]
fn a_token_covers_the_archive_as_it_was_shown() {
    type Change = fn(&Path);
    let changes: [(&str, bool, Change); 8] = [
        ("a record deleted by age", true, |file| {
            let connection = norn_db::rusqlite::Connection::open(file).unwrap();
            connection
                .execute_batch("PRAGMA foreign_keys = ON; DELETE FROM entries WHERE position = 1")
                .unwrap();
        }),
        ("an entry added", false, |file| {
            let connection = norn_db::rusqlite::Connection::open(file).unwrap();
            connection
                .execute_batch("INSERT INTO entries (at_ms, mark, facts) VALUES (1, 'x', '{}')")
                .unwrap();
        }),
        ("a file put beside the database", false, |file| {
            std::fs::write(file.with_file_name("notes.txt"), "mine").unwrap();
        }),
        (
            "a copy put under a name that begins the same",
            false,
            |file| {
                std::fs::copy(file, file.with_file_name("history.sqlite3.bak")).unwrap();
            },
        ),
        ("another copy", false, |file| {
            let name = "history.sqlite3-backup-2026";
            std::fs::copy(file, file.with_file_name(name)).unwrap();
        }),
        ("found damaged", false, |file| {
            History::remember_refusal(file, LastingCause::Damaged, "met").unwrap();
            std::fs::write(file, [0xa5; 8192]).unwrap();
        }),
        // It is whole all the same, and the note of it is a file more.
        ("found damaged before", false, |file| {
            History::remember_refusal(file, LastingCause::Damaged, "met").unwrap();
        }),
        ("open to others", false, |file| chmod(file, 0o640)),
    ];
    for (label, good, change) in changes {
        let machine = Machine::new("purge-token");
        let history = archived(&machine, "one", 2);
        let host = machine.host();
        let (_, approval) = proposed(&host, &history);
        change(&history_file(&machine.dirs, &history));
        let answer = purge(&host, &history, Some(&approval));
        let stale = matches!(answer, Err(AuditPurgeRefusal::ApprovalStale { .. }));
        assert_eq!((answer.is_ok(), stale), (good, !good), "{label}");
        assert_eq!(listed(&host).is_empty(), good, "{label}");
    }
}

/// **An archive nothing can read is purged like any other**, and is listed
/// with its cause until then.
#[test]
fn an_unreadable_archive_is_listed_and_purged() {
    type Arrange = fn(&Path);
    let arrangements: [(AuditFault, Arrange); 4] = [
        (AuditFault::Damaged, |file| {
            std::fs::write(file, [0xa5; 8192]).unwrap();
        }),
        (AuditFault::Lost, |file| {
            std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
        }),
        (AuditFault::NewerFormat, |file| {
            let connection = norn_db::rusqlite::Connection::open(file).unwrap();
            connection
                .execute_batch("UPDATE meta SET value = 99 WHERE key = 'store_schema_version'")
                .unwrap();
        }),
        (AuditFault::NotPermitted, |file| chmod(file, 0o644)),
    ];
    for (cause, arrange) in arrangements {
        let machine = Machine::new("purge-unreadable");
        let other = archived(&machine, "other", 1);
        let history = archived(&machine, "one", 2);
        arrange(&history_file(&machine.dirs, &history));
        let host = machine.host();
        let shown = listed(&host);
        assert_eq!(shown.len(), 2, "{cause}");
        let found = shown.iter().find(|shown| shown.history == history).unwrap();
        assert!(
            matches!(&found.contents, ArchiveContents::Unreadable { cause: found, .. } if *found == cause),
            "{found:?}"
        );
        let (_, approval) = proposed(&host, &history);
        purge(&host, &history, Some(&approval)).unwrap();
        assert_eq!(
            listed(&host)
                .into_iter()
                .map(|shown| shown.history)
                .collect::<Vec<_>>(),
            [other]
        );
        assert!(
            !files(&machine)
                .keys()
                .any(|path| path.to_string_lossy().contains(history.as_str()))
        );
    }
}

/// **A live history is never purged**, whichever step finds that it is live.
#[test]
fn a_live_history_is_refused() {
    let machine = Machine::new("purge-live");
    let notes = machine.register("notes");
    record(&machine.host(), &notes).unwrap();
    let live = machine.named(&notes);
    let host = machine.host();
    let refused = |approve: Option<&str>| match purge(&host, &live, approve) {
        Err(AuditPurgeRefusal::Live { vaults, .. }) => {
            assert_eq!(vaults, std::slice::from_ref(&notes.name));
        }
        other => panic!("{other:?}"),
    };
    refused(None);
    refused(Some("purge-0123456789abcdef"));
    assert!(listed(&host).is_empty());

    // Approved as an archive, and named again before the approval is used.
    unregister(&machine, &host, &notes).unwrap();
    let (_, approval) = proposed(&host, &live);
    let again = machine.register("notes");
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let settings = AuditSettings::new(AuditDetail::Metadata, None, Some(live.clone()));
        registry.set_audit(&again.name, settings);
        Ok(())
    })
    .unwrap();
    refused(Some(&approval));
    record(&host, &again).unwrap();
}

/// **A history purged between its making and its naming is not named**, and
/// the vault's next change makes another.
#[test]
fn a_history_purged_before_it_is_named_is_never_the_vaults() {
    let machine = Machine::new("purge-unnamed");
    let notes = machine.register("notes");
    let host = machine.host();
    // A registry file that refuses the name leaves the history unused.
    chmod(machine.dirs.config_dir(), 0o500);
    record(&host, &notes).unwrap_err();
    chmod(machine.dirs.config_dir(), 0o700);
    let unused = match listed(&host).as_slice() {
        [unused] => {
            assert!(matches!(
                unused.contents,
                ArchiveContents::Readable { records: 0, .. }
            ));
            unused.history.clone()
        }
        shown => panic!("{shown:?}"),
    };
    let (_, approval) = proposed(&host, &unused);
    purge(&host, &unused, Some(&approval)).unwrap();
    record(&host, &notes).unwrap();
    assert_ne!(machine.named(&notes), unused);
    assert!(listed(&host).is_empty());
}

/// **A purge that stopped is hidden from its mark on**, and the next pass of a
/// host finishes it, as the same request does. One a registration names again
/// is left alone and refuses.
#[test]
fn a_stopped_purge_is_hidden_and_finished() {
    for by_a_pass in [false, true] {
        let machine = Machine::new("purge-stopped");
        let history = archived(&machine, "one", 2);
        let other = archived(&machine, "other", 1);
        let file = history_file(&machine.dirs, &history);
        History::mark_purged(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        let host = machine.host();
        assert_eq!(listed(&host).len(), 1);
        assert!(super::super::judge_at_rest(&machine.dirs, &history).is_err());

        // Not while a registration names it.
        let notes = machine.register("notes");
        let name = |history: Option<HistoryId>| {
            norn_config::registry::mutate(&machine.dirs, |registry| {
                let settings = AuditSettings::new(AuditDetail::Metadata, None, history);
                registry.set_audit(&notes.name, settings);
                Ok(())
            })
            .unwrap();
        };
        name(Some(history.clone()));
        host.expire_step();
        assert!(History::is_purged(&file).unwrap());
        assert!(matches!(
            purge(&host, &history, None),
            Err(AuditPurgeRefusal::Live { .. })
        ));
        assert_eq!(record(&host, &notes), Err(AuditFault::Lost));
        name(None);

        if by_a_pass {
            machine.host().expire_step();
        } else {
            let finished = purge(&host, &history, None).unwrap();
            assert_eq!(finished, AuditPurgeReport::finished(history.clone()));
        }
        assert!(
            !files(&machine)
                .keys()
                .any(|path| path.to_string_lossy().contains(history.as_str()))
        );
        assert!(!proposed(&host, &other).0.files.is_empty());
    }
}

/// Files that refuse stop a purge, which says whether it had begun, and the
/// same request finishes it.
#[test]
fn a_purge_that_fails_says_how_far_it_got() {
    let machine = Machine::new("purge-fails");
    let history = archived(&machine, "one", 1);
    let host = machine.host();
    let (_, approval) = proposed(&host, &history);
    let audit = machine.dirs.audit_dir();
    let begun = |answer| match answer {
        Err(AuditPurgeRefusal::Failed { cause, begun, .. }) => {
            assert_eq!(cause, AuditFault::NotPermitted);
            begun
        }
        other => panic!("{other:?}"),
    };
    chmod(&audit, 0o500);
    assert!(!begun(purge(&host, &history, Some(&approval))));
    chmod(&audit, 0o700);
    assert_eq!(listed(&host).len(), 1);

    let directory = machine.dirs.history_dir(&history);
    let file = history_file(&machine.dirs, &history);
    chmod(&directory, 0o500);
    let (_, approval) = proposed(&host, &history);
    assert!(begun(purge(&host, &history, Some(&approval))));
    assert!(listed(&host).is_empty() && file.exists());
    chmod(&directory, 0o700);
    purge(&host, &history, None).unwrap();
    assert!(!directory.exists());
}

/// A link in the history's place, or inside it, leads a purge nowhere.
#[test]
fn a_purge_follows_no_link() {
    let machine = Machine::new("purge-links");
    let history = archived(&machine, "one", 1);
    let directory = machine.dirs.history_dir(&history);
    let aside = machine.scratch.join("aside");
    std::fs::write(machine.scratch.join("note.md"), "kept").unwrap();
    std::os::unix::fs::symlink(machine.scratch.join("note.md"), directory.join("l")).unwrap();
    std::fs::rename(&directory, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &directory).unwrap();
    let host = machine.host();
    assert!(matches!(
        purge(&host, &history, None),
        Err(AuditPurgeRefusal::Failed { begun: false, .. })
    ));
    std::fs::remove_file(&directory).unwrap();
    std::fs::rename(&aside, &directory).unwrap();
    let (_, approval) = proposed(&host, &history);
    purge(&host, &history, Some(&approval)).unwrap();
    assert!(!directory.exists());
    assert_eq!(
        std::fs::read(machine.scratch.join("note.md")).unwrap(),
        b"kept"
    );
}

/// **What a host still knows is saved before the registration goes**, with
/// what no host knows settled, the last name and root, and the limit. The name
/// registered again has none of it.
#[test]
fn an_unregistration_saves_what_the_archive_must_say() {
    let machine = Machine::new("archive-saves");
    let notes = machine.register("notes");
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let settings = AuditSettings::new(AuditDetail::Full, AuditMaxAge::new(9).ok(), None);
        registry.set_audit(&notes.name, settings);
        Ok(())
    })
    .unwrap();
    record(&machine.host(), &notes).unwrap();
    let host = machine.host();
    let known = record(&host, &notes).unwrap();
    let history = machine.named(&notes);
    owe(&host, &history, &known);
    // One whose record a backup would lack.
    let missing = norn_store::audit::mint_record_id().unwrap();
    owe(&host, &history, &missing);

    let answer = unregister(&machine, &host, &notes).unwrap().unwrap();
    assert_eq!((&answer.history, answer.unsaved), (&history, None));
    assert_eq!(answer.max_age_days, AuditMaxAge::new(9).ok());
    assert_eq!(answer.unsaved_outcomes, [missing]);
    match &listed(&host)[..] {
        [
            AuditArchive {
                history: shown,
                contents:
                    ArchiveContents::Readable {
                        vault,
                        root,
                        records,
                        max_age_days,
                        ..
                    },
                ..
            },
        ] => {
            assert_eq!((shown, vault, root), (&history, &notes.name, &notes.root));
            assert_eq!((*records, *max_age_days), (2, answer.max_age_days));
        }
        shown => panic!("{shown:?}"),
    }
    let connection =
        norn_db::rusqlite::Connection::open(history_file(&machine.dirs, &history)).unwrap();
    let outcomes: String = connection
        .query_row(
            "SELECT group_concat(outcome, ' ') FROM (SELECT outcome FROM records ORDER BY position)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(outcomes, "unknown failed");

    let again = machine.register("notes");
    record(&host, &again).unwrap();
    assert_ne!(machine.named(&again), history);
    assert_eq!(pending(&host, &again), 1);
}

/// Let `host` know the outcome of the record `id`, which its history could
/// not take.
fn owe(host: &AuditHistories, history: &HistoryId, id: &RecordId) {
    let mut owed = Owed::unbegun(id, 0);
    owed.begun = true;
    let slot = host.slot(history);
    let Changes { owed: queue, .. } = &mut lock(&slot).changes;
    queue.push_back(owed);
}

/// **A cause that can pass keeps the registration; damage and loss do not**,
/// and the answer names what the archive lacks.
#[test]
fn only_a_passing_cause_holds_an_unregistration() {
    type Arrange = fn(&Path);
    let arrangements: [(AuditFault, Arrange); 4] = [
        (AuditFault::NotPermitted, |file| chmod(file, 0o644)),
        (AuditFault::Damaged, |file| {
            std::fs::write(file, [0xa5; 8192]).unwrap();
        }),
        (AuditFault::Lost, |file| {
            std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
        }),
        (AuditFault::NewerFormat, |file| {
            let connection = norn_db::rusqlite::Connection::open(file).unwrap();
            connection
                .execute_batch("UPDATE meta SET value = 99 WHERE key = 'store_schema_version'")
                .unwrap();
        }),
    ];
    for (cause, arrange) in arrangements {
        let machine = Machine::new("archive-refused");
        let notes = machine.register("notes");
        let known = {
            let host = machine.host();
            record(&host, &notes).unwrap()
        };
        let history = machine.named(&notes);
        let file = history_file(&machine.dirs, &history);
        arrange(&file);
        let host = machine.host();
        owe(&host, &history, &known);
        match unregister(&machine, &host, &notes) {
            Err(refusal) => {
                assert_eq!((fault(&refusal), cause.can_pass()), (cause, true));
                assert_eq!(machine.named(&notes), history);
                // What the host knows is still known once the cause is gone.
                chmod(&file, 0o600);
                let answer = unregister(&machine, &host, &notes).unwrap().unwrap();
                assert_eq!((answer.unsaved, answer.unsaved_outcomes.len()), (None, 0));
            }
            Ok(answer) => {
                let answer = answer.unwrap();
                assert!(!cause.can_pass(), "{cause}");
                assert_eq!(answer.unsaved.unwrap().cause, cause);
                assert_eq!(answer.unsaved_outcomes, [known]);
                assert_eq!(answer.max_age_days, None);
            }
        }
        assert_eq!(listed(&host).len(), 1, "{cause}");
    }
}

/// A vault with no history leaves no archive, and one whose history another
/// registration names too leaves it to that one.
#[test]
fn an_unregistration_archives_only_a_history_of_its_own() {
    let machine = Machine::new("archive-none");
    let host = machine.host();
    let bare = machine.register("bare");
    assert_eq!(unregister(&machine, &host, &bare).unwrap(), None);
    let notes = machine.register("notes");
    record(&host, &notes).unwrap();
    let history = machine.named(&notes);
    let other = machine.register("other");
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let settings = AuditSettings::new(AuditDetail::Metadata, None, Some(history.clone()));
        registry.set_audit(&other.name, settings);
        Ok(())
    })
    .unwrap();
    assert_eq!(unregister(&machine, &host, &other).unwrap(), None);
    record(&host, &notes).unwrap();
    assert!(listed(&host).is_empty());
}

/// **A page holds what was asked for and the next goes on after it**, whatever
/// is archived or purged between the two, and no file changes.
#[test]
fn archives_are_paged_by_their_id() {
    let machine = Machine::new("archive-pages");
    let mut ids: Vec<_> = (1..=5)
        .map(|index| archived(&machine, &format!("v{index}"), index))
        .collect();
    ids.sort();
    let host = machine.host();
    let before = files(&machine);
    let page = |params: AuditArchivesParams| {
        let page = host.archives(&params).unwrap();
        let shown: Vec<_> = page
            .archives
            .into_iter()
            .map(|shown| shown.history)
            .collect();
        (shown, page.next)
    };
    let params = AuditArchivesParams::new().with_limit(2);
    let (first, next) = page(params.clone());
    assert_eq!(
        (first.as_slice(), next.as_ref()),
        (&ids[..2], Some(&ids[1]))
    );
    assert!(files(&machine) == before, "a list changed a file");
    let (_, approval) = proposed(&host, &ids[1]);
    purge(&host, &ids[1], Some(&approval)).unwrap();
    let (second, next) = page(params.clone().with_after(next.unwrap()));
    assert_eq!(
        (second.as_slice(), next.as_ref()),
        (&ids[2..4], Some(&ids[3]))
    );
    assert_eq!(
        page(params.with_after(next.unwrap())),
        (vec![ids[4].clone()], None)
    );
    for refused in [0, 100_000] {
        let params = AuditArchivesParams::new().with_limit(refused);
        assert!(host.archives(&params).is_err(), "{refused}");
    }
}

/// **An open handle and a deletion of old records give way to a purge**: neither
/// writes to what is purged, and nothing of it stands afterwards.
#[test]
fn an_open_handle_and_an_expiry_give_way_to_a_purge() {
    let machine = Machine::new("purge-beside");
    let notes = machine.register("notes");
    let host = machine.host();
    host.record(&notes, |history, _| {
        for _ in 0..1200 {
            begin(history)?;
        }
        Ok(())
    })
    .unwrap();
    norn_config::registry::mutate(&machine.dirs, |registry| {
        let mut settings = registry.audit(&notes.name).unwrap();
        settings.max_age_days = AuditMaxAge::new(1).ok();
        registry.set_audit(&notes.name, settings);
        Ok(())
    })
    .unwrap();
    let history = machine.named(&notes);
    unregister(&machine, &host, &notes).unwrap();
    let file = history_file(&machine.dirs, &history);
    let connection = norn_db::rusqlite::Connection::open(&file).unwrap();
    connection
        .execute_batch(
            "UPDATE entries SET at_ms = position;
             UPDATE records SET outcome = 'complete', ended_ms = 1",
        )
        .unwrap();
    let left = || -> i64 {
        connection
            .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
            .unwrap()
    };
    // Its first batch is done and more are left.
    while left() == 1200 {
        host.expire_step();
    }
    assert!(left() > 0);
    drop(connection);
    let reader = History::open(&file, &history).unwrap();
    assert!(reader.stands().unwrap());
    let (_, approval) = proposed(&host, &history);
    purge(&host, &history, Some(&approval)).unwrap();
    assert!(reader.stands().is_err(), "a reader is told");
    drop(reader);
    for _ in 0..5 {
        host.expire_step();
    }
    assert!(!file.parent().unwrap().exists());
    assert!(listed(&host).is_empty());
}

/// **An archive is readable again once a sound backup is back**, though it was
/// found damaged before, and the list and the installation check agree at
/// every step.
#[test]
fn a_backup_put_back_makes_an_archive_readable() {
    let machine = Machine::new("archive-backup");
    let notes = machine.register("notes");
    let host = machine.host();
    for _ in 0..200 {
        record(&host, &notes).unwrap();
    }
    let history = machine.named(&notes);
    let file = machine.file(&notes);
    unregister(&machine, &host, &notes).unwrap();
    let sound = std::fs::read(&file).unwrap();
    // Damage that only a whole reading finds.
    super::super::tests::tear(&file);
    let torn = std::fs::read(&file).unwrap();
    History::remember_refusal(&file, LastingCause::Damaged, "met").unwrap();
    for (bytes, readable) in [
        (&torn, false),
        (&sound, true),
        (&torn, false),
        (&sound, true),
    ] {
        std::fs::write(&file, bytes).unwrap();
        let before = files(&machine);
        let contents = listed(&host).remove(0).contents;
        let listed = matches!(contents, ArchiveContents::Readable { .. });
        assert_eq!(listed, readable, "{contents:?}");
        let judged = super::super::judge_archive(&machine.dirs, &history);
        assert_eq!(judged.is_ok(), readable);
        let (shown, _) = proposed(&host, &history);
        assert_eq!(shown.archive.contents, contents);
        assert!(files(&machine) == before, "a look changed a file");
    }
    let (_, approval) = proposed(&host, &history);
    purge(&host, &history, Some(&approval)).unwrap();
    assert_eq!(files(&machine), of_no(&history, files(&machine)));
}

/// **An empty directory a stopped create left is an archive that a purge
/// removes**, and an ID nothing stands under is still unknown.
#[test]
fn an_empty_directory_can_be_purged() {
    let machine = Machine::new("purge-empty");
    let history = norn_store::audit::mint_history_id().unwrap();
    let directory = machine.dirs.history_dir(&history);
    std::fs::create_dir_all(machine.dirs.audit_dir()).unwrap();
    let host = machine.host();
    assert!(matches!(
        purge(&host, &history, None),
        Err(AuditPurgeRefusal::Unknown { .. })
    ));
    std::fs::create_dir_all(&directory).unwrap();
    assert_eq!(listed(&host).len(), 1);
    let (shown, approval) = proposed(&host, &history);
    assert!(shown.files.is_empty());
    purge(&host, &history, Some(&approval)).unwrap();
    assert!(!directory.exists());
    assert!(listed(&host).is_empty());
}

/// **A purge that finishes after the archives were listed is not shown**, and
/// an archive that was lost beside it still is.
#[test]
fn a_purge_that_overtakes_the_list_is_not_shown() {
    let machine = Machine::new("overtaken");
    let [purged, lost, kept] = ["one", "two", "three"].map(|name| archived(&machine, name, 1));
    let host = machine.host();
    let page = vec![purged.clone(), lost.clone(), kept.clone()];
    std::fs::remove_dir_all(history_file(&machine.dirs, &lost).parent().unwrap()).unwrap();
    let (_, approval) = proposed(&host, &purged);
    purge(&host, &purged, Some(&approval)).unwrap();

    let shown = host.shown(page, std::time::SystemTime::now());
    let told: Vec<_> = shown
        .iter()
        .map(|archive| {
            let readable = !matches!(archive.contents, ArchiveContents::Unreadable { .. });
            (&archive.history, readable)
        })
        .collect();
    assert_eq!(told, [(&lost, false), (&kept, true)]);
}
