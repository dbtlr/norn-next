//! **A vault whose history refuses is brought back by a recovery, or by a new
//! history, and by nothing else**, over real vaults and real attachments: for
//! each cause, for a host that dies at each step, and beside running writes.
//! At each boundary the notes, the control files, the other vault and its
//! history, and the files of the earlier history are compared byte for byte.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use norn_testkit::process::{Run, RunStatus, Sandbox};
use norn_wire::{
    AuditFault, AuditLook, AuditRecoveryRefusal, ErrorDetail, ErrorEnvelope, FindParams, HistoryId,
    PollBackend, ReasonCode, RebuildParams, RegisterParams, RegistrationTarget, UnregisterParams,
    VaultChange, VaultName, VaultRecoverAuditParams, VaultRecoverAuditReport as Report, VaultRoot,
    VaultSetParams,
};

use crate::attach;
use crate::audit::{
    a_vault, address, applied, chmod, files, history_dir, records, setting, settings, trouble,
};

const CHILD: &str = "NORN_RECOVERY_CRASH_CHILD";
const ROOT: &str = "NORN_RECOVERY_CRASH_ROOT";
const ASK: &str = "NORN_RECOVERY_CRASH_ASK";

pub(crate) type Files = BTreeMap<PathBuf, Vec<u8>>;

/// The vault `notes`, and beside it on the same machine the vault `work`,
/// each with a history that holds one change.
pub(crate) struct Site {
    pub(crate) sandbox: Sandbox,
    pub(crate) vault: attach::Vault,
    pub(crate) work: PathBuf,
}

impl Site {
    pub(crate) fn new(label: &str) -> Self {
        let (sandbox, vault) = a_vault(label, &[("a.md", "a\n"), ("b.md", "b\n")]);
        let work = sandbox.work_dir().join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("w.md"), "w\n").unwrap();
        std::fs::write(work.join("x.md"), "x\n").unwrap();
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        write(&host, &vault, "a.md").expect("a first change");
        let root = VaultRoot::new(&work).unwrap();
        let other = norn_wire::Registration::new(other(), root);
        let other = host.vault_register(&RegisterParams::new(other)).unwrap();
        let name = other.registration.name;
        let _other_lease = attach::attach_and_wait(&host, &name);
        applied(host.set(norn_wire::SetParams::new(
            norn_wire::VaultAddress::name(name),
            norn_wire::ApplyMode::Apply,
            norn_wire::WriteTarget::path(norn_wire::DocumentPath::new("w.md").unwrap()),
            vec![norn_wire::FieldChange::set(
                "status",
                norn_wire::AuthoredValue::string("done"),
            )],
        )))
        .expect("the other vault's change");
        drop((_lease, _other_lease));
        drop(host);
        Site {
            sandbox,
            vault,
            work,
        }
    }

    pub(crate) fn history(&self) -> HistoryId {
        settings(&self.vault).history.expect("a history")
    }

    /// Everything a recovery must not touch: both vaults, and the other one's
    /// history with what stands beside it.
    fn untouched(&self) -> Files {
        let own = self.history();
        let histories = files(&self.vault.dirs().audit_dir())
            .into_iter()
            .filter(|(path, _)| {
                let work = self.history_of(&other());
                path.to_string_lossy().contains(work.as_str())
                    && !path.to_string_lossy().contains(own.as_str())
            });
        files(self.vault.path())
            .into_iter()
            .chain(files(&self.work))
            .chain(histories)
            .collect()
    }

    pub(crate) fn history_of(&self, name: &VaultName) -> HistoryId {
        norn_config::registry::read(&self.vault.dirs())
            .unwrap()
            .audit(name)
            .unwrap()
            .history
            .unwrap()
    }

    /// The files of the history `id`, and what stands beside its directory.
    pub(crate) fn of_history(&self, id: &HistoryId) -> Files {
        files(&self.vault.dirs().audit_dir())
            .into_iter()
            .filter(|(path, _)| path.to_string_lossy().contains(id.as_str()))
            .collect()
    }

    pub(crate) fn registry(&self) -> Vec<u8> {
        std::fs::read(self.vault.dirs().config_dir().join("registry.toml")).unwrap()
    }

    /// Put a good copy of the history aside, as a backup.
    fn back_up(&self) -> PathBuf {
        let backup = self.sandbox.work_dir().join("backup");
        copy(&history_dir(&self.vault), &backup);
        backup
    }
}

pub(crate) fn other() -> VaultName {
    VaultName::new("work").unwrap()
}

/// A copy of a history's directory, open to its owner alone.
fn copy(from: &Path, to: &Path) {
    if to.exists() {
        std::fs::remove_dir_all(to).unwrap();
    }
    std::fs::create_dir(to).unwrap();
    chmod(to, 0o700);
    for file in files(from).into_keys() {
        std::fs::copy(&file, to.join(file.file_name().unwrap())).unwrap();
    }
}

fn overwrite(directory: &Path) {
    for file in files(directory).into_keys() {
        std::fs::write(file, [0xa5; 8192]).unwrap();
    }
}

static WRITES: AtomicUsize = AtomicUsize::new(0);

/// Change `at` to a value of its own.
pub(crate) fn write(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    at: &str,
) -> Result<String, ErrorEnvelope> {
    let value = format!("v{}", WRITES.fetch_add(1, Ordering::Relaxed));
    applied(host.set(setting(vault, at, "status", &value))).map(|record| {
        assert_eq!(record.unsaved, None);
        record.id.expect("a record").to_string()
    })
}

fn refused_for(answer: Result<String, ErrorEnvelope>) -> AuditFault {
    let refused = answer.expect_err("nothing is written unrecorded");
    match refused.detail() {
        ErrorDetail::AuditUnavailable { cause, .. } => *cause,
        other => panic!("{other:?}"),
    }
}

fn target(vault: &attach::Vault) -> RegistrationTarget {
    RegistrationTarget::Name(vault.name().clone())
}

pub(crate) fn recover(
    host: &attach::ServingHost,
    vault: &attach::Vault,
) -> Result<Report, ErrorEnvelope> {
    host.vault_recover_audit(&VaultRecoverAuditParams::recover(target(vault)))
}

fn start_new(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    approve: Option<&str>,
) -> Result<Report, ErrorEnvelope> {
    let approve = approve.map(str::to_owned);
    host.vault_recover_audit(&VaultRecoverAuditParams::start_new(target(vault), approve))
}

fn why(refused: Result<Report, ErrorEnvelope>) -> AuditRecoveryRefusal {
    let refused = refused.expect_err("a refusal");
    assert_eq!(refused.code(), &ReasonCode::VaultAuditRecoveryRefused);
    match refused.detail() {
        ErrorDetail::AuditRecoveryRefused { refused, .. } => refused.clone(),
        other => panic!("{other:?}"),
    }
}

fn token(refused: Result<Report, ErrorEnvelope>) -> String {
    match why(refused) {
        AuditRecoveryRefusal::NewHistoryUnapproved { approval, .. }
        | AuditRecoveryRefusal::ApprovalStale { approval, .. } => approval,
        other => panic!("{other:?}"),
    }
}

fn unusable_for(refused: Result<Report, ErrorEnvelope>) -> AuditFault {
    match why(refused) {
        AuditRecoveryRefusal::Unusable { trouble, .. } => trouble.cause,
        other => panic!("{other:?}"),
    }
}

/// How many notes a read of the vault finds.
fn reads(host: &attach::ServingHost, vault: &attach::Vault) -> usize {
    let found = host.find(&FindParams::new(address(vault))).expect("a read");
    found.answer.report.page.rows.len()
}

/// The kinds of the history's marks, in order.
fn marks(vault: &attach::Vault) -> Vec<String> {
    let file = history_dir(vault).join("history.sqlite3");
    let norn_db::Attempt::Connected(connection) = norn_db::connect(&file).unwrap() else {
        panic!("the history does not open");
    };
    let mut statement = connection
        .prepare("SELECT mark FROM entries WHERE mark IS NOT NULL ORDER BY position")
        .unwrap();
    let found = statement.query_map([], |row| row.get(0)).unwrap();
    found.map(Result::unwrap).collect()
}

/// **For each cause: writes are refused and reads work, a recovery while it
/// stands is refused for it and changes nothing, and one after it has passed
/// lets the next change be recorded.** A new history is offered for damage and
/// loss alone.
#[test]
fn each_cause_is_recovered_from_once_it_has_passed() {
    type Break = fn(&Path) -> Box<dyn std::any::Any>;
    type Correct = fn(&Path, &Path);
    let restored: Correct = |directory, backup| copy(backup, directory);
    let causes: [(AuditFault, Break, Correct); 5] = [
        (
            AuditFault::NotPermitted,
            |directory| {
                chmod(directory, 0o755);
                Box::new(())
            },
            |directory, _| chmod(directory, 0o700),
        ),
        (
            AuditFault::Busy,
            |directory| {
                let file = directory.join("history.sqlite3");
                let norn_db::Attempt::Connected(other) = norn_db::connect(&file).unwrap() else {
                    panic!("the history does not open");
                };
                other.execute_batch("BEGIN IMMEDIATE").unwrap();
                Box::new(other)
            },
            |_, _| (),
        ),
        (
            AuditFault::NewerFormat,
            |directory| {
                raise_the_version(directory, 97);
                Box::new(())
            },
            |directory, _| raise_the_version(directory, -97),
        ),
        (
            AuditFault::Damaged,
            |directory| {
                overwrite(directory);
                Box::new(())
            },
            restored,
        ),
        (
            AuditFault::Lost,
            |directory| {
                std::fs::remove_dir_all(directory).unwrap();
                Box::new(())
            },
            restored,
        ),
    ];
    std::thread::scope(|scope| {
        for (cause, arrange, correct) in causes {
            scope.spawn(move || recovered_from(cause, arrange, correct));
        }
    });
}

fn raise_the_version(directory: &Path, by: i64) {
    let file = directory.join("history.sqlite3");
    let norn_db::Attempt::Connected(connection) = norn_db::connect(&file).unwrap() else {
        panic!("the history does not open");
    };
    let sql = format!("UPDATE meta SET value = value + {by} WHERE key = 'store_schema_version'");
    connection.execute_batch(&sql).unwrap();
}

fn recovered_from(
    cause: AuditFault,
    arrange: fn(&Path) -> Box<dyn std::any::Any>,
    correct: fn(&Path, &Path),
) {
    let site = Site::new(&format!("recover-{cause}"));
    let vault = &site.vault;
    let directory = history_dir(vault);
    let backup = site.back_up();
    let held = arrange(&directory);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let (untouched, registry) = (site.untouched(), site.registry());
    assert_eq!(refused_for(write(&host, vault, "a.md")), cause);
    let stood = site.of_history(&site.history());

    assert_eq!(unusable_for(recover(&host, vault)), cause);
    let lasting = matches!(cause, AuditFault::Damaged | AuditFault::Lost);
    match (lasting, start_new(&host, vault, None)) {
        (true, asked) => drop(token(asked)),
        (false, asked) if cause == AuditFault::Busy => {
            // Nothing is wrong with it but who holds it.
            assert!(matches!(
                why(asked),
                AuditRecoveryRefusal::RecoveryIsEnough { .. }
            ));
        }
        (false, asked) => assert_eq!(unusable_for(asked), cause),
    }
    if cause != AuditFault::Busy {
        let now = site.of_history(&site.history());
        assert!(now == stood, "{cause}: a refused recovery changed a file");
    }
    assert_eq!(refused_for(write(&host, vault, "a.md")), cause);
    assert_eq!(reads(&host, vault), 2);
    assert!(site.untouched() == untouched, "{cause}");
    assert_eq!(site.registry(), registry);
    let met = trouble(&host, vault).expect("a status says so");
    assert_eq!((met.cause, met.writes_refused), (cause, true));
    let looks_sound = matches!(met.look, Some(AuditLook::NothingWrong { .. }));
    assert_eq!(looks_sound, cause == AuditFault::Busy, "{met:?}");

    drop(held);
    correct(&directory, &backup);
    if lasting {
        // Putting a good copy back is not a recovery.
        assert_eq!(refused_for(write(&host, vault, "a.md")), cause);
        let met = trouble(&host, vault).expect("still refused");
        assert!(matches!(met.look, Some(AuditLook::NothingWrong { .. })));
    }
    let Report::Recovered {
        writable, history, ..
    } = recover(&host, vault).unwrap()
    else {
        panic!("not recovered");
    };
    assert!(writable);
    assert_eq!(history, site.history());
    assert_eq!(trouble(&host, vault), None);
    assert_eq!(reads(&host, vault), 2);
    assert!(site.untouched() == untouched, "{cause}");
    assert_eq!(site.registry(), registry);
    let id = write(&host, vault, "a.md").expect("recorded again");
    let stored = records(vault);
    assert_eq!(stored.last().unwrap().id, id);
    assert!(stored.iter().all(|record| record.outcome == "complete"));

    // A healthy history is recovered too, and says so once more.
    recover(&host, vault).unwrap();
    assert_eq!(marks(vault), ["recovery", "recovery"], "{cause}");
}

/// The child: ask for a recovery, or for a new history and then approve it,
/// and die where the environment says.
#[test]
fn recovery_crash_child() {
    let Some(root) = std::env::var_os(CHILD) else {
        return;
    };
    let root = attach::accepted_harness_root(&root, ROOT);
    let vault = attach::Vault::adopt(&root).unmeasured();
    let host = vault.host();
    if std::env::var(ASK).as_deref() == Ok("start-new") {
        let approval = token(start_new(&host, &vault, None));
        start_new(&host, &vault, Some(&approval)).unwrap();
    } else {
        recover(&host, &vault).unwrap();
    }
}

fn dies_at(site: &Site, ask: &str, step: &str) {
    let root = site.sandbox.work_dir().join("attached");
    let token = attach::issue_harness_token(&root);
    let output = Run::new(
        &site.sandbox,
        std::env::current_exe().expect("this test binary"),
    )
    .arg("--exact")
    .arg("audit_recovery::recovery_crash_child")
    .arg("--nocapture")
    .env(CHILD, &root)
    .env(ROOT, token)
    .env(ASK, ask)
    .env("NORN_AUDIT_STOP_AT", step)
    .deadline(Duration::from_secs(60))
    .wait()
    .expect("the child runs");
    assert!(
        matches!(output.status, RunStatus::Signaled(_)),
        "{ask} {step}: {:?}\n{}",
        output.status,
        output.stderr_text()
    );
}

/// **A host killed at any step of a recovery leaves the refusal or a finished
/// recovery, and the recovery can be run again.**
#[test]
fn a_recovery_killed_at_any_step_is_run_again() {
    let steps = ["checked", "caught-up", "marked", "cleared"];
    std::thread::scope(|scope| {
        for step in steps {
            scope.spawn(move || {
                let site = Site::new(&format!("recover-killed-{step}"));
                let vault = &site.vault;
                let directory = history_dir(vault);
                let backup = site.back_up();
                overwrite(&directory);
                {
                    let host = vault.host();
                    let _lease = attach::attach_and_wait(&host, vault.name());
                    assert_eq!(
                        refused_for(write(&host, vault, "a.md")),
                        AuditFault::Damaged
                    );
                }
                copy(&backup, &directory);
                let (untouched, registry) = (site.untouched(), site.registry());
                let stood = site.of_history(&site.history());
                dies_at(&site, "recover", step);
                assert!(site.untouched() == untouched, "{step}");
                assert_eq!(site.registry(), registry, "{step}");
                if step == "checked" {
                    assert!(site.of_history(&site.history()) == stood);
                }

                let host = vault.host();
                let _lease = attach::attach_and_wait(&host, vault.name());
                let next = write(&host, vault, "a.md");
                let done = step == "cleared";
                if !done {
                    assert_eq!(refused_for(next), AuditFault::Damaged, "{step}");
                } else {
                    next.expect("the recovery had finished");
                }
                recover(&host, vault).unwrap();
                let id = write(&host, vault, "a.md").expect("recorded again");
                assert_eq!(records(vault).last().unwrap().id, id);
                let twice = matches!(step, "marked" | "cleared");
                assert_eq!(marks(vault).len(), 1 + usize::from(twice), "{step}");
            });
        }
    });
}

/// **A host killed at any step of starting a new history leaves the vault on
/// one history or on the other**, with the earlier one's files as they stood,
/// and what was approved can be asked again.
#[test]
fn a_new_history_killed_at_any_step_is_one_or_the_other() {
    let steps = ["approved", "created", "named"];
    std::thread::scope(|scope| {
        for (step, lost) in steps
            .into_iter()
            .flat_map(|step| [(step, false), (step, true)])
        {
            scope.spawn(move || {
                let site = Site::new(&format!("new-killed-{step}-{lost}"));
                let vault = &site.vault;
                let earlier = site.history();
                match lost {
                    true => std::fs::remove_dir_all(history_dir(vault)).unwrap(),
                    false => overwrite(&history_dir(vault)),
                }
                let cause = [AuditFault::Damaged, AuditFault::Lost][usize::from(lost)];
                {
                    let host = vault.host();
                    let _lease = attach::attach_and_wait(&host, vault.name());
                    assert_eq!(refused_for(write(&host, vault, "a.md")), cause);
                }
                let (untouched, registry) = (site.untouched(), site.registry());
                let stood = site.of_history(&earlier);
                dies_at(&site, "start-new", step);
                assert!(site.untouched() == untouched, "{step}");
                assert!(site.of_history(&earlier) == stood, "{step}");
                let named = step == "named";
                assert_eq!(site.registry() != registry, named, "{step}");
                assert_eq!(site.history() != earlier, named);
                let on_disk = norn_store::audit::History::ids_under(&vault.dirs().audit_dir())
                    .unwrap()
                    .len();
                let made = usize::from(step != "approved");
                assert_eq!(on_disk, 2 + made, "{step}");

                let host = vault.host();
                let _lease = attach::attach_and_wait(&host, vault.name());
                if named {
                    assert!(matches!(
                        why(start_new(&host, vault, None)),
                        AuditRecoveryRefusal::RecoveryIsEnough { .. }
                    ));
                } else {
                    assert_eq!(refused_for(write(&host, vault, "a.md")), cause);
                    let approval = token(start_new(&host, vault, None));
                    start_new(&host, vault, Some(&approval)).unwrap();
                }
                let id = write(&host, vault, "a.md").expect("recorded");
                assert_eq!(marks(vault), ["gap"], "{step}");
                assert_eq!(records(vault)[0].id, id);
                assert_eq!(records(vault).len(), 1);
                assert!(site.of_history(&earlier) == stood, "{step}");
                assert_eq!(reads(&host, vault), 2);
            });
        }
    });
}

/// **The gap and the recovery marks outlive everything that is not the
/// history**: a restart, a rebuild of the index, and the registration.
#[test]
fn the_marks_survive_a_restart_a_rebuild_and_an_unregistration() {
    let site = Site::new("recovery-marks");
    let vault = &site.vault;
    std::fs::remove_dir_all(history_dir(vault)).unwrap();
    {
        let host = vault.host();
        let approval = token(start_new(&host, vault, None));
        start_new(&host, vault, Some(&approval)).unwrap();
        recover(&host, vault).unwrap();
    }
    let expected = ["gap", "recovery"];
    assert_eq!(marks(vault), expected);
    let kept = site.back_up();
    {
        let host = vault.host();
        let _ = host
            .vault_rebuild(&RebuildParams::new(address(vault)))
            .expect("a host")
            .expect("a rebuild");
        attach::wait_for_ready(&host, vault.name(), attach::READY_LIMIT);
    }
    assert_eq!(marks(vault), expected);
    let archive = history_dir(vault);
    let host = vault.host();
    let params = UnregisterParams::new(vault.name().clone());
    crate::audit::past_spawns(|| host.vault_unregister(&params)).unwrap();
    let stored = |directory: &Path| std::fs::read(directory.join("history.sqlite3")).unwrap();
    assert!(stored(&archive) == stored(&kept));
}

/// **Recoveries, writes and detaches at once leave every write whole.** A
/// recovery takes no running write for one a stopped host left, two of them
/// each leave a mark, and a write that waits is not refused.
#[test]
fn a_recovery_never_runs_beside_a_write() {
    const WRITERS: usize = 4;
    const EACH: usize = 12;
    let names: Vec<String> = (0..WRITERS).map(|index| format!("n{index}.md")).collect();
    let notes: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "n\n")).collect();
    let (_sandbox, vault) = a_vault("recover-beside", &notes);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    write(&host, &vault, "n0.md").unwrap();
    let recoveries = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (host, vault, recoveries) = (&host, &vault, &recoveries);
        for name in &names {
            scope.spawn(move || {
                for _ in 0..EACH {
                    write(host, vault, name).expect("a write is not refused");
                }
            });
        }
        for _ in 0..2 {
            scope.spawn(move || {
                for _ in 0..6 {
                    let Report::Recovered { settled, saved, .. } = recover(host, vault).unwrap()
                    else {
                        panic!("not recovered");
                    };
                    assert_eq!((settled, saved), (0, 0), "a running write was settled");
                    recoveries.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    let stored = records(&vault);
    assert_eq!(stored.len(), 1 + WRITERS * EACH);
    assert!(stored.iter().all(|record| record.outcome == "complete"));
    assert_eq!(marks(&vault).len(), recoveries.into_inner());

    // Each of these detaches the vault, which a recovery neither waits for
    // nor disturbs.
    drop(_lease);
    let recoveries = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (host, vault, recoveries) = (&host, &vault, &recoveries);
        scope.spawn(move || {
            for index in 0..6 {
                let backend = match index % 2 {
                    0 => VaultChange::set(PollBackend::Poll),
                    _ => VaultChange::clear(),
                };
                let params = VaultSetParams::new(vault.name().clone()).with_poll_backend(backend);
                host.vault_set(&params).expect("the edit");
                drop(attach::attach_and_wait(host, vault.name()));
            }
        });
        scope.spawn(move || {
            for _ in 0..12 {
                recover(host, vault).expect("a recovery beside a detach");
                recoveries.fetch_add(1, Ordering::Relaxed);
            }
        });
    });
    assert_eq!(recoveries.into_inner(), 12);
    let _lease = attach::attach_and_wait(&host, vault.name());
    write(&host, &vault, "n0.md").expect("a write after them all");
}

/// **Another process that maintains the vault keeps a recovery from
/// writing**: what is pending there may be its own.
#[test]
fn a_vault_another_process_maintains_is_not_recovered() {
    let site = Site::new("recover-maintained");
    let vault = &site.vault;
    let before = site.of_history(&site.history());
    let lock = vault
        .dirs()
        .derived_dir(vault.name())
        .join("maintainer.lock");
    let norn_fs::Acquisition::Acquired(held) = norn_fs::try_acquire(&lock).unwrap() else {
        panic!("the lock is held");
    };
    let host = vault.host();
    let refused = recover(&host, vault).expect_err("held elsewhere");
    assert_eq!(refused.code(), &ReasonCode::HostMaintainerContended);
    assert!(site.of_history(&site.history()) == before);
    drop(held);
    recover(&host, vault).unwrap();
}
