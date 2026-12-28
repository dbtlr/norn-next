#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories and the registry file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_store::audit::Outcome;
use norn_wire::{AuditFault, AuditRecoveryRefusal, ErrorDetail, VaultRecoverAuditReport as Report};

use super::super::tests::{Machine, begin, chmod, copy_directory, pending, record, tear};
use super::*;
use crate::applier::ChangeEnding;

fn unseen(_: &norn_store::audit::PendingRecord) -> Vec<norn_store::audit::Observed> {
    Vec::new()
}

fn free() -> Result<(), RegistrationRefusal> {
    Ok(())
}

pub(crate) fn recover(host: &AuditHistories, of: &Registration) -> Result<Report, Unrecovered> {
    host.recover(of, &unseen, free)
}

pub(crate) fn start_new(
    host: &AuditHistories,
    of: &Registration,
    approve: Option<&str>,
) -> Result<Report, Unrecovered> {
    host.start_new(of, approve, free)
}

/// The cause a recovery was refused for.
pub(crate) fn cause_of(refused: Result<Report, Unrecovered>) -> AuditFault {
    match refused {
        Err(Unrecovered::Refused { refusal, .. }) => fault(&refusal),
        other => panic!("{other:?}"),
    }
}

/// The token an unapproved new history is answered with, and what it replaces.
fn proposed(refused: Result<Report, Unrecovered>, given: bool) -> (String, ReplacedHistory) {
    match refused {
        Err(Unrecovered::Unapproved {
            replaced,
            approval,
            given: said,
        }) if said == given => (approval, *replaced),
        other => panic!("{other:?}"),
    }
}

/// Every file under `root`, by name.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// The marks of a history nothing holds open, as `kind facts`.
fn marks(file: &Path) -> Vec<String> {
    let connection = norn_db::rusqlite::Connection::open(file).unwrap();
    let mut statement = connection
        .prepare(
            "SELECT mark || ' ' || facts FROM entries WHERE mark IS NOT NULL ORDER BY position",
        )
        .unwrap();
    let found = statement.query_map([], |row| row.get(0)).unwrap();
    found.map(Result::unwrap).collect()
}

const PLAIN: &str = "recovery {}";

/// **Damage deep in one record is found by a recovery, which leaves the
/// refusal standing and every byte as it was**, though an open sees nothing.
#[test]
fn damage_an_open_does_not_see_is_found_and_refuses_from_then_on() {
    let machine = Machine::new("recover-deep");
    let notes = machine.register("notes");
    for _ in 0..200 {
        record(&machine.host(), &notes).unwrap();
    }
    let path = machine.file(&notes);
    let good = std::fs::read(&path).unwrap();
    tear(&path);
    let host = machine.host();
    record(&host, &notes).expect_err("a catch-up reads the torn page");
    std::fs::remove_file(path.parent().unwrap().with_extension("damaged")).unwrap();
    let torn = files(path.parent().unwrap());

    // Found again by a host that has not met it, and remembered.
    let host = machine.host();
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::Damaged);
    for host in [&host, &machine.host()] {
        assert_eq!(record(host, &notes), Err(AuditFault::Damaged));
    }
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::Damaged);
    assert!(files(path.parent().unwrap()) == torn, "a recovery wrote");
    let told = History::check(&path, &machine.named(&notes), false).unwrap_err();
    assert!(!told.to_string().contains('\n'), "{told}");

    for file in torn.keys().filter(|file| **file != path) {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::write(&path, good).unwrap();
    assert_eq!(record(&host, &notes), Err(AuditFault::Damaged));
    let Report::Recovered { cause, settled, .. } = recover(&host, &notes).unwrap() else {
        panic!("not recovered");
    };
    assert_eq!((cause, settled), (Some(AuditFault::Damaged), 200));
    record(&host, &notes).unwrap();
    record(&machine.host(), &notes).unwrap();
}

/// **A recovery that answers a failure has lifted no refusal**, and one that
/// lifted it answers so, though the disk confirms its last step to nobody.
#[test]
fn a_recovery_says_whether_the_refusal_stands() {
    let machine = Machine::new("recover-last-step");
    let notes = machine.register("notes");
    for _ in 0..200 {
        record(&machine.host(), &notes).unwrap();
    }
    let path = machine.file(&notes);
    let directory = path.parent().unwrap();
    let good = std::fs::read(&path).unwrap();
    tear(&path);
    record(&machine.host(), &notes).expect_err("a catch-up reads the torn page");
    for file in files(directory).keys().filter(|file| **file != path) {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::write(&path, good).unwrap();

    // The names in it can change, and nobody can synchronize them.
    let host = machine.host();
    chmod(&machine.dirs.audit_dir(), 0o300);
    let recovered = recover(&host, &notes);
    let stands = directory.with_extension("damaged").exists();
    let next = record(&host, &notes);
    chmod(&machine.dirs.audit_dir(), 0o700);
    assert!(matches!(recovered, Ok(Report::Recovered { .. })));
    assert!(!stands);
    next.unwrap();
    record(&machine.host(), &notes).unwrap();
}

/// **What a host knows is saved, what none knows is settled, and a change
/// whose record a backup lacks is named**, in the answer and in the mark.
#[test]
fn a_recovery_keeps_what_the_host_knows() {
    let machine = Machine::new("recover-owed");
    let notes = machine.register("notes");
    for _ in 0..200 {
        record(&machine.host(), &notes).unwrap();
    }
    let id = machine.named(&notes);
    let directory = machine.dirs.history_dir(&id);
    let backup = machine.scratch.join("backup");
    copy_directory(&directory, &backup);
    let host = machine.host();
    let begun = || {
        let change = record(&host, &notes).unwrap();
        lock(&host.slot(&id)).changes.running.insert(change.clone());
        super::super::Running {
            histories: &host,
            vault: notes.name.clone(),
            history: id.clone(),
            id: change,
        }
    };
    let ending = || ChangeEnding {
        outcome: Outcome::Complete,
        ..super::super::nothing_written(0)
    };
    // Its record is in the history, which refuses its outcome for a while.
    let known = begun();
    chmod(&directory, 0o755);
    assert!(host.finish(known, ending()).is_err());
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::NotPermitted);
    chmod(&directory, 0o700);
    let Report::Recovered {
        cause,
        saved,
        settled,
        missing_records,
        log_missing,
        ..
    } = recover(&host, &notes).unwrap()
    else {
        panic!("not recovered");
    };
    assert_eq!(cause, Some(AuditFault::NotPermitted));
    assert_eq!((saved, settled, log_missing), (1, 200, false));
    assert!(missing_records.is_empty());

    // Its record is only in the history that was then lost.
    let known = begun();
    let missing = known.id.clone();
    std::fs::remove_dir_all(&directory).unwrap();
    assert!(host.finish(known, ending()).is_err());
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::Lost);
    copy_directory(&backup, &directory);
    // A refusal after the outcomes were tried forgets none of them.
    chmod(&machine.dirs.audit_dir(), 0o500);
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::NotPermitted);
    chmod(&machine.dirs.audit_dir(), 0o700);
    assert_eq!(record(&host, &notes), Err(AuditFault::Lost));
    let Report::Recovered {
        missing_records, ..
    } = recover(&host, &notes).unwrap()
    else {
        panic!("not recovered");
    };
    assert_eq!(missing_records, std::slice::from_ref(&missing));
    let expected = format!(
        "recovery {{\"cause\":\"lost\",\"unsaved\":[{{\"id\":\"{missing}\",\"outcome\":\"complete\"}}]}}"
    );
    assert_eq!(marks(&machine.file(&notes)), [expected.clone(), expected]);
    // Once is enough.
    recover(&host, &notes).unwrap();
    assert_eq!(marks(&machine.file(&notes)).last().unwrap(), PLAIN);
}

/// **A log that is gone beside its shared memory is told, and marked where it
/// happened**, also where a write came before the recovery. It holds nothing
/// back.
#[test]
fn a_missing_log_is_told_and_marked() {
    for written_first in [false, true] {
        let machine = Machine::new("recover-log");
        let notes = machine.register("notes");
        record(&machine.host(), &notes).unwrap();
        let path = machine.file(&notes);
        let shared = path.with_file_name("history.sqlite3-shm");
        std::fs::write(&shared, "left by a killed host").unwrap();
        chmod(&shared, 0o600);
        let host = machine.host();
        if written_first {
            record(&host, &notes).unwrap();
        }
        let trouble = || {
            let registry = norn_config::registry::read(&machine.dirs).unwrap();
            host.trouble(&registry, &notes.name)
        };
        let told = trouble().expect("a status says so");
        assert!(!told.writes_refused);
        assert!(told.detail.contains("may be missing"), "{told:?}");
        for expected in [true, false] {
            let Report::Recovered {
                log_missing, cause, ..
            } = recover(&host, &notes).unwrap()
            else {
                panic!("not recovered");
            };
            assert_eq!((log_missing, cause), (expected, None));
        }
        assert_eq!(trouble(), None);
        assert_eq!(marks(&path), ["recovery {\"log_missing\":true}", PLAIN]);
    }
}

/// **A full disk refuses the recovery's mark and nothing else is lost**; with
/// space again the same recovery goes through.
#[test]
fn a_full_disk_is_retried() {
    let machine = Machine::new("recover-full");
    let notes = machine.register("notes");
    let host = machine.host();
    record(&host, &notes).unwrap();
    let cap = |pages: u32| {
        host.record(&notes, |history, _| {
            norn_store::induced_failure::execute_in_audit_history(
                history,
                &format!("PRAGMA max_page_count = {pages}"),
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
    };
    cap(1);
    let refused = (0..10_000).find_map(|_| record(&host, &notes).err());
    assert_eq!(refused, Some(AuditFault::NoSpace));
    // Until there is no room for a mark either.
    let mark = Mark::Recovery {
        cause: None,
        log_missing: false,
        unsaved: Vec::new(),
    };
    let id = machine.named(&notes);
    let refused = (0..10_000).find_map(|_| {
        host.with(&id, |open| open.mark(SystemTime::now(), &mark))
            .err()
    });
    assert!(refused.is_some());
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::NoSpace);
    recover(&machine.host(), &notes).unwrap();
    record(&machine.host(), &notes).unwrap();
}

/// **A new history needs the token for exactly what stands**, and nothing is
/// written until it is given.
#[test]
fn a_new_history_starts_only_on_its_own_approval() {
    let machine = Machine::new("new");
    let (notes, work) = (machine.register("notes"), machine.register("work"));
    let host = machine.host();
    record(&host, &work).unwrap();
    record(&host, &notes).unwrap();
    let earlier = machine.named(&notes);
    match start_new(&host, &notes, Some("anything")) {
        Err(Unrecovered::RecoveryIsEnough(history)) => assert_eq!(history, earlier),
        other => panic!("{other:?}"),
    }
    drop(host);
    let directory = machine.dirs.history_dir(&earlier);
    let file = machine.file(&notes);
    std::fs::write(&file, "x".repeat(8192)).unwrap();
    let everything = || files(machine.scratch.root());
    let before = everything();

    let host = machine.host();
    let (token, replaced) = proposed(start_new(&host, &notes, None), false);
    // Asking writes one thing: that the damage was seen.
    let seen = directory.with_extension("damaged");
    let mut now = everything();
    assert!(now.remove(&seen).is_some());
    assert!(now == before, "asking changed a file");
    let before = everything();
    assert_eq!(replaced.history, earlier);
    assert_eq!(replaced.cause, AuditFault::Damaged);
    assert_eq!(Path::new(&replaced.directory), directory);
    assert_eq!(
        replaced.files,
        [PreservedFile::new("history.sqlite3", 8192)]
    );
    assert_eq!(proposed(start_new(&host, &notes, None), false).0, token);
    for wrong in ["", "yes", "new-history-0123456789abcdef"] {
        assert_eq!(
            proposed(start_new(&host, &notes, Some(wrong)), true).0,
            token
        );
    }
    assert!(everything() == before, "asking changed a file");

    // Each part of what the token covers.
    let but_the_reason = || {
        let mut files = everything();
        let reasons = ["damaged", "lost"].map(|cause| directory.with_extension(cause));
        let reasons = reasons.map(|reason| files.remove(&reason));
        assert_eq!(reasons.iter().flatten().count(), 1, "one refusal stands");
        files
    };
    let stale = |change: &dyn Fn(), back: &dyn Fn()| {
        change();
        let now = but_the_reason();
        let (other, _) = proposed(start_new(&machine.host(), &notes, Some(&token)), true);
        assert_ne!(other, token);
        assert!(but_the_reason() == now, "a stale approval changed a file");
        back();
    };
    let restore = || std::fs::write(&file, "x".repeat(8192)).unwrap();
    stale(
        &|| std::fs::write(&file, "y".repeat(8192)).unwrap(),
        &restore,
    );
    let beside = directory.join("history.sqlite3-wal");
    stale(
        &|| {
            std::fs::write(&beside, "").unwrap();
            chmod(&beside, 0o600);
        },
        &|| std::fs::remove_file(&beside).unwrap(),
    );
    let aside = machine.scratch.join("aside");
    stale(&|| std::fs::rename(&directory, &aside).unwrap(), &|| {
        std::fs::rename(&aside, &directory).unwrap();
    });
    let mut moved = notes.clone();
    moved.poll_backend = Some(norn_config::registry::PollBackend::Poll);
    let (other, _) = proposed(start_new(&host, &moved, Some(&token)), true);
    assert_ne!(other, token);
    // A file touched and not changed is the same file.
    restore();

    let settings = machine.settings(&notes);
    let report = start_new(&host, &notes, Some(&token)).unwrap();
    let Report::StartedNew {
        history, writable, ..
    } = &report
    else {
        panic!("{report:?}");
    };
    assert!(*writable);
    let now = machine.settings(&notes);
    assert_eq!(now.history.as_ref(), Some(history));
    assert_eq!(
        (now.detail, now.max_age_days),
        (settings.detail, settings.max_age_days)
    );
    let after = everything();
    for (path, bytes) in &before {
        if !path.starts_with(machine.dirs.config_dir()) {
            assert!(after[path] == *bytes, "{} changed", path.display());
        }
    }
    match start_new(&host, &notes, Some(&token)) {
        Err(Unrecovered::RecoveryIsEnough(found)) => assert_eq!(&found, history),
        other => panic!("{other:?}"),
    }
    record(&host, &notes).unwrap();
    drop(host);
    let path = machine.file(&notes);
    assert_eq!(
        marks(&path),
        [format!(
            "gap {{\"earlier\":\"{earlier}\",\"cause\":\"damaged\",\"files\":\"{}\"}}",
            directory.display()
        )]
    );
    assert_eq!(pending(&machine.host(), &notes), 1);
}

/// **An outcome the earlier history could not take is named in the gap**, and
/// in the proposal and the answer, and owed to no history afterwards.
#[test]
fn a_new_history_says_what_the_earlier_one_could_not_take() {
    let machine = Machine::new("new-owed");
    let notes = machine.register("notes");
    let host = machine.host();
    let change = record(&host, &notes).unwrap();
    let earlier = machine.named(&notes);
    lock(&host.slot(&earlier)).changes.owed.push_back(Owed::of(
        &change,
        ChangeEnding {
            outcome: Outcome::Interrupted,
            ..super::super::nothing_written(0)
        },
    ));
    std::fs::remove_dir_all(machine.dirs.history_dir(&earlier)).unwrap();
    let (token, replaced) = proposed(start_new(&host, &notes, None), false);
    assert_eq!(replaced.cause, AuditFault::Lost);
    assert!(replaced.files.is_empty());
    assert_eq!(replaced.unsaved_outcomes, std::slice::from_ref(&change));
    start_new(&host, &notes, Some(&token)).unwrap();
    record(&host, &notes).unwrap();
    assert!(!lock(&host.held).contains_key(&earlier));
    let said = marks(&machine.file(&notes)).remove(0);
    let named = format!("\"unsaved\":[{{\"id\":\"{change}\",\"outcome\":\"interrupted\"}}]");
    assert!(said.contains(&named), "{said}");
    assert!(!machine.dirs.history_dir(&earlier).exists());
}

/// **No cause but damage and loss is offered a new history**, and a vault
/// without one is told so.
#[test]
fn a_new_history_is_not_offered_for_any_other_cause() {
    let machine = Machine::new("new-refused");
    let notes = machine.register("notes");
    let host = machine.host();
    for asked in [recover(&host, &notes), start_new(&host, &notes, None)] {
        assert!(matches!(asked, Err(Unrecovered::NoHistory)), "{asked:?}");
    }
    assert_eq!(machine.on_disk(), 0);
    record(&host, &notes).unwrap();
    drop(host);
    let directory = machine.dirs.history_dir(&machine.named(&notes));
    chmod(&directory, 0o755);
    let refused = start_new(&machine.host(), &notes, None);
    let answer = refused
        .expect_err("not offered")
        .answer(&notes.name, &machine.dirs);
    let ErrorDetail::AuditRecoveryRefused { refused, .. } = answer.detail() else {
        panic!("{answer:?}");
    };
    assert!(
        matches!(refused, AuditRecoveryRefusal::Unusable { trouble, .. }
            if trouble.cause == AuditFault::NotPermitted),
        "{refused:?}"
    );
    assert!(answer.message().contains("offered only"), "{answer:?}");
    chmod(&directory, 0o700);
    let file = machine.file(&notes);
    let raise_the_version = |by: i64| {
        norn_db::rusqlite::Connection::open(&file)
            .unwrap()
            .execute(
                "UPDATE meta SET value = value + ?1 WHERE key = 'store_schema_version'",
                [by],
            )
            .unwrap();
    };
    raise_the_version(97);
    // Even where damage is remembered from before.
    History::remember_refusal(&file, LastingCause::Damaged, "met").unwrap();
    let before = files(machine.scratch.root());
    let host = machine.host();
    for asked in [
        recover(&host, &notes),
        start_new(&host, &notes, None),
        start_new(&host, &notes, Some("yes")),
    ] {
        assert_eq!(cause_of(asked), AuditFault::NewerFormat);
    }
    assert!(files(machine.scratch.root()) == before);
    raise_the_version(-97);
    recover(&host, &notes).unwrap();
    let id = machine.named(&notes);
    begin(&mut History::open(&file, &id).unwrap()).unwrap();
}

/// **A recovery that cannot have the vault to itself writes nothing.**
#[test]
fn a_held_vault_is_not_recovered() {
    let machine = Machine::new("recover-held");
    let notes = machine.register("notes");
    record(&machine.host(), &notes).unwrap();
    let before = files(machine.scratch.root());
    let host = machine.host();
    let elsewhere = || Err::<(), _>(RegistrationRefusal::Held(HeldBy::Work));
    let refused = host.recover(&notes, &unseen, elsewhere);
    assert!(matches!(refused, Err(Unrecovered::Held(_))), "{refused:?}");
    assert!(files(machine.scratch.root()) == before);
    std::fs::write(machine.file(&notes), "x".repeat(8192)).unwrap();
    let (token, _) = proposed(start_new(&host, &notes, None), false);
    let before = files(machine.scratch.root());
    let refused = host.start_new(&notes, Some(&token), elsewhere);
    assert!(matches!(refused, Err(Unrecovered::Held(_))), "{refused:?}");
    assert!(files(machine.scratch.root()) == before);
}

/// **A change holds its turn from before its files are staged until it is
/// done with**, so a recovery waits for it, and one asked for while a recovery
/// runs is refused as busy before it is staged.
#[test]
fn a_recorded_change_and_a_recovery_take_turns() {
    let machine = Machine::new("recover-turns");
    let notes = machine.register("notes");
    let mut host = machine.host();
    record(&host, &notes).unwrap();
    host.turns = super::super::turns::Turns::bounded_by(std::time::Duration::from_millis(50));
    let progress = crate::lifecycle::ApplyProgress::default();
    let recorder = || {
        super::super::JobRecorder::new(
            &host,
            &notes,
            (norn_wire::Verb::Set, "0.0.0+test", None),
            &progress,
            &unseen,
        )
    };
    let changing = recorder();
    for asked in [recover(&host, &notes), start_new(&host, &notes, None)] {
        assert!(
            matches!(
                asked,
                Err(Unrecovered::Held(RegistrationRefusal::Held(HeldBy::Work)))
            ),
            "{asked:?}"
        );
    }
    assert!(changing.reached().is_ok());
    drop(changing);
    recover(&host, &notes).unwrap();

    let turn = host.turns.recovery(&notes.name).unwrap();
    let refused = recorder().reached().expect_err("a recovery runs");
    assert_eq!(fault(&refused), AuditFault::Busy);
    drop(turn);
    assert!(recorder().reached().is_ok());
}

/// **A refused recovery changes no byte under an open handle either**: one the
/// host holds on a history that others can open is let go of with its log as
/// it stands, and what the log holds is there afterwards.
#[test]
fn a_refusal_leaves_the_log_of_an_open_history() {
    let machine = Machine::new("recover-open");
    let notes = machine.register("notes");
    let host = machine.host();
    for _ in 0..3 {
        record(&host, &notes).unwrap();
    }
    let directory = machine.dirs.history_dir(&machine.named(&notes));
    let log = directory.join("history.sqlite3-wal");
    assert!(std::fs::metadata(&log).unwrap().len() > 0);
    chmod(&directory, 0o755);
    let before = files(&directory);
    assert_eq!(cause_of(recover(&host, &notes)), AuditFault::NotPermitted);
    assert_eq!(
        cause_of(start_new(&host, &notes, None)),
        AuditFault::NotPermitted
    );
    assert!(files(&directory) == before, "a refusal folded the log in");
    chmod(&directory, 0o700);
    let Report::Recovered { settled, .. } = recover(&host, &notes).unwrap() else {
        panic!("not recovered");
    };
    assert_eq!(settled, 3);
}

/// **Damage that only a whole reading finds is remembered when a new history
/// is asked for**, as when a recovery meets it, so no later host records into
/// the damaged one.
#[test]
fn damage_found_without_an_approval_refuses_every_later_host() {
    let machine = Machine::new("new-remembers");
    let notes = machine.register("notes");
    for _ in 0..200 {
        record(&machine.host(), &notes).unwrap();
    }
    let path = machine.file(&notes);
    let mark = path.parent().unwrap().with_extension("damaged");
    tear(&path);
    std::fs::remove_file(&mark).unwrap_or_default();
    let host = machine.host();
    let (token, _) = proposed(start_new(&host, &notes, None), false);
    drop(host);
    assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Damaged));
    // What was remembered is no part of what is approved.
    let host = machine.host();
    start_new(&host, &notes, Some(&token)).expect("the token still holds");
    record(&host, &notes).unwrap();
}

/// **An approved new history that cannot be made says why**, and not that the
/// earlier one is well. The same approval works once the cause has passed.
#[test]
fn an_approved_new_history_that_cannot_be_made_says_so() {
    let machine = Machine::new("new-unmade");
    let notes = machine.register("notes");
    let host = machine.host();
    record(&host, &notes).unwrap();
    std::fs::write(machine.file(&notes), "x".repeat(8192)).unwrap();
    let (token, _) = proposed(start_new(&host, &notes, None), false);
    let audit = machine.dirs.audit_dir();
    chmod(&audit, 0o500);
    let answer = start_new(&host, &notes, Some(&token))
        .expect_err("nothing can be made there")
        .answer(&notes.name, &machine.dirs);
    chmod(&audit, 0o700);
    let ErrorDetail::AuditRecoveryRefused { refused, .. } = answer.detail() else {
        panic!("{answer:?}");
    };
    let AuditRecoveryRefusal::Unusable {
        trouble, history, ..
    } = refused
    else {
        panic!("{refused:?}");
    };
    assert_eq!((trouble.cause, history), (AuditFault::NotPermitted, &None));
    let said = answer.message();
    for part in [
        "could not be started",
        "is damaged",
        "`audit` directory",
        "same approval",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    for part in ["offered only", "--recover-audit"] {
        assert!(!said.contains(part), "{part}: {said}");
    }
    start_new(&host, &notes, Some(&token)).expect("the same approval");
    record(&host, &notes).unwrap();
}

/// **Files that change between the reading and the claim are not what was
/// approved**: nothing takes their place.
#[test]
fn files_changed_after_the_reading_stop_a_new_history() {
    let machine = Machine::new("new-moved");
    let notes = machine.register("notes");
    let host = machine.host();
    record(&host, &notes).unwrap();
    let earlier = machine.named(&notes);
    let path = machine.file(&notes);
    std::fs::write(&path, "x".repeat(8192)).unwrap();
    let (token, _) = proposed(start_new(&host, &notes, None), false);
    let changes = || {
        std::fs::write(&path, "y".repeat(8192)).unwrap();
        Ok(())
    };
    let refused = host.start_new(&notes, Some(&token), changes);
    let Err(Unrecovered::NotStarted { refusal, .. }) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(fault(&refusal), AuditFault::Busy);
    assert_eq!(machine.named(&notes), earlier);
    assert_eq!(machine.on_disk(), 1);
}

/// **A log cut under a running host is told by every recovery until one is
/// through**: the first finds damage, and the second, which could take what is
/// left for the whole, says and marks that entries may be missing.
#[test]
fn a_log_cut_under_a_host_is_told_and_marked() {
    let machine = Machine::new("recover-cut");
    let notes = machine.register("notes");
    record(&machine.host(), &notes).unwrap();
    let path = machine.file(&notes);
    let host = machine.host();
    for _ in 0..6 {
        record(&host, &notes).unwrap();
    }
    let log = path.with_file_name("history.sqlite3-wal");
    let frame = 24 + 4096;
    let frames = (std::fs::metadata(&log).unwrap().len() - 32) / frame;
    let mut cut = std::fs::read(&log).unwrap();
    cut.truncate(usize::try_from(32 + frame * (frames / 2)).unwrap());
    std::fs::write(&log, cut).unwrap();
    let told = (0..3).find_map(|_| recover(&host, &notes).ok());
    let Some(Report::Recovered { log_missing, .. }) = told else {
        panic!("{told:?}");
    };
    assert!(log_missing);
    let last = marks(&path).pop().unwrap();
    assert!(last.contains("\"log_missing\":true"), "{last}");
    record(&host, &notes).unwrap();
    let Report::Recovered { log_missing, .. } = recover(&host, &notes).unwrap() else {
        panic!("not recovered");
    };
    assert!(!log_missing, "told once");
}
