//! The auto-launched host's private log, in the channel's state directory.
//!
//! **Who writes it, and who names it.** A host started with the auto-launch
//! marker writes its lifecycle lines here instead of on stderr, because the
//! client that launched it hands it no stream of its own. A foreground host
//! keeps writing on stderr. The client names this file when a launch fails and
//! opens it once before launching, so a log that cannot be written is reported
//! to the person who asked rather than lost with the host's null stderr.
//!
//! **Bounded, private and best effort.** The log is `serve.log` plus one
//! previous file, `serve.log.1`. A line that would carry `serve.log` past
//! [`ROTATE_AT`] first renames it over `serve.log.1`, so the channel holds at
//! most twice that, 10 MiB. One lock beside the log serializes every writer,
//! so two hosts of the channel starting together neither both rotate nor push
//! a file past its bound. The directory is `0700` and both files `0600`; a
//! looser one is refused rather than tightened. The log holds lifecycle lines
//! and, when `request_log` is on, one line per request naming its route,
//! status and time; never a credential, a request body or vault content.

use std::path::{Path, PathBuf};

use crate::error::ConfigError;
use crate::{StateDir, file};

/// The size `serve.log` rotates at: 5 MiB.
pub const ROTATE_AT: u64 = 5 * 1024 * 1024;

/// The longest line written, in bytes. A longer one is cut at a character
/// boundary, so one line can never be most of a file.
pub const LINE_CAP: usize = 4096;

const CURRENT: &str = "serve.log";
const PREVIOUS: &str = "serve.log.1";

/// What [`HostLog::inspect`] found of a log that can be opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogPresence {
    /// The log file stands, private and openable to append.
    Present,
    /// The directory or the file is not made yet; a launch makes it.
    NotMadeYet,
}

/// An open writer of the channel's host log.
#[derive(Debug)]
pub struct HostLog {
    current: PathBuf,
    previous: PathBuf,
    #[allow(clippy::disallowed_types)] // The handle `file` opens and checks.
    file: Option<std::fs::File>,
    rotate_at: u64,
}

impl HostLog {
    /// Where the current log file sits, for a message that names it.
    pub fn path(state: &StateDir) -> PathBuf {
        state.dir().join(CURRENT)
    }

    /// Where the previous log file sits.
    pub fn previous_path(state: &StateDir) -> PathBuf {
        state.dir().join(PREVIOUS)
    }

    /// Create the private directory and log file if absent and check both,
    /// writing nothing: whether a host launched now could log.
    pub fn prepare(state: &StateDir) -> Result<PathBuf, ConfigError> {
        let path = HostLog::path(state);
        file::prepare_private_log(&path)?;
        Ok(path)
    }

    /// [`prepare`](Self::prepare)'s verdict without its writes: creates no
    /// directory, lock or file. A state directory or log not made yet is
    /// `Ok`, because a launch makes them.
    pub fn inspect(state: &StateDir) -> Result<LogPresence, ConfigError> {
        Ok(if file::inspect_private_log(&HostLog::path(state))? {
            LogPresence::Present
        } else {
            LogPresence::NotMadeYet
        })
    }

    /// A writer of the log, opened and checked now.
    pub fn open(state: &StateDir) -> Result<HostLog, ConfigError> {
        HostLog::open_rotating_at(state, ROTATE_AT)
    }

    /// [`open`](Self::open), rotating at `rotate_at` bytes instead: the seam
    /// the rotation cases run at kilobytes rather than megabytes.
    #[doc(hidden)]
    pub fn open_rotating_at(state: &StateDir, rotate_at: u64) -> Result<HostLog, ConfigError> {
        HostLog::prepare(state)?;
        Ok(HostLog {
            current: HostLog::path(state),
            previous: HostLog::previous_path(state),
            file: None,
            rotate_at,
        })
    }

    /// Append one line, rotating first where it would pass the bound.
    pub fn append(&mut self, line: &str) -> Result<(), ConfigError> {
        let mut bytes = Vec::with_capacity(line.len().min(LINE_CAP) + 1);
        bytes.extend_from_slice(cut(line, LINE_CAP).as_bytes());
        bytes.push(b'\n');
        file::append_rotating(
            &self.current,
            &self.previous,
            &mut self.file,
            &bytes,
            self.rotate_at,
        )
    }

    /// The current file's path.
    pub fn current(&self) -> &Path {
        &self.current
    }
}

/// `line` up to `cap` bytes, cut at a character boundary, one line only.
fn cut(line: &str, cap: usize) -> &str {
    let line = line.split('\n').next().unwrap_or_default();
    if line.len() <= cap {
        return line;
    }
    let mut end = cap;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use norn_testkit::scratch::Scratch;

    use super::*;

    fn state(scratch: &Scratch) -> StateDir {
        StateDir::new(scratch.join("state")).unwrap()
    }

    #[allow(clippy::disallowed_methods)] // Reading back what the log wrote.
    fn size(path: &Path) -> u64 {
        std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    }

    #[allow(clippy::disallowed_methods)] // Reading back what the log wrote.
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn lines_are_cut_to_one_bounded_line() {
        assert_eq!(cut("one\ntwo", 10), "one");
        assert_eq!(cut("abcdef", 4), "abcd");
        assert_eq!(cut("aé", 2), "a");
        assert_eq!(cut("aé", 3), "aé");
    }

    #[test]
    fn the_log_is_private_and_rotates_once_at_its_bound() {
        let scratch = Scratch::new("norn-host-log-rotate");
        let state = state(&scratch);
        let mut log = HostLog::open_rotating_at(&state, 100).unwrap();
        assert_eq!(mode(state.dir()), 0o700);
        assert_eq!(mode(&HostLog::path(&state)), 0o600);
        let line = "x".repeat(29); // 30 bytes with its newline
        for _ in 0..3 {
            log.append(&line).unwrap();
        }
        // 90 bytes; a fourth line would make 120, past 100: rotate first.
        assert_eq!(size(&HostLog::path(&state)), 90);
        log.append(&line).unwrap();
        assert_eq!(size(&HostLog::previous_path(&state)), 90);
        assert_eq!(size(&HostLog::path(&state)), 30);
        assert_eq!(mode(&HostLog::previous_path(&state)), 0o600);
        // Exactly at the bound is kept: 30 + 30 + 30 + 10 = 100.
        for _ in 0..2 {
            log.append(&line).unwrap();
        }
        log.append(&"y".repeat(9)).unwrap();
        assert_eq!(size(&HostLog::path(&state)), 100);
        log.append("z").unwrap();
        assert_eq!(size(&HostLog::path(&state)), 2);
        assert_eq!(size(&HostLog::previous_path(&state)), 100);
    }

    /// Writers in separate handles, as two hosts of a launch race hold,
    /// never push either file past its bound, and every line lands whole.
    #[test]
    #[allow(clippy::disallowed_methods)] // Reading back what the log wrote.
    fn concurrent_writers_keep_both_files_bounded() {
        let scratch = Scratch::new("norn-host-log-concurrent");
        let state = state(&scratch);
        let bound = 2_000;
        let threads: Vec<_> = (0..4)
            .map(|writer| {
                let state = state.clone();
                std::thread::spawn(move || {
                    let mut log = HostLog::open_rotating_at(&state, bound).unwrap();
                    for line in 0..200 {
                        log.append(&format!("writer {writer} line {line:04}"))
                            .unwrap();
                        assert!(size(log.current()) <= bound);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        for path in [HostLog::path(&state), HostLog::previous_path(&state)] {
            assert!(size(&path) <= bound, "{}", path.display());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.lines().all(|line| line.starts_with("writer ")),
                "{text}"
            );
        }
    }

    /// Another writer's rotation moves this writer to the new file: its
    /// next line does not land in the previous one.
    #[test]
    #[allow(clippy::disallowed_methods)] // Reading back what the log wrote.
    fn a_writer_follows_a_rotation_it_did_not_make() {
        let scratch = Scratch::new("norn-host-log-follow");
        let state = state(&scratch);
        let mut first = HostLog::open_rotating_at(&state, 40).unwrap();
        let mut second = HostLog::open_rotating_at(&state, 40).unwrap();
        first.append("first one").unwrap();
        second.append("second one").unwrap();
        first.append(&"r".repeat(30)).unwrap(); // rotates
        second.append("second two").unwrap();
        let current = std::fs::read_to_string(HostLog::path(&state)).unwrap();
        assert!(current.contains("second two"), "{current}");
        let previous = std::fs::read_to_string(HostLog::previous_path(&state)).unwrap();
        assert!(!previous.contains("second two"), "{previous}");
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging a state directory the log must refuse.
    fn a_loose_directory_a_link_or_a_fifo_is_refused() {
        let scratch = Scratch::new("norn-host-log-refuse");
        let state = state(&scratch);
        std::fs::create_dir_all(state.dir()).unwrap();
        std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            HostLog::prepare(&state),
            Err(ConfigError::InsecurePermissions { .. })
        ));
        std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink("/dev/null", HostLog::path(&state)).unwrap();
        assert!(HostLog::prepare(&state).is_err());
        std::fs::remove_file(HostLog::path(&state)).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(HostLog::path(&state))
            .status()
            .unwrap();
        assert!(made.success());
        // A FIFO is refused at once rather than waited on for a reader.
        assert!(HostLog::prepare(&state).is_err());
    }

    /// Inspecting asks what a launch would, and writes nothing.
    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging and listing a state directory.
    fn inspecting_judges_as_prepare_does_and_creates_nothing() {
        let scratch = Scratch::new("norn-host-log-inspect");
        let state = state(&scratch);
        assert_eq!(HostLog::inspect(&state).unwrap(), LogPresence::NotMadeYet);
        assert!(!state.dir().exists());
        std::fs::create_dir_all(state.dir()).unwrap();
        std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(HostLog::inspect(&state).unwrap(), LogPresence::NotMadeYet);
        assert_eq!(std::fs::read_dir(state.dir()).unwrap().count(), 0);
        std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            HostLog::inspect(&state),
            Err(ConfigError::InsecurePermissions { .. })
        ));
        std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
        HostLog::prepare(&state).unwrap();
        assert_eq!(HostLog::inspect(&state).unwrap(), LogPresence::Present);
        std::fs::set_permissions(
            HostLog::path(&state),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(matches!(
            HostLog::inspect(&state),
            Err(ConfigError::InsecurePermissions { .. })
        ));
        std::fs::remove_file(HostLog::path(&state)).unwrap();
        std::os::unix::fs::symlink("/dev/null", HostLog::path(&state)).unwrap();
        assert!(HostLog::inspect(&state).is_err());
    }

    /// **A log a launch could not make is unusable, not "not made yet".** A
    /// launch creates the state directory, the lock and the log, so each needs
    /// a directory it may write in; inspecting says so and still makes nothing.
    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging state directories a launch cannot write in.
    fn inspecting_refuses_a_log_a_launch_could_not_create() {
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        // The state directory is absent and its base takes no new name.
        let scratch = Scratch::new("norn-host-log-inspect-base");
        let state = state(&scratch);
        let base = state.dir().parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&base).unwrap();
        mode(&base, 0o500);
        let refused = HostLog::inspect(&state);
        let prepared = HostLog::prepare(&state);
        mode(&base, 0o700);
        assert!(
            matches!(&refused, Err(ConfigError::Io { path, .. }) if path == state.dir()),
            "{refused:?}"
        );
        assert!(
            prepared.is_err(),
            "a launch made a log doctor called unusable"
        );
        assert!(!state.dir().exists());

        // The state directory stands, private, and takes no new name.
        std::fs::create_dir_all(state.dir()).unwrap();
        mode(state.dir(), 0o500);
        let empty = HostLog::inspect(&state);
        let prepared = HostLog::prepare(&state);
        mode(state.dir(), 0o700);
        assert!(matches!(&empty, Err(ConfigError::Io { .. })), "{empty:?}");
        assert!(prepared.is_err());
        assert_eq!(std::fs::read_dir(state.dir()).unwrap().count(), 0);

        // The log stands but the lock a launch takes first cannot be made.
        HostLog::prepare(&state).unwrap();
        std::fs::remove_file(state.dir().join(format!(".{CURRENT}.lock"))).unwrap();
        mode(state.dir(), 0o500);
        let unlocked = HostLog::inspect(&state);
        let prepared = HostLog::prepare(&state);
        mode(state.dir(), 0o700);
        assert!(
            matches!(&unlocked, Err(ConfigError::Io { .. })),
            "{unlocked:?}"
        );
        assert!(prepared.is_err());

        // With the lock and the log both standing, a launch opens them in a
        // directory it cannot write in, and inspecting agrees.
        HostLog::prepare(&state).unwrap();
        mode(state.dir(), 0o500);
        let standing = HostLog::inspect(&state);
        let prepared = HostLog::prepare(&state);
        mode(state.dir(), 0o700);
        assert_eq!(standing.unwrap(), LogPresence::Present);
        prepared.unwrap();
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging a state base nothing can be created in.
    fn an_unwritable_destination_is_an_error_not_a_hang() {
        let scratch = Scratch::new("norn-host-log-unwritable");
        std::fs::create_dir_all(scratch.join("state")).unwrap();
        std::fs::set_permissions(
            scratch.join("state"),
            std::fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        let outcome = HostLog::prepare(&state(&scratch));
        std::fs::set_permissions(
            scratch.join("state"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        // Root ignores the mode; the refusal is only observable otherwise.
        if outcome.is_ok() {
            eprintln!("running with privileges that ignore directory modes");
        } else {
            assert!(
                matches!(outcome, Err(ConfigError::Io { .. })),
                "{outcome:?}"
            );
        }
    }
}
