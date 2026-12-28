//! What a wait for everything received so far proves, over real watchers.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // Fixture writes simulate other programs.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use norn_fs::{Batch, OwnWrites, Subscription, Unreceived, WatchError, watch, watch_polling};
use norn_testkit::isolation::{self, Lease};
use norn_testkit::scratch::Scratch;
use norn_testkit::wait::Budget;

type Establish = fn(&Path, &Path, &[&Path]) -> Result<(Subscription, OwnWrites), WatchError>;

const BACKENDS: [(&str, Establish); 2] = [("native", watch), ("polling", watch_polling)];

/// Far more than a wait on a live watcher takes, so one that ends at once is
/// told apart from one that ran out.
const WITHIN: Duration = Duration::from_secs(30);

struct Watched {
    // Coverage ends before the lease that allows it, and the tree goes last.
    subscription: Subscription,
    _lease: Lease,
    vault: PathBuf,
    schema: PathBuf,
    scratch: Scratch,
}

impl Watched {
    /// A vault with 40 folders and an external schema, watched and quiet.
    fn over(label: &str, establish: Establish) -> Self {
        let scratch = Scratch::new(&format!("norn-fs-received-{label}"));
        Self::at(scratch, |vault| vault.to_owned(), establish)
    }

    fn at(scratch: Scratch, root: impl Fn(&Path) -> PathBuf, establish: Establish) -> Self {
        let vault = scratch.join("vault");
        let schema = scratch.join("schema/schema.toml");
        fs::create_dir_all(schema.parent().unwrap()).unwrap();
        fs::write(&schema, "version = 1\n").unwrap();
        for folder in 0..40 {
            fs::create_dir_all(vault.join(format!("d{folder:02}"))).unwrap();
        }
        let lease = Lease::hold_exclusive(
            isolation::REAL_WATCHER,
            isolation::acquisition_budget(Budget::new(WITHIN, Duration::from_millis(250))),
        );
        let (subscription, _) = establish(&root(&vault), &schema, &[]).unwrap();
        subscription.synchronize(WITHIN).unwrap();
        subscription.receive_all(WITHIN, &|| false).unwrap();
        let watched = Watched {
            subscription,
            _lease: lease,
            vault,
            schema,
            scratch,
        };
        watched.held();
        watched
    }

    /// Everything the watcher holds now.
    fn held(&self) -> Batch {
        let mut held = Batch::default();
        self.subscription.begin_heal();
        while let Some(batch) = self.subscription.try_recv().unwrap() {
            held.merge(batch);
        }
        held.merge(self.subscription.finish_heal().unwrap());
        held
    }

    /// What the watcher holds once it says that it received everything.
    fn received(&self) -> Batch {
        self.subscription.receive_all(WITHIN, &|| false).unwrap();
        self.held()
    }

    fn markers(&self) -> usize {
        markers(&self.vault)
    }
}

fn markers(folder: &Path) -> usize {
    fs::read_dir(folder)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".norn-received-")
        })
        .count()
}

/// Whether `batch` has `path` read again.
fn covers(batch: &Batch, path: &str) -> bool {
    !batch.rescans().is_empty()
        || batch
            .vault_roots()
            .iter()
            .any(|root| Path::new(path).starts_with(root.as_path()))
}

/// **Whatever was done to the vault or its schema before the call is held after
/// it**, on either backend and whichever phase a poll is in: a note saved,
/// removed or renamed, and an external schema edited.
#[test]
fn every_kind_of_change_made_before_the_call_is_received() {
    for (label, establish) in BACKENDS {
        let watched = Watched::over(label, establish);
        let rounds = if label == "native" { 300 } else { 60 };
        for round in 0..rounds {
            let folder = format!("d{:02}", round % 40);
            let [saved, removed, old, new] =
                ["saved", "removed", "old", "new"].map(|name| format!("{folder}/{name}{round}.md"));
            for name in [&removed, &old] {
                fs::write(watched.vault.join(name), "id: T-41").unwrap();
            }
            watched.received();
            // The poll that just ended is asleep; move into the next one.
            std::thread::sleep(Duration::from_micros(round * 137 % 3_000));
            fs::write(watched.vault.join(&saved), "id: T-41").unwrap();
            fs::remove_file(watched.vault.join(&removed)).unwrap();
            fs::rename(watched.vault.join(&old), watched.vault.join(&new)).unwrap();
            fs::write(&watched.schema, format!("version = {round}\n")).unwrap();
            let held = watched.received();
            for name in [&saved, &removed, &old, &new] {
                assert!(covers(&held, name), "{label} {round}: {name}: {held:?}");
            }
            assert!(held.schema_dirty(), "{label} {round}: the schema");
        }
        assert_eq!(watched.markers(), 0, "{label}");
        // Its own files are no change.
        assert!(watched.received().is_empty(), "{label}");
    }
}

/// **A note saved before the call and again while the call waits is held.** One
/// report can stand for both saves and come at the later one, behind the
/// marker's. FSEvents does so, which is what this case is for; it runs
/// everywhere.
#[test]
fn a_new_note_saved_again_while_the_call_waits_is_received() {
    for (label, establish) in BACKENDS {
        let watched = Watched::over(&format!("again-{label}"), establish);
        let rounds = if label == "native" { 200 } else { 30 };
        for round in 0..rounds {
            let name = format!("d{:02}/note{round}.md", round % 40);
            let note = watched.vault.join(&name);
            fs::write(&note, "id: T-41").unwrap();
            let receiving = watched.subscription.receiving(WITHIN).unwrap();
            // Once with the marker made, and all through the wait.
            fs::write(&note, "id: T-41 again").unwrap();
            let saves = std::cell::Cell::new(0);
            receiving
                .wait(&|| {
                    fs::write(&note, format!("id: T-41 {}", saves.get())).unwrap();
                    saves.set(saves.get() + 1);
                    false
                })
                .unwrap();
            assert!(covers(&watched.held(), &name), "{label} {round}");
        }
    }
}

/// What a case does to a vault's root, and whether the name still leads to a
/// directory then.
type Loss = fn(&Watched);

const LOSSES: [(&str, Loss); 3] = [
    ("removed", |watched| {
        fs::remove_dir_all(&watched.vault).unwrap();
    }),
    ("replaced", |watched| {
        fs::rename(&watched.vault, watched.scratch.join("aside")).unwrap();
        fs::create_dir(&watched.vault).unwrap();
    }),
    ("retargeted", |watched| {
        fs::create_dir(watched.scratch.join("other")).unwrap();
        let link = watched.scratch.join("link");
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(watched.scratch.join("other"), link).unwrap();
    }),
];

/// **A root that is gone or is another directory ends the wait at once, with its
/// own cause.** Neither the directory that left nor the one that took its place
/// keeps a marker, and the second never gets one.
#[test]
fn a_lost_root_ends_the_wait_and_gets_no_marker() {
    for (label, establish) in BACKENDS {
        for (how, lose) in LOSSES {
            for during in [false, true] {
                let case = format!("{label}, {how}, during={during}");
                let scratch = Scratch::new(&format!("norn-fs-lost-{label}-{how}"));
                std::os::unix::fs::symlink(scratch.join("vault"), scratch.join("link")).unwrap();
                let watched = Watched::at(
                    scratch,
                    |vault| match how {
                        "retargeted" => vault.with_file_name("link"),
                        _ => vault.to_owned(),
                    },
                    establish,
                );
                if !during {
                    lose(&watched);
                }
                let began = Instant::now();
                let ended = watched.subscription.receiving(WITHIN).and_then(|wait| {
                    // The marker stands, received or not.
                    if during {
                        lose(&watched);
                    }
                    wait.wait(&|| false)
                });
                assert!(
                    matches!(ended, Err(Unreceived::Lost(WatchError::CoverageLost(_)))),
                    "{case}: {ended:?}"
                );
                assert!(began.elapsed() < WITHIN / 3, "{case}");
                for folder in ["vault", "aside", "other"] {
                    let folder = watched.scratch.join(folder);
                    if folder.exists() {
                        assert_eq!(markers(&folder), 0, "{case}: {}", folder.display());
                    }
                }
                // The loss is the subscription's, as any other is.
                assert!(watched.subscription.take_observed().is_err(), "{case}");
            }
        }
    }
}

/// **A root that takes no new file says so at once**, and the watch goes on.
#[test]
fn a_root_that_takes_no_new_file_is_told_apart_from_a_lost_one() {
    use std::os::unix::fs::PermissionsExt;

    let watched = Watched::over("read-only", watch);
    let mode =
        |mode| fs::set_permissions(&watched.vault, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o555);
    if fs::write(watched.vault.join("probe"), "").is_ok() {
        mode(0o755);
        eprintln!("this account bypasses directory modes; a read-only root is unasserted");
        return;
    }
    let refused = watched.subscription.receive_all(WITHIN, &|| false);
    mode(0o755);
    assert!(
        matches!(&refused, Err(Unreceived::NoMarker(why)) if why.contains("ermission")),
        "{refused:?}"
    );
    watched.received();
}

/// Set in the process that [`a_full_disk_refuses_and_an_unmounted_root_is_lost`]
/// starts in namespaces of its own.
#[cfg(target_os = "linux")]
const MOUNTS_ITS_OWN: &str = "NORN_FS_TEST_MOUNTS_ITS_OWN";

/// **A disk with no room for a file refuses as a root that takes none does, and
/// a root whose volume is unmounted is lost.** The case mounts volumes of its
/// own, in a user and a mount namespace that nothing else sees.
#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_refuses_and_an_unmounted_root_is_lost() {
    let run =
        |program: &str, args: &[&str]| std::process::Command::new(program).args(args).output();
    if std::env::var_os(MOUNTS_ITS_OWN).is_none() {
        let ran = std::process::Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount", "sh", "-c"])
            // Over a folder of its own, so that nothing the case needs is hidden.
            .arg(
                "at=$(mktemp -d) && mount -t tmpfs none \"$at\" && umount \"$at\" \
                 && rmdir \"$at\" && echo mounted && exec \"$0\" \"$@\"",
            )
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("received::a_full_disk_refuses_and_an_unmounted_root_is_lost")
            .env(MOUNTS_ITS_OWN, "1")
            .output();
        match ran {
            Ok(ran) if ran.stdout.starts_with(b"mounted") => assert!(
                ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("1 passed"),
                "{}{}",
                String::from_utf8_lossy(&ran.stdout),
                String::from_utf8_lossy(&ran.stderr)
            ),
            refused => eprintln!("no volume of its own; this is unasserted: {refused:?}"),
        }
        return;
    }
    for (label, establish) in BACKENDS {
        for during in [false, true] {
            let scratch = Scratch::new(&format!("norn-fs-volume-{label}-{during}"));
            let vault = scratch.join("vault");
            fs::create_dir(&vault).unwrap();
            let volume = vault.to_str().unwrap();
            // Room for the root, the folders, the wait of the fixture and one file.
            let mounted = run(
                "mount",
                &["-t", "tmpfs", "-o", "nr_inodes=60", "none", volume],
            );
            assert!(mounted.unwrap().status.success());
            let watched = Watched::at(scratch, |vault| vault.to_owned(), establish);
            let mut filled = Vec::new();
            while fs::write(vault.join(format!("fill{}.md", filled.len())), "").is_ok() {
                filled.push(vault.join(format!("fill{}.md", filled.len())));
            }
            let refused = watched.subscription.receive_all(WITHIN, &|| false);
            assert!(
                matches!(&refused, Err(Unreceived::NoMarker(why)) if why.contains("space")),
                "{label}: {refused:?}"
            );
            filled
                .iter()
                .for_each(|path| fs::remove_file(path).unwrap());
            // There is room again.
            watched.received();

            let unmount = || assert!(run("umount", &["--lazy", volume]).unwrap().status.success());
            if !during {
                unmount();
            }
            let ended = watched.subscription.receiving(WITHIN).and_then(|wait| {
                if during {
                    unmount();
                }
                wait.wait(&|| false)
            });
            assert!(
                matches!(ended, Err(Unreceived::Lost(WatchError::CoverageLost(_)))),
                "{label} {during}: {ended:?}"
            );
            assert_eq!(markers(&vault), 0, "the folder under the volume got none");
        }
    }
}

/// **Without a file descriptor to open the root by, a wait refuses and the watch
/// goes on**, whether none is left or one.
#[cfg(target_os = "linux")]
#[test]
fn a_root_that_cannot_be_opened_for_want_of_a_descriptor_is_not_lost() {
    const FEW: &str = "NORN_FS_TEST_WITH_FEW_DESCRIPTORS";
    if std::env::var_os(FEW).is_none() {
        // The limit is the whole process's, so the case has one of its own.
        let ran = std::process::Command::new("sh")
            .args(["-c", "ulimit -n 200 && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("received::a_root_that_cannot_be_opened_for_want_of_a_descriptor_is_not_lost")
            .env(FEW, "1")
            .output()
            .unwrap();
        assert!(
            ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("1 passed"),
            "{}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        );
        return;
    }
    let watched = Watched::over("descriptors", watch);
    for left in [0, 1] {
        let mut taken = Vec::new();
        while let Ok(file) = fs::File::open(&watched.schema) {
            taken.push(file);
        }
        taken.truncate(taken.len() - left);
        let refused = watched.subscription.receive_all(WITHIN, &|| false);
        drop(taken);
        assert!(
            matches!(&refused, Err(Unreceived::NoMarker(why)) if why.contains("open files")),
            "{left} left: {refused:?}"
        );
        assert!(watched.received().is_empty(), "{left} left");
    }
}

/// **A note rewritten through a shared memory map is received like any other.**
/// Its close is all that inotify says of it. A close after reading is no change.
#[test]
fn a_note_saved_through_a_memory_map_is_received() {
    // The standard library maps no file.
    const REWRITE: &str = "import mmap, sys
with open(sys.argv[1], 'r+b') as note, mmap.mmap(note.fileno(), 0) as mapped:
    mapped[:] = b'id: T-41'";
    for (label, establish) in BACKENDS {
        let watched = Watched::over(&format!("mapped-{label}"), establish);
        let note = watched.vault.join("d00/note.md");
        fs::write(&note, "id: T-40").unwrap();
        assert!(covers(&watched.received(), "d00/note.md"), "{label}");
        assert_eq!(fs::read_to_string(&note).unwrap(), "id: T-40");
        assert!(
            watched.received().is_empty(),
            "{label}: a read is no change"
        );
        let saved = std::process::Command::new("python3")
            .args(["-I", "-c", REWRITE])
            .arg(&note)
            .status();
        if !saved.is_ok_and(|saved| saved.success()) {
            eprintln!("no python3 to map a file with; a mapped save is unasserted");
            return;
        }
        assert_eq!(fs::read_to_string(&note).unwrap(), "id: T-41");
        assert!(covers(&watched.received(), "d00/note.md"), "{label}");
    }
}
