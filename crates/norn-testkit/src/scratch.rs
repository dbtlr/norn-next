//! A temporary directory one case owns, named so nothing else can meet it.
//!
//! This is the naming and the lifecycle, and only those. What a case arranges
//! inside its tree is the case's own — a vault root, a shadow home, a schema
//! source, a sandbox's environment bases — and each suite keeps the harness
//! that arranges it. A helper that tried to absorb those arrangements would be
//! a parameter list per caller, which is the copying it exists to remove
//! wearing one name.
//!
//! # What the name carries
//!
//! A scratch root is `<label>-<process id>-<counter>`. The process id
//! separates concurrent test binaries, which the runner starts several of; the
//! counter separates two roots taken inside one of them. A clock reading
//! separates neither reliably: two cases on two threads read the same
//! nanosecond often enough to collide, and the loser meets a directory that
//! already exists.
//!
//! **The counter is the only thing that separates two roots inside one
//! process.** A thread id adds nothing to it: the counter is process-wide, so
//! it already separates two roots taken on any two threads, and two roots
//! taken on one thread carry the same thread id.
//!
//! The name is cleared before it is created, because a process id is reused
//! across runs. A case that started from a previous run's residue is judging a
//! tree it did not arrange.
//!
//! # What removal survives
//!
//! A tree goes away when its [`Scratch`] drops, and the root it stands on is
//! whatever the case left there. A case that replaced the root with a regular
//! file — to reach a refusal that needs a name which is not a directory —
//! leaves a root the directory removal refuses, so the file removal follows
//! it. A case that made a directory unsearchable — to reach a refusal that
//! needs one — leaves a tree the plain removal cannot enter, so the modes go
//! back and the directory removal runs once more. That retry is last because
//! the mode walk costs a read of every directory in the tree and almost no
//! case needs it. A root that still will not go is left behind rather than
//! panicking a case that has already reported its verdict.

use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Distinguishes two scratch roots taken in the same process.
static SERIAL: AtomicU64 = AtomicU64::new(0);

/// A directory name nothing else in this run holds: `label`, this process's
/// id, and a counter.
///
/// Callers that own a directory want [`Scratch`], which creates and removes
/// one. This is for the callers that only need the name — a mount point, a
/// volume label, a path handed to something else to create.
///
/// **`label` is a name, not a path, and one that is not is a panic.** What
/// this returns is one path component and nothing more: a caller joins it onto
/// a base and gets a child of that base, or hands it over as a single name a
/// mount point or a volume can be called. A label carrying a separator, a
/// root, or a parent component returns a string neither holds — one that
/// resolves somewhere else when joined, and that is malformed where a single
/// name is what was asked for.
pub fn unique_name(label: &str) -> String {
    assert!(
        is_one_component(label),
        "a scratch label is one path component, and {label:?} is not"
    );
    format!(
        "{label}-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}

/// Whether `label` spells exactly one ordinary path component and nothing
/// else — no separator, no root, no `.` or `..`, and not empty.
fn is_one_component(label: &str) -> bool {
    let mut components = Path::new(label).components();
    let Some(Component::Normal(only)) = components.next() else {
        return false;
    };
    only == OsStr::new(label) && components.next().is_none()
}

/// A directory one case owns, removed when this is dropped.
pub struct Scratch {
    root: PathBuf,
}

impl Scratch {
    /// A fresh directory under the system temporary directory.
    ///
    /// Panics when the directory cannot be made, because a case with no tree
    /// to work in has nothing to report but that.
    pub fn new(label: &str) -> Scratch {
        Scratch::under(&std::env::temp_dir(), label)
            .unwrap_or_else(|e| panic!("a scratch directory named {label}: {e}"))
    }

    /// A fresh directory under `base`, for a caller that names its own base —
    /// `CARGO_TARGET_TMPDIR`, or a tree it already owns.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the tree a case works in.
    pub fn under(base: &Path, label: &str) -> io::Result<Scratch> {
        let root = base.join(unique_name(label));
        clear_residue(&root)?;
        std::fs::create_dir_all(&root)?;
        Ok(Scratch { root })
    }

    /// The tree's own path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A path under the tree. Nothing is created.
    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.root.join(relative)
    }
}

impl Drop for Scratch {
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: removing the tree a case made.
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.root).is_ok() {
            return;
        }
        if std::fs::remove_file(&self.root).is_ok() {
            return;
        }
        restore_modes(&self.root);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Put every directory under `root` back to something removable.
#[cfg(unix)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: undoing what a case arranged.
fn restore_modes(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755));
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            restore_modes(&entry.path());
        }
    }
}

/// Nothing to put back where a directory's removability is not a mode.
#[cfg(not(unix))]
fn restore_modes(_root: &Path) {}

/// Take away whatever stands at `root`, directory or regular file, and answer
/// for a name that holds nothing.
///
/// A root a previous run replaced with a regular file outlives that run when
/// the process is killed before the handle drops, so the directory removal is
/// not the only shape residue comes in. Clearing only directories would fail a
/// case at its setup over a name it never chose.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: clearing a previous run's residue.
fn clear_residue(root: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(root) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => std::fs::remove_file(root).or_else(ignore_missing),
    }
}

fn ignore_missing(error: io::Error) -> io::Result<()> {
    if error.kind() == io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn scratch_creates_unique_empty_trees_and_cleans_up_files_and_closed_dirs() {
        let first = Scratch::new("norn-testkit-scratch-uniqueness");
        let second = Scratch::new("norn-testkit-scratch-uniqueness");
        assert_ne!(first.root(), second.root());
        let pid = std::process::id().to_string();
        assert!(
            first
                .root()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(&pid)
        );
        assert!(std::fs::read_dir(first.root()).unwrap().next().is_none());

        let normal_root = first.root().to_path_buf();
        drop(first);
        assert!(std::fs::symlink_metadata(&normal_root).is_err());

        // Root replaced by a regular file is still cleaned up on drop and cleared as residue.
        let file_root = second.root().to_path_buf();
        std::fs::remove_dir(&file_root).unwrap();
        std::fs::write(&file_root, b"not a directory").unwrap();
        drop(second);
        assert!(std::fs::symlink_metadata(&file_root).is_err());

        let base = Scratch::new("norn-testkit-scratch-file-residue");
        let stale = base.join(unique_name("stale"));
        std::fs::write(&stale, b"stale").unwrap();
        clear_residue(&stale).unwrap();
        std::fs::create_dir_all(&stale).unwrap();
        assert!(std::fs::metadata(&stale).unwrap().is_dir());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked_root = {
                let scratch = Scratch::new("norn-testkit-scratch-unsearchable");
                let closed = scratch.join("closed");
                std::fs::create_dir_all(closed.join("inside")).unwrap();
                std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
                scratch.root().to_path_buf()
            };
            assert!(std::fs::symlink_metadata(&locked_root).is_err());
        }
    }

    #[test]
    fn a_label_that_is_not_one_component_is_refused() {
        for label in [
            "",
            ".",
            "..",
            "/tmp/external",
            "../external",
            "nested/child",
            "/",
        ] {
            assert!(!is_one_component(label), "{label:?}");
        }
        for label in ["safe", "norn-fs-watcher-burst", "one.two"] {
            assert!(is_one_component(label), "{label:?}");
        }
        assert!(std::panic::catch_unwind(|| unique_name("../external")).is_err());
    }
}
