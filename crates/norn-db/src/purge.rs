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
    ANCHOR, DurableRefusal, EnvironmentCause, LOG_MISSING, LastingCause, NEW_REASON,
    beside_directory, metadata, parent_of, place_beside, synchronize_directory,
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
    [ANCHOR, LOG_MISSING, NEW_REASON]
        .into_iter()
        .chain(LastingCause::ALL.map(LastingCause::suffix))
}

/// The name of each directory in `above` that a database of this crate has or
/// had: one that stands, and one that is gone from between the files beside
/// it. One that is marked as purged is passed over.
pub fn directories_known(above: &Path) -> Result<Vec<String>, DurableRefusal> {
    known_among(above, &names_in(above)?)
}

/// [`directories_known`], from what `above` held when it was `listed`.
///
/// A purge can go on, and finish, after that. So the mark is looked for first
/// and the listed file second: a purge takes its mark away last, so where no
/// mark is left of one that finished, no file is either.
fn known_among(above: &Path, listed: &[PathBuf]) -> Result<Vec<String>, DurableRefusal> {
    let mut known = std::collections::BTreeSet::new();
    for path in listed {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let base = beside().find_map(|suffix| name.strip_suffix(suffix));
        let database = base.unwrap_or(name);
        if !is_marked(above, database)?
            && metadata(path)?.is_some_and(|found| base.is_some() || found.is_dir())
        {
            known.insert(database.to_owned());
        }
    }
    Ok(known.into_iter().collect())
}

/// Whether a purge mark stands in `above` for the directory `database`, which
/// can be any name found there. One too long to take the mark's suffix has none.
#[allow(clippy::disallowed_methods)] // Beside the databases' own directories; this crate owns the file lifecycle.
fn is_marked(above: &Path, database: &str) -> Result<bool, DurableRefusal> {
    match std::fs::symlink_metadata(above.join(format!("{database}{PURGED}"))) {
        Ok(_) => Ok(true),
        Err(error) if [ErrorKind::NotFound, ErrorKind::InvalidFilename].contains(&error.kind()) => {
            Ok(false)
        }
        Err(error) => Err(DurableRefusal::io("looking for a purge mark", &error)),
    }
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

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging a database's files.
mod tests {
    use std::cell::RefCell;

    use norn_testkit::scratch::Scratch;

    use super::*;

    /// **A purge that overtakes the listing hides its database**, wherever the
    /// purge was when the directory was listed and wherever it is after that.
    #[test]
    fn a_purge_that_overtakes_the_listing_is_not_known() {
        let scratch = Scratch::new("norn-db-purge-overtakes");
        let above = scratch.join("audit");
        for name in ["kept", "purged"] {
            std::fs::create_dir_all(above.join(name)).unwrap();
            std::fs::write(above.join(name).join("trial.sqlite3"), "").unwrap();
            std::fs::write(above.join(format!("{name}{ANCHOR}")), "").unwrap();
        }
        let path = above.join("purged").join("trial.sqlite3");
        let listings = RefCell::new(vec![("unmarked", names_in(&above).unwrap())]);
        assert_eq!(directories_known(&above).unwrap(), ["kept", "purged"]);

        // Judge every listing taken so far as the purge stands now.
        let reached = |step| {
            let mut listings = listings.borrow_mut();
            listings.push((step, names_in(&above).unwrap()));
            for (listed_at, listed) in listings.iter() {
                assert_eq!(
                    known_among(&above, listed).unwrap(),
                    ["kept"],
                    "listed at {listed_at}, judged at {step}"
                );
            }
        };
        mark_purged(&path).unwrap();
        reached("marked");
        finish_purge(&path, reached).unwrap();
        assert_eq!(listings.borrow().len(), 5);
    }

    /// A name that leaves no room for the mark's suffix is another program's,
    /// and keeps no database from being listed.
    #[test]
    fn a_name_too_long_for_a_mark_stops_no_listing() {
        let scratch = Scratch::new("norn-db-purge-long-name");
        let above = scratch.join("audit");
        std::fs::create_dir_all(above.join("kept")).unwrap();
        for length in [255 - PURGED.len(), 256 - PURGED.len(), 255] {
            std::fs::write(above.join("n".repeat(length)), "").unwrap();
            assert_eq!(
                directories_known(&above).unwrap(),
                ["kept"],
                "{length} bytes"
            );
        }
    }
}
