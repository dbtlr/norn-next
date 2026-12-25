//! The config directory's bytes: how they are read, locked and replaced.
//!
//! This module is the crate's whole filesystem effect, which is why the
//! use-site allows for the workspace `std::fs` rule are all here. Nothing
//! above it opens a handle.
//!
//! # The write protocol
//!
//! A machine-local file is replaced, never edited in place: bytes land in a
//! temporary file in the same directory, that file is fsynced, and a rename
//! puts it at the real name. A rename within a directory is atomic, so a
//! reader arriving at any moment sees either the whole previous file or the
//! whole new one — never a prefix of either, and never the temporary name.
//! The parent directory is fsynced afterwards, because the rename is what has
//! to survive a power cut and the rename lives in the directory rather than in
//! the file.
//!
//! A failure **after** the rename is [`MutationUnconfirmed`] rather than
//! [`Io`]: the change is at the name and every reader sees it, so a caller
//! that treats it as "nothing happened" and retries is writing a second time
//! over its own first write.
//!
//! [`MutationUnconfirmed`]: ConfigError::MutationUnconfirmed
//! [`Io`]: ConfigError::Io
//!
//! # The lock, and why it is its own file
//!
//! A read-modify-write holds an exclusive `flock` from before the read until
//! after the rename, which is what makes a lost update impossible rather than
//! unlikely. The lock is taken on a **separate `.lock` file** that nothing
//! ever renames. Locking the target itself would not hold: a lock follows the
//! open file description, so a writer that renames a new file over the target
//! leaves the next waiter holding a lock on an inode that is no longer at that
//! path, reading bytes that are no longer current. The lock file is created
//! once and left in place; it holds no content.
//!
//! Two things make the lock the file rather than the name. It is opened with
//! `O_NOFOLLOW`, so a symlink planted at the lock name is refused instead of
//! followed to somewhere nothing else guards; and after the lock is acquired
//! the handle's `(device, inode)` is compared against what the name resolves
//! to now, because a lock on a file that has since been unlinked and replaced
//! excludes nobody — two writers would each hold an exclusive lock on a
//! different inode. A mismatch drops the handle and takes the lock again.
//!
//! `norn-fs` locks the maintainer lock file with a second spelling of this same
//! idiom. The allowlist carries no edge between the two crates in either
//! direction, and invariant 11 is why it may not: a vault-effect mechanism
//! reaching machine-local state — or the reverse — blurs the seam that owns its
//! meaning, and a third crate holding the shared mechanics would be edges the
//! allowlist does not carry either.
//! Keep three things aligned across both implementations: the `O_NOFOLLOW`
//! open, this handle-versus-name
//! recheck with its bounded retry, and the
//! create-new/write/fsync-file/rename/fsync-parent publish order.
//!
//! Read-modify-write lock waits are unbounded; the channel lifetime lock uses
//! a non-blocking attempt. Settings reads follow links to regular files, while
//! the writable data-file protocol refuses links. A blocked writer waits on
//! another writer's read-modify-write, bounded by a small file's rewrite, and a
//! timeout here would turn "somebody else is mid-write" into a failure a
//! caller has to handle for no gain.
//!
//! **`flock` is a local-filesystem guarantee.** On NFS it is emulated through
//! the lock manager and on some configurations degrades to advisory-only or to
//! nothing at all, so a config directory on a network mount has the exclusion
//! its server offers rather than the one this module states. Machine-local
//! state is local by definition; this is the limit of what a `.lock` file
//! buys if it is put somewhere it does not belong.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{ConfigError, io, unconfirmed};

/// The mode a file holding secrets is created with, and the mode a reader of
/// one demands. Owner read and write, nothing else.
const PRIVATE_MODE: u32 = 0o600;

/// The mode a file holding no secret is created with. The registry names vault
/// roots, which is machine layout rather than a credential.
const SHARED_MODE: u32 = 0o644;

/// The mode the config and data directories are created with. Owner only,
/// because the config directory holds the token file and a directory the group
/// can traverse is a token file the group can reach whatever its own mode is.
const DIRECTORY_MODE: u32 = 0o700;

/// The mode bits that put a file outside its owner's reach.
const BEYOND_OWNER: u32 = 0o077;

/// How many times the lock is taken before the file at the lock name is
/// declared unlockable.
///
/// One retry is the normal case — the name was replaced while this caller
/// waited. A caller that loses the race this many times in a row is racing
/// something that is removing the lock file in a loop, and saying so is more
/// use than waiting on it forever.
const LOCK_ATTEMPTS: usize = 64;

/// The most bytes a bounded read takes: 1 MiB. Past it the file is refused as
/// unreadable rather than read whole, so a read's cost is bounded by this
/// rather than by whatever was put at the name.
pub(crate) const READ_CAP: u64 = 1_048_576;

/// Distinguishes two temporary files taken in the same process.
static SERIAL: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The files this thread is inside a mutation of, innermost last.
    static MUTATING: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// What a machine-local file holds, and therefore what it is created and read
/// at.
///
/// One value rather than a mode and a flag, because the two always move
/// together: the file that is created owner-only is the file whose reader
/// refuses anything looser, and a mode compared against a constant to work out
/// which is a rule stated twice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Sensitivity {
    /// Machine layout. Created at `0644` and read at whatever mode it has.
    Shared,
    /// A credential. Created at `0600`, and a read refuses the file, or the
    /// directory holding it, if either reaches beyond its owner.
    Private,
}

impl Sensitivity {
    /// The mode a file of this sensitivity is created with.
    fn mode(self) -> u32 {
        match self {
            Sensitivity::Shared => SHARED_MODE,
            Sensitivity::Private => PRIVATE_MODE,
        }
    }

    /// Whether a reader of this file demands owner-only access to it.
    fn demands_privacy(self) -> bool {
        matches!(self, Sensitivity::Private)
    }
}

/// How a file's bytes — `None` when nothing is there — become its value.
///
/// Handed the file's sensitivity, so that a refusal of a private file can leave
/// out what the file holds.
pub(crate) type Load<S> = fn(&Path, Option<&[u8]>, Sensitivity) -> Result<S, ConfigError>;

/// One machine-local file: where it sits, what it holds, and how its bytes
/// become a value and back.
///
/// Both files are this value with different arguments, which is what keeps the
/// read protocol and the write protocol one implementation rather than two
/// that drift.
pub(crate) struct Stored<S> {
    path: PathBuf,
    sensitivity: Sensitivity,
    /// Whether every read of the file is refused past [`READ_CAP`] bytes, and
    /// every write that would leave it longer.
    capped: bool,
    load: Load<S>,
    render: fn(&mut S, &Path) -> Result<String, ConfigError>,
    /// Whether two readings hold the same content: everything `apply` can
    /// change, unmodelled keys in an entry included. The document's top level
    /// (its own unmodelled keys and the version stamp) is out of `apply`'s
    /// reach, so no comparator reads it. A float in an unmodelled key compares
    /// by value, so a `nan` there never reads as the same.
    same: fn(&S, &S) -> bool,
}

impl<S: Clone> Stored<S> {
    pub(crate) fn new(
        path: PathBuf,
        sensitivity: Sensitivity,
        load: Load<S>,
        render: fn(&mut S, &Path) -> Result<String, ConfigError>,
        same: fn(&S, &S) -> bool,
    ) -> Self {
        Stored {
            path,
            sensitivity,
            capped: false,
            load,
            render,
            same,
        }
    }

    /// The same file, refused as unreadable past [`READ_CAP`] bytes by every
    /// read of it, the one inside a mutation included — and never written
    /// past that size by a mutation, which refuses instead.
    pub(crate) fn capped(self) -> Self {
        Stored {
            capped: true,
            ..self
        }
    }

    /// The value the file holds. Never writes, whatever it finds.
    pub(crate) fn read(&self) -> Result<S, ConfigError> {
        let bytes = read(&self.path, self.sensitivity, self.capped)?;
        (self.load)(&self.path, bytes.as_deref(), self.sensitivity)
    }

    /// The value the file holds, or `None` when nothing is at its name: what
    /// [`read`](Self::read) folds into the value a first run starts from.
    /// Never writes, and refuses what a read refuses.
    pub(crate) fn read_present(&self) -> Result<Option<S>, ConfigError> {
        let Some(bytes) = read(&self.path, self.sensitivity, self.capped)? else {
            return Ok(None);
        };
        (self.load)(&self.path, Some(&bytes), self.sensitivity).map(Some)
    }

    /// [`read`](Self::read), answered from `held` while the file at the name
    /// is the one `held` was taken from, and whether the file's bytes were
    /// read and parsed for it.
    ///
    /// The directory's privacy is demanded and the name's [`Fingerprint`]
    /// taken on every call: the whole cost when they find what `held` was
    /// taken from. Otherwise the file is read as [`read`](Self::read) reads
    /// it, with the fingerprint taken before the read, and the reading
    /// replaces `held`; an edit landing between the two differs from the
    /// fingerprint held, so the next call reads again. A refusal of the
    /// file's permissions or contents leaves `held` empty. A refused directory
    /// or a failed stat returns before `held` is touched. An absent file is
    /// checked again on every call and parses nothing.
    pub(crate) fn read_held<'held>(
        &self,
        held: &'held mut Option<Held<S>>,
    ) -> Result<(&'held S, bool), ConfigError> {
        let now = self.fingerprint_now()?;
        let parsed = match held {
            Some(reading) if reading.answers(now, self.sensitivity) => false,
            _ => {
                *held = None;
                let bytes = read(&self.path, self.sensitivity, self.capped)?;
                let value = (self.load)(&self.path, bytes.as_deref(), self.sensitivity)?;
                let parsed = bytes.is_some();
                *held = Some(Held {
                    fingerprint: now,
                    bytes,
                    value,
                });
                parsed
            }
        };
        let reading = held.as_ref().expect("held above");
        Ok((&reading.value, parsed))
    }

    /// The privacy this file's reader demands of its directory, and then the
    /// fingerprint at its name: `None` when nothing is there.
    fn fingerprint_now(&self) -> Result<Option<Fingerprint>, ConfigError> {
        if self.sensitivity.demands_privacy() {
            demand_owner_only(parent_of(&self.path)?)?;
        }
        Ok(name_metadata(&self.path)?.map(|metadata| Fingerprint::of(&metadata)))
    }

    /// Read the file, hand the reading to `apply`, and write back what `apply`
    /// leaves behind — all under one exclusive lock.
    ///
    /// The lock is taken before the read and released after the rename, so a
    /// second writer's read cannot begin inside this one's window. That is
    /// what makes a lost update structurally impossible rather than merely
    /// unlikely: a reader-then-writer pair is never interleaved with another.
    ///
    /// A refusal from `apply` writes nothing. The file is left exactly as it
    /// was read, which is what makes a refused mutation — a duplicate label, a
    /// name the caller decided against — safe to attempt. So is a mutation
    /// that changes nothing: bytes identical to the ones read are not written
    /// back. A file that is there is also left alone, byte for byte and inode
    /// for inode, when `apply` leaves the value as it read it — a refusal a
    /// caller reports through its own channel, or a change that finds nothing
    /// to change — so a hand-edited file's comments, ordering and unmodelled
    /// layout survive a mutation that decides nothing is to change. A render
    /// of an unchanged value is not the file's own text, so the bytes alone
    /// cannot tell this case. An absent file is still created. The one
    /// exception is a `nan` in an unmodelled key, which never compares equal
    /// to itself: such a file is rendered and written back.
    ///
    /// **`apply` must not mutate this file again.** The lock is exclusive and
    /// held for the whole call, so a nested mutation would wait on its own
    /// caller forever; it is refused with [`NestedMutation`] instead.
    ///
    /// [`NestedMutation`]: ConfigError::NestedMutation
    pub(crate) fn mutate<T>(
        &self,
        apply: impl FnOnce(&mut S) -> Result<T, ConfigError>,
    ) -> Result<T, ConfigError> {
        self.mutate_held(&mut None, apply)
            .map(|(outcome, _)| outcome)
    }

    /// [`mutate`](Self::mutate), starting from `held` where the file at the
    /// name, under the lock, is the one `held` was taken from, and leaving in
    /// `held` what the file holds when it returns; with whether the file's
    /// bytes were read and parsed for it.
    ///
    /// Everything [`mutate`](Self::mutate) promises holds: the lock, the
    /// refusals, no write for a change that changes nothing, the atomic and
    /// durable replacement. Only the read is skipped, and only where the
    /// fingerprint taken under the lock is the held one, so a write that
    /// landed through this protocol since — a new inode at the name — is read
    /// and its changes kept. After a write lands, `held` is what was written,
    /// with the fingerprint taken under the lock after the rename. A failure
    /// after the file is read, other than a refusal from `apply`, leaves
    /// `held` empty, so the next call reads the file again; a failure to
    /// enter, lock or stat the file returns before `held` is touched and
    /// keeps it, since the file is unchanged.
    pub(crate) fn mutate_held<T>(
        &self,
        held: &mut Option<Held<S>>,
        apply: impl FnOnce(&mut S) -> Result<T, ConfigError>,
    ) -> Result<(T, MutationCost), ConfigError> {
        let _reentry = Reentry::enter(&self.path)?;
        let _lock = lock(&self.path, self.sensitivity)?;
        sweep_temporaries(&self.path)?;

        let now = self.fingerprint_now()?;
        let (bytes, mut state, parsed) = match held.take() {
            Some(reading) if reading.answers(now, self.sensitivity) => {
                (reading.bytes, reading.value, false)
            }
            _ => {
                let bytes = read(&self.path, self.sensitivity, self.capped)?;
                let state = (self.load)(&self.path, bytes.as_deref(), self.sensitivity)?;
                let parsed = bytes.is_some();
                (bytes, state, parsed)
            }
        };
        let read = state.clone();
        let outcome = match apply(&mut state) {
            Ok(outcome) => outcome,
            Err(refusal) => {
                *held = Some(Held::of(now, bytes, read));
                return Err(refusal);
            }
        };
        let cost = |written| MutationCost { parsed, written };
        if bytes.is_some() && (self.same)(&read, &state) {
            *held = Some(Held::of(now, bytes, read));
            return Ok((outcome, cost(false)));
        }
        let rendered = (self.render)(&mut state, &self.path)?;
        if self.capped && rendered.len() as u64 > READ_CAP {
            // Refused before anything lands: a file past the cap is one every
            // later read of it refuses, this crate's own included.
            return Err(io(
                "writing",
                &self.path,
                std::io::Error::other("the file would exceed 1 MiB, which its reader refuses"),
            ));
        }
        if bytes.as_deref() == Some(rendered.as_bytes()) {
            // The mutation left the file's bytes exactly as they were.
            // Writing them would replace the file with a copy of itself: a new
            // inode, a temporary file holding the same secrets, and a window
            // in which a crash leaves one behind — all of it for no change.
            *held = Some(Held::of(now, bytes, state));
            return Ok((outcome, cost(false)));
        }
        write_atomically(&self.path, rendered.as_bytes(), self.sensitivity)?;
        // Still under the lock, so no writer of this protocol can have
        // replaced the file since the rename: what is at the name is what was
        // written. A stat that cannot answer holds nothing.
        if let Ok(Some(metadata)) = name_metadata(&self.path) {
            *held = Some(Held::of(
                Some(Fingerprint::of(&metadata)),
                Some(rendered.into_bytes()),
                state,
            ));
        }
        Ok((outcome, cost(true)))
    }
}

/// What one [`Stored::mutate_held`] cost the file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MutationCost {
    /// Whether the file's bytes were read and parsed.
    pub(crate) parsed: bool,
    /// Whether a replacement was written: the mutation changed something.
    pub(crate) written: bool,
}

/// What is at a machine file's name, as a holder compares it from one look
/// to the next: which file (device and inode), its size and mode, and its
/// modification and change times, each to the nanosecond. Comparing the mode
/// makes a chmod visible even when the change time stays in the same tick.
///
/// Taken without following a link, so a link planted at the name is a change
/// of fingerprint — and the read that follows refuses it. A replacement
/// through this module's write protocol is always a change of fingerprint:
/// the new file is created while the old one still stands at the name, so it
/// is another inode. Two equal fingerprints are otherwise the same file in the
/// same state only once the file's times have settled: a filesystem stamps a
/// write with a clock that ticks in milliseconds, so two writes made in place
/// inside one tick, leaving the size as it was, can leave equal fingerprints
/// behind them. The token file's holder reads a young fingerprint again
/// ([`SETTLE_WINDOW`](crate::machine::tokens::SETTLE_WINDOW)); a [`Held`]
/// reading declares that window instead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Fingerprint {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) size: u64,
    pub(crate) mode: u32,
    pub(crate) modified: (i64, i64),
    pub(crate) changed: (i64, i64),
}

impl Fingerprint {
    pub(crate) fn of(metadata: &std::fs::Metadata) -> Self {
        Fingerprint {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            mode: metadata.mode(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    /// The later of the file's modification and change times, in nanoseconds
    /// from the Unix epoch: the last moment the filesystem stamped on it.
    pub(crate) fn latest_nanos(&self) -> i128 {
        let nanos = |(seconds, nanoseconds): (i64, i64)| {
            i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds)
        };
        nanos(self.modified).max(nanos(self.changed))
    }
}

/// One reading of a machine file kept between calls, with the fingerprint of
/// the file it was taken from, so a later read or mutation that finds the
/// same file at the name skips reading and parsing its bytes again
/// ([`Stored::read_held`], [`Stored::mutate_held`]).
///
/// **For a file one process writes while it holds the reading.** Every write
/// through this module's protocol, by any process, changes the fingerprint,
/// so the holder reads it again. **Declared limit:** a write made in place
/// rather than through the protocol — a hand edit by an editor that keeps the
/// inode — inside one tick of the filesystem's clock after the file's last
/// change, leaving its size as it was, can leave the fingerprint unchanged,
/// and the holder answers from its reading until the next change. The token
/// file closes that window with a settle window because another process
/// writes it while a holder serves; a file whose holder is its only writer
/// would pay a read per call for the window's length after each of its own
/// writes, which is the cost a held reading exists to remove.
#[derive(Debug)]
pub(crate) struct Held<S> {
    /// Taken before the bytes were read, or under the lock after this
    /// process's own write landed.
    fingerprint: Option<Fingerprint>,
    /// The bytes the value was read from or rendered as, which a mutation
    /// compares its rendering with; `None` where nothing stood at the name,
    /// and a reading of nothing answers for nothing ([`Held::answers`]).
    bytes: Option<Vec<u8>>,
    value: S,
}

impl<S> Held<S> {
    /// A reading of `bytes` as `value`, taken where `fingerprint` stood.
    fn of(fingerprint: Option<Fingerprint>, bytes: Option<Vec<u8>>, value: S) -> Self {
        Held {
            fingerprint,
            bytes,
            value,
        }
    }

    /// The path and the opened handle can have different modes during a
    /// read. A matching but too-permissive mode still needs a fresh check
    /// on the handle.
    fn answers(&self, now: Option<Fingerprint>, sensitivity: Sensitivity) -> bool {
        self.bytes.is_some()
            && self.fingerprint == now
            && now
                .is_some_and(|file| !sensitivity.demands_privacy() || file.mode & BEYOND_OWNER == 0)
    }
}

/// The bytes at `path`, or `None` when nothing is there; when `capped`, a
/// refusal past [`READ_CAP`] bytes.
///
/// Absence is confirmed rather than assumed. A symlink pointing at nothing
/// fails an open the way an absent file does, and so does a file under a
/// directory symlink pointing at nothing, so both are asked about before the
/// absence is reported.
fn read(
    path: &Path,
    sensitivity: Sensitivity,
    capped: bool,
) -> Result<Option<Vec<u8>>, ConfigError> {
    let Some(mut file) = open_existing(path, sensitivity)? else {
        return Ok(None);
    };
    if capped {
        return read_at_most(file, path).map(Some);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| io("reading", path, error))?;
    Ok(Some(bytes))
}

/// The whole of `file`, or a refusal when it holds more than [`READ_CAP`]
/// bytes.
///
/// At most one byte past the cap is read: that byte is what tells a file of
/// exactly the cap, which is read, from a longer one, which is refused.
#[allow(clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
fn read_at_most(file: std::fs::File, path: &Path) -> Result<Vec<u8>, ConfigError> {
    let mut bytes = Vec::new();
    file.take(READ_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io("reading", path, error))?;
    if bytes.len() as u64 > READ_CAP {
        return Err(io(
            "reading",
            path,
            std::io::Error::other("file exceeds 1 MiB"),
        ));
    }
    Ok(bytes)
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
fn open_existing(
    path: &Path,
    sensitivity: Sensitivity,
) -> Result<Option<std::fs::File>, ConfigError> {
    if sensitivity.demands_privacy() {
        demand_owner_only(parent_of(path)?)?;
    }

    // The link is asked about before the open, because a machine-local data
    // file that is a link is refused rather than read through. The open
    // refuses one too, so a link swapped in after this check is not read
    // through either; this check is what tells a dangling ancestor from a
    // first run.
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => return Err(symlink_refusal(path)),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Nothing at the end of the path. A dangling link anywhere along
            // it answers the same way and means the opposite thing — state
            // that moved or was half removed rather than a first run — so the
            // ancestors are asked before absence is reported.
            dangling_ancestor(path)?;
            return Ok(None);
        }
        Err(error) => return Err(io("reading the type of", path, error)),
    }

    let Some(file) = open_at_name(path)? else {
        // It was there a moment ago and is not now: a writer's rename or a
        // removal landed in between. At the instant of the open nothing was
        // there, and absent is the honest reading of that.
        return Ok(None);
    };
    // Inspect the opened descriptor: a path check alone races replacement,
    // and opening a FIFO must not wait for a writer.
    if !file
        .metadata()
        .map_err(|error| io("reading the type of", path, error))?
        .is_file()
    {
        return Err(io(
            "reading",
            path,
            std::io::Error::other("not a regular file"),
        ));
    }
    if sensitivity.demands_privacy() {
        // Judged from the open handle rather than from the path, so what is
        // checked is what is read.
        let mode = file
            .metadata()
            .map_err(|error| io("reading the mode of", path, error))?
            .permissions()
            .mode();
        if mode & BEYOND_OWNER != 0 {
            return Err(ConfigError::InsecurePermissions {
                path: path.to_path_buf(),
                mode: mode & 0o7777,
            });
        }
    }
    Ok(Some(file))
}

/// The file at `path`, opened to be read, or `None` when nothing is there.
///
/// Opened without blocking, so a FIFO at the name does not wait for a writer,
/// and without making a terminal the process's own. **Opened without
/// following a link at the name**, too: the `lstat` before the open refuses a
/// link, and a link swapped in between the two would otherwise be read
/// through. The open's `ELOOP` is that link, and it earns the refusal the
/// `lstat` would have given it.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
fn open_at_name(path: &Path) -> Result<Option<std::fs::File>, ConfigError> {
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => Err(symlink_refusal(path)),
        Err(error) => Err(io("opening", path, error)),
    }
}

/// The refusal a symlink at a data file's own name earns, precise about which
/// kind it is: a link to nothing is state that moved, and a link to something
/// is a file this crate would read from one place and replace in another.
///
/// Resolving the link can fail for a reason that is neither of those: the
/// target sits under a directory this process cannot search. That failure is
/// reported as itself rather than folded into "dangling", which would tell a
/// permissions problem it is a moved-state problem.
#[allow(clippy::disallowed_methods)] // Config-directory bytes: this crate owns them.
fn symlink_refusal(path: &Path) -> ConfigError {
    match std::fs::metadata(path) {
        Ok(_) => ConfigError::SymlinkedFile {
            path: path.to_path_buf(),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ConfigError::DanglingSymlink {
                path: path.to_path_buf(),
            }
        }
        Err(error) => io("resolving the target of", path, error),
    }
}

/// Refuse when a directory on the way to `path` is a symlink pointing at
/// nothing.
///
/// The walk stops at the first ancestor that is there: everything below it is
/// genuinely absent, which is the reading a first run deserves. A link that
/// resolves is not this function's business — it is somebody's arrangement of
/// their own directories, and the file at the end of it is a real file.
#[allow(clippy::disallowed_methods)] // Config-directory bytes: this crate owns them.
fn dangling_ancestor(path: &Path) -> Result<(), ConfigError> {
    for ancestor in path.ancestors().skip(1) {
        match std::fs::symlink_metadata(ancestor) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return match std::fs::metadata(ancestor) {
                    Ok(_) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        Err(ConfigError::DanglingSymlink {
                            path: ancestor.to_path_buf(),
                        })
                    }
                    Err(error) => Err(io("resolving the target of", ancestor, error)),
                };
            }
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io("reading the type of", ancestor, error)),
        }
    }
    Ok(())
}

/// Refuse a directory the group or the world can reach into.
///
/// A file's own mode is only half of who can read it: a directory anyone may
/// traverse is a token file anyone may open, whatever the file says. The
/// directory this crate creates is `0700`, and an existing one is checked
/// rather than tightened — a directory builder no-ops on a directory that is
/// already there, so "we created it at 0700" is not a fact about a directory
/// somebody else made first.
#[allow(clippy::disallowed_methods)] // Config-directory bytes: this crate owns them.
fn demand_owner_only(directory: &Path) -> Result<(), ConfigError> {
    let mode = match std::fs::metadata(directory) {
        Ok(metadata) => metadata.permissions().mode(),
        // Nothing to reach through, and therefore no file to reach.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io("reading the mode of", directory, error)),
    };
    if mode & BEYOND_OWNER != 0 {
        return Err(ConfigError::InsecurePermissions {
            path: directory.to_path_buf(),
            mode: mode & 0o7777,
        });
    }
    Ok(())
}

/// A file's `(device, inode)` pair: which file it is, whatever it is called.
///
/// An inode number is unique per device and nowhere else, so the pair is the
/// identity and neither half is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Identity {
    dev: u64,
    ino: u64,
}

/// The identity of what `metadata` describes.
fn identity_of(metadata: &std::fs::Metadata) -> Identity {
    Identity {
        dev: metadata.dev(),
        ino: metadata.ino(),
    }
}

/// The identity `path` resolves to now, or `None` when it resolves to nothing.
///
/// **A stat that fails for any other reason is the machine failing, and it
/// travels as one.** Reading every failure as "the name means a different
/// file" would spend a lock attempt on a question nothing answered — and on a
/// directory that has become unreadable it spends all of them, ending in a
/// message about a lock file being replaced by a caller that never learned the
/// filesystem said `EACCES`.
#[allow(clippy::disallowed_methods)] // Config-directory bytes: this crate owns them.
fn name_identity(path: &Path) -> Result<Option<Identity>, ConfigError> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(Some(identity_of(&metadata))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io("reading the identity of", path, error)),
    }
}

/// What is at `path` itself — a link's own metadata rather than its
/// target's — or `None` when nothing is there.
///
/// A stat that fails for any reason but absence is the machine failing, and it
/// travels as one.
#[allow(clippy::disallowed_methods)] // Config-directory bytes: this crate owns them.
pub(crate) fn name_metadata(path: &Path) -> Result<Option<std::fs::Metadata>, ConfigError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io("reading the fingerprint of", path, error)),
    }
}

/// An exclusive lock over one machine-local file, held for as long as the
/// value lives.
#[derive(Debug)]
#[allow(clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
struct Lock {
    /// The `.lock` file's handle. Dropping it releases the lock, which is why
    /// it is held rather than discarded.
    _file: std::fs::File,
}

/// Take the exclusive lock guarding `path`, waiting for as long as it takes,
/// and prepare the directory `path` sits in.
fn lock(path: &Path, sensitivity: Sensitivity) -> Result<Lock, ConfigError> {
    lock_where(path, sensitivity, |_| {})
}

/// [`lock`], with something allowed to happen between taking the lock and
/// rechecking the name.
///
/// `disturb` is called with the attempt number at exactly the point the
/// dead-inode hazard opens: the lock is held and the name has not been asked
/// about yet. That is the only place a test can manufacture the hazard
/// deterministically — waiting for it to happen by chance is a race nobody can
/// arrange, and the defense would then be asserted rather than checked.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
fn lock_where(
    path: &Path,
    sensitivity: Sensitivity,
    mut disturb: impl FnMut(usize),
) -> Result<Lock, ConfigError> {
    let lock_path = lock_path(path)?;
    Ok(Lock {
        _file: lock_file_where(&lock_path, sensitivity, true, &mut disturb)?
            .expect("blocking acquisition never reports contention"),
    })
}

/// Shared open, lock and identity retry for data-file and channel locks.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory lock seam.
fn lock_file_where(
    lock_path: &Path,
    sensitivity: Sensitivity,
    blocking: bool,
    mut disturb: impl FnMut(usize),
) -> Result<Option<std::fs::File>, ConfigError> {
    let path = lock_path;
    let directory = parent_of(path)?;
    // Asked before the directory is built: a dangling directory symlink makes
    // `create_dir_all` fail with "file exists", which is the least useful true
    // thing that can be said about it.
    dangling_ancestor(path)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(DIRECTORY_MODE)
        .create(directory)
        .map_err(|error| io("creating", directory, error))?;
    if sensitivity.demands_privacy() {
        demand_owner_only(directory)?;
    }

    for attempt in 0..LOCK_ATTEMPTS {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(PRIVATE_MODE)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(lock_path)
            .map_err(|error| io("opening", lock_path, error))?;
        if !file
            .metadata()
            .map_err(|e| io("reading the type of", lock_path, e))?
            .is_file()
        {
            return Err(io(
                "opening",
                lock_path,
                std::io::Error::other("not a regular file"),
            ));
        }
        if blocking {
            file.lock().map_err(|e| io("locking", lock_path, e))?;
        } else {
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(e)) => return Err(io("locking", lock_path, e)),
            }
        }

        disturb(attempt);

        // The lock is on the inode, so holding one says nothing until the name
        // is known to still resolve to it. A file unlinked and recreated while
        // this caller waited leaves two holders of two different inodes, each
        // believing it excludes the other.
        let held = identity_of(
            &file
                .metadata()
                .map_err(|error| io("reading the identity of", lock_path, error))?,
        );
        if name_identity(lock_path)? == Some(held) {
            return Ok(Some(file));
        }
        // The name means another file, or nothing. Dropping the handle releases
        // the lock on an inode this name no longer reaches, which is the only
        // correct thing to do with it, and the next attempt opens the name
        // again.
    }
    Err(ConfigError::Io {
        operation: "locking",
        path: lock_path.to_path_buf(),
        message: format!("the lock file was replaced on each of {LOCK_ATTEMPTS} attempts"),
    })
}

/// Remove the temporary files an interrupted writer left beside `path`.
///
/// Called with the lock held, which is what makes it safe: a temporary is only
/// ever created under that lock, so while it is held there is no live writer
/// and anything matching the temporary shape is the residue of one that died
/// before its rename. Left in place, a token file's residue holds a whole
/// secret at `0600` forever, and its name — process id and serial — comes
/// round again on a later boot, where `create_new` refuses it and wedges the
/// write.
#[allow(clippy::disallowed_methods)] // Config-directory bytes: this crate owns them.
fn sweep_temporaries(path: &Path) -> Result<(), ConfigError> {
    let directory = parent_of(path)?;
    let prefix = temporary_prefix(path)?;
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io("reading", directory, error)),
    };
    for entry in entries {
        let entry = entry.map_err(|error| io("reading", directory, error))?;
        // Only a regular file can be this protocol's leftover; anything else
        // wearing the prefix is not ours to remove, and failing the mutation
        // over it would let a planted directory wedge the file for good.
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        if is_file && entry.file_name().to_string_lossy().starts_with(&prefix) {
            let stale = entry.path();
            std::fs::remove_file(&stale).map_err(|error| io("removing", &stale, error))?;
        }
    }
    Ok(())
}

/// Replace `path` with `bytes`, atomically, at the mode `sensitivity` names.
fn write_atomically(
    path: &Path,
    bytes: &[u8],
    sensitivity: Sensitivity,
) -> Result<(), ConfigError> {
    let temporary = parent_of(path)?.join(format!(
        "{}{}-{}",
        temporary_prefix(path)?,
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    write_through(&temporary, path, bytes, sensitivity)
}

/// [`write_atomically`] through the file `temporary`, a name beside `path`
/// that nothing may hold yet.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
fn write_through(
    temporary: &Path,
    path: &Path,
    bytes: &[u8],
    sensitivity: Sensitivity,
) -> Result<(), ConfigError> {
    // A rename onto a link replaces the link rather than what it points at, so
    // the writer and the reader would disagree about where the state is. Both
    // directions refuse instead.
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => return Err(symlink_refusal(path)),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io("reading the type of", path, error)),
    }

    // `create_new` is what makes the mode meaningful: the file is created with
    // it rather than adjusted to it afterwards, so there is no window in which
    // a file holding a secret is readable by anyone else. It also refuses a
    // name that is already taken — and a file this call did not create is a
    // file this call does not remove, whatever goes wrong afterwards.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(sensitivity.mode())
        .open(temporary)
        .map_err(|error| io("creating", temporary, error))?;

    let landed = fill(&mut file, bytes, temporary).and_then(|()| {
        std::fs::rename(temporary, path).map_err(|error| io("renaming onto", path, error))
    });
    if let Err(error) = landed {
        // The temporary file is this call's own; leaving one behind would
        // block the same name later, and its bytes were never anybody's.
        let _ = std::fs::remove_file(temporary);
        return Err(error);
    }

    // Past the rename the change is at the name and every reader sees it, so
    // what is left is durability alone — and a failure here says exactly that
    // rather than reading as a write that did not happen.
    //
    // The rename is a directory entry, so the directory is what has to reach
    // the disk for the replacement to survive a power cut.
    synchronize_directory_of(path)
}

/// Take the entry at `path`'s name to the disk. The file's own bytes were
/// synchronized before its rename.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
pub(crate) fn synchronize_directory_of(path: &Path) -> Result<(), ConfigError> {
    let handle = std::fs::File::open(parent_of(path)?)
        .map_err(|error| unconfirmed("opening the directory of", path, error))?;
    handle
        .sync_all()
        .map_err(|error| unconfirmed("syncing the directory of", path, error))
}

/// The names of the directories in `directory`, ascending, or none where it is
/// not there. Anything else in it, and a name that is not UTF-8, is passed
/// over.
#[allow(clippy::disallowed_methods)] // Machine-local layout: this crate owns it.
pub(crate) fn directory_names(directory: &Path) -> Result<Vec<String>, ConfigError> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io("reading", directory, error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| io("reading", directory, error))?;
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Ok(name) = entry.file_name().into_string()
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The bytes of a small machine file at `path`, `None` when nothing is there,
/// refused past [`READ_CAP`] and at a link, as every read here refuses one.
/// For a file another program reads and nothing here locks: a service
/// definition.
pub(crate) fn read_unlocked(path: &Path) -> Result<Option<Vec<u8>>, ConfigError> {
    read(path, Sensitivity::Shared, true)
}

/// Replace `path` with `bytes` at `0644`, creating its directory owner-only
/// when absent, with no lock beside it. For a file another program reads from
/// a directory it owns, where a lock file would be a stray: a service
/// definition. Two writers racing write the same bytes, so the last rename
/// wins with nothing lost.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Machine-local service definition: this crate owns its format.
pub(crate) fn replace_unlocked(path: &Path, bytes: &[u8]) -> Result<(), ConfigError> {
    let directory = parent_of(path)?;
    dangling_ancestor(path)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(DIRECTORY_MODE)
        .create(directory)
        .map_err(|error| io("creating", directory, error))?;
    write_atomically(path, bytes, Sensitivity::Shared)
}

/// Remove the file at `path`; `false` when nothing was there. A link at the
/// name is refused rather than removed, as a write refuses one.
#[allow(clippy::disallowed_methods)] // Machine-local service definition: this crate owns its format.
pub(crate) fn remove_unlocked(path: &Path) -> Result<bool, ConfigError> {
    match name_metadata(path)? {
        None => Ok(false),
        Some(metadata) if metadata.file_type().is_symlink() => Err(symlink_refusal(path)),
        Some(_) => {
            std::fs::remove_file(path).map_err(|error| io("removing", path, error))?;
            Ok(true)
        }
    }
}

/// Create `directory` owner-only when absent, and leave one that stands as
/// it is. For the state directory a service manager writes a log into.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Machine-local state directory: this crate owns it.
pub(crate) fn create_private_directory(directory: &Path) -> Result<(), ConfigError> {
    dangling_ancestor(&directory.join("."))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(DIRECTORY_MODE)
        .create(directory)
        .map_err(|error| io("creating", directory, error))
}

/// Put `bytes` in the temporary file and get them onto the disk.
#[allow(clippy::disallowed_types)] // Config-directory bytes: this crate owns them.
fn fill(file: &mut std::fs::File, bytes: &[u8], temporary: &Path) -> Result<(), ConfigError> {
    file.write_all(bytes)
        .map_err(|error| io("writing", temporary, error))?;
    file.sync_all()
        .map_err(|error| io("syncing", temporary, error))
}

/// Marks a file as under mutation by this thread, and refuses a second entry.
struct Reentry {
    path: PathBuf,
}

impl Reentry {
    fn enter(path: &Path) -> Result<Self, ConfigError> {
        MUTATING.with(|held| {
            let mut held = held.borrow_mut();
            if held.iter().any(|entered| entered == path) {
                return Err(ConfigError::NestedMutation {
                    path: path.to_path_buf(),
                });
            }
            held.push(path.to_path_buf());
            Ok(Reentry {
                path: path.to_path_buf(),
            })
        })
    }
}

impl Drop for Reentry {
    fn drop(&mut self) {
        MUTATING.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(index) = held.iter().rposition(|entered| entered == &self.path) {
                held.remove(index);
            }
        });
    }
}

fn parent_of(path: &Path) -> Result<&Path, ConfigError> {
    path.parent().ok_or_else(|| ConfigError::Io {
        operation: "resolving the directory of",
        path: path.to_path_buf(),
        message: "the path names no directory".to_string(),
    })
}

fn name_of(path: &Path) -> Result<&str, ConfigError> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| ConfigError::Io {
            operation: "resolving the file name of",
            path: path.to_path_buf(),
            message: "the path names no file".to_string(),
        })
}

/// What every temporary file for `path` is named with, and therefore what a
/// sweep recognizes one by.
fn temporary_prefix(path: &Path) -> Result<String, ConfigError> {
    Ok(format!(".{}.tmp-", name_of(path)?))
}

fn lock_path(path: &Path) -> Result<PathBuf, ConfigError> {
    Ok(parent_of(path)?.join(format!(".{}.lock", name_of(path)?)))
}

/// Bounded regular-file read for settings; links are intentionally followed.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Machine-local read seam.
pub(crate) fn read_settings(path: &Path, optional: bool) -> Result<Option<Vec<u8>>, ConfigError> {
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::symlink_metadata(path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(symlink_refusal(path));
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(io("reading the type of", path, error));
                }
                _ => {}
            }
            dangling_ancestor(path)?;
            if optional {
                return Ok(None);
            }
            return Err(io("opening", path, e));
        }
        Err(e) => return Err(io("opening", path, e)),
    };
    if !file
        .metadata()
        .map_err(|e| io("reading the type of", path, e))?
        .is_file()
    {
        return Err(io(
            "reading",
            path,
            std::io::Error::other("not a regular file"),
        ));
    }
    read_at_most(file, path).map(Some)
}

/// The kernel's dynamic port range, falling back to the platform default if unavailable.
#[allow(clippy::disallowed_methods)] // Kernel configuration, not vault bytes.
pub(crate) fn ephemeral_range() -> Option<(u16, u16)> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range") {
            let mut words = text.split_whitespace();
            if let (Some(lo), Some(hi)) = (words.next(), words.next())
                && let (Ok(lo), Ok(hi)) = (lo.parse(), hi.parse())
            {
                return Some((lo, hi));
            }
        }
        Some((32768, 60999))
    }
    // Elsewhere (macOS included) the range is not read live: this crate
    // forbids `unsafe`, and the value only feeds an advisory warning, so the
    // IANA dynamic range — macOS's default `net.inet.ip.portrange` — stands in.
    #[cfg(not(target_os = "linux"))]
    {
        Some((49152, 65535))
    }
}

/// Append `bytes` to the private log at `current`, rotating it to `previous`
/// first when the line would carry it past `rotate_at`.
///
/// **One lock serializes every writer of the pair** (the `.lock` file beside
/// `current`, as every read-modify-write here takes), so concurrent hosts of
/// one channel — a launch race, a takeover — never both rotate, and no line
/// lands in a file after it has reached its bound. `held` is the caller's
/// handle on the current file, opened again whenever another writer rotated
/// the name away from it. A line never splits across the two files.
///
/// The directory is created owner-only and refused when it reaches beyond its
/// owner; both files are created `0600`, refused when looser, opened without
/// following a link at the name and without blocking on a FIFO, and kept
/// regular. Durability is not asked for: a log is best effort.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Machine-local log seam: this crate owns the state directory.
pub(crate) fn append_rotating(
    current: &Path,
    previous: &Path,
    held: &mut Option<std::fs::File>,
    bytes: &[u8],
    rotate_at: u64,
) -> Result<(), ConfigError> {
    let _lock = lock(current, Sensitivity::Private)?;
    let at_name = name_identity(current)?;
    let stale = match held.as_ref() {
        Some(file) => {
            let identity = identity_of(
                &file
                    .metadata()
                    .map_err(|error| io("reading the identity of", current, error))?,
            );
            at_name != Some(identity)
        }
        None => true,
    };
    if stale {
        *held = Some(open_private_log(current)?);
    }
    let file = held.as_mut().expect("opened above");
    let size = file
        .metadata()
        .map_err(|error| io("reading the size of", current, error))?
        .len();
    if size > 0 && size + bytes.len() as u64 > rotate_at {
        std::fs::rename(current, previous).map_err(|error| io("rotating", current, error))?;
        *held = Some(open_private_log(current)?);
    }
    held.as_mut()
        .expect("opened above")
        .write_all(bytes)
        .map_err(|error| io("writing", current, error))
}

/// Check the log before launching without waiting on a writer. A busy writer
/// owns any rotation in progress. The log thread checks the file again.
pub(crate) fn prepare_private_log(current: &Path) -> Result<(), ConfigError> {
    let Some(_lock) = lock_file_where(&lock_path(current)?, Sensitivity::Private, false, |_| {})?
    else {
        return Ok(());
    };
    open_private_log(current).map(drop)
}

/// Ask [`prepare_private_log`]'s question and change nothing: no directory,
/// lock or log file is created. `Ok(false)` is a state directory or a log not
/// made yet, which a first launch creates, so it is no fault; `Ok(true)` is a
/// log that stands and could be opened to append. The directory's mode, the
/// name's type and the file's mode are judged by the code a launch runs.
///
/// What a launch would create is asked for and not tried: a missing state
/// directory needs its nearest standing ancestor to take a new name, and a
/// missing lock or log needs the state directory to. Where it cannot, the
/// refusal is the one the launch would meet, named for the same path.
#[allow(clippy::disallowed_methods)] // Machine-local log seam: this crate owns the state directory.
pub(crate) fn inspect_private_log(current: &Path) -> Result<bool, ConfigError> {
    let directory = parent_of(current)?;
    dangling_ancestor(current)?;
    demand_owner_only(directory)?;
    match std::fs::metadata(directory) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let standing = directory
                .ancestors()
                .find(|ancestor| ancestor.exists())
                .unwrap_or(directory);
            takes_a_new_name(standing).map_err(|error| io("creating", directory, error))?;
            return Ok(false);
        }
        Err(error) => return Err(io("reading the type of", directory, error)),
    }
    let lock = lock_path(current)?;
    let made = open_private_log_where(current, false)?.is_some();
    for name in [lock.as_path(), current] {
        if std::fs::symlink_metadata(name).is_err() {
            takes_a_new_name(directory).map_err(|error| io("opening", name, error))?;
        }
    }
    Ok(made)
}

/// Whether this process may create a name in `directory`: write and search
/// access, asked of the filesystem, so a read-only mount answers as a mode does.
fn takes_a_new_name(directory: &Path) -> std::io::Result<()> {
    use rustix::fs::{Access, access};
    Ok(access(directory, Access::WRITE_OK | Access::EXEC_OK)?)
}

/// The log file at `path`, opened to append and created `0600` if absent.
#[allow(clippy::disallowed_types)] // Machine-local log seam: this crate owns the state directory.
fn open_private_log(path: &Path) -> Result<std::fs::File, ConfigError> {
    Ok(open_private_log_where(path, true)?.expect("created when absent"))
}

/// [`open_private_log`], or with `create` off, `None` where the name is absent.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Machine-local log seam: this crate owns the state directory.
fn open_private_log_where(path: &Path, create: bool) -> Result<Option<std::fs::File>, ConfigError> {
    let file = match std::fs::OpenOptions::new()
        .append(true)
        .create(create)
        .mode(PRIVATE_MODE)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
            return Err(symlink_refusal(path));
        }
        Err(error) => return Err(io("opening", path, error)),
    };
    let metadata = file
        .metadata()
        .map_err(|error| io("reading the type of", path, error))?;
    if !metadata.is_file() {
        return Err(io(
            "opening",
            path,
            std::io::Error::other("not a regular file"),
        ));
    }
    let mode = metadata.permissions().mode();
    if mode & BEYOND_OWNER != 0 {
        return Err(ConfigError::InsecurePermissions {
            path: path.to_path_buf(),
            mode: mode & 0o7777,
        });
    }
    Ok(Some(file))
}

/// The channel's exclusive lifetime lock on the regular `serve.lock` file.
/// Drop releases the lock and closes the descriptor; the empty name stays.
#[derive(Debug)]
#[allow(clippy::disallowed_types)] // Machine-local lock descriptor.
pub struct ChannelLock {
    file: std::fs::File,
    path: PathBuf,
}
/// A refusal to open, lock or recheck the channel lock, including its path.
pub type ChannelLockError = ConfigError;
impl ChannelLock {
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Config-directory lock seam.
    /// Try the channel lock without waiting for another holder.
    ///
    /// `Ok(None)` means another holder. `Err` is a filesystem or lock refusal,
    /// never a held-lock report. Links and non-regular files are refused; a
    /// replaced name is retried at most 64 times before refusing.
    pub fn try_take(dirs: &crate::ConfigDirs) -> Result<Option<Self>, ChannelLockError> {
        let path = dirs.config_dir().join("serve.lock");
        Ok(lock_file_where(&path, Sensitivity::Shared, false, |_| {})?
            .map(|file| Self { file, path }))
    }
    /// Compare the held descriptor's device and inode with the current name.
    /// Returns false for a missing or replaced name, and an error when the
    /// filesystem cannot answer; the held lock remains held in either case.
    pub fn matches_name(&self) -> Result<bool, ChannelLockError> {
        let held = identity_of(
            &self
                .file
                .metadata()
                .map_err(|e| io("reading the identity of", &self.path, e))?,
        );
        Ok(name_identity(&self.path)? == Some(held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::scratch::Scratch;

    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: change only the file's permissions.
    fn a_mode_change_within_one_tick_changes_the_fingerprint() {
        let scratch = scratch("fingerprint-mode");
        let path = scratch.join("private.toml");
        write_atomically(&path, b"", Sensitivity::Private).unwrap();
        let before = Fingerprint::of(&std::fs::metadata(&path).unwrap());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut after = Fingerprint::of(&std::fs::metadata(&path).unwrap());
        // Model a chmod in the same tick even on a finer clock.
        after.modified = before.modified;
        after.changed = before.changed;
        assert_ne!(before, after);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: arrange the two modes.
    fn a_matching_fingerprint_cannot_authorize_an_insecure_private_file() {
        let scratch = scratch("held-private-mode");
        let path = scratch.join("private.toml");
        std::fs::set_permissions(
            scratch.root(),
            std::fs::Permissions::from_mode(DIRECTORY_MODE),
        )
        .unwrap();
        write_atomically(&path, b"held", Sensitivity::Private).unwrap();
        let stored = Stored::new(
            path.clone(),
            Sensitivity::Private,
            |_, _, _| Ok(()),
            |_, _| unreachable!("a refused mutation cannot render"),
            |_, _| true,
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        // Model a path stat that saw the current mode, even though the
        // open handle was owner-only when read.
        let fingerprint = Fingerprint::of(&std::fs::metadata(&path).unwrap());
        let reading = || Some(Held::of(Some(fingerprint), Some(b"held".to_vec()), ()));
        let refusal = stored.read().unwrap_err();
        assert!(matches!(refusal, ConfigError::InsecurePermissions { .. }));
        assert_eq!(stored.read_held(&mut reading()).unwrap_err(), refusal);
        assert_eq!(
            stored
                .mutate_held::<()>(&mut reading(), |_| unreachable!())
                .unwrap_err(),
            refusal
        );
        let shared = Stored {
            sensitivity: Sensitivity::Shared,
            ..stored
        };
        let (_, parsed) = shared.read_held(&mut reading()).unwrap();
        assert!(!parsed);
    }

    #[test]
    fn lock_path_temporary_prefix_and_sensitivity_contracts() {
        let reg = Path::new("/config/norn/registry.toml");
        assert_eq!(
            lock_path(reg).unwrap(),
            PathBuf::from("/config/norn/.registry.toml.lock")
        );

        let tok = Path::new("/config/norn/tokens.toml");
        let prefix = temporary_prefix(tok).unwrap();
        assert_eq!(prefix, ".tokens.toml.tmp-");
        assert!(
            !lock_path(tok)
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(&prefix)
        );

        assert_eq!(Sensitivity::Private.mode(), 0o600);
        assert!(Sensitivity::Private.demands_privacy());
        assert_eq!(Sensitivity::Shared.mode(), 0o644);
        assert!(!Sensitivity::Shared.demands_privacy());
    }

    /// The temporary name a write refuses to take is a name it also refuses to
    /// remove — a file this call did not create belongs to whoever created it,
    /// and the failure path used to unlink it. The sweep is what clears it,
    /// under the lock, where there is no live writer to mistake it for.
    #[test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: arranging a dead writer's residue.
    fn a_write_never_removes_a_temporary_it_did_not_create() {
        let scratch = Scratch::new("norn-config-residue");
        let directory = scratch.root();
        let path = directory.join("registry.toml");

        // The same shape a writer of an earlier boot took. The write below is
        // handed this name: the serial that would choose it is the whole
        // process's, and other tests advance it.
        let taken = directory.join(format!(
            "{}{}-0",
            temporary_prefix(&path).expect("a prefix"),
            std::process::id(),
        ));
        std::fs::write(&taken, b"somebody else's bytes").expect("a stranger's file");

        let error = write_through(&taken, &path, b"version = 1\n", Sensitivity::Shared)
            .expect_err("a name that is already taken");
        assert!(
            matches!(&error, ConfigError::Io { operation, .. } if *operation == "creating"),
            "{error}"
        );
        assert_eq!(
            std::fs::read(&taken).expect("the stranger's file"),
            b"somebody else's bytes",
            "the failure path removed a file it did not create"
        );

        // And the wedge does not survive a mutation, which sweeps first.
        let stored = Stored::new(
            path.clone(),
            Sensitivity::Shared,
            |_, bytes, _| Ok(String::from_utf8(bytes.unwrap_or_default().to_vec()).expect("text")),
            |state: &mut String, _| Ok(state.clone()),
            |a: &String, b: &String| a == b,
        );
        stored
            .mutate(|state| {
                state.push_str("version = 1\n");
                Ok(())
            })
            .expect("a mutation over a dead writer's residue");
        assert!(
            !std::fs::exists(&taken).expect("asking about the residue"),
            "the sweep left a dead writer's temporary behind"
        );
        assert_eq!(
            std::fs::read(&path).expect("the file"),
            b"version = 1\n",
            "the mutation did not land"
        );
    }

    /// The recheck that guards the lock asks one question — does this name
    /// still mean this file — and absence is the only failure that answers it.
    /// Anything else is the machine, and it is reported rather than counted as
    /// a mismatch, because a lock loop that burns its attempts on unanswered
    /// stats ends by blaming a lock file for a filesystem that said `ENOTDIR`.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging a name that cannot be stat'd.
    fn a_stat_that_cannot_answer_is_reported_rather_than_read_as_a_mismatch() {
        let scratch = Scratch::new("norn-config-identity");
        let directory = scratch.root();

        let absent = directory.join("nothing-here");
        assert_eq!(
            name_identity(&absent).expect("absence is not a failure"),
            None
        );

        let file = directory.join("a-file");
        std::fs::write(&file, b"bytes").expect("a file");
        assert_eq!(
            name_identity(&file).expect("a stat"),
            Some(identity_of(
                &std::fs::metadata(&file).expect("the file's metadata")
            )),
        );

        // A regular file is not a directory, so a name beneath one resolves to
        // nothing — and the filesystem says so with something other than "not
        // found".
        let beneath = file.join("under-a-file");
        let error = name_identity(&beneath).expect_err("a stat that cannot answer");
        assert!(
            matches!(
                &error,
                ConfigError::Io { operation, .. } if *operation == "reading the identity of"
            ),
            "{error}"
        );
    }

    /// The tree a case is arranged in, removed when the handle drops.
    fn scratch(name: &str) -> Scratch {
        Scratch::new(&format!("norn-config-{name}"))
    }

    /// The identity the lock is actually held on, read off the handle it holds.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: judging which inode was locked.
    fn held_identity(lock: &Lock) -> Identity {
        identity_of(&lock._file.metadata().expect("the locked file's metadata"))
    }

    /// **The bar on the dead-inode hazard.** A lock file replaced between the
    /// lock and the recheck is not settled for: the acquirer drops it and
    /// converges on the file the name means now.
    ///
    /// The disturbance is injected at exactly the point the hazard opens, which
    /// is the only way to reach it deterministically. The forbidden shape is a
    /// lock that returns as soon as `flock` succeeds: it hands back a lock on an
    /// orphaned inode, and the next writer opening that path meets no contention
    /// and reads the file this one is mid-rewrite of.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: playing the foreign actor.
    fn a_lock_file_replaced_under_the_acquirer_is_not_settled_for() {
        let scratch = scratch("lock-aba");
        let directory = scratch.root();
        let path = directory.join("registry.toml");
        let lock_name = lock_path(&path).expect("a lock path");

        let mut disturbed = Vec::new();
        let taken = lock_where(&path, Sensitivity::Shared, |attempt| {
            // A foreign actor — nothing in this crate ever removes a lock file
            // — takes the name away and puts a different file at it. Once only,
            // so the retry has a stable name to converge on.
            if attempt == 0 {
                std::fs::remove_file(&lock_name).expect("removing the lock file");
                std::fs::write(&lock_name, b"").expect("a replacement lock file");
                disturbed.push(attempt);
            }
        })
        .expect("a lock");

        assert_eq!(disturbed, vec![0], "the hazard was not manufactured");
        let current = name_identity(&lock_name)
            .expect("the lock path")
            .expect("a lock file");
        assert_eq!(
            held_identity(&taken),
            current,
            "the lock settled for an inode the name no longer resolves to"
        );
    }

    /// Foreign interference that never stops is a refusal that names the bound,
    /// rather than a loop nobody can see.
    ///
    /// The bound is asserted as the number it is. Asserting it against its own
    /// constant says only that the loop counts to whatever it counts to: a bound
    /// of two would satisfy that and would refuse an ordinary write racing a
    /// busy machine.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: playing the foreign actor.
    fn a_lock_file_replaced_on_every_attempt_refuses_at_the_bound() {
        let scratch = scratch("lock-aba-forever");
        let directory = scratch.root();
        let path = directory.join("registry.toml");
        let lock_name = lock_path(&path).expect("a lock path");

        let mut attempts = 0usize;
        let error = lock_where(&path, Sensitivity::Shared, |_| {
            attempts += 1;
            let _ = std::fs::remove_file(&lock_name);
            std::fs::write(&lock_name, b"").expect("a replacement lock file");
        })
        .expect_err("a lock file that is never stable");

        assert_eq!(attempts, 64, "the house bound is 64 attempts");
        assert!(
            matches!(
                &error,
                ConfigError::Io { operation, path: reported, message }
                    if *operation == "locking"
                        && reported == &lock_name
                        && message.contains("64")
            ),
            "{error}"
        );
    }

    /// The recheck's stat failing is the machine failing, and the lock says so
    /// instead of spending an attempt on it.
    ///
    /// The forbidden shape is reading every stat failure as "the name means a
    /// different file". On a directory that has stopped being a directory that
    /// spends all sixty-four attempts and ends in a message about a lock file
    /// being replaced, by a caller that never learned what the filesystem said.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: playing the foreign actor.
    fn a_recheck_whose_stat_cannot_answer_reports_the_machine() {
        let scratch = scratch("lock-unanswerable");
        let directory = scratch.root();
        let path = directory.join("registry.toml");
        let lock_name = lock_path(&path).expect("a lock path");

        let mut attempts = 0usize;
        let error = lock_where(&path, Sensitivity::Shared, |_| {
            attempts += 1;
            // A regular file is not a directory, so the lock name beneath one
            // resolves to nothing — and the filesystem says so with something
            // other than "not found".
            std::fs::remove_file(&lock_name).expect("removing the lock file");
            std::fs::remove_dir(directory).expect("removing the directory");
            std::fs::write(directory, b"not a directory").expect("a file where a directory was");
        })
        .expect_err("a stat that cannot answer");

        assert_eq!(
            attempts, 1,
            "an unanswered stat spent more than the one try"
        );
        assert!(
            matches!(
                &error,
                ConfigError::Io { operation, .. } if *operation == "reading the identity of"
            ),
            "{error}"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Manufacture replacement at the identity seam.
    fn nonblocking_lock_retries_replacement_and_refuses_at_the_bound() {
        for replace_forever in [false, true] {
            let scratch = scratch("nonblocking-lock-aba");
            let path = scratch.root().join("serve.lock");
            let mut attempts = 0;
            let taken = lock_file_where(&path, Sensitivity::Shared, false, |attempt| {
                attempts += 1;
                if replace_forever || attempt == 0 {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::write(&path, b"").unwrap();
                }
            });
            if replace_forever {
                assert_eq!(attempts, 64);
                assert!(taken.unwrap_err().to_string().contains("64"));
            } else {
                assert_eq!(attempts, 2);
                let held = taken.unwrap().unwrap();
                assert_eq!(
                    Some(identity_of(&held.metadata().unwrap())),
                    name_identity(&path).unwrap()
                );
                assert!(
                    lock_file_where(&path, Sensitivity::Shared, false, |_| {})
                        .unwrap()
                        .is_none()
                );
            }
        }
    }

    /// The open does not follow a link either. A link swapped in after the
    /// `lstat` and before the open is a link at the name at the instant that
    /// matters, and it is refused as the `lstat` would have refused it: the
    /// open is called here on a link directly, as the race would leave it.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: planting links at a data file's name.
    fn the_open_refuses_a_link_at_the_name_as_the_type_check_does() {
        let scratch = scratch("open-no-follow");
        let target = scratch.join("target.toml");
        std::fs::write(&target, "version = 1\n").expect("a target");
        let link = scratch.join("tokens.toml");
        std::os::unix::fs::symlink(&target, &link).expect("a link to a file");
        assert_eq!(
            open_at_name(&link).expect_err("a link to a file"),
            ConfigError::SymlinkedFile { path: link.clone() }
        );

        let dangling = scratch.join("dangling.toml");
        std::os::unix::fs::symlink(scratch.join("nothing"), &dangling).expect("a dangling link");
        assert_eq!(
            open_at_name(&dangling).expect_err("a link to nothing"),
            ConfigError::DanglingSymlink {
                path: dangling.clone()
            }
        );

        assert!(open_at_name(&target).expect("a regular file").is_some());
        assert!(
            open_at_name(&scratch.join("absent"))
                .expect("nothing")
                .is_none()
        );
    }
}
