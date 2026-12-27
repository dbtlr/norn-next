#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing histories and the registry file.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use norn_config::registry::{AuditMaxAge, VaultRoot};
use norn_store::audit::{Capture, Change, Ending, Outcome, mint_record_id};
use norn_testkit::scratch::Scratch;
use norn_wire::{RecordId, RootIdentity, Verb};

use super::*;

/// A mark that says nothing more than that it was saved.
const MARK: Mark = Mark::Recovery {
    cause: None,
    log_missing: false,
    unsaved: Vec::new(),
};

/// One machine: its config and data bases.
pub(super) struct Machine {
    pub(super) scratch: Scratch,
    pub(super) dirs: ConfigDirs,
}

impl Machine {
    pub(super) fn new(label: &str) -> Self {
        let scratch = Scratch::new(&format!("norn-host-audit-{label}"));
        let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
        Machine { scratch, dirs }
    }

    pub(super) fn register(&self, name: &str) -> Registration {
        let registration = Registration::new(
            VaultName::new(name).unwrap(),
            VaultRoot::new(self.scratch.join(name)).unwrap(),
        );
        norn_config::registry::mutate(&self.dirs, |registry| {
            registry.insert(registration.clone());
            Ok(())
        })
        .unwrap();
        registration
    }

    /// A host's histories, as one just started holds them.
    pub(super) fn host(&self) -> AuditHistories {
        AuditHistories::new(self.dirs.clone())
    }

    pub(super) fn settings(&self, registration: &Registration) -> AuditSettings {
        norn_config::registry::read(&self.dirs)
            .unwrap()
            .audit(&registration.name)
            .unwrap()
    }

    pub(super) fn named(&self, registration: &Registration) -> HistoryId {
        self.settings(registration)
            .history
            .expect("a named history")
    }

    pub(super) fn file(&self, registration: &Registration) -> PathBuf {
        history_file(&self.dirs, &self.named(registration))
    }

    pub(super) fn on_disk(&self) -> usize {
        History::ids_under(&self.dirs.audit_dir()).unwrap().len()
    }
}

/// Save a change of no target as pending.
pub(super) fn begin(history: &mut History) -> Result<RecordId, AuditError> {
    let id = mint_record_id()?;
    history.begin(
        &Change {
            id: &id,
            started: SystemTime::now(),
            command: Verb::Set,
            forced: false,
            root: &RootIdentity::from_device_and_inode(1, 2),
            build: "0.0.0+test",
            approval: None,
            skipped: &[],
            targets: &[],
        },
        Capture::Metadata,
    )?;
    Ok(id)
}

pub(super) fn record(
    host: &AuditHistories,
    registration: &Registration,
) -> Result<RecordId, AuditFault> {
    host.record(registration, |history, _| begin(history))
        .map_err(|error| match error {
            AuditError::Refused(refusal) => fault(&refusal),
            other => panic!("{other}"),
        })
}

pub(super) fn pending(host: &AuditHistories, registration: &Registration) -> usize {
    host.record(registration, |history, _| Ok(history.pending()?.len()))
        .unwrap()
}

pub(super) fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Overwrite the middle of the database, past what an open reads.
pub(super) fn tear(path: &Path) {
    let mut bytes = std::fs::read(path).unwrap();
    let page = 4096;
    let from = bytes.len() - 3 * page;
    bytes[from..from + page].fill(0xa5);
    std::fs::write(path, bytes).unwrap();
}

/// **The first recorded change makes the history, names it, and stores
/// metadata.** Every later one, across restarts, uses that history.
#[test]
fn the_first_record_creates_the_history_the_registration_names() {
    let machine = Machine::new("create");
    let notes = machine.register("notes");
    let host = machine.host();
    assert_eq!(machine.settings(&notes), AuditSettings::default());
    assert_eq!(machine.on_disk(), 0);
    host.record(&notes, |history, detail| {
        assert_eq!(detail, AuditDetail::Metadata);
        begin(history)
    })
    .unwrap();
    let named = machine.named(&notes);
    record(&host, &notes).unwrap();
    drop(host);
    let restarted = machine.host();
    record(&restarted, &notes).unwrap();
    assert_eq!(pending(&restarted, &notes), 3);
    assert_eq!(machine.named(&notes), named);
    assert_eq!(machine.on_disk(), 1);
}

/// **Two vaults have two histories, and so do two machines over one vault
/// root**, each with settings of its own.
#[test]
fn vaults_and_machines_are_isolated() {
    let (here, there) = (Machine::new("here"), Machine::new("there"));
    let notes = here.register("notes");
    let work = here.register("work");
    // The same vault folder, registered on another machine.
    norn_config::registry::mutate(&there.dirs, |registry| {
        registry.insert(notes.clone());
        Ok(())
    })
    .unwrap();
    norn_config::registry::mutate(&here.dirs, |registry| {
        registry.set_audit(
            &notes.name,
            AuditSettings::new(AuditDetail::Full, AuditMaxAge::new(7).ok(), None),
        );
        Ok(())
    })
    .unwrap();
    let (host, other) = (here.host(), there.host());
    record(&host, &notes).unwrap();
    record(&host, &notes).unwrap();
    record(&host, &work).unwrap();
    record(&other, &notes).unwrap();
    assert_eq!(
        (
            pending(&host, &notes),
            pending(&host, &work),
            pending(&other, &notes)
        ),
        (2, 1, 1)
    );
    let ids = [here.named(&notes), here.named(&work), there.named(&notes)];
    assert!(ids[0] != ids[1] && ids[0] != ids[2] && ids[1] != ids[2]);
    let level = |host: &AuditHistories, of| host.record(of, |_, detail| Ok(detail)).unwrap();
    assert_eq!(level(&host, &notes), AuditDetail::Full);
    assert_eq!(level(&host, &work), AuditDetail::Metadata);
    assert_eq!(level(&other, &notes), AuditDetail::Metadata);
}

/// Copy a closed history's directory, or put one in place of another.
pub(super) fn copy_directory(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    chmod(to, 0o700);
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

/// **Damage and loss are refused until they are forgotten, even once a good
/// copy of the whole directory is back**, in the process that met them and in
/// the next. Nothing takes the history's place meanwhile, and the
/// installation check says the same.
#[test]
fn a_restored_history_is_refused_until_the_refusal_is_forgotten() {
    for cause in [AuditFault::Damaged, AuditFault::Lost] {
        let machine = Machine::new("restored");
        let notes = machine.register("notes");
        for _ in 0..200 {
            record(&machine.host(), &notes).unwrap();
        }
        let id = machine.named(&notes);
        let directory = machine.dirs.history_dir(&id);
        let backup = machine.scratch.join("backup");
        copy_directory(&directory, &backup);

        let host = machine.host();
        match cause {
            AuditFault::Lost => {
                // While the host holds it open.
                record(&host, &notes).unwrap();
                std::fs::remove_dir_all(&directory).unwrap();
                assert_eq!(record(&host, &notes), Err(cause));
            }
            _ => {
                tear(&machine.file(&notes));
                let read = host.record(&notes, |history, _| history.pending());
                assert!(read.is_err());
                std::fs::remove_dir_all(&directory).unwrap();
            }
        }
        // Damage stays damage, though the files are gone too by now.
        assert_eq!(record(&machine.host(), &notes), Err(cause));
        copy_directory(&backup, &directory);
        for host in [&host, &machine.host()] {
            assert_eq!(record(host, &notes), Err(cause));
            let judged = judge_at_rest(&machine.dirs, &id).unwrap_err();
            assert_eq!(fault(&judged), cause);
        }
        assert_eq!((machine.named(&notes), machine.on_disk()), (id.clone(), 1));

        host.forget_refusal(&id).unwrap();
        assert_eq!(pending(&host, &notes), 200);
        drop(host);
        assert_eq!(pending(&machine.host(), &notes), 200);
    }
}

/// **A volume that is not mounted loses nothing for good.** The vault's
/// writes are refused as lost while its surroundings are gone, even after
/// another vault has made a history in the empty mount point, and go on once
/// they are back, in the same process and the next.
#[test]
fn an_unmounted_volume_is_not_remembered_as_a_loss() {
    let machine = Machine::new("unmounted");
    let notes = machine.register("notes");
    let host = machine.host();
    record(&host, &notes).unwrap();
    let id = machine.named(&notes);
    // The data directory's volume, and the audit directory's alone.
    for mounted in [
        machine.dirs.data_dir().to_path_buf(),
        machine.dirs.audit_dir(),
    ] {
        let aside = machine.scratch.join("volume");
        let mount_point = machine.scratch.join("mount-point");
        std::fs::rename(&mounted, &aside).unwrap();
        assert_eq!(record(&host, &notes), Err(AuditFault::Lost));
        std::fs::create_dir(&mounted).unwrap();
        chmod(&mounted, 0o700);
        for host in [&host, &machine.host()] {
            assert_eq!(record(host, &notes), Err(AuditFault::Lost));
            let judged = judge_at_rest(&machine.dirs, &id).unwrap_err();
            assert!(judged.to_string().contains("not mounted"), "{judged}");
        }
        let other = machine.register("other");
        record(&machine.host(), &other).unwrap();
        assert_eq!(record(&host, &notes), Err(AuditFault::Lost));

        std::fs::rename(&mounted, &mount_point).unwrap();
        std::fs::rename(&aside, &mounted).unwrap();
        std::fs::remove_dir_all(&mount_point).unwrap();
        record(&host, &notes).unwrap();
        record(&machine.host(), &notes).unwrap();
    }
    assert_eq!(pending(&host, &notes), 5);
}

/// A refusal that could not be written down still stands in the process that
/// met it, until it is forgotten.
#[test]
fn an_unwritable_mark_is_remembered_in_the_process() {
    let machine = Machine::new("unwritable-mark");
    let notes = machine.register("notes");
    record(&machine.host(), &notes).unwrap();
    let id = machine.named(&notes);
    let directory = machine.dirs.history_dir(&id);
    let backup = machine.scratch.join("backup");
    copy_directory(&directory, &backup);
    std::fs::remove_dir_all(&directory).unwrap();
    let host = machine.host();
    chmod(&machine.dirs.audit_dir(), 0o500);
    assert_eq!(record(&host, &notes), Err(AuditFault::Lost));
    chmod(&machine.dirs.audit_dir(), 0o700);
    copy_directory(&backup, &directory);
    assert_eq!(record(&host, &notes), Err(AuditFault::Lost));
    host.forget_refusal(&id).unwrap();
    record(&host, &notes).unwrap();
}

/// **What stands beside a history is never taken for one.**
#[test]
fn marks_and_anchors_are_not_histories() {
    let machine = Machine::new("beside");
    let notes = machine.register("notes");
    let host = machine.host();
    record(&host, &notes).unwrap();
    let id = machine.named(&notes);
    std::fs::remove_dir_all(machine.dirs.history_dir(&id)).unwrap();
    assert_eq!(record(&host, &notes), Err(AuditFault::Lost));
    let mut beside: Vec<String> = std::fs::read_dir(machine.dirs.audit_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    beside.sort();
    assert_eq!(beside, [format!("{id}.anchor"), format!("{id}.lost")]);
    // The lost one is known by them, once.
    assert_eq!(machine.on_disk(), 1);
}

/// **Two registrations that name one history both refuse to write, and no
/// other vault does.** Nothing is remembered against the history, and taking
/// the name out of one entry gives that vault a history of its own.
#[test]
fn a_shared_history_refuses_its_vaults_alone() {
    let machine = Machine::new("shared");
    let [notes, copy, work] = ["notes", "copy", "work"].map(|name| machine.register(name));
    let host = machine.host();
    record(&host, &notes).unwrap();
    let id = machine.named(&notes);
    let name_history = |of: &Registration, history: Option<HistoryId>| {
        norn_config::registry::mutate(&machine.dirs, |registry| {
            let mut settings = registry.audit(&of.name).unwrap();
            settings.history = history;
            registry.set_audit(&of.name, settings);
            Ok(())
        })
        .unwrap();
    };
    name_history(&copy, Some(id.clone()));
    for host in [&host, &machine.host()] {
        for (vault, other) in [(&notes, "`copy`"), (&copy, "`notes`")] {
            let refusal = host.record(vault, |history, _| begin(history)).unwrap_err();
            let says = refusal.to_string();
            assert!(
                says.contains(other) && says.contains("remove `audit_history`"),
                "{says}"
            );
            let registry = norn_config::registry::read(&machine.dirs).unwrap();
            let marked = host.mark_change(&registry, &vault.name, &MARK);
            assert_eq!(
                marked.map_err(|refusal| fault(&refusal)),
                Err(AuditFault::Io)
            );
        }
        record(host, &work).unwrap();
    }
    name_history(&copy, None);
    record(&host, &copy).unwrap();
    record(&host, &notes).unwrap();
    assert_ne!(machine.named(&copy), id);
    assert_eq!(machine.named(&notes), id);
    let counts = [&notes, &copy, &work].map(|vault| pending(&host, vault));
    assert_eq!(counts, [2, 1, 2]);
}

/// **Damage a use meets refuses every later one, in this process and the
/// next**, though an open alone would not see it.
#[test]
fn damage_met_once_refuses_from_then_on() {
    let machine = Machine::new("damage");
    let notes = machine.register("notes");
    let host = machine.host();
    for _ in 0..200 {
        record(&host, &notes).unwrap();
    }
    drop(host);
    let path = machine.file(&notes);
    tear(&path);
    let torn = std::fs::read(&path).unwrap();
    let host = machine.host();
    assert!(
        judge_at_rest(&machine.dirs, &machine.named(&notes)).is_ok(),
        "the damage is one an open does not read"
    );
    let read_all = |host: &AuditHistories| {
        host.record(&notes, |history, _| history.pending())
            .map_err(|error| match error {
                AuditError::Refused(refusal) => fault(&refusal),
                other => panic!("{other}"),
            })
            .map(|found| found.len())
    };
    assert_eq!(read_all(&host), Err(AuditFault::Damaged));
    assert_eq!(record(&host, &notes), Err(AuditFault::Damaged));
    assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Damaged));
    assert_eq!(machine.on_disk(), 1);
    assert!(std::fs::read(&path).unwrap() == torn, "a refusal wrote");
}

/// **A damaged header is damage from the first look on**, for the check and
/// for a use, and is remembered, where SQLite calls it a passing error.
#[test]
fn a_damaged_header_is_damage_and_is_remembered() {
    for (at, value) in [(18, 3), (47, 5)] {
        let machine = Machine::new("header");
        let notes = machine.register("notes");
        record(&machine.host(), &notes).unwrap();
        let (id, path) = (machine.named(&notes), machine.file(&notes));
        let good = std::fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[at] = value;
        std::fs::write(&path, bad).unwrap();
        let judged = judge_at_rest(&machine.dirs, &id).unwrap_err();
        assert_eq!(fault(&judged), AuditFault::Damaged, "byte {at}: {judged}");
        assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Damaged));
        std::fs::write(&path, good).unwrap();
        assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Damaged));
    }
}

/// A history under another ID than its registration names is damage.
#[test]
fn a_history_with_another_id_is_damage() {
    let machine = Machine::new("swapped");
    let (notes, work) = (machine.register("notes"), machine.register("work"));
    let host = machine.host();
    record(&host, &notes).unwrap();
    record(&host, &work).unwrap();
    drop(host);
    std::fs::copy(machine.file(&work), machine.file(&notes)).unwrap();
    let host = machine.host();
    assert_eq!(record(&host, &notes), Err(AuditFault::Damaged));
    record(&host, &work).unwrap();
}

/// **A history others can open is refused, not repaired, and works again
/// once its modes are right**, with nothing restarted.
#[test]
fn loose_modes_refuse_until_they_are_corrected() {
    let machine = Machine::new("modes");
    let notes = machine.register("notes");
    let host = machine.host();
    record(&host, &notes).unwrap();
    let path = machine.file(&notes);
    let directory = path.parent().unwrap().to_path_buf();
    for (loosened, wrong, right) in [(&directory, 0o755, 0o700), (&path, 0o640, 0o600)] {
        chmod(loosened, wrong);
        assert_eq!(record(&host, &notes), Err(AuditFault::NotPermitted));
        let mode = std::fs::metadata(loosened).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, wrong);
        chmod(loosened, right);
        record(&host, &notes).unwrap();
    }
}

/// **A registry that refuses the name leaves the change unrecorded and one
/// unused history**, which the next attempt takes up rather than adding to.
#[test]
fn an_unwritable_registry_leaves_one_unused_history() {
    let machine = Machine::new("unnamed");
    let notes = machine.register("notes");
    let host = machine.host();
    let config = machine.dirs.config_dir().to_path_buf();
    chmod(&config, 0o500);
    for _ in 0..3 {
        assert_eq!(record(&host, &notes), Err(AuditFault::Io));
        assert_eq!(machine.on_disk(), 1);
    }
    chmod(&config, 0o700);
    assert_eq!(machine.settings(&notes).history, None);
    record(&host, &notes).unwrap();
    assert_eq!(machine.on_disk(), 1);
    assert_eq!(pending(&machine.host(), &notes), 1);
}

/// **A host that stopped between the database and the registry leaves an
/// archive**, and the next one makes another history.
#[test]
fn a_stop_before_the_registry_leaves_an_unused_history() {
    let machine = Machine::new("stopped");
    let notes = machine.register("notes");
    let left = machine.host().create_database(&notes).unwrap();
    record(&machine.host(), &notes).unwrap();
    assert_ne!(machine.named(&notes), left);
    assert_eq!(machine.on_disk(), 2);
}

/// A history is not used until this process has taken the registry entry that
/// names it to the disk, and each new name is confirmed for itself.
#[test]
fn a_name_is_confirmed_before_the_history_is_used() {
    let machine = Machine::new("confirmed");
    let notes = machine.register("notes");
    let host = machine.host();
    let confirmed = |host: &AuditHistories, id: &HistoryId| lock(&host.slot(id)).named_durably;
    let id = host.create(&notes).unwrap();
    assert!(!confirmed(&host, &id));
    record(&host, &notes).unwrap();
    assert!(confirmed(&host, &id));
    let restarted = machine.host();
    assert!(!confirmed(&restarted, &id));
    record(&restarted, &notes).unwrap();
    assert!(confirmed(&restarted, &id));
}

/// A registration the file no longer records gets no history.
#[test]
fn a_registration_the_file_does_not_hold_is_refused() {
    let machine = Machine::new("unrecorded");
    let notes = machine.register("notes");
    norn_config::registry::mutate(&machine.dirs, |registry| {
        registry.remove(&notes.name);
        Ok(())
    })
    .unwrap();
    assert_eq!(record(&machine.host(), &notes), Err(AuditFault::Io));
    assert_eq!(machine.on_disk(), 0);
}

/// **A record interrupted by the host's end is found pending by the next**,
/// and its outcome is saved once.
#[test]
fn an_interrupted_record_is_found_by_the_next_host() {
    let machine = Machine::new("interrupted");
    let notes = machine.register("notes");
    let id = record(&machine.host(), &notes).unwrap();
    let host = machine.host();
    host.record(&notes, |history, _| {
        assert_eq!(history.pending()?[0].id, id);
        history.settle(&id, SystemTime::now(), &[])?;
        assert!(history.pending()?.is_empty());
        let late = Ending {
            ended: SystemTime::now(),
            outcome: Outcome::Complete,
            cause: None,
            results: &[],
            folders_made: &[],
            folders_removed: &[],
        };
        assert_eq!(history.finish(&id, &late), Err(AuditError::NotPending));
        Ok(())
    })
    .unwrap();
}

/// **A vault that goes to rest waits for no other vault's history**, and its
/// own is closed.
#[test]
fn a_resting_vault_waits_for_no_other_history() {
    let machine = Machine::new("rest");
    let (busy, quiet) = (machine.register("busy"), machine.register("quiet"));
    let host = machine.host();
    for vault in [&busy, &quiet] {
        record(&host, vault).unwrap();
        lock(&host.slot(&machine.named(vault))).vault = Some(vault.name.clone());
    }
    let (writing, wait) = (host.slot(&machine.named(&busy)), std::sync::mpsc::channel());
    let held = lock(&writing);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            host.rest(&quiet.name);
            wait.0.send(()).unwrap();
        });
        let rested = wait.1.recv_timeout(std::time::Duration::from_secs(5));
        drop(held);
        rested.expect("the quiet vault waited for the busy one");
    });
    assert!(lock(&host.slot(&machine.named(&quiet))).open.is_none());
    assert!(lock(&writing).open.is_some());
}

/// **A setting changed on a vault that is not in use leaves no file open**, so
/// a host can serve any number of them. One changed beside a write leaves the
/// write its handle.
#[test]
fn a_mark_leaves_no_handle_open() {
    let machine = Machine::new("mark-handles");
    let notes = machine.register("notes");
    record(&machine.host(), &notes).unwrap();
    let registry = norn_config::registry::read(&machine.dirs).unwrap();
    let host = machine.host();
    let slot = host.slot(&machine.named(&notes));
    let mark = |host: &AuditHistories| {
        let marked = host.mark_change(&registry, &notes.name, &MARK);
        assert_eq!(marked, Ok(None));
    };
    mark(&host);
    assert!(lock(&slot).open.is_none(), "a mark left the history open");
    record(&host, &notes).unwrap();
    mark(&host);
    assert!(lock(&slot).open.is_some());
    host.rest(&notes.name);
    assert!(lock(&slot).open.is_none());
}

/// **First writes that are refused leave no handle open** on the histories
/// that nothing takes up again. Each would use up a file the host may open,
/// until every vault's writes are refused. Vaults that take turns drop each
/// other's, and where the folder cannot be opened a vault drops its own.
#[test]
fn refused_first_writes_leave_no_handle_open() {
    for (mode, turns) in [(0o500, [0, 1]), (0o100, [0, 0])] {
        let machine = Machine::new(&format!("audit-refused-first-{mode:o}"));
        let vaults = [machine.register("notes"), machine.register("work")];
        let host = machine.host();
        let config = machine.dirs.config_dir().to_path_buf();
        chmod(&config, mode);
        let refused: Vec<_> = (0..6)
            .map(|write| record(&host, &vaults[turns[write % 2]]))
            .collect();
        chmod(&config, 0o700);
        assert!(refused.iter().all(Result::is_err), "{refused:?}");
        let held: Vec<_> = lock(&host.held).values().cloned().collect();
        let open = held.iter().filter(|slot| lock(slot).open.is_some());
        assert_eq!(
            open.count(),
            1,
            "{mode:o}: the one its vault takes up again"
        );
        for vault in &vaults {
            record(&host, vault).unwrap();
        }
    }
}
