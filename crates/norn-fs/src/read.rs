//! Atomic observation of one file below one anchor directory: its bytes and
//! their hash, whatever it weighs or only within a limit, or — streamed,
//! holding no bytes — its hash and whether it is UTF-8.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rustix::fs::{Mode, open};

use crate::hash::{ContentHash, hashed_and_checked_from, read_bytes_and_hash};
use crate::open::{
    OpenError, PathOrEnvironment, Reached, Unreached, anchor_flags, open_regular_at_with,
};
use crate::refusal::{Refusal, environment, environment_at};
use crate::walk::faults::WalkFaults;
use crate::watch::{MAX_BATCH_AGE, QUIET_WINDOW};

/// The result of trying to read one document's bytes.
#[derive(Debug)]
pub enum Opened<T> {
    /// The bytes were read and the requested observation is complete.
    Read(T),
    /// No regular file stands at the contained name.
    Nothing,
    /// A folder above the requested file could not be opened.
    UnreadableFolder {
        /// The failed folder, relative to the read's anchor.
        folder: PathBuf,
        /// The operation that failed.
        operation: &'static str,
        /// The operating system's cause.
        cause: io::Error,
    },
    /// This path could not be read; no content is known from this attempt.
    Unreadable {
        /// The operation that failed.
        operation: &'static str,
        /// The operating system's cause, preserved without interpretation.
        cause: io::Error,
    },
}

/// What kind of filesystem object a watcher invalidation root names now.
///
/// [`crate::Vault::reach`] is what reads one, from a vault's own root
/// descriptor down: a name is reached through the tree the vault walked, and a
/// spelling only a folding volume resolves stands at nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathKind {
    Missing,
    RegularFile,
    Directory,
    Other,
}

/// Bytes and their content hash from one read of one held file descriptor.
#[derive(Clone, Debug)]
pub struct ReadAndHash {
    path: PathBuf,
    bytes: Vec<u8>,
    content_hash: ContentHash,
}

impl ReadAndHash {
    /// The path that was opened, spelled as the caller named it: the anchor
    /// with the relative name below it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The bytes read from the held descriptor.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The content hash computed from exactly [`Self::bytes`].
    pub fn content_hash(&self) -> ContentHash {
        self.content_hash
    }

    /// Splits the observation into parser input and its fingerprint.
    pub fn into_parts(self) -> (Vec<u8>, ContentHash) {
        (self.bytes, self.content_hash)
    }
}

/// Reads the regular file `relative` names below `anchor`, once.
///
/// The read is contained (`open`'s discipline): no component of `relative` is followed
/// through a symbolic link, and a name that is not a regular file is refused
/// rather than opened for content. A caller that wants an absent name to be an
/// answer rather than a refusal wants [`read_optional_and_hash`].
///
/// `anchor` itself is resolved as the caller spelled it. It is the boundary the
/// read cannot reach past, not a name this crate re-derives.
pub fn read_and_hash(anchor: &Path, relative: &Path) -> Result<ReadAndHash, Refusal> {
    let path = anchor.join(relative);
    match observe(anchor, relative, &path)? {
        Observation::Read(read) => Ok(read),
        Observation::Unreadable { operation, cause } => Err(environment(operation, &path, &cause)),
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => Err(environment(operation, &anchor.join(folder), &cause)),
        Observation::Nothing(unreached) => Err(environment_at(
            unreached.operation(),
            &path,
            unreached.component(),
            unreached.error(),
        )),
    }
}

/// Reads the regular file `relative` names below `anchor`, or answers that
/// there is no such file to read.
///
/// Same containment as [`read_and_hash`], and the difference is what a name
/// that reaches no regular file means. Here it is an answer: a deletion the
/// watcher is telling the caller about, a name that turned into a pipe or a
/// directory, and a name reached only through a symbolic link are all *nothing
/// to read*, and they are one answer because a caller converging on what a
/// walk of the anchor holds converges the same way for every one of them — a
/// walk yields no file at any of those names either.
///
/// A failed file open or read answers [`Opened::Unreadable`], retaining the
/// machine's cause. A folder component's path failure answers
/// [`Opened::UnreadableFolder`] at that folder. Resource failures and an
/// unopenable anchor remain refusals.
pub fn read_optional_and_hash(
    anchor: &Path,
    relative: &Path,
) -> Result<Opened<ReadAndHash>, Refusal> {
    read_optional_with(anchor, relative, &WalkFaults::entry())
}

fn read_optional_with(
    anchor: &Path,
    relative: &Path,
    faults: &WalkFaults,
) -> Result<Opened<ReadAndHash>, Refusal> {
    let path = anchor.join(relative);
    Ok(match observe_with(anchor, relative, &path, faults)? {
        Observation::Read(read) => Opened::Read(read),
        Observation::Nothing(_) => Opened::Nothing,
        Observation::Unreadable { operation, cause } => Opened::Unreadable { operation, cause },
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => Opened::UnreadableFolder {
            folder,
            operation,
            cause,
        },
    })
}

/// A file's content hash, its length, and whether its bytes are UTF-8, from
/// one streamed read of one held file descriptor that kept none of them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StreamedHash {
    path: PathBuf,
    content_hash: ContentHash,
    len: u64,
    utf8: bool,
}

impl StreamedHash {
    /// The path that was opened, spelled as the caller named it: the anchor
    /// with the relative name below it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The content hash of every byte the read streamed.
    pub fn content_hash(&self) -> ContentHash {
        self.content_hash
    }

    /// How many bytes the read streamed.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the read streamed no bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether the bytes streamed are UTF-8: the verdict
    /// [`std::str::from_utf8`] gives the whole buffer.
    pub fn is_utf8(&self) -> bool {
        self.utf8
    }
}

/// Streams the regular file `relative` names below `anchor` once, keeping
/// none of its bytes, or answers that there is no such file to read.
///
/// **The same observation as [`read_optional_and_hash`], less the bytes.**
/// The same contained open, the same answer for a name that reaches no
/// regular file — absent, a link, through a linked folder, a folder or a pipe
/// are all [`Opened::Nothing`] — the same unreadable answer and refusals, and
/// the same count: one [`crate::reads::ReadTally::document_opens`] per file read. What it answers
/// of a file is what the whole read's bytes answer: their hash, their length,
/// and whether they are UTF-8. Peak memory is one 64 KiB chunk whatever the
/// file weighs.
///
/// **For a caller that needs a file's identity and not its text** — a
/// document a plan carries unchanged, whose hash and UTF-8 verdict are all the
/// plan records of it.
///
/// **What a move reads its document by.** Planning and the applier read a
/// document a plan carries byte for byte here, its hash and UTF-8 verdict
/// standing for its body.
pub fn stream_optional_and_hash(
    anchor: &Path,
    relative: &Path,
) -> Result<Opened<StreamedHash>, Refusal> {
    stream_optional_with(anchor, relative, &WalkFaults::entry())
}

fn stream_optional_with(
    anchor: &Path,
    relative: &Path,
    faults: &WalkFaults,
) -> Result<Opened<StreamedHash>, Refusal> {
    let path = anchor.join(relative);
    let mut file = match reach(anchor, relative, &path, faults)? {
        Observation::Read(file) => file,
        Observation::Nothing(_) => return Ok(Opened::Nothing),
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => {
            return Ok(Opened::UnreadableFolder {
                folder,
                operation,
                cause,
            });
        }
        Observation::Unreadable { operation, cause } => {
            return Ok(Opened::Unreadable { operation, cause });
        }
    };
    let checked = match hashed_and_checked_from(&mut file, &path) {
        Ok(checked) => checked,
        Err(cause) => {
            return Ok(Opened::Unreadable {
                operation: "reading",
                cause: path_failure("reading", &path, cause)?,
            });
        }
    };
    Ok(Opened::Read(StreamedHash {
        path,
        content_hash: checked.hash,
        len: checked.len,
        utf8: checked.utf8,
    }))
}

/// How long an empty file must have stood unchanged before it is read whole:
/// longer than [`QUIET_WINDOW`], because empty is what a save that truncates
/// first leaves until its first write, and a busy disk can hold that write
/// back past the shorter window.
const EMPTY_QUIET_WINDOW: Duration = Duration::from_millis(200);

/// What a read of one whole file within a limit found.
#[derive(Clone, Debug)]
pub enum WholeRead {
    /// Every byte of the file, and the hash of exactly those bytes.
    Whole(ReadAndHash),
    /// The file is longer than the limit. None of its bytes are kept.
    TooLarge {
        /// How many bytes the file holds.
        len: u64,
    },
    /// The file kept changing until the read stopped waiting for it, or
    /// changed while it was read, so what it held may be no version of it.
    /// No bytes are kept.
    Changed,
}

/// Reads the regular file `relative` names below `anchor` whole where it
/// holds at most `limit` bytes, or answers how long it is where it holds
/// more, or that there is no such file to read.
///
/// The same containment and the same answers for a name that reaches no
/// regular file, or one it cannot open, as [`read_optional_and_hash`].
///
/// **Bounded.** A file already over `limit` is sized from its descriptor and
/// not read. One that grows past it while it is read is read one byte past
/// it and no further, so memory never follows the file.
///
/// **A save in progress is waited out.** A file changed within the last
/// [`QUIET_WINDOW`], or the last 200 ms where it is empty, is not read until
/// it has stood still that long. [`QUIET_WINDOW`] is the quiet the watcher
/// takes for the end of a burst of writes, and [`MAX_BATCH_AGE`] bounds the
/// waiting here as it does there. A file still changing then answers
/// [`WholeRead::Changed`]. The calling thread sleeps while it waits; a file
/// that has settled costs one clock read and no wait.
///
/// **A file seen changing is refused.** The descriptor is stat before and
/// after the read, and a length, an inode change or a modification that moved
/// between the two answers [`WholeRead::Changed`].
///
/// **Neither proves the bytes are a finished save.** A writer that pauses
/// part-way for longer than the window leaves a file that looks settled, and
/// so does a filesystem whose timestamps are coarser than the window or run
/// ahead of this machine's clock. The hash answered is always the hash of the
/// bytes answered, so a write it guards is refused once the save completes.
pub fn read_whole_within(
    anchor: &Path,
    relative: &Path,
    limit: u64,
) -> Result<Opened<WholeRead>, Refusal> {
    read_whole_with(
        anchor,
        relative,
        limit,
        SystemTime::now,
        std::thread::sleep,
        || {},
    )
}

/// [`read_whole_within`], timed by `now` and waiting by `wait`, with `between`
/// run after the last stat before the read: where this module's cases put
/// another writer.
fn read_whole_with(
    anchor: &Path,
    relative: &Path,
    limit: u64,
    now: impl Fn() -> SystemTime,
    mut wait: impl FnMut(Duration),
    between: impl FnOnce(),
) -> Result<Opened<WholeRead>, Refusal> {
    let path = anchor.join(relative);
    let mut file = match reach(anchor, relative, &path, &WalkFaults::entry())? {
        Observation::Read(file) => file,
        Observation::Nothing(_) => return Ok(Opened::Nothing),
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => {
            return Ok(Opened::UnreadableFolder {
                folder,
                operation,
                cause,
            });
        }
        Observation::Unreadable { operation, cause } => {
            return Ok(Opened::Unreadable { operation, cause });
        }
    };
    let failed = |operation, cause| {
        path_failure(operation, &path, cause).map(|cause| Opened::Unreadable { operation, cause })
    };
    let mut patience = MAX_BATCH_AGE;
    let before = loop {
        let standing = match Standing::of(&file) {
            Ok(standing) => standing,
            Err(cause) => return failed("stating", cause),
        };
        if standing.len > limit {
            return Ok(Opened::Read(WholeRead::TooLarge { len: standing.len }));
        }
        // The clock is read after the stat: read before it, a write landing
        // between the two would look like one from the future.
        let rest = standing.unsettled_for(now());
        if rest.is_zero() {
            break standing;
        }
        let Some(left) = patience.checked_sub(rest) else {
            return Ok(Opened::Read(WholeRead::Changed));
        };
        patience = left;
        wait(rest);
    };
    between();
    // One byte past the limit is what tells a file that grew from one that
    // fills it.
    let mut bounded = (&mut file).take(limit.saturating_add(1));
    let (bytes, content_hash) = match read_bytes_and_hash(&mut bounded, &path) {
        Ok(read) => read,
        Err(cause) => return failed("reading", cause),
    };
    let after = match Standing::of(&file) {
        Ok(standing) => standing,
        Err(cause) => return failed("stating", cause),
    };
    Ok(Opened::Read(if after.len > limit {
        WholeRead::TooLarge { len: after.len }
    } else if after != before || bytes.len() as u64 != after.len {
        WholeRead::Changed
    } else {
        WholeRead::Whole(ReadAndHash {
            path,
            bytes,
            content_hash,
        })
    }))
}

/// What a held descriptor's stat says of its file's content: the fields a
/// write to it moves.
#[derive(Debug, Eq, PartialEq)]
struct Standing {
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Standing {
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // norn-fs owns vault handles and stats.
    fn of(file: &std::fs::File) -> io::Result<Self> {
        crate::reads::count_stat();
        let metadata = file.metadata()?;
        Ok(Standing {
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    /// How much longer the file must stand unchanged at `now` before it is
    /// read whole: zero once it has settled.
    ///
    /// Judged by the inode's change time, which every `write` and truncate
    /// moves and no writer can set back. A store through a memory mapping may
    /// leave it where it was. A time after `now` is a clock that disagrees with
    /// this one and says nothing of the file's age, so it counts as settled:
    /// waiting for it would hold every read until the clocks met.
    fn unsettled_for(&self, now: SystemTime) -> Duration {
        let window = if self.len == 0 {
            EMPTY_QUIET_WINDOW
        } else {
            QUIET_WINDOW
        };
        let (seconds, nanos) = self.changed;
        let changed = SystemTime::UNIX_EPOCH + Duration::new(seconds.max(0) as u64, nanos as u32);
        now.duration_since(changed)
            .map_or(Duration::ZERO, |age| window.saturating_sub(age))
    }
}

/// A descriptor failure is unreadable only while the process can still progress.
fn path_failure(
    operation: &'static str,
    path: &Path,
    cause: io::Error,
) -> Result<io::Error, Refusal> {
    match PathOrEnvironment::of(&cause) {
        PathOrEnvironment::Path => Ok(cause),
        PathOrEnvironment::Environment => Err(environment(operation, path, &cause)),
    }
}

/// Reads a regular file, or returns `None` when its contained path is missing.
///
/// Only a missing path produces `None`. A symbolic link, directory, pipe,
/// socket, or other non-file is a refusal. Use this for an optional control
/// file whose invalid shape must stay visible to its caller.
pub fn read_if_present_and_hash(
    anchor: &Path,
    relative: &Path,
) -> Result<Option<ReadAndHash>, Refusal> {
    let path = anchor.join(relative);
    match observe(anchor, relative, &path)? {
        Observation::Read(read) => Ok(Some(read)),
        Observation::Nothing(unreached)
            if unreached.error().kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(None)
        }
        Observation::Unreadable { operation, cause } => Err(environment(operation, &path, &cause)),
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => Err(environment(operation, &anchor.join(folder), &cause)),
        Observation::Nothing(unreached) => Err(environment_at(
            unreached.operation(),
            &path,
            unreached.component(),
            unreached.error(),
        )),
    }
}

/// What a read of at most a bound's bytes of one file found.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Bounded {
    /// The whole file, which is no longer than the bound.
    Whole(Vec<u8>),
    /// The file holds more than the bound, and nothing past it was read.
    Longer,
}

/// Reads the regular file `relative` names below `anchor` where it holds at
/// most `bound` bytes, answers [`Bounded::Longer`] where it holds more, or
/// answers that there is no such file.
///
/// The same containment and the same stance on an unreached name as
/// [`read_if_present_and_hash`]: only a missing path is `None`, and a link, a
/// directory, a pipe or a socket is a refusal, reached without waiting on a
/// pipe's writer. At most `bound` bytes and one more are read, and nothing is
/// hashed.
pub(crate) fn read_if_present_bounded(
    anchor: &Path,
    relative: &Path,
    bound: usize,
) -> Result<Option<Bounded>, Refusal> {
    let path = anchor.join(relative);
    let mut file = match reach(anchor, relative, &path, &WalkFaults::default())? {
        Observation::Read(file) => file,
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => return Err(environment(operation, &anchor.join(folder), &cause)),
        Observation::Unreadable { operation, cause } => {
            return Err(environment(operation, &path, &cause));
        }
        Observation::Nothing(unreached)
            if unreached.error().kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(None);
        }
        Observation::Nothing(unreached) => {
            return Err(environment_at(
                unreached.operation(),
                &path,
                unreached.component(),
                unreached.error(),
            ));
        }
    };
    crate::reads::count_document_read(&path);
    let mut bytes = Vec::new();
    let limit = u64::try_from(bound).unwrap_or(u64::MAX).saturating_add(1);
    (&mut file)
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|error| environment("reading", &path, &error))?;
    Ok(Some(if bytes.len() > bound {
        Bounded::Longer
    } else {
        Bounded::Whole(bytes)
    }))
}

/// A contained observation retaining the diagnostic for an unreached name.
enum Observation<T> {
    /// The requested descriptor or content.
    Read(T),
    /// A contained name that reaches no regular file.
    Nothing(Unreached),
    /// A folder component failed before reaching the requested file.
    UnreadableFolder {
        folder: PathBuf,
        operation: &'static str,
        cause: io::Error,
    },
    /// A path-specific failure with no content observation.
    Unreadable {
        operation: &'static str,
        cause: io::Error,
    },
}

fn observe(
    anchor: &Path,
    relative: &Path,
    path: &Path,
) -> Result<Observation<ReadAndHash>, Refusal> {
    observe_with(anchor, relative, path, &WalkFaults::default())
}

fn observe_with(
    anchor: &Path,
    relative: &Path,
    path: &Path,
    faults: &WalkFaults,
) -> Result<Observation<ReadAndHash>, Refusal> {
    let mut file = match reach(anchor, relative, path, faults)? {
        Observation::Read(file) => file,
        Observation::Nothing(unreached) => return Ok(Observation::Nothing(unreached)),
        Observation::UnreadableFolder {
            folder,
            operation,
            cause,
        } => {
            return Ok(Observation::UnreadableFolder {
                folder,
                operation,
                cause,
            });
        }
        Observation::Unreadable { operation, cause } => {
            return Ok(Observation::Unreadable { operation, cause });
        }
    };
    let (bytes, content_hash) = match read_bytes_and_hash(&mut file, path) {
        Ok(read) => read,
        Err(cause) => {
            return Ok(Observation::Unreadable {
                operation: "reading",
                cause: path_failure("reading", path, cause)?,
            });
        }
    };
    Ok(Observation::Read(ReadAndHash {
        path: path.to_owned(),
        bytes,
        content_hash,
    }))
}

/// The contained open; anchor and resource failures remain refusals.
#[allow(clippy::disallowed_types)] // norn-fs owns file handles.
fn reach(
    anchor: &Path,
    relative: &Path,
    path: &Path,
    faults: &WalkFaults,
) -> Result<Observation<std::fs::File>, Refusal> {
    let anchor_fd = open(anchor, anchor_flags(), Mode::empty())
        .map_err(|errno| environment("opening directory", anchor, &errno_error(errno)))?;
    let reached = match open_regular_at_with(anchor_fd.as_fd(), relative, path, faults) {
        Ok(reached) => reached,
        Err(OpenError::Folder { at: folder, errno }) => {
            return Ok(Observation::UnreadableFolder {
                folder,
                operation: "opening",
                cause: errno_error(errno),
            });
        }
        Err(error @ OpenError::Path { .. }) => {
            return Ok(Observation::Unreadable {
                operation: error.operation(),
                cause: error.into_error(),
            });
        }
        Err(error) => {
            let (operation, component) = (error.operation(), error.component().to_owned());
            return Err(environment_at(
                operation,
                path,
                &component,
                &error.into_error(),
            ));
        }
    };
    Ok(match reached {
        Reached::Regular(fd) => Observation::Read(std::fs::File::from(fd)),
        Reached::Nothing(unreached) => Observation::Nothing(unreached),
    })
}

fn errno_error(errno: rustix::io::Errno) -> io::Error {
    io::Error::from_raw_os_error(errno.raw_os_error())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;

    use super::*;
    use crate::reads::ReadWindow;
    use crate::scratch::Scratch;
    use crate::walk::faults::{Answer, Stage};

    #[test]
    fn optional_and_stream_readers_classify_unreadable_and_refuse_emfile() {
        let scratch = Scratch::new("optional-open-faults");
        scratch.place("note.md", b"body");

        let denied = WalkFaults::at(&[(Stage::Open, Answer::Denied)]);
        assert!(matches!(
            read_optional_with(&scratch.at(""), Path::new("note.md"), &denied),
            Ok(Opened::Unreadable { operation: "opening", cause })
                if cause.raw_os_error() == Some(libc::EACCES)
        ));
        let read = crate::scratch::read(
            read_optional_with(&scratch.at(""), Path::new("note.md"), &denied).unwrap(),
        );
        assert_eq!(read.bytes(), b"body");

        assert!(matches!(
            stream_optional_with(
                &scratch.at(""),
                Path::new("note.md"),
                &WalkFaults::at(&[(Stage::Open, Answer::Failing)]),
            ),
            Ok(Opened::Unreadable { operation: "opening", cause })
                if cause.raw_os_error() == Some(libc::EIO)
        ));

        for refusal in [
            read_optional_with(
                &scratch.at(""),
                Path::new("note.md"),
                &WalkFaults::at(&[(Stage::Open, Answer::Exhausted)]),
            )
            .unwrap_err(),
            stream_optional_with(
                &scratch.at(""),
                Path::new("note.md"),
                &WalkFaults::at(&[(Stage::Open, Answer::Exhausted)]),
            )
            .unwrap_err(),
        ] {
            assert!(matches!(
                refusal,
                Refusal::Environment {
                    raw_os_error: Some(libc::EMFILE),
                    ..
                }
            ));
        }
    }

    #[test]
    fn a_contained_read_counts_each_read_of_its_file() {
        let scratch = Scratch::new("contained-reads");
        scratch.directory("vault/notes");
        let note = scratch.place("notes/note.md", b"body");
        let anchor = scratch.at("");
        #[cfg(feature = "induced-failure")]
        let _serial = crate::reads::recording_cases();
        #[cfg(feature = "induced-failure")]
        let _recording = crate::reads::record_files();

        let window = ReadWindow::open();
        read_and_hash(&anchor, Path::new("notes/note.md")).unwrap();
        read_optional_and_hash(&anchor, Path::new("notes/note.md")).unwrap();
        read_if_present_bounded(&anchor, Path::new("notes/note.md"), 64).unwrap();
        stream_optional_and_hash(&anchor, Path::new("notes/note.md")).unwrap();
        read_optional_and_hash(&anchor, Path::new("notes/absent.md")).unwrap();
        stream_optional_and_hash(&anchor, Path::new("notes/absent.md")).unwrap();
        #[cfg(feature = "induced-failure")]
        {
            let (tally, files) = window.finish_with_files();
            assert_eq!(tally.document_opens, 4, "{tally:?}");
            let read = crate::reads::FileRead {
                act: crate::reads::ReadAct::Document,
                path: anchor.join("notes/note.md"),
            };
            assert_eq!(files, vec![read.clone(), read.clone(), read.clone(), read]);
            assert_eq!(note, anchor.join("notes/note.md"));
        }
        #[cfg(not(feature = "induced-failure"))]
        {
            let _ = note;
            assert_eq!(window.finish().document_opens, 4);
        }
    }

    /// The size of `bytes` below `limit` or at it answers every byte; one
    /// past it answers the size and reads nothing.
    #[test]
    fn a_whole_read_serves_the_limit_exactly_and_sizes_what_is_over_it() {
        let scratch = Scratch::new("whole-read-limit");
        scratch.place("under.md", b"1234567");
        scratch.place("exact.md", b"12345678");
        scratch.place("over.md", b"123456789");
        scratch.place("empty.md", b"");
        let read = |name: &str| read_whole_within(&scratch.at(""), Path::new(name), 8).unwrap();

        for (name, bytes) in [
            ("under.md", &b"1234567"[..]),
            ("exact.md", b"12345678"),
            ("empty.md", b""),
        ] {
            let Opened::Read(WholeRead::Whole(whole)) = read(name) else {
                panic!("{name} is within the limit");
            };
            assert_eq!(whole.bytes(), bytes, "{name}");
            assert_eq!(whole.content_hash(), ContentHash::of(bytes), "{name}");
        }
        assert!(matches!(
            read("over.md"),
            Opened::Read(WholeRead::TooLarge { len: 9 })
        ));

        // A file far past the limit is sized, never read.
        #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
        // Harness scaffolding: a sparse file.
        std::fs::File::create(scratch.at("sparse.md"))
            .unwrap()
            .set_len(1 << 40)
            .unwrap();
        #[cfg(feature = "induced-failure")]
        let _serial = crate::reads::recording_cases();
        let window = ReadWindow::open();
        assert!(matches!(
            read("sparse.md"),
            Opened::Read(WholeRead::TooLarge { len }) if len == 1 << 40
        ));
        assert_eq!(window.finish().document_opens, 0);
        let window = ReadWindow::open();
        read("exact.md");
        assert_eq!(window.finish().document_opens, 1);
    }

    /// A file another writer moves between the read's two looks at it is
    /// never answered as whole, whichever way it moved.
    #[test]
    fn a_whole_read_refuses_a_file_that_moves_under_it() {
        let scratch = Scratch::new("whole-read-moves");
        let note = scratch.place("note.md", b"1234");
        let moved = |write: &dyn Fn()| {
            read_whole_with(
                &scratch.at(""),
                Path::new("note.md"),
                8,
                || SystemTime::UNIX_EPOCH,
                |_| {},
                write,
            )
            .unwrap()
        };
        #[allow(clippy::disallowed_methods)] // Harness scaffolding: the other writer.
        let put = |bytes: &[u8]| std::fs::write(&note, bytes).unwrap();
        // The timestamp a filesystem keeps can be coarser than this case is
        // quick, so each write is made in a later tick than the first look.
        let later = std::time::Duration::from_millis(20);

        for bytes in [&b"12345678"[..], b"12", b"4321"] {
            put(b"1234");
            assert!(
                matches!(
                    moved(&|| {
                        std::thread::sleep(later);
                        put(bytes);
                    }),
                    Opened::Read(WholeRead::Changed)
                ),
                "{bytes:?}"
            );
        }
        put(b"1234");
        assert!(matches!(
            moved(&|| {
                std::thread::sleep(later);
                put(&[b'x'; 64]);
            }),
            Opened::Read(WholeRead::TooLarge { len: 64 })
        ));
        put(b"1234");
        assert!(matches!(
            moved(&|| {}),
            Opened::Read(WholeRead::Whole(read)) if read.bytes() == b"1234"
        ));
    }

    /// The whole read is contained as every read here is: no link is
    /// followed, and no spelling climbs above the anchor.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: a file and links outside the vault.
    fn a_whole_read_never_leaves_its_anchor() {
        let scratch = Scratch::new("whole-read-contained");
        scratch.directory("outside");
        std::fs::write(scratch.path("outside/secret.md"), b"secret").unwrap();
        std::os::unix::fs::symlink(scratch.path("outside/secret.md"), scratch.at("link.md"))
            .unwrap();
        std::os::unix::fs::symlink(scratch.path("outside"), scratch.at("linked")).unwrap();
        for name in ["link.md", "linked/secret.md", "absent.md"] {
            assert!(
                matches!(
                    read_whole_within(&scratch.at(""), Path::new(name), 64),
                    Ok(Opened::Nothing)
                ),
                "{name}"
            );
        }
        assert!(!matches!(
            read_whole_within(&scratch.at(""), Path::new("../outside/secret.md"), 64),
            Ok(Opened::Read(_))
        ));
    }

    /// The other writer of one note and the clock a whole read of it is timed
    /// by, which stands still but for the waits the read asks for. A save
    /// puts it at the note's own ctime, so no case turns on how fast it runs.
    struct Saves {
        scratch: Scratch,
        now: Cell<SystemTime>,
    }

    impl Saves {
        fn new(label: &str) -> Saves {
            Saves {
                scratch: Scratch::new(label),
                now: Cell::new(SystemTime::UNIX_EPOCH),
            }
        }

        #[allow(clippy::disallowed_methods)] // Harness scaffolding: the ctime a save left.
        fn save(&self, bytes: &[u8]) {
            let saved = std::fs::metadata(self.scratch.place("note.md", bytes)).unwrap();
            let changed = Duration::new(saved.ctime() as u64, saved.ctime_nsec() as u32);
            self.now.set(SystemTime::UNIX_EPOCH + changed);
        }

        fn pass(&self, time: Duration) {
            self.now.set(self.now.get() + time);
        }

        /// Reads the note, with `during` run after each wait it asks for and
        /// told how many came before: its answer, its waits and its stats.
        fn read(&self, during: impl Fn(usize)) -> (WholeRead, Vec<Duration>, u64) {
            #[cfg(feature = "induced-failure")]
            let _serial = crate::reads::recording_cases();
            let mut waits = Vec::new();
            let window = ReadWindow::open();
            let read = read_whole_with(
                &self.scratch.at(""),
                Path::new("note.md"),
                64,
                || self.now.get(),
                |rest| {
                    self.pass(rest);
                    during(waits.len());
                    waits.push(rest);
                },
                || {},
            );
            let stats = window.finish().stats;
            let Ok(Opened::Read(read)) = read else {
                panic!("the note stands: {read:?}");
            };
            (read, waits, stats)
        }
    }

    fn whole(read: &WholeRead) -> &[u8] {
        match read {
            WholeRead::Whole(read) => read.bytes(),
            other => panic!("not whole: {other:?}"),
        }
    }

    /// The stats of a read that does not wait: the open's, and one on each
    /// side of the read.
    const SETTLED_STATS: u64 = 3;

    /// A file that has stood still for its window costs no wait and no stat
    /// beyond the two around the read, empty or not.
    #[test]
    fn a_settled_file_is_read_without_a_wait() {
        let saves = Saves::new("whole-read-settled");
        for (bytes, window) in [(&b"saved"[..], QUIET_WINDOW), (b"", EMPTY_QUIET_WINDOW)] {
            saves.save(bytes);
            saves.pass(window);
            let (read, waits, stats) = saves.read(|_| {});
            assert_eq!(whole(&read), bytes);
            assert_eq!((waits, stats), (vec![], SETTLED_STATS));
        }
    }

    /// A file written just before the read is read once the rest of its
    /// window has passed, for one more stat. An empty one waits longer.
    #[test]
    fn a_file_just_written_is_read_once_it_settles() {
        let saves = Saves::new("whole-read-fresh");
        let old = Duration::from_millis(20);
        for (bytes, window) in [(&b"saved"[..], QUIET_WINDOW), (b"", EMPTY_QUIET_WINDOW)] {
            saves.save(bytes);
            saves.pass(old);
            let (read, waits, stats) = saves.read(|_| {});
            assert_eq!(whole(&read), bytes);
            assert_eq!((waits, stats), (vec![window - old], SETTLED_STATS + 1));
        }
    }

    /// The two shapes an in-place save takes part-way: truncated and not yet
    /// rewritten, and rewritten to half its unchanged length. The rest of the
    /// save lands in the wait, and the read answers what was saved.
    #[test]
    fn a_save_that_finishes_during_the_wait_is_read_whole() {
        let saves = Saves::new("whole-read-saves");
        for (part, window) in [
            (&b""[..], EMPTY_QUIET_WINDOW),
            (b"new", QUIET_WINDOW),
            (b"new old", QUIET_WINDOW),
        ] {
            saves.save(part);
            let (read, waits, stats) = saves.read(|wait| {
                if wait == 0 {
                    saves.save(b"new new");
                }
            });
            assert_eq!(whole(&read), b"new new", "{part:?}");
            assert_eq!(
                (waits, stats),
                (vec![window, QUIET_WINDOW], SETTLED_STATS + 2)
            );
        }
    }

    /// A file that never stands still is refused, and the waits for it stay
    /// within the bound.
    #[test]
    fn a_file_that_keeps_changing_is_refused_within_the_bound() {
        let saves = Saves::new("whole-read-busy");
        for bytes in [&b"saved"[..], b""] {
            saves.save(bytes);
            let (read, waits, _) = saves.read(|_| saves.save(bytes));
            assert!(matches!(read, WholeRead::Changed), "{read:?}");
            assert!(!waits.is_empty());
            assert!(waits.iter().sum::<Duration>() <= MAX_BATCH_AGE, "{waits:?}");
        }
    }

    /// A time ahead of the clock says nothing of how long ago the file
    /// changed, so it is read at once, as a settled file is.
    #[test]
    fn a_file_changed_in_the_future_is_read_without_a_wait() {
        let saves = Saves::new("whole-read-future");
        saves.save(b"saved");
        saves.now.set(saves.now.get() - Duration::from_secs(3600));
        let (read, waits, stats) = saves.read(|_| {});
        assert_eq!(whole(&read), b"saved");
        assert_eq!((waits, stats), (vec![], SETTLED_STATS));
    }
}
