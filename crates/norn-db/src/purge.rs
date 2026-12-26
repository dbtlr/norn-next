//! Deleting a durable database for good, on a person's approval.
//!
//! **The mark comes first.** [`mark_purged`] puts one file beside the
//! database's directory and takes it to the disk. From then on every open,
//! look and read refuses the database as purged, so nothing meets it
//! half-deleted. [`finish_purge`] deletes what is left and takes the mark
//! away last. It is the same call for a purge that goes through and for one a
//! stopped process left, and running it again is always safe.
//!
//! **Nothing outside the database's own names is touched.** They are its
//! directory and the files beside it that this crate makes. Neither call
//! follows a link: a directory that is one is refused before the mark, and a
//! link inside the directory is deleted as a link. Neither deletes a directory
//! inside it, which this crate never makes: it is refused, and stays.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::durable::{
    ANCHOR, DurableRefusal, EnvironmentCause, LOG_MISSING, LastingCause, beside_directory,
    metadata, parent_of, place_beside, synchronize_directory,
};

/// What the name of the purge mark adds to the database's directory's name.
const PURGED: &str = ".purged";

/// One file, or something else with a name, that is left of a database.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LeftFile {
    pub name: String,
    pub bytes: u64,
}

/// Every file this crate puts beside a database's directory, but the mark.
fn beside() -> impl Iterator<Item = &'static str> {
    [ANCHOR, LOG_MISSING]
        .into_iter()
        .chain(LastingCause::ALL.map(LastingCause::suffix))
}

/// The name of each directory in `above` that a database of this crate has or
/// had: one that stands, and one that is gone from between the files beside
/// it. One that is marked as purged is passed over.
pub fn directories_known(above: &Path) -> Result<Vec<String>, DurableRefusal> {
    let mut known = std::collections::BTreeSet::new();
    for path in names_in(above)? {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let base = beside().find_map(|suffix| name.strip_suffix(suffix));
        if base.is_some() || metadata(&path)?.is_some_and(|found| found.is_dir()) {
            known.insert(base.unwrap_or(name).to_owned());
        }
    }
    for purged in purges_left(above)? {
        known.remove(&purged);
    }
    Ok(known.into_iter().collect())
}

/// Whether the deletion of the database at `path` was approved and is not
/// finished.
pub fn is_purged(path: &Path) -> Result<bool, DurableRefusal> {
    Ok(metadata(&beside_directory(path, PURGED)?)?.is_some())
}

/// What is left of the database at `path`: everything in its directory, and
/// the files beside it. Empty where nothing is. No content is read, and no
/// link is followed. What a purge would not delete is the refusal.
pub fn files_left(path: &Path) -> Result<Vec<LeftFile>, DurableRefusal> {
    demand_a_directory(path)?;
    let mut names = names_in(parent_of(path)?)?;
    for suffix in beside() {
        names.push(beside_directory(path, suffix)?);
    }
    let mut left = Vec::new();
    for name in names {
        if let Some(found) = metadata(&name)? {
            if found.is_dir() {
                return Err(refused(
                    "its directory holds a directory that Norn did not make, which a purge does \
                     not delete: move it out first",
                ));
            }
            left.push(LeftFile {
                name: name
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                bytes: if found.is_file() { found.len() } else { 0 },
            });
        }
    }
    Ok(left)
}

fn refused(detail: &str) -> DurableRefusal {
    DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: detail.to_owned(),
    }
}

/// Everything in `directory`, by name, or nothing where it is not there.
#[allow(clippy::disallowed_methods)] // The databases' own directories; this crate owns the file lifecycle.
fn names_in(directory: &Path) -> Result<Vec<PathBuf>, DurableRefusal> {
    let listed = std::fs::read_dir(directory).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()
    });
    match listed {
        Ok(mut names) => {
            names.sort();
            Ok(names)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(DurableRefusal::io(
            "reading the database's directory",
            &error,
        )),
    }
}

/// The name of each directory in `above` whose database is marked as purged,
/// whatever is left of it.
pub fn purges_left(above: &Path) -> Result<Vec<String>, DurableRefusal> {
    Ok(names_in(above)?
        .iter()
        .filter_map(|name| name.file_name()?.to_str()?.strip_suffix(PURGED))
        .map(str::to_owned)
        .collect())
}

/// Mark the database at `path` as purged, on the disk when this returns.
/// Nothing is deleted yet. One already marked stays so.
pub fn mark_purged(path: &Path) -> Result<(), DurableRefusal> {
    demand_a_directory(path)?;
    place_beside(path, PURGED, "")?;
    synchronize_directory(parent_of(parent_of(path)?)?)
}

/// Refuse a database whose directory's name holds something else, a link
/// among them: deleting it would leave what it points at.
fn demand_a_directory(path: &Path) -> Result<(), DurableRefusal> {
    match metadata(parent_of(path)?)? {
        Some(found) if !found.is_dir() => Err(refused(
            "its directory's name holds a link or a file, which a purge does not follow or delete",
        )),
        _ => Ok(()),
    }
}

/// Delete what is left of the database at `path`, which must be marked, and
/// then the mark. Nothing marked is nothing to do.
///
/// `reached` is told each step as it is on the disk, in this order:
/// `directory`, `beside`, `mark`. Stopped before any of them, a later call
/// finishes.
#[allow(clippy::disallowed_methods)] // The database's own directory; this crate owns the file lifecycle.
pub fn finish_purge(path: &Path, reached: impl Fn(&'static str)) -> Result<(), DurableRefusal> {
    const DELETING: &str = "deleting the database's files";
    if !is_purged(path)? {
        return Ok(());
    }
    demand_a_directory(path)?;
    let directory = parent_of(path)?;
    let above = parent_of(directory)?;
    let gone = |result: std::io::Result<()>| match result {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(DurableRefusal::io(DELETING, &error))
        }
        _ => Ok(()),
    };
    // A process that stopped as it made the mark may not have taken it there.
    synchronize_directory(above)?;
    for name in names_in(directory)? {
        gone(std::fs::remove_file(name))?;
    }
    gone(std::fs::remove_dir(directory))?;
    synchronize_directory(above)?;
    reached("directory");
    for suffix in beside() {
        gone(std::fs::remove_file(beside_directory(path, suffix)?))?;
    }
    synchronize_directory(above)?;
    reached("beside");
    gone(std::fs::remove_file(beside_directory(path, PURGED)?))?;
    synchronize_directory(above)?;
    reached("mark");
    Ok(())
}
