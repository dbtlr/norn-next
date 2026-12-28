//! What the native Linux backend watches, held against the kernel's own list.
//!
//! Every case checks the one statement `vendor/notify/src/inotify/watched.rs`
//! makes: once the reports so far have been handled, each readable folder in the
//! vault has one watch, under the name it has now, and nothing else has one. The
//! kernel names each watch and its inode in `/proc/self/fdinfo`.
//!
//! The random case also checks what that is for: every note saved is reported, or
//! covered by a report that asks for the vault to be read again.

// The cases change folders and save notes as other programs do.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use notify::Watcher;

use crate::watcher::{in_namespaces_of_its_own, overflow_the_queue, under_a_watch_limit};

/// How many more reports the backend may hand on. It stops at the next one, with
/// the table already brought up to it.
#[derive(Default)]
struct Gate {
    left: Mutex<u64>,
    more: Condvar,
}

impl Gate {
    fn let_through(&self, reports: u64) {
        *self.left.lock().unwrap() = reports;
        self.more.notify_all();
    }

    fn pass(&self) {
        let left = self.left.lock().unwrap();
        let mut left = self.more.wait_while(left, |left| *left == 0).unwrap();
        *left -= 1;
    }
}

/// What the backend has handed on that a reader acts on, in order: the path to
/// read again, or `None` for the whole vault.
type Told = Arc<Mutex<Vec<Option<PathBuf>>>>;

/// What `norn-fs` makes of `report`, whose vault is at `vault`.
fn told_by(report: &notify::Event, vault: &Path) -> Vec<Option<PathBuf>> {
    use notify::event::{AccessKind, AccessMode, EventKind};
    if report.need_rescan() || report.paths.is_empty() {
        return vec![None];
    }
    if matches!(report.kind, EventKind::Access(kind) if kind != AccessKind::Close(AccessMode::Write))
    {
        return Vec::new();
    }
    // At the root's own path a change of mode asks for nothing.
    let below = report.paths.iter().filter(|path| *path != vault);
    below.map(|path| Some(path.clone())).collect()
}

/// A watched vault whose reports a case can hold back.
///
/// The vault is `above/home/vault` in the scratch folder. `home` also holds
/// `outside`, and no report comes from `above`.
struct Table {
    scratch: norn_testkit::scratch::Scratch,
    /// `home`, which can be reached through this while `above` is denied.
    home: std::fs::File,
    told: Told,
    marks: Cell<u64>,
    watcher: notify::INotifyWatcher,
    gate: Arc<Gate>,
    reports: Receiver<notify::Result<notify::Event>>,
}

impl Table {
    fn over(label: &str, prepare: impl FnOnce(&Path)) -> Self {
        let scratch = norn_testkit::scratch::Scratch::new(&format!("norn-fs-table-{label}"));
        for area in ["vault", "outside"] {
            std::fs::create_dir_all(scratch.join("above/home").join(area)).unwrap();
        }
        prepare(&scratch.join("above/home"));
        let gate = Arc::new(Gate::default());
        gate.let_through(u64::MAX);
        let (report, reports) = channel();
        let held = Arc::clone(&gate);
        let vault = scratch.join("above/home/vault");
        let told = Told::default();
        let (tells, at) = (Arc::clone(&told), vault.clone());
        let mut watcher = notify::INotifyWatcher::new(
            move |result| {
                if let Ok(event) = &result {
                    tells.lock().unwrap().extend(told_by(event, &at));
                }
                let _ = report.send(result);
                held.pass();
            },
            notify::Config::default().with_follow_symlinks(false),
        )
        .unwrap();
        watcher
            .watch(&vault, notify::RecursiveMode::Recursive)
            .unwrap();
        let home = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(scratch.join("above/home"));
        Table {
            home: home.unwrap(),
            told,
            marks: Cell::new(0),
            scratch,
            watcher,
            gate,
            reports,
        }
    }

    fn above(&self) -> PathBuf {
        self.scratch.join("above")
    }

    fn vault(&self) -> PathBuf {
        self.scratch.join("above/home/vault")
    }

    /// `home`, by a path that `above` is no part of.
    fn through(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}/.", self.home.as_raw_fd()))
    }

    /// Whether this account is held to the modes of folders. Where it is not,
    /// a case about them shows nothing.
    fn is_held_to_modes(&self) -> bool {
        chmod(&self.above(), 0o600);
        let held = std::fs::symlink_metadata(self.vault()).is_err();
        chmod(&self.above(), 0o755);
        if !held {
            eprintln!("this account bypasses directory modes; this is unasserted");
        }
        held
    }

    /// Make changes of which the backend handles none until all are made. `act`
    /// is given the folder that holds `vault` and `outside`.
    fn at_once(&self, act: impl FnOnce(&Path)) {
        self.hold();
        act(&self.scratch.join("above/home"));
        self.gate.let_through(u64::MAX);
    }

    /// Stop the backend at a report of its own.
    fn hold(&self) {
        let gate = self.vault().join("gate");
        while self.reports.try_recv().is_ok() {}
        self.gate.let_through(0);
        std::fs::write(&gate, b"").unwrap();
        // One it was told of before may be the one it stops at.
        self.reports
            .recv_timeout(Duration::from_secs(15))
            .unwrap()
            .unwrap();
    }

    /// Wait until every change so far has been handled. Answers the errors.
    fn handled(&self) -> Vec<notify::Error> {
        self.marks.set(self.marks.get() + 1);
        let name = format!("marker{}", self.marks.get());
        let (marker, made) = (
            self.vault().join(&name),
            self.through().join("vault").join(name),
        );
        let mark = || {
            std::fs::write(&made, b"").unwrap();
            std::fs::remove_file(&made).unwrap();
        };
        while self.reports.try_recv().is_ok() {}
        mark();
        let mut errors = Vec::new();
        loop {
            match self.reports.recv_timeout(Duration::from_secs(15)) {
                Ok(Ok(event)) if event.paths.contains(&marker) => return errors,
                // The marker can be among what was lost.
                Ok(Ok(event)) if event.need_rescan() => mark(),
                Ok(Ok(_)) => {}
                Ok(Err(error)) => errors.push(error),
                Err(error) => panic!("the backend goes on delivering: {error}"),
            }
        }
    }

    /// The notes of `saved` that a reader who had acted on every report so far,
    /// up to the last marker's, could still know nothing of.
    fn untold(&self, saved: &mut Saved) -> Vec<String> {
        let (vault, real) = (self.through().join("vault"), self.vault());
        let mut told = std::mem::take(&mut *self.told.lock().unwrap());
        let marker = real.join(format!("marker{}", self.marks.get()));
        let marked = told.iter().position(|told| told.as_ref() == Some(&marker));
        told.truncate(marked.expect("the marker was reported"));
        let mut untold = Vec::new();
        for note in notes_below(&vault) {
            let name = note.file_name().unwrap().to_str().unwrap().to_owned();
            let Some(since) = saved.notes.remove(&name) else {
                continue;
            };
            let at = real.join(note.strip_prefix(&vault).unwrap());
            let covers =
                |told: &Option<PathBuf>| told.as_ref().is_none_or(|told| at.starts_with(told));
            if !told
                .get(since..)
                .is_some_and(|told| told.iter().any(covers))
            {
                untold.push(format!("{} was saved and never reported", at.display()));
            }
        }
        // The others are out of the vault or cannot be read, and count again from
        // the change that ends that.
        saved.notes.clear();
        untold
    }

    /// Everything that is wrong with the table now.
    fn wrongs(&self) -> Vec<String> {
        let (inotify, table) = self.watcher.watches();
        let kernel = inodes_by_watch(inotify);
        let mut readable = Vec::new();
        readable_folders(&self.vault(), &mut readable);
        // A name below a denied folder is one all the same.
        let lifted = lift_modes(&self.vault());
        let mut wrongs = Vec::new();
        let mut watched = BTreeMap::new();
        for (number, path) in table {
            let Some(inode) = kernel.get(&number) else {
                wrongs.push(format!("{} has no watch {number}", path.display()));
                continue;
            };
            match std::fs::symlink_metadata(&path) {
                Ok(found) if found.is_dir() && found.ino() == *inode => {}
                other => wrongs.push(format!(
                    "{} is not the folder watched as {number}: {:?}",
                    path.display(),
                    other.map(|found| found.ino())
                )),
            }
            if let Some(other) = watched.insert(path.clone(), number) {
                wrongs.push(format!("{} has {other} and {number}", path.display()));
            }
        }
        let known: BTreeSet<_> = watched.values().collect();
        for number in kernel.keys().filter(|number| !known.contains(number)) {
            wrongs.push(format!("the watch {number} has no name"));
        }
        for (path, mode) in lifted.into_iter().rev() {
            chmod(&path, mode);
        }
        for path in readable {
            if !watched.contains_key(&path) {
                wrongs.push(format!("{} is not watched", path.display()));
            }
        }
        wrongs
    }

    /// Hold the table against the kernel's list and against the folders.
    #[track_caller]
    fn is_right(&self) {
        let errors = self.handled();
        assert!(errors.is_empty(), "{errors:?}");
        let wrongs = self.wrongs();
        assert!(wrongs.is_empty(), "{wrongs:#?}");
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        self.gate.let_through(u64::MAX);
        // A denied folder cannot be cleaned up.
        lift_modes(self.scratch.root());
    }
}

/// The notes a case has saved that no check has found reported yet, each with how
/// many reports there were before it was closed or came to where it stands.
struct Saved {
    notes: BTreeMap<String, usize>,
    made: u64,
    told: Told,
}

impl Saved {
    fn new(table: &Table) -> Self {
        Saved {
            notes: BTreeMap::new(),
            made: 0,
            told: Arc::clone(&table.told),
        }
    }

    fn now(&self) -> usize {
        self.told.lock().unwrap().len()
    }

    /// Save a note of its own name in `folder`.
    fn save(&mut self, folder: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let name = format!("note{}", self.made);
        let mut note = std::fs::File::create(folder.join(&name))?;
        note.write_all(b"note")?;
        self.made += 1;
        self.notes.insert(name, self.now());
        Ok(())
    }

    /// The notes below `folder` came to stand there, or to be read, by a change
    /// before which there were `since` reports.
    fn came(&mut self, folder: &Path, since: usize) {
        for note in notes_below(folder) {
            let name = note.file_name().unwrap().to_str().unwrap();
            self.notes.insert(name.to_owned(), since);
        }
    }

    /// [`Saved::came`], for what was moved to `at`. A link brings no note along.
    fn moved(&mut self, at: &Path, since: usize) {
        if std::fs::symlink_metadata(at).is_ok_and(|found| found.is_dir()) {
            self.came(at, since);
        }
    }
}

/// Whether two paths lead to two things. To move something to where it is, by a
/// link perhaps, is no change.
fn is_another(one: &Path, other: &Path) -> bool {
    let number = |at: &Path| std::fs::symlink_metadata(at).ok().map(|found| found.ino());
    number(one) != number(other)
}

/// The notes that a walk from `folder` can read.
fn notes_below(folder: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    readable_folders(folder, &mut folders);
    let entries = folders.iter().filter_map(|at| std::fs::read_dir(at).ok());
    entries
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("note") && std::fs::symlink_metadata(path).is_ok()
        })
        .collect()
}

/// The inode of each watch the kernel has on `inotify`.
fn inodes_by_watch(inotify: i32) -> BTreeMap<i32, u64> {
    std::fs::read_to_string(format!("/proc/self/fdinfo/{inotify}"))
        .unwrap()
        .lines()
        .filter_map(|line| {
            let mut fields = line.strip_prefix("inotify wd:")?.split(' ');
            let number = i32::from_str_radix(fields.next()?, 16).unwrap();
            let inode = fields.next()?.strip_prefix("ino:")?;
            Some((number, u64::from_str_radix(inode, 16).unwrap()))
        })
        .collect()
}

/// `folder` and each folder below it that a walk from it can read.
fn readable_folders(folder: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    into.push(folder.to_owned());
    for entry in entries {
        let path = entry.unwrap().path();
        if std::fs::symlink_metadata(&path).is_ok_and(|found| found.is_dir()) {
            readable_folders(&path, into);
        }
    }
}

/// Let every folder below `root` be read, and answer the modes changed for that,
/// the higher folders first.
fn lift_modes(root: &Path) -> Vec<(PathBuf, u32)> {
    let mut lifted = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let mode = std::fs::symlink_metadata(&folder).unwrap().mode() & 0o777;
        if mode & 0o700 != 0o700 {
            chmod(&folder, 0o755);
            lifted.push((folder.clone(), mode));
        }
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            }
        }
    }
    lifted
}

fn chmod(path: &Path, mode: u32) {
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

fn exchange(one: &Path, other: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, one, CWD, other, RenameFlags::EXCHANGE)?)
}

/// A SplitMix64 stream, so that a failing seed makes the same changes again.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed ^ (mixed >> 31)) % bound
    }

    /// One of few names, so that they are used again and again, and half the time
    /// in a folder that stands or that folder itself, so that folders come to
    /// stand in any order and at any depth. `outside` is how many in eight are not
    /// in the vault.
    fn path(&mut self, root: &Path, outside: u64) -> PathBuf {
        let area = if self.below(8) < outside {
            "outside"
        } else {
            "vault"
        };
        let mut path = root.join(area);
        let mut names = 1 + self.below(3);
        if self.below(2) == 0 {
            let mut stand = Vec::new();
            readable_folders(&path, &mut stand);
            stand.sort();
            if !stand.is_empty() {
                path = stand.swap_remove(self.below(stand.len() as u64) as usize);
                names = self.below(2);
            }
            if path == root.join(area) {
                names = 1;
            }
        }
        for _ in 0..names {
            path.push(["a", "b", "c"][self.below(3) as usize]);
        }
        path
    }

    /// Make one change, or fail to, and say which. `above` is the folder above
    /// the one that holds the vault.
    fn change(&mut self, root: &Path, above: &Path, saved: &mut Saved) -> String {
        let path = self.path(root, 1);
        let other = self.path(root, 2);
        let moves = is_another(&path, &other);
        let of_it = |done: std::io::Result<()>, what: &str| match done {
            Ok(()) => format!("{what} {}", path.display()),
            Err(_) => String::new(),
        };
        let with_other = |done: std::io::Result<()>, what: &str| match done {
            Ok(()) => format!("{what} {} {}", path.display(), other.display()),
            Err(_) => String::new(),
        };
        let before = saved.now();
        match self.below(30) {
            28 | 29 => with_other(self.turn_over(&path, &other, saved), "turn over"),
            20..25 => of_it(saved.save(&path), "a note in"),
            // The vault's root denies itself for a moment.
            25 => {
                let vault = root.join("vault");
                let mode = [0o000, 0o300, 0o400, 0o600][self.below(4) as usize];
                chmod(&vault, mode);
                self.pause();
                chmod(&vault, 0o755);
                format!("chmod {mode:o} and back, the vault")
            }
            // And the folder above, until it is changed again.
            26 | 27 => {
                let mode = [0o000, 0o600, 0o755][self.below(3) as usize];
                chmod(above, mode);
                self.pause();
                format!("chmod {mode:o} above")
            }
            0..5 => of_it(std::fs::create_dir_all(&path), "mkdir -p"),
            5 => of_it(std::fs::create_dir(&path), "mkdir"),
            6 | 7 => of_it(std::fs::remove_dir_all(&path), "rm -r"),
            8..13 => {
                let moved = std::fs::rename(&path, &other);
                if moved.is_ok() && moves {
                    saved.moved(&other, before);
                }
                with_other(moved, "mv")
            }
            13 | 14 => {
                let exchanged = exchange(&path, &other);
                if exchanged.is_ok() && moves {
                    saved.moved(&path, before);
                    saved.moved(&other, before);
                }
                with_other(exchanged, "exchange")
            }
            15 => {
                let _ = std::fs::remove_dir_all(&path);
                of_it(std::fs::write(&path, b""), "a file at")
            }
            16 => {
                let _ = std::fs::remove_dir_all(&path);
                let linked = std::os::unix::fs::symlink(&other, &path);
                with_other(linked, "a link at")
            }
            17 => of_it(std::fs::remove_file(&path), "rm"),
            // The vault's root, by a link: its modes have a change of their own.
            _ if std::fs::metadata(&path).ok().map(|found| found.ino())
                == std::fs::metadata(root.join("vault"))
                    .ok()
                    .map(|found| found.ino()) =>
            {
                String::new()
            }
            _ => {
                let mode = [0o000, 0o111, 0o444, 0o755, 0o755, 0o755][self.below(6) as usize];
                chmod(&path, mode);
                saved.came(&path, before);
                format!("chmod {mode:o} {}", path.display())
            }
        }
    }

    /// Turn `path` inside out at `other`: a folder in it comes to hold it, below
    /// new folders of which nothing was reported yet. Chance alone does not come
    /// to this.
    fn turn_over(&mut self, path: &Path, other: &Path, saved: &mut Saved) -> std::io::Result<()> {
        let before = saved.now();
        let mut held = Vec::new();
        readable_folders(path, &mut held);
        held.sort();
        let held = held.get(1).ok_or(std::io::ErrorKind::NotFound)?;
        let new = ["d", "d/d"][self.below(2) as usize];
        std::fs::create_dir_all(held.join(new))?;
        // Over an empty folder, or where nothing stands.
        if self.below(4) > 0 {
            std::fs::create_dir(other)?;
        }
        let moves = is_another(held, other);
        std::fs::rename(held, other)?;
        if moves {
            saved.moved(other, before);
        }
        self.pause();
        let at = other.join(new).join("a");
        std::fs::rename(path, &at)?;
        saved.moved(&at, before);
        if self.below(2) == 0 {
            std::os::unix::fs::symlink(".", path)?;
        }
        Ok(())
    }

    /// Let the backend go on for a moment, or for none.
    fn pause(&mut self) {
        match self.below(4) {
            0 => {}
            1 => std::thread::yield_now(),
            _ => std::thread::sleep(Duration::from_micros(self.below(400))),
        }
    }
}

/// Deny `folder` and let it be searched again, over and over, until dropped.
struct Flapping {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Flapping {
    fn over(folder: PathBuf, seed: u64) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut random = Random(seed);
            while !stopped.load(Ordering::Relaxed) {
                for mode in [0o600, 0o755] {
                    chmod(&folder, mode);
                    std::thread::sleep(Duration::from_micros(random.below(60)));
                }
            }
        });
        Flapping {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Flapping {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

/// **Whatever is done to folders, the table comes to agree with them, and every
/// note saved meanwhile is told of.**
///
/// The backend is stopped and let go between changes, so it meets them one by
/// one, all at once, or while they go on. In some bursts its queue overflows, and
/// in some the folder above the vault's is denied again and again, up to the
/// marker and after it. The notes are checked at the marker, as a guarded write
/// is judged at its own.
/// `NORN_TEST_TABLE_BURSTS` makes the run longer, and `NORN_TEST_TABLE_SEED`
/// repeats its changes.
#[test]
fn any_burst_of_changes_leaves_each_readable_folder_one_watch_at_its_name() {
    let set = |name| std::env::var(name).ok().map(|set| set.parse().unwrap());
    let bursts = set("NORN_TEST_TABLE_BURSTS").unwrap_or(250);
    let seed = set("NORN_TEST_TABLE_SEED").unwrap_or_else(|| {
        let now = std::time::SystemTime::now();
        now.duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    });
    eprintln!("NORN_TEST_TABLE_SEED={seed}");
    let mut random = Random(seed);
    let table = Table::over("random", |_| {});
    // By this the vault can be changed while the folder above is denied.
    let (root, above) = (table.through(), table.above());
    let mut saved = Saved::new(&table);
    let mut all_lifted = 0;
    for burst in 0..bursts {
        let mut done = Vec::new();
        let mut held = false;
        let mut overflows = random.below(12) == 0;
        let flapping = (random.below(6) == 0).then(|| {
            done.push("(above flaps)".to_owned());
            Flapping::over(above.clone(), random.below(u64::MAX))
        });
        for _ in 0..=random.below(40) {
            if random.below(6) == 0 {
                held = !held;
                table.gate.let_through(if held { 0 } else { u64::MAX });
                done.push(if held { "(hold)" } else { "(go on)" }.to_owned());
            }
            if held && std::mem::take(&mut overflows) {
                overflow_the_queue(&root.join("vault"));
                done.push("(overflow)".to_owned());
            }
            done.push(random.change(&root, &above, &mut saved));
        }
        table.gate.let_through(u64::MAX);
        // What was denied has to come back by its reports alone.
        if random.below(3) == 0 {
            let before = saved.now();
            for (folder, _) in lift_modes(&root) {
                saved.came(&folder, before);
            }
            all_lifted += 1;
            done.push("(lift modes)".to_owned());
        }
        // Neither the folder above nor its mode is reported.
        if flapping.is_none() {
            chmod(&above, 0o755);
        }
        let mut errors = table.handled();
        let mut wrongs = table.untold(&mut saved);
        if flapping.is_some() {
            drop(flapping);
            chmod(&above, 0o755);
            errors.extend(table.handled());
        }
        wrongs.extend(table.wrongs());
        done.retain(|change| !change.is_empty());
        assert!(
            errors.is_empty() && wrongs.is_empty(),
            "seed {seed}, burst {burst}: {errors:?} {wrongs:#?}\nafter {done:#?}"
        );
    }
    assert!(all_lifted > 0 || bursts < 50);
}

/// Whether a report asks for the whole vault to be read again.
fn asks_for_a_rescan(report: &notify::Result<notify::Event>) -> bool {
    report.as_ref().is_ok_and(notify::Event::need_rescan)
}

/// **A vault root that denied itself for a moment is asked for again.** The
/// backend looks at a new folder meanwhile and cannot reach the one it is in,
/// with a note saved beside it still to be reported. The root's own change of
/// mode tells a reader nothing.
#[test]
fn a_note_saved_before_the_root_denied_itself_is_told_of() {
    // Neither listed nor searched, listed only, and searched only.
    for mode in [0o000, 0o600, 0o300] {
        let table = Table::over("root-denied", |root| {
            std::fs::create_dir_all(root.join("vault/a/b")).unwrap();
        });
        if !table.is_held_to_modes() {
            return;
        }
        let mut saved = Saved::new(&table);
        table.hold();
        let at = |path: &str| table.vault().join(path);
        for new in ["a/x", "x"] {
            std::fs::create_dir(at(new)).unwrap();
            saved.save(&at(new)).unwrap();
        }
        saved.save(&at("a/b")).unwrap();
        chmod(&table.vault(), mode);
        table.gate.let_through(u64::MAX);
        std::thread::sleep(Duration::from_millis(100));
        chmod(&table.vault(), 0o755);
        let errors = table.handled();
        assert!(errors.is_empty(), "{mode:o}: {errors:?}");
        assert_eq!(table.untold(&mut saved), [""; 0], "{mode:o}");
        table.is_right();
    }
}

/// **A folder above the vault that denied itself for a moment leaves nothing
/// unwatched.** No report comes of its mode. The next one in the vault finds what
/// was passed over, and is handed on after that.
#[test]
fn a_folder_above_the_vault_that_was_denied_leaves_nothing_unwatched() {
    let table = Table::over("above-denied", |root| {
        std::fs::create_dir_all(root.join("vault/a/b")).unwrap();
    });
    if !table.is_held_to_modes() {
        return;
    }
    let mut saved = Saved::new(&table);
    table.hold();
    let at = |path: &str| table.vault().join(path);
    std::fs::create_dir(at("a/x")).unwrap();
    saved.save(&at("a/b")).unwrap();
    chmod(&table.above(), 0o600);
    table.gate.let_through(u64::MAX);
    std::thread::sleep(Duration::from_millis(100));
    chmod(&table.above(), 0o755);
    saved.save(&at("a/x")).unwrap();
    assert_eq!(table.handled().len(), 0);
    assert_eq!(table.untold(&mut saved), [""; 0]);
    table.is_right();
    for folder in ["a/b", "a/x"] {
        saved.save(&at(folder)).unwrap();
    }
    assert_eq!(table.handled().len(), 0);
    assert_eq!(table.untold(&mut saved), [""; 0]);
}

/// **While the folder above stays denied, no report passes for a whole
/// account.** Each is led by one that asks for the vault to be read again.
#[test]
fn a_report_while_the_vault_is_out_of_reach_asks_for_it_to_be_read_again() {
    let table = Table::over("above-stays-denied", |root| {
        std::fs::create_dir_all(root.join("vault/a/b")).unwrap();
    });
    if !table.is_held_to_modes() {
        return;
    }
    let inside = table.through().join("vault");
    table.hold();
    chmod(&table.above(), 0o600);
    std::fs::create_dir(inside.join("a/x")).unwrap();
    table.gate.let_through(u64::MAX);
    table.handled();
    for note in ["one", "two"] {
        table.told.lock().unwrap().clear();
        std::fs::write(inside.join("a/b").join(note), b"note").unwrap();
        table.handled();
        let told = table.told.lock().unwrap().clone();
        let is_note = |told: &Option<PathBuf>| told.as_ref().is_some_and(|at| at.ends_with(note));
        let reported = told.iter().position(is_note).expect("still watched");
        assert!(told[..reported].contains(&None), "{note}: {told:?}");
    }
    chmod(&table.above(), 0o755);
    table.is_right();
}

/// **What was passed over is found with no report to lead to it.**
#[test]
fn a_vault_that_comes_back_into_reach_is_read_again_by_itself() {
    let table = Table::over("by-itself", |root| {
        std::fs::create_dir_all(root.join("vault/a/b")).unwrap();
    });
    if !table.is_held_to_modes() {
        return;
    }
    table.at_once(|root| {
        std::fs::create_dir(root.join("vault/a/x")).unwrap();
        chmod(&table.above(), 0o600);
    });
    // Longer than one turn, so that one finds it still denied.
    std::thread::sleep(Duration::from_millis(1500));
    while table.reports.try_recv().is_ok() {}
    chmod(&table.above(), 0o755);
    let report = table.reports.recv_timeout(Duration::from_secs(15)).unwrap();
    assert!(asks_for_a_rescan(&report), "{report:?}");
    let wrongs = table.wrongs();
    assert!(wrongs.is_empty(), "{wrongs:#?}");
    // And then it rests.
    let more = table.reports.recv_timeout(Duration::from_millis(2500));
    assert!(more.is_err(), "{more:?}");
}

/// **A vault whose path leads to another folder is not looked for without
/// rest.** Looking there watches the other folder for a moment, and the kernel
/// reports the end of that watch.
#[test]
fn a_vault_whose_path_leads_elsewhere_is_looked_for_once_a_second() {
    let table = Table::over("elsewhere", |root| {
        std::fs::create_dir_all(root.join("vault/a")).unwrap();
    });
    let aside = table.scratch.join("aside");
    table.hold();
    std::fs::create_dir(table.vault().join("a/x")).unwrap();
    std::fs::rename(table.above(), &aside).unwrap();
    std::fs::create_dir_all(table.vault()).unwrap();
    table.gate.let_through(u64::MAX);
    std::thread::sleep(Duration::from_millis(2500));
    let reports: Vec<_> = table.reports.try_iter().collect();
    assert!(reports.len() < 20, "{} reports", reports.len());
    std::fs::remove_dir_all(table.above()).unwrap();
    std::fs::rename(&aside, table.above()).unwrap();
    table.is_right();
}

/// **A folder in the vault that denies itself costs no whole reading.** Its own
/// change of mode is reported, and leads to all that is below it. The same goes
/// for one that moved before the backend came to look into it.
#[test]
fn a_folder_that_is_denied_or_moves_within_the_vault_asks_for_no_rescan() {
    let table = Table::over("denied-within", |root| {
        std::fs::create_dir_all(root.join("vault/a/b/c")).unwrap();
        std::fs::create_dir_all(root.join("vault/d/e")).unwrap();
    });
    if !table.is_held_to_modes() {
        return;
    }
    let mut saved = Saved::new(&table);
    let at = |path: &str| table.vault().join(path);
    table.told.lock().unwrap().clear();
    table.hold();
    for new in ["a/b/x", "d/e/x"] {
        std::fs::create_dir(at(new)).unwrap();
        saved.save(&at(new)).unwrap();
    }
    saved.save(&at("a/b/c")).unwrap();
    chmod(&at("a"), 0o000);
    saved.came(&at("d"), saved.now());
    std::fs::rename(at("d"), at("f")).unwrap();
    table.gate.let_through(u64::MAX);
    table.handled();
    let before = saved.now();
    chmod(&at("a"), 0o755);
    saved.came(&at("a"), before);
    assert_eq!(table.handled().len(), 0);
    assert!(!table.told.lock().unwrap().contains(&None));
    assert_eq!(table.untold(&mut saved), [""; 0]);
    table.is_right();
}

/// **Two folders that exchange their names both stay watched.** The kernel
/// reports each as gone from its old name after the other has taken it.
#[test]
fn folders_that_exchange_their_names_stay_watched() {
    let table = Table::over("exchange", |root| {
        for folder in ["vault/a/one", "vault/b/two", "outside/c/three"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
    });
    table.at_once(|root| exchange(&root.join("vault/a"), &root.join("vault/b")).unwrap());
    table.is_right();
    table.at_once(|root| exchange(&root.join("vault/a"), &root.join("outside/c")).unwrap());
    table.is_right();
}

/// **A late report of a removal leaves the folder that stands there now
/// watched.** The overflow has that folder watched, and the older report of the
/// one before it is read next. The new folder's own report was lost.
#[test]
fn a_removal_reported_after_an_overflow_leaves_the_new_folder_watched() {
    let table = Table::over("late-removal", |root| {
        std::fs::create_dir_all(root.join("vault/folder/sub")).unwrap();
    });
    let folder = table.vault().join("folder");
    table.hold();
    overflow_the_queue(&table.vault());
    // Room for a few more behind the overflow, which is still to be read.
    while table.reports.try_recv().is_ok() {}
    table.gate.let_through(200);
    for _ in 0..200 {
        let report = table.reports.recv_timeout(Duration::from_secs(15));
        assert!(!report.unwrap().unwrap().need_rescan());
    }
    std::fs::remove_dir_all(&folder).unwrap();
    overflow_the_queue(&table.vault());
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    table.gate.let_through(u64::MAX);
    table.is_right();
}

/// **A folder that leaves the vault takes its watch with it, whatever became of
/// the folder it was in.** The backend looks at `there` for the first folder made
/// there and finds the one moved in since, whose subfolder has gone on or denies
/// itself.
#[test]
fn a_folder_that_has_left_is_watched_no_more() {
    for denied in [false, true] {
        let table = Table::over("has-left", |root| {
            std::fs::create_dir_all(root.join("vault/here/sub/deep")).unwrap();
        });
        table.at_once(|root| {
            let at = |path: &str| root.join("vault").join(path);
            std::fs::create_dir(at("there")).unwrap();
            std::fs::remove_dir(at("there")).unwrap();
            std::fs::rename(at("here"), at("there")).unwrap();
            if denied {
                chmod(&at("there"), 0o111);
            }
            if !denied {
                std::fs::rename(at("there/sub"), root.join("outside/sub")).unwrap();
            }
        });
        table.is_right();
        chmod(&table.vault().join("there"), 0o755);
        table.is_right();
    }
}

/// **A folder can come to stand below one it held.** The backend looks at
/// `a/b/x` for the first folder made there and finds the `a` it knows of as the
/// folder above.
#[test]
fn a_folder_moved_below_one_it_held_is_watched_there() {
    let table = Table::over("turned-over", |root| {
        std::fs::create_dir_all(root.join("vault/a/b")).unwrap();
        std::fs::create_dir_all(root.join("vault/a/c")).unwrap();
    });
    table.at_once(|root| {
        let at = |path: &str| root.join("vault").join(path);
        std::fs::create_dir(at("a/b/x")).unwrap();
        std::fs::remove_dir(at("a/b/x")).unwrap();
        std::fs::rename(at("a/b"), at("b")).unwrap();
        std::fs::rename(at("a"), at("b/x")).unwrap();
        std::fs::create_dir(at("a")).unwrap();
        std::fs::rename(at("b"), at("a/b")).unwrap();
    });
    table.is_right();
    assert!(table.vault().join("a/b/x/c").is_dir());
}

/// **A folder with the inode number of a deleted one is not taken for it.** The
/// new folder is known already when it moves to the deleted one's name, and the
/// reports of the deleted one come after that.
#[test]
fn a_folder_with_a_deleted_ones_inode_number_keeps_what_is_below_it_watched() {
    let table = Table::over("inode", |root| {
        for folder in ["vault/a/sub", "vault/c"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
    });
    let at = |name: &str| table.vault().join(name);
    let number = |name| std::fs::metadata(at(name)).unwrap().ino();
    let deleted = number("a");
    table.hold();
    std::fs::remove_dir(at("c")).unwrap();
    std::fs::remove_dir_all(at("a")).unwrap();
    // The removal of the first `c` finds the second one.
    std::fs::create_dir_all(at("c/sub")).unwrap();
    if number("c") != deleted {
        eprintln!("the number was not used again; this case shows nothing here");
    }
    loop {
        table.gate.let_through(1);
        let report = table.reports.recv_timeout(Duration::from_secs(15));
        if report.unwrap().unwrap().paths.contains(&at("c")) {
            break;
        }
    }
    std::fs::rename(at("c"), at("a")).unwrap();
    table.gate.let_through(u64::MAX);
    table.is_right();
}

/// **A folder can take the place of the one it was in**, and so can both of two
/// that exchange their names, one inside the other.
#[test]
fn a_folder_that_replaces_the_one_that_held_it_is_watched() {
    for overflows in [false, true] {
        let table = Table::over("inside-out", |root| {
            for folder in ["vault/a/c/sub", "vault/d/e/f"] {
                std::fs::create_dir_all(root.join(folder)).unwrap();
            }
        });
        table.at_once(|root| {
            let at = |path: &str| root.join("vault").join(path);
            if overflows {
                overflow_the_queue(&root.join("vault"));
            }
            std::fs::rename(at("a/c"), at("moved")).unwrap();
            exchange(&at("a"), &at("moved")).unwrap();
            std::fs::rename(at("d/e"), at("e")).unwrap();
            std::fs::remove_dir(at("d")).unwrap();
            std::fs::rename(at("e"), at("d")).unwrap();
        });
        table.is_right();
        assert!(table.vault().join("a/sub").is_dir() && table.vault().join("d/f").is_dir());
    }
}

/// **A folder found below one it still seems to hold is watched there**, also where
/// a link took its old place. It came before that one had a watch, so no report of
/// its own is to come.
#[test]
fn a_folder_found_below_what_it_seems_to_hold_is_watched_there() {
    for link in [false, true] {
        let table = Table::over("upside-down", |root| {
            std::fs::create_dir_all(root.join("vault/a/w")).unwrap();
        });
        table.at_once(|root| {
            let at = |path: &str| root.join("vault").join(path);
            std::fs::create_dir_all(at("a/w/m/p")).unwrap();
            std::fs::create_dir(at("w")).unwrap();
            // Over the empty folder.
            std::fs::rename(at("a/w"), at("w")).unwrap();
            std::fs::rename(at("a"), at("w/m/p/a")).unwrap();
            if link {
                std::os::unix::fs::symlink(".", at("a")).unwrap();
            }
        });
        table.is_right();
        assert!(table.vault().join("w/m/p/a").is_dir());
    }
}

/// **A link that took a new folder's place is not followed.** The report of the
/// folder names what is now a link out of the vault.
#[test]
fn a_link_in_place_of_a_new_folder_is_not_watched() {
    let table = Table::over("link", |root| {
        std::fs::write(root.join("outside/file"), b"").unwrap();
    });
    table.at_once(|root| {
        for (name, to) in [("a", "outside"), ("b", "outside/file")] {
            let at = root.join("vault").join(name);
            std::fs::create_dir(&at).unwrap();
            std::fs::remove_dir(&at).unwrap();
            std::os::unix::fs::symlink(root.join(to), at).unwrap();
        }
    });
    table.is_right();
    assert_eq!(table.watcher.watches().1.len(), 1);
}

/// **An overflow drops what has left the vault.** Its reports were lost, so
/// nothing else says so, and its watches count toward the user's limit.
#[test]
fn an_overflow_drops_the_folders_that_have_left() {
    let table = Table::over("left-in-overflow", |root| {
        for index in 0..50 {
            std::fs::create_dir_all(root.join(format!("vault/folder{index}/sub"))).unwrap();
        }
    });
    table.at_once(|root| {
        overflow_the_queue(&root.join("vault"));
        for index in 0..50 {
            let name = format!("folder{index}");
            std::fs::rename(
                root.join("vault").join(&name),
                root.join("outside").join(name),
            )
            .unwrap();
        }
    });
    table.is_right();
    assert_eq!(table.watcher.watches().1.len(), 1);
}

/// **What has left makes room under the user's limit for what stands.** The
/// overflow finds as many new folders as have gone.
#[test]
fn an_overflow_at_the_watch_limit_watches_the_folders_that_replaced_others() {
    if !under_a_watch_limit(
        "watch_table::an_overflow_at_the_watch_limit_watches_the_folders_that_replaced_others",
        // The vault, and `a`, `z` and three below one of them.
        6,
    ) {
        return;
    }
    let names = ["one", "two", "three"];
    let table = Table::over("limit", |root| {
        std::fs::create_dir(root.join("vault/a")).unwrap();
        for name in names {
            std::fs::create_dir_all(root.join("vault/z").join(name)).unwrap();
        }
    });
    table.at_once(|root| {
        overflow_the_queue(&root.join("vault"));
        for name in names {
            std::fs::remove_dir(root.join("vault/z").join(name)).unwrap();
            std::fs::create_dir(root.join("vault/a").join(name)).unwrap();
        }
    });
    table.is_right();
    table.at_once(|root| {
        overflow_the_queue(&root.join("vault"));
        for name in names {
            let to = root.join("outside").join(name);
            std::fs::rename(root.join("vault/a").join(name), to).unwrap();
            std::fs::create_dir(root.join("vault/z").join(name)).unwrap();
        }
    });
    table.is_right();
}

/// **A volume unmounted inside the vault gives its folder back.** The kernel
/// drops the watches of what was on it, and the folder it was mounted on stands
/// there again.
#[test]
fn the_folder_under_an_unmounted_volume_is_watched_again() {
    if !in_namespaces_of_its_own(
        "watch_table::the_folder_under_an_unmounted_volume_is_watched_again",
        // Where nothing may be mounted, there is nothing to assert.
        "mount -t tmpfs tmpfs /mnt",
    ) {
        return;
    }
    let run = |program: &str, args: &[&str], at: &Path| {
        let ran = std::process::Command::new(program)
            .args(args)
            .arg(at)
            .status();
        assert!(ran.unwrap().success());
    };
    let table = Table::over("unmount", |root| {
        let volume = root.join("vault/volume");
        std::fs::create_dir_all(volume.join("under")).unwrap();
        run("mount", &["-t", "tmpfs", "tmpfs"], &volume);
        std::fs::create_dir_all(volume.join("on/it")).unwrap();
    });
    let volume = table.vault().join("volume");
    assert_eq!(table.watcher.watches().1.len(), 4);
    table.hold();
    run("umount", &[], &volume);
    table.gate.let_through(u64::MAX);
    let told = std::iter::from_fn(|| table.reports.recv_timeout(Duration::from_secs(15)).ok())
        .any(|report| report.unwrap().paths.contains(&volume));
    assert!(told, "the volume's own folder is reported");
    table.is_right();
    assert_eq!(table.watcher.watches().1.len(), 3);
}
