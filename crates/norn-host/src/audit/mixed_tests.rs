#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories.
//! Files of two histories put together, met by everything that opens, reads or
//! judges one (`docs/audit.md`, "Files of two histories").

use std::collections::BTreeMap;
use std::path::Path;

use norn_wire::{
    ArchiveContents, AuditArchivesParams, AuditExportParams, AuditParams, AuditSelection,
    ContentHash,
};
use sha2::{Digest, Sha256};

use super::expiry::tests::pass;
use super::reading::tests::{DAY, change, limit, of};
use norn_store::audit::LastingCause;

use super::recovery::tests::{cause_of, recover, start_new};
use super::tests::{Machine, chmod, copy_directory, record};
use super::*;

/// The files of one history, as a host that was killed leaves them.
struct Left {
    id: HistoryId,
    files: BTreeMap<&'static str, Vec<u8>>,
}

const MAIN: &str = "";
const LOG: &str = "-wal";
const INDEX: &str = "-shm";

fn beside(file: &Path, suffix: &str) -> PathBuf {
    file.with_file_name(format!("{HISTORY_FILE}{suffix}"))
}

/// Give `of` `folded` old records in its database file and then `logged` more
/// in its log, and take its files as they stand under its open handle.
fn left(machine: &Machine, of: &Registration, folded: usize, logged: usize) -> Left {
    let fill = |count: usize| {
        let host = machine.host();
        host.record(of, |history, _| {
            for index in 0..count {
                let path = format!("{}/n{index}.md", of.name);
                let old = SystemTime::now() - DAY * 3;
                change(history, old, &[&path], Some(Outcome::Complete), None);
            }
            Ok(())
        })
        .unwrap();
        host
    };
    drop(fill(folded));
    let _open = fill(logged);
    let file = machine.file(of);
    Left {
        id: machine.named(of),
        files: [MAIN, LOG, INDEX]
            .into_iter()
            .map(|suffix| (suffix, std::fs::read(beside(&file, suffix)).unwrap()))
            .collect(),
    }
}

/// Put `files` at the history `file`, with nothing noted beside it.
fn put(file: &Path, files: &[(&str, Option<&Vec<u8>>)]) {
    for (suffix, bytes) in files {
        let file = beside(file, suffix);
        let _ = std::fs::remove_file(&file);
        if let Some(bytes) = bytes {
            std::fs::write(&file, bytes).unwrap();
            chmod(&file, 0o600);
        }
    }
    let directory = file.parent().unwrap();
    for noted in ["damaged", "lost", "log-missing"] {
        let _ = std::fs::remove_file(directory.with_extension(noted));
    }
}

/// The hash of the database file and of its log.
fn hashes(file: &Path) -> [ContentHash; 2] {
    [MAIN, LOG].map(|suffix| {
        let bytes = std::fs::read(beside(file, suffix)).unwrap();
        ContentHash::from_sha256(Sha256::digest(bytes).into())
    })
}

fn registry(machine: &Machine) -> Registry {
    norn_config::registry::read(&machine.dirs).unwrap()
}

/// What each way into a history says of it, or nothing where it is content.
type WayIn = fn(&Machine, &Registration, &HistoryId) -> Option<String>;

fn said(refusal: impl std::fmt::Debug) -> Option<String> {
    Some(format!("{refusal:?}"))
}

/// Every way into a vault's history that opens it, or lets it be deleted from.
const USES: [(&str, WayIn); 5] = [
    ("write", |machine, notes, _| {
        let host = machine.host();
        assert_eq!(record(&host, notes), Err(AuditFault::Damaged));
        let refusing = lock(&host.refusing)
            .get(&notes.name)
            .map(ToString::to_string);
        refusing.or_else(|| said(judge_at_rest(&machine.dirs, &machine.named(notes)).err()))
    }),
    ("query", |machine, notes, _| {
        let asked = AuditParams::new(of(notes));
        said(machine.host().query(Some(notes), &asked).unwrap_err())
    }),
    ("export", |machine, notes, _| {
        let asked = AuditExportParams::Begin(of(notes));
        said(machine.host().export(Some(notes), &asked).unwrap_err())
    }),
    ("recover", |machine, notes, _| {
        let refused = recover(&machine.host(), notes);
        let told = said(&refused);
        assert_eq!(cause_of(refused), AuditFault::Damaged);
        told
    }),
    ("the deletion of old records", |machine, _, _| {
        pass(&machine.host());
        None
    }),
];

/// `norn doctor` and `norn serve --check`, which open nothing.
const LOOKS: [(&str, WayIn); 2] = [
    ("doctor", |machine, notes, _| {
        let trouble = machine.host().trouble(&registry(machine), &notes.name)?;
        said(trouble)
    }),
    ("serve --check", |machine, _, history| {
        judge_at_rest(&machine.dirs, history).err().map(|refusal| {
            assert!(matches!(
                fault(&refusal),
                AuditFault::Damaged | AuditFault::Io
            ));
            refusal.to_string()
        })
    }),
];

/// **Files of two histories are refused by everything that meets them**, for
/// both orders, logs of one change and of many, and with the log's index
/// absent, its own or the other's. The refusal names the other history, nothing
/// changes the database file or its log, and what looks alone repeats the
/// reason from then on.
#[test]
fn files_of_two_histories_are_refused_wherever_they_are_met() {
    for (folded, logged) in [(3, 1), (3, 60), (60, 1)] {
        let machine = Machine::new("mixed");
        let (notes, work) = (machine.register("notes"), machine.register("work"));
        let own = left(&machine, &notes, folded, logged);
        let other = left(&machine, &work, folded, logged);
        limit(&machine, &notes, Some(1));
        let file = machine.file(&notes);
        for (order, main, log) in [("log", &own, &other), ("database file", &other, &own)] {
            for index in [None, Some(&own), Some(&other)] {
                let mix = [
                    (MAIN, Some(&main.files[MAIN])),
                    (LOG, Some(&log.files[LOG])),
                    (INDEX, index.map(|index| &index.files[INDEX])),
                ];
                let names = |what: &str, told: &Option<String>| {
                    let told = told.as_deref().unwrap_or_else(|| panic!("{what}: content"));
                    // A pair that cannot be read says damage alone.
                    let unreadable = order == "log" && told.contains("malformed");
                    assert!(
                        told.contains(other.id.as_str()) || unreadable,
                        "{what}: {told}"
                    );
                };
                for (way, go) in USES.into_iter().chain(LOOKS) {
                    let what = format!(
                        "{folded}, {logged}, another's {order}, index: {}, {way}",
                        index.map_or("none", |index| if index.id == own.id {
                            "own"
                        } else {
                            "other"
                        })
                    );
                    put(&file, &mix);
                    let before = hashes(&file);
                    let told = go(&machine, &notes, &own.id);
                    let looks_past_it = order == "log" && index.is_none();
                    match way {
                        "the deletion of old records" => {}
                        // Neither reads a log that has no index.
                        "doctor" if looks_past_it => assert_eq!(told, None, "{what}"),
                        "serve --check" if looks_past_it => {
                            assert!(told.unwrap().contains("no shared-memory file"), "{what}");
                        }
                        _ => names(&what, &told),
                    }
                    assert_eq!(hashes(&file), before, "{what}: a file changed");
                    let noted = file.parent().unwrap().with_extension("log-missing");
                    assert!(!noted.exists(), "{what}: entries called missing");
                    if ["write", "query", "export", "recover"].contains(&way) {
                        for (look, go) in LOOKS {
                            names(
                                &format!("{what}, then {look}"),
                                &go(&machine, &notes, &own.id),
                            );
                        }
                    }
                }
            }
        }
        // The way out: the right files back, and a recovery.
        put(
            &file,
            &[MAIN, LOG, INDEX].map(|suffix| (suffix, Some(&other.files[suffix]))),
        );
        assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Damaged));
        for (suffix, bytes) in &own.files {
            std::fs::write(beside(&file, suffix), bytes).unwrap();
        }
        assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Damaged));
        recover(&machine.host(), &notes).unwrap();
        record(&machine.host(), &notes).unwrap();
        record(&machine.host(), &work).unwrap();
    }
}

/// **An archive of such files is listed as one that cannot be read, and says
/// why at once**, its log read without an index, and needs no recovery once the
/// right files are back.
#[test]
fn an_archive_of_two_histories_says_why_at_once() {
    let machine = Machine::new("mixed-archive");
    let (notes, work) = (machine.register("notes"), machine.register("work"));
    let [own, other] = [&notes, &work].map(|vault| left(&machine, vault, 3, 60));
    let file = machine.file(&notes);
    norn_config::registry::mutate(&machine.dirs, |registry| {
        registry.remove(&notes.name);
        Ok(())
    })
    .unwrap();
    for (main, log) in [(&own, &other), (&other, &own)] {
        for index in [None, Some(&own), Some(&other)] {
            put(
                &file,
                &[
                    (MAIN, Some(&main.files[MAIN])),
                    (LOG, Some(&log.files[LOG])),
                    (INDEX, index.map(|index| &index.files[INDEX])),
                ],
            );
            let before = hashes(&file);
            let host = machine.host();
            let names = |told: String| assert!(told.contains(other.id.as_str()), "{told}");
            let listed = host.archives(&AuditArchivesParams::new()).unwrap();
            let [archive] = &listed.archives[..] else {
                panic!("{listed:?}");
            };
            assert!(matches!(
                archive.contents,
                ArchiveContents::Unreadable { .. }
            ));
            names(format!("{archive:?}"));
            let of = AuditSelection::of_archive(own.id.clone());
            let queried = host.query(None, &AuditParams::new(of.clone()));
            names(format!("{:?}", queried.unwrap_err()));
            let exported = host.export(None, &AuditExportParams::Begin(of));
            names(format!("{:?}", exported.unwrap_err()));
            names(
                judge_archive(&machine.dirs, &own.id)
                    .unwrap_err()
                    .to_string(),
            );
            pass(&host);
            assert_eq!(hashes(&file), before, "a file changed");
        }
    }
    put(
        &file,
        &[MAIN, LOG].map(|suffix| (suffix, Some(&own.files[suffix]))),
    );
    let of = AuditSelection::of_archive(own.id.clone());
    let read = machine.host().query(None, &AuditParams::new(of)).unwrap();
    assert!(!read.entries.is_empty());
}

/// **A complete backup opens and takes a write**, taken while the host ran or
/// after it stopped, with the index of its log and without it.
#[test]
fn a_complete_backup_is_not_taken_for_a_mixed_one() {
    let machine = Machine::new("mixed-backup");
    let notes = machine.register("notes");
    for folded in [0, 3, 60] {
        let own = left(&machine, &notes, folded, 5);
        let file = machine.file(&notes);
        for index in [None, Some(&own.files[INDEX])] {
            put(
                &file,
                &[
                    (MAIN, Some(&own.files[MAIN])),
                    (LOG, Some(&own.files[LOG])),
                    (INDEX, index),
                ],
            );
            record(&machine.host(), &notes).unwrap();
            recover(&machine.host(), &notes).unwrap();
        }
    }
    let directory = machine.dirs.history_dir(&machine.named(&notes));
    let backup = machine.scratch.join("backup");
    copy_directory(&directory, &backup);
    std::fs::remove_dir_all(&directory).unwrap();
    copy_directory(&backup, &directory);
    record(&machine.host(), &notes).unwrap();
}

/// **What a recovery finds is what every later process says**, though the
/// history was refused for something else before: the backup that was put back
/// for a loss or for damage holds another vault's log. `--start-new` finds and
/// tells the same. A cause that can pass replaces nothing.
#[test]
fn a_recovery_replaces_the_reason_that_stands() {
    for earlier in [AuditFault::Lost, AuditFault::Damaged] {
        for index in [false, true] {
            for new in [false, true] {
                let what = format!("{earlier}, index: {index}, --start-new: {new}");
                let machine = Machine::new("mixed-reason");
                let (notes, work) = (machine.register("notes"), machine.register("work"));
                let own = left(&machine, &notes, 3, 5);
                let other = left(&machine, &work, 3, 5);
                let file = machine.file(&notes);
                let directory = file.parent().unwrap();
                match earlier {
                    AuditFault::Lost => std::fs::remove_dir_all(directory).unwrap(),
                    _ => {
                        let mut torn = own.files[MAIN].clone();
                        torn[4096..].fill(0xa5);
                        put(&file, &[(MAIN, Some(&torn)), (LOG, None), (INDEX, None)]);
                    }
                }
                assert_eq!(record(&machine.host(), &notes), Err(earlier), "{what}");
                let _ = std::fs::create_dir(directory);
                chmod(directory, 0o700);
                let mix = [
                    (MAIN, Some(&own.files[MAIN])),
                    (LOG, Some(&other.files[LOG])),
                    (INDEX, index.then_some(&other.files[INDEX])),
                ];
                for (suffix, bytes) in mix {
                    let file = beside(&file, suffix);
                    let _ = std::fs::remove_file(&file);
                    if let Some(bytes) = bytes {
                        std::fs::write(&file, bytes).unwrap();
                        chmod(&file, 0o600);
                    }
                }
                let ask = || match new {
                    false => said(recover(&machine.host(), &notes)).unwrap(),
                    true => said(start_new(&machine.host(), &notes, None)).unwrap(),
                };
                // Something that passes is told, and the reason stays.
                chmod(&file, 0o644);
                assert!(ask().contains("NotPermitted"), "{what}");
                let marks = [LastingCause::Lost, LastingCause::Damaged];
                let stands = History::remembered_refusal(&file).unwrap();
                let was = marks[usize::from(earlier == AuditFault::Damaged)];
                assert_eq!(stands, Some(was), "{what}");
                chmod(&file, 0o600);

                assert!(ask().contains(other.id.as_str()), "{what}");
                let trouble = machine.host().trouble(&registry(&machine), &notes.name);
                let trouble = trouble.unwrap();
                // The cause, the words and the remedy are of one refusal.
                assert_eq!(trouble.cause, AuditFault::Damaged, "{what}");
                assert!(
                    !trouble.remedy.contains("mount"),
                    "{what}: {}",
                    trouble.remedy
                );
                assert!(trouble.detail.contains(other.id.as_str()), "{what}");
                for (way, go) in USES.into_iter().take(4).chain(LOOKS) {
                    let told = go(&machine, &notes, &own.id).unwrap();
                    assert!(told.contains(other.id.as_str()), "{what}, {way}: {told}");
                    assert!(!told.contains("found lost"), "{what}, {way}: {told}");
                }

                std::fs::write(beside(&file, LOG), &own.files[LOG]).unwrap();
                let _ = std::fs::remove_file(beside(&file, INDEX));
                recover(&machine.host(), &notes).unwrap();
                record(&machine.host(), &notes).unwrap();
                assert_eq!(History::remembered_refusal(&file), Ok(None), "{what}");
            }
        }
    }
}
