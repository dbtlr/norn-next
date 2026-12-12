//! The maintainer lock: one host per derived store, and nothing else.
//!
//! # What this lock carries, and what it does not
//!
//! One `flock`, in the derived directory it protects, admits at most one Norn
//! host as the **maintainer** of that store. Two maintainers of one store would
//! corrupt it and double every filesystem event it records, which is the entire
//! reason exclusion exists here. A vault root that two
//! [maintainership keys](crate::MaintainershipKey) reach has two derived stores
//! and two locks, and the hosts holding them are ordinary concurrent writers of
//! vault files to each other — on exactly the terms below.
//!
//! **It restricts nobody's access to vault files** — not another Norn's, not an
//! editor's, not a sync client's, not a human's. There is no on-disk mutation
//! lock and there will not be one: a vault is inherently multi-writer, so
//! correctness against concurrent writers is carried by the hash preconditions
//! in [`crate::write`](mod@crate::write), never by exclusion. A host serializes its *own*
//! mutations inside its own process.
//!
//! The inverse guarantee is worth stating as a bar rather than as a hope: **a
//! fully contended vault is fully readable**, and every operation in this crate
//! proves it by never taking the lock path as a parameter at all.
//!
//! # Acquisition is try-only
//!
//! [`try_acquire`] either takes the lock or names who holds it. There is no
//! deadline parameter and no waiting inside this crate. A caller with a reason
//! to wait — a host restarting while its predecessor tears down — owns that
//! retry and declares its own bound; a budget buried in a primitive is a bound
//! nobody at the call site chose.
//!
//! Contention is a normal outcome, never an error. Any *other* failure from the
//! lock call is a genuine environmental fault and travels as one: collapsing it
//! into synthesized contention would report a broken machine as a busy one.
//!
//! # Norn never unlinks a lock file
//!
//! Release is dropping the handle, and nothing else. A lock file is created once
//! and left in place forever, because removing it is what manufactures the
//! hazard below — and because a lock with a timeout is a lock somebody can
//! steal. The kernel releases a `flock` when the holding process dies, so a
//! lock still held is a process still alive; a wedged live holder is a health
//! finding, never something to take away.
//!
//! **What release waits for is the last descriptor closing, and a `fork`
//! postpones that.** A child forked while the lock is held carries a copy of the
//! descriptor until it reaches its `exec`, and the lock stays taken for as long
//! as that copy lives — so a released lock reads as held, by the process that
//! released it, for the length of somebody else's spawn. Norn spawns nothing
//! while holding a maintainership, which makes this a bar on what may be added
//! here rather than a hazard in the running system.
//!
//! # The dead-inode hazard, and the recheck that closes it
//!
//! An advisory lock follows the *file*, not the name. If something outside the
//! normal lifecycle unlinks the lock file and creates a new one at the same
//! path, an acquirer can end up holding an exclusive lock on the orphaned inode:
//! it believes it guards the path, while everything else opening that path finds
//! a different, unguarded file and meets no contention at all. Two "exclusive"
//! holders, each certain.
//!
//! So acquisition compares the held handle's `(device, inode)` against a fresh
//! stat of the path and, on a mismatch, drops the handle and takes the lock
//! again — bounded at [`LOCK_ATTEMPTS`]. One retry is the ordinary case.
//! Exhausting the bound is [`Refusal::LockFileReplaced`]: something is removing
//! the lock file in a loop, and saying so is more use than retrying forever. A
//! stat that fails for any reason other than absence is the machine failing and
//! travels as an environmental refusal, rather than spending an attempt on a
//! question nothing answered.
//!
//! `norn-config` locks its machine-local files with a second spelling of this
//! same idiom. The allowlist carries no edge between the two crates in either
//! direction, and invariant 11 is why it may not: a vault-effect mechanism
//! reaching machine-local state — or the reverse — blurs the seam that owns
//! its meaning, and a third crate holding the shared mechanics would be edges
//! the allowlist does not carry either.
//! `docs/architecture.md` records the split and names the three things
//! that stay aligned across the two: the `O_NOFOLLOW` open, this
//! handle-versus-name recheck with its bounded retry, and the
//! create-new/write/fsync-file/rename/fsync-parent publish order.
//!
//! # The body is a diagnostic
//!
//! The winner stamps three fields — process id, Norn's version, and when it
//! started — behind a version number. They exist so an operator's refusal
//! message can name the incumbent, and for nothing else. **Nothing routes on
//! them**: reaching a host goes through the registry and its socket. The read is
//! tolerant in every direction — a body that is truncated, empty, from a newer
//! format, or not text at all yields [`Incumbent::Unknown`] rather than an
//! error, because failing to parse a diagnostic is not a reason to fail an
//! acquisition that already knows its answer.
//!
//! **Writing it is tolerant in the same direction.** A stamp that fails never
//! fails the acquisition: exclusivity was won by `flock` and confirmed by the
//! recheck before a byte was written, and a full data volume would otherwise
//! leave no host able to maintain any vault at exactly the moment maintenance is
//! what is needed. A body that was never written, or was written halfway, is one
//! every reader already reports as an unknown incumbent.
//!
//! **`flock` is a local-filesystem guarantee.** On NFS it is emulated through
//! the lock manager and on some configurations degrades to advisory-only or to
//! nothing at all. The lock lives in the machine's own data directory, which is
//! local by definition; put somewhere else it has the exclusion that server
//! offers rather than the one stated here.

use std::fmt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::identity::{Identity, identity_of, name_identity};
use crate::refusal::{Refusal, environment};

/// How many times the lock is taken before the file at the lock name is
/// declared unlockable.
///
/// One retry is the normal case — the name was replaced while this caller was
/// between its open and its lock. A caller that loses that race this many times
/// in a row is racing something removing the lock file in a loop.
pub const LOCK_ATTEMPTS: usize = 64;

/// The version the lock body's format carries.
///
/// A reader that meets a number it does not know reports
/// [`Incumbent::Unknown`]: the body is a diagnostic, so a newer writer's shape
/// is a message this build cannot read rather than a state it must refuse.
///
/// In-crate: the body is written and read here and nothing outside routes on it,
/// so a number in another crate's hands could only be a second reader of a
/// diagnostic.
pub(crate) const BODY_VERSION: u32 = 1;

/// The version a winner stamps into the lock body.
const NORN_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The outcome of one attempt to become a vault's maintainer.
#[derive(Debug)]
pub enum Acquisition {
    /// This process is the maintainer for as long as the guard lives.
    Acquired(Maintainership),
    /// Somebody else is, and this is what their lock body said about them.
    Contended { incumbent: Incumbent },
}

/// Maintainership of one derived store, held for as long as this value lives.
///
/// Dropping it releases the lock. **It does not remove the lock file**, which is
/// what keeps the next acquirer's identity recheck a check of a stable name
/// rather than a race against this one's cleanup.
///
/// # What holding this stops guaranteeing, and when
///
/// The lock is on the *file*, and exclusivity is the file's. So a foreign actor
/// that unlinks the lock file and creates another at the same name **voids the
/// exclusivity of a maintainership already held**: this handle still locks the
/// file it took, and the next acquirer opens the new one and meets no contention.
/// Nothing here can prevent it — the same act is what the acquisition-time
/// recheck exists to survive, and after acquisition there is no moment to recheck
/// at that is not arbitrary.
///
/// What there is instead is [`Maintainership::still_current`], which a host asks
/// on its own health schedule. Its answer going false is a **health finding about
/// the machine**, never grounds to take a lock away from anybody: a lock still
/// held is a process still alive.
#[allow(clippy::disallowed_types)] // The vault filesystem seam: this crate owns the lock handle.
pub struct Maintainership {
    /// The lock file's handle. Dropping it releases the lock, which is why it is
    /// held rather than discarded; it is also what
    /// [`Maintainership::still_current`] asks about the file it holds.
    file: std::fs::File,
    path: PathBuf,
    identity: Identity,
}

impl Maintainership {
    /// The lock file this maintainership is held on.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The `(device, inode)` the lock was confirmed to be held on.
    ///
    /// Recorded at acquisition, after the recheck agreed, so it is the identity
    /// the path resolved to at the moment exclusivity became true.
    pub fn identity(&self) -> Identity {
        self.identity
    }

    /// Whether the lock name still resolves to the file this maintainership is
    /// held on.
    ///
    /// `Ok(false)` means the exclusivity is gone: something removed or replaced
    /// the lock file, so a second host acquiring at that name meets no contention
    /// and two maintainers can believe they are the one. Norn does not do this to
    /// itself — it never unlinks a lock file — so a `false` here is a report about
    /// something else on the machine.
    ///
    /// **A stat that fails for any reason other than absence is that machine
    /// failure and travels as an [environmental refusal](Refusal::Environment).**
    /// An unreadable directory says nothing about who holds the lock, and reading
    /// it as lost exclusivity would tear down a maintainership that is still held
    /// on the right file.
    ///
    /// **This is a health question and never a decision to steal.** There is
    /// nothing to take: the other holder is holding a real lock on a real file.
    /// What a host does with the answer is surface it.
    pub fn still_current(&self) -> Result<bool, Refusal> {
        let held = identity_of(
            &self
                .file
                .metadata()
                .map_err(|error| environment("reading the identity of", &self.path, &error))?,
        );
        Ok(held == self.identity && name_identity(&self.path)? == Some(self.identity))
    }
}

impl fmt::Debug for Maintainership {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Maintainership")
            .field("path", &self.path)
            .field("identity", &self.identity)
            .finish()
    }
}

/// Who holds a contended lock, as far as its body says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Incumbent {
    /// The body read cleanly and says this.
    Named {
        /// The holder's process id, as it reported it.
        pid: u32,
        /// The Norn version the holder is running.
        version: String,
        /// When the holder took the lock.
        started: SystemTime,
    },
    /// The body said nothing this build can read: empty, truncated, a version
    /// this build does not know, or not text. **Never an error** — the lock is
    /// held either way, and that is the answer the caller asked for.
    Unknown,
}

impl fmt::Display for Incumbent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Incumbent::Named { pid, version, .. } => {
                write!(f, "process {pid} running norn {version}")
            }
            Incumbent::Unknown => f.write_str("a process that did not identify itself"),
        }
    }
}

/// Take maintainership of the derived store whose lock file is at `path`, or
/// say who has it.
///
/// The parent directory is created if it is not there — the lock lives in the
/// derived directory it protects, which is Norn's own and which Norn makes. A
/// parent that cannot be created is an
/// [environmental refusal](Refusal::Environment) carrying the kind, so a missing
/// path is distinguishable from a denied one and both are distinguishable from
/// contention.
///
/// ```
/// use norn_fs::{Acquisition, try_acquire};
/// use norn_testkit::scratch::Scratch;
///
/// // The derived directory is one level down and is not there yet, so this
/// // acquisition is the one that makes it.
/// let scratch = Scratch::new("norn-fs-doc");
/// let lock = scratch.join("derived").join("maintainer.lock");
///
/// let held = match try_acquire(&lock).expect("an acquisition") {
///     Acquisition::Acquired(held) => held,
///     Acquisition::Contended { incumbent } => panic!("held by {incumbent}"),
/// };
///
/// // A second attempt answers rather than waits.
/// assert!(matches!(
///     try_acquire(&lock).expect("an attempt"),
///     Acquisition::Contended { .. }
/// ));
///
/// // Release is dropping the guard. The lock file is never unlinked.
/// drop(held);
/// assert!(matches!(
///     try_acquire(&lock).expect("an attempt"),
///     Acquisition::Acquired(_)
/// ));
/// ```
///
/// **There is no bound to pass, because there is nothing here that waits.** The
/// deadline this does not take, spelled out so that gaining one fails:
///
/// ```compile_fail
/// use std::time::Duration;
///
/// use norn_fs::try_acquire;
///
/// let waited = try_acquire(&std::path::PathBuf::from("/tmp/x.lock"), Duration::from_secs(5));
/// ```
pub fn try_acquire(path: &Path) -> Result<Acquisition, Refusal> {
    try_acquire_where(path, |_| {}, stamp)
}

/// [`try_acquire`], with something allowed to happen between taking the lock
/// and rechecking the name, and with the stamping made to fail.
///
/// `disturb` is called with the attempt number at exactly the point the
/// dead-inode hazard opens: the lock is held and the name has not been asked
/// about yet. That is the only place a test can manufacture the hazard
/// deterministically — waiting for it to happen by chance is a race nobody can
/// arrange, and the defense would then be asserted rather than checked.
///
/// `stamp` is a parameter for the other half: a body this process cannot write is
/// what a full data volume looks like, and the claim is that it changes nothing
/// about the acquisition.
#[allow(clippy::disallowed_types)] // The vault filesystem seam: this crate owns the lock handle.
fn try_acquire_where(
    path: &Path,
    mut disturb: impl FnMut(usize),
    stamp: impl Fn(&std::fs::File, &Path) -> Result<(), Refusal>,
) -> Result<Acquisition, Refusal> {
    prepare_directory(path)?;
    for attempt in 0..LOCK_ATTEMPTS {
        let mut file = open_lock_file(path)?;
        match file.try_lock() {
            Ok(()) => {}
            // Contention is the answer, not a failure.
            Err(std::fs::TryLockError::WouldBlock) => {
                return Ok(Acquisition::Contended {
                    // Through the handle that just met the contention, so the
                    // body read is the body of the file that refused the lock.
                    incumbent: read_body(&mut file),
                });
            }
            // Anything else is the machine, and it travels as itself rather
            // than as a busy vault.
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(environment("locking", path, &error));
            }
        }

        disturb(attempt);

        // The lock is on the file, so holding one says nothing until the name is
        // known to still resolve to it.
        let held = identity_of(
            &file
                .metadata()
                .map_err(|error| environment("reading the identity of", path, &error))?,
        );
        if name_identity(path)? == Some(held) {
            // Best-effort, and the discard is the contract: exclusivity is
            // already true and the body is a message for an operator.
            let _ = stamp(&file, path);
            return Ok(Acquisition::Acquired(Maintainership {
                file,
                path: path.to_path_buf(),
                identity: held,
            }));
        }
        // Dropping the handle releases the lock on the inode that is no longer
        // at this name, which is the only correct thing to do with it.
    }
    Err(Refusal::LockFileReplaced {
        path: path.to_path_buf(),
        attempts: LOCK_ATTEMPTS,
    })
}

/// Create the directory the lock file sits in.
#[allow(clippy::disallowed_methods)] // The vault filesystem seam: this crate owns the lock file.
fn prepare_directory(path: &Path) -> Result<(), Refusal> {
    let Some(directory) = path.parent() else {
        return Ok(());
    };
    std::fs::create_dir_all(directory).map_err(|error| environment("creating", directory, &error))
}

/// Open the lock file, creating it if it is not there and never truncating it.
///
/// `O_NOFOLLOW` is what makes the lock the file rather than the name: a symbolic
/// link planted at the lock's own name is refused instead of followed to
/// somewhere nothing else guards.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The vault filesystem seam: this crate owns the lock file.
fn open_lock_file(path: &Path) -> Result<std::fs::File, Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| environment("opening", path, &error))
}

/// Write this process's three diagnostic fields into the lock body.
///
/// The body is replaced rather than appended to, and the file is truncated to
/// what was written: a previous holder's longer body would otherwise leave a
/// tail behind that reads as part of this one.
#[allow(clippy::disallowed_types)] // The vault filesystem seam: this crate owns the lock file.
fn stamp(file: &std::fs::File, path: &Path) -> Result<(), Refusal> {
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    let body = format!(
        "version {BODY_VERSION}\npid {}\nnorn {NORN_VERSION}\nstarted {started}\n",
        std::process::id()
    );
    let mut file = file;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| environment("stamping", path, &error))?;
    file.write_all(body.as_bytes())
        .map_err(|error| environment("stamping", path, &error))?;
    file.set_len(body.len() as u64)
        .map_err(|error| environment("stamping", path, &error))?;
    file.flush()
        .map_err(|error| environment("stamping", path, &error))
}

/// Read who holds the lock, tolerantly, through the handle that met it.
///
/// **The handle rather than the name**, and for two reasons. It is the file that
/// refused the lock, so the body read describes the holder that was actually met
/// and not whatever the name has come to mean since. And it is the crate's one
/// remaining by-name open removed: an open of the lock's name would follow a
/// symbolic link planted at it, which is exactly what the acquiring open uses
/// `O_NOFOLLOW` to refuse.
///
/// Every failure is [`Incumbent::Unknown`]. The body is a diagnostic, and the
/// caller already knows the answer to the question it asked — turning an
/// unreadable message into an error would fail an acquisition over prose.
#[allow(clippy::disallowed_types)] // The vault filesystem seam: this crate owns the lock file.
fn read_body(file: &mut std::fs::File) -> Incumbent {
    if file.seek(SeekFrom::Start(0)).is_err() {
        return Incumbent::Unknown;
    }
    let mut bytes = Vec::new();
    // A body is four short lines. A file grown past that is not one of ours,
    // and reading all of it would be reading whatever somebody put there.
    if Read::by_ref(file)
        .take(4096)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Incumbent::Unknown;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Incumbent::Unknown;
    };
    parse_body(text)
}

/// The incumbent four `name value` lines describe, or [`Incumbent::Unknown`].
fn parse_body(text: &str) -> Incumbent {
    let mut version = None;
    let mut pid = None;
    let mut norn = None;
    let mut started = None;
    for line in text.lines() {
        match line.split_once(' ') {
            Some(("version", value)) => version = value.trim().parse::<u32>().ok(),
            Some(("pid", value)) => pid = value.trim().parse::<u32>().ok(),
            Some(("norn", value)) => norn = Some(value.trim().to_string()),
            Some(("started", value)) => started = value.trim().parse::<u64>().ok(),
            _ => {}
        }
    }
    match (version, pid, norn, started) {
        (Some(BODY_VERSION), Some(pid), Some(version), Some(started)) => Incumbent::Named {
            pid,
            version,
            started: UNIX_EPOCH + Duration::from_secs(started),
        },
        _ => Incumbent::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use norn_testkit::wait::{Budget, Observed, wait_until};

    fn budget() -> Budget {
        Budget::new(Duration::from_secs(30), Duration::from_secs(5))
    }

    fn lock_path(scratch: &Scratch) -> PathBuf {
        scratch.path("data/vaults/notes/maintainer.lock")
    }

    fn take(path: &Path) -> Maintainership {
        wait_until("the lock to be free", budget(), || {
            match try_acquire(path).expect("an acquisition") {
                Acquisition::Acquired(held) => Observed::Met(held),
                Acquisition::Contended { incumbent } => {
                    Observed::pending(format!("the lock is held by {incumbent}"))
                }
            }
        })
        .unwrap_or_else(|failure| panic!("{failure}"))
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn lock_aba_replacement_retries_and_refuses_at_bound() {
        let scratch = Scratch::new("lock-aba");
        let path = lock_path(&scratch);
        prepare_directory(&path).unwrap();

        let mut disturbed = Vec::new();
        let acquisition = try_acquire_where(
            &path,
            |attempt| {
                if attempt == 0 {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::write(&path, b"").unwrap();
                    disturbed.push(attempt);
                }
            },
            stamp,
        )
        .unwrap();
        assert_eq!(disturbed, vec![0]);
        let Acquisition::Acquired(held) = acquisition else {
            panic!("free lock reported contended");
        };
        assert_eq!(held.identity(), name_identity(&path).unwrap().unwrap());
        drop(held);

        let forever = Scratch::new("lock-aba-forever");
        let fpath = lock_path(&forever);
        prepare_directory(&fpath).unwrap();
        let mut attempts = 0usize;
        let refusal = try_acquire_where(
            &fpath,
            |_| {
                attempts += 1;
                let _ = std::fs::remove_file(&fpath);
                std::fs::write(&fpath, b"").unwrap();
            },
            stamp,
        )
        .unwrap_err();
        assert_eq!(attempts, 64);
        assert_eq!(
            refusal,
            Refusal::LockFileReplaced {
                path: fpath,
                attempts: 64
            }
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn lock_body_stamping_round_trips_truncates_and_tolerates_unreadable_or_failed_stamp() {
        let body = format!("version {BODY_VERSION}\npid 4821\nnorn 1.2.3\nstarted 1700000000\n");
        assert_eq!(
            parse_body(&body),
            Incumbent::Named {
                pid: 4821,
                version: "1.2.3".to_string(),
                started: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            }
        );
        for unreadable in [
            "",
            "not a body",
            "version 1\npid 4821\n",
            "version 99\npid 4821\nnorn 1.2.3\nstarted 1\n",
            "version 1\npid -4821\nnorn 1.2.3\nstarted 1\n",
            "version 1\npid 4821\nnorn 1.2.3\nstarted tuesday\n",
        ] {
            assert_eq!(parse_body(unreadable), Incumbent::Unknown, "{unreadable:?}");
        }

        let scratch = Scratch::new("lock-stamp");
        let path = lock_path(&scratch);
        let Acquisition::Acquired(held) = try_acquire_where(
            &path,
            |_| {},
            |_, p| {
                Err(environment(
                    "stamping",
                    p,
                    &std::io::Error::from_raw_os_error(libc::ENOSPC),
                ))
            },
        )
        .unwrap() else {
            panic!("free lock reported contended");
        };
        assert_eq!(held.path(), path);
        let mut file = open_lock_file(&path).unwrap();
        assert_eq!(read_body(&mut file), Incumbent::Unknown);
        drop(held);

        std::fs::write(
            &path,
            b"version 1\npid 999999\nnorn 9.9.9\nstarted 1\nextra extra extra extra extra\n",
        )
        .unwrap();
        let held = take(&path);
        let text = String::from_utf8(std::fs::read(held.path()).unwrap()).unwrap();
        assert!(!text.contains("extra") && !text.contains("999999"));
        let Acquisition::Contended {
            incumbent: Incumbent::Named { pid, version, .. },
        } = try_acquire(&path).unwrap()
        else {
            panic!("contended lock did not report named incumbent");
        };
        assert_eq!((pid, version.as_str()), (std::process::id(), NORN_VERSION));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_maintainership_whose_lock_file_was_replaced_is_no_longer_current() {
        let scratch = Scratch::new("lock-voided");
        let path = lock_path(&scratch);
        let held = take(&path);
        assert!(held.still_current().unwrap());

        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"").unwrap();
        assert!(!held.still_current().unwrap());
        let _second = take(&path);
    }

    #[test]
    fn a_health_check_whose_stat_cannot_answer_reports_the_machine() {
        let scratch = Scratch::new("lock-unreadable");
        let path = lock_path(&scratch);
        let held = take(&path);
        let beneath = Maintainership {
            file: held.file.try_clone().unwrap(),
            path: path.join("beneath-the-lock-file"),
            identity: held.identity(),
        };
        let refusal = beneath.still_current().unwrap_err();
        assert!(
            matches!(&refusal, Refusal::Environment { operation, .. } if *operation == "reading the identity of"),
            "{refusal:?}"
        );
    }
}
