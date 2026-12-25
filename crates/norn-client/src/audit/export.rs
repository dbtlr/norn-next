//! `norn audit export`: the entries a selection holds as JSON Lines, to a file
//! or to standard output.
//!
//! **A file appears under its name only once it is whole.** The parts go to a
//! file beside it that only its owner can open, and that one takes the name at
//! the end: by a link or a rename that never replaces a file that came
//! meanwhile, or by a plain rename where `--replace` says that it may. An export
//! that fails takes its unfinished file away. One that a signal ends, Ctrl-C
//! among them, leaves it, under a name that ends in `.partial`.
//!
//! **Standard output has no such step**, so what says that it is whole is its
//! last line, and a failure exits non-zero.
//!
//! The host gives one part after another, and this client holds one at a time.

use std::ffi::OsStr;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use loomcli_core::{Command, Context, Error, Inputs};
use norn_config::StateDir;
use norn_console::{HELP_COMMAND, literal};
use norn_wire::{
    AuditExportParams, AuditExportReport, Directory, ResolveParams, ResolveReport, Verb,
};

use super::query::Filters;
use crate::Globals;
use crate::dispatch::{Client, Effect, Link, unavailable};
use crate::select::{VaultOption, working_directory};
use crate::usage;

/// The exit of a run whose reader closed stdout, as Loom ends one.
const CLOSED_PIPE: u8 = 141;

#[derive(Inputs)]
#[inputs(requires("replace", "output"))]
pub(crate) struct Export {
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    filters: Filters,
    /// Write to this file, which appears once the export is complete. Without
    /// it the export goes to standard output.
    #[option]
    output: Option<String>,
    /// Replace the file --output names if it exists.
    #[option]
    replace: bool,
}

pub(super) fn command(client: Client) -> Command<Export> {
    Command::new("export")
        .description("Write a vault's audit history as JSON Lines.")
        .extend([HELP_COMMAND.value(super::help(
            "Takes the filters of norn audit and writes what they select oldest first, with every \
             target and the whole text a record holds. The first line describes the history and \
             the selection, each line after it is one record or mark, and the last line gives \
             their number. An export without its last line is incomplete. With --output the file \
             appears under its name only once it is complete, can be opened by its owner alone, \
             and never replaces another without --replace. It cannot be in a registered vault or \
             among Norn's own files. The selection is fixed when the export \
             starts, no write waits for it, and it changes nothing in the history.",
            &[
                "audit export --vault notes --output notes-audit.jsonl",
                "audit export --vault notes --since 2026-12-01 --outcome failed",
                "audit export --history 00112233445566778899aabbccddeeff --output archive.jsonl",
            ],
        ))])
        .inputs::<Export>()
        .action(move |ctx: Context<Export>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let asked = ctx.inputs.filters.read(&ctx, &ctx.inputs.vault, &globals)?;
                let to = ctx.inputs.output.as_deref();
                let to = to.map(|file| working_directory(&ctx, &globals).join(file));
                if let Some(file) = &to {
                    demand_free(file, ctx.inputs.replace)?;
                }
                let mut link = client.connect(&ctx, &globals).await?;
                // The file as it was named, which is what a message shows, and
                // the place that was checked, which is where it is written.
                let to = match to {
                    Some(file) => {
                        let place = place_outside(&ctx, &mut link, &file).await?;
                        Some((file, place))
                    }
                    None => None,
                };
                let begin = AuditExportParams::Begin(asked.resolve(&mut link).await?);
                let Some((file, place)) = to else {
                    let written = copy(&mut link, begin, &mut norn_console::source).await?;
                    return match written {
                        Ok(_) => client.finish(&ctx, 0).await,
                        Err(error) if error.kind() == ErrorKind::BrokenPipe => {
                            client.finish(&ctx, CLOSED_PIPE).await
                        }
                        Err(error) => Err(failed(&ctx, &format!("incomplete: {error}"))),
                    };
                };
                let shown = literal(&file.to_string_lossy());
                let lost =
                    |error: io::Error| failed(&ctx, &format!("not written to {shown}: {error}"));
                let mut partial = Partial::beside(&place).map_err(lost)?;
                let written = copy(&mut link, begin, &mut |text| partial.write(text)).await?;
                let entries = written.map_err(lost)?;
                let synchronized =
                    partial
                        .publish(ctx.inputs.replace)
                        .map_err(|error| match error.kind() {
                            ErrorKind::AlreadyExists => exists(&file),
                            _ => lost(error),
                        })?;
                if let Err(error) = synchronized {
                    let how = format!(
                        "complete at {shown}, but that it is on the disk could not be confirmed, \
                         so a power cut may still lose it: {error}"
                    );
                    return Err(failed(&ctx, &how));
                }
                ctx.out
                    .print(format!("Exported {entries} records and marks to {shown}."))
                    .await?;
                client.finish(&ctx, 0).await
            }
        })
}

fn failed<I, R>(ctx: &Context<I, R>, how: &str) -> Error {
    ctx.out.fatal(literal(&format!("The export is {how}.")))
}

/// Ask for each part in turn and hand its text to `write`, and answer how many
/// entries there were. A refusal of the host's ends the command, and one of
/// `write`'s is answered.
async fn copy<R>(
    link: &mut Link<R>,
    begin: AuditExportParams,
    write: &mut (dyn FnMut(&str) -> io::Result<()> + Send),
) -> Result<io::Result<u64>, Error> {
    let mut asked = begin;
    loop {
        let part: AuditExportReport = link
            .call(
                Verb::AuditExport,
                &asked,
                None,
                Effect::of(Verb::AuditExport),
            )
            .await?;
        if let Err(error) = write(&part.text) {
            return Ok(Err(error));
        }
        match part.next {
            Some(next) => asked = AuditExportParams::Resume(next),
            None => return Ok(Ok(part.entries)),
        }
    }
}

/// Refuse before anything is asked for where `file` could not be written: it
/// names no file, one stands there and may not be replaced, or what stands
/// there is no file.
#[allow(clippy::disallowed_methods)] // The export's own file.
fn demand_free(file: &Path, replace: bool) -> Result<(), Error> {
    // `x/` and `x/.` name a folder, and `Path::file_name` answers `x` for both.
    let ends_in = |name: &OsStr| {
        let typed = file.as_os_str().as_encoded_bytes();
        typed.ends_with(name.as_encoded_bytes())
    };
    if !file.file_name().is_some_and(ends_in) {
        return Err(usage("Name a file after --output."));
    }
    match std::fs::symlink_metadata(file) {
        Ok(_) if !replace => Err(exists(file)),
        Ok(found) if !found.is_file() => Err(usage(literal(&format!(
            "{} is not a regular file, so an export does not replace it.",
            file.display()
        )))),
        _ => Ok(()),
    }
}

/// Where to write `file`: its name in the folder it is in, past every link to
/// that folder, so a link that is moved afterwards leads the export nowhere
/// else.
///
/// Refuse one that only Norn itself writes: one in a registered vault, where
/// every change is planned and recorded by the host, and one among Norn's own
/// files, the histories among them. `--replace` approves replacing a file and
/// neither of those.
#[allow(clippy::disallowed_methods)] // The export's own file.
async fn place_outside<I, R>(
    ctx: &Context<I, R>,
    link: &mut Link<R>,
    file: &Path,
) -> Result<PathBuf, Error> {
    let folder = file.parent().filter(|at| !at.as_os_str().is_empty());
    let folder = std::fs::canonicalize(folder.unwrap_or(Path::new("."))).map_err(|error| {
        let shown = literal(&file.to_string_lossy());
        failed(ctx, &format!("not written to {shown}: {error}"))
    })?;
    let refused = |whose: &str| {
        usage(literal(&format!(
            "{} is {whose}. Choose a file outside it.",
            file.display()
        )))
    };
    let dirs = Client::dirs(ctx)?;
    let state = StateDir::from_environment().ok();
    let own = [Some(dirs.config_dir()), Some(dirs.data_dir())]
        .into_iter()
        .chain([state.as_ref().map(StateDir::dir)])
        .flatten();
    for own in own {
        if std::fs::canonicalize(own).is_ok_and(|own| folder.starts_with(own)) {
            return Err(refused("in a directory of Norn's own files"));
        }
    }
    let place = folder.join(file.file_name().unwrap_or_default());
    // A vault's root is UTF-8, so one that holds the folder holds its nearest
    // UTF-8 ancestor too.
    let Some(asked) = folder.ancestors().find_map(|at| Directory::new(at).ok()) else {
        return Ok(place);
    };
    let params = ResolveParams::new(asked);
    match link
        .call::<_, ResolveReport>(Verb::VaultResolve, &params, None, Effect::Reads)
        .await?
    {
        ResolveReport::Registered { registration, .. } => Err(refused(&format!(
            "in the vault {}, where only Norn's own changes are written",
            registration.name
        ))),
        ResolveReport::None { .. } => Ok(place),
        _ => Err(unavailable(
            "The host answered with a resolution this build cannot read.",
        )),
    }
}

fn exists(file: &Path) -> Error {
    usage(literal(&format!(
        "{} exists. Choose another name, or add --replace to replace it.",
        file.display()
    )))
}

/// The unfinished file of an export. Dropped before it is published, it is
/// taken away.
#[allow(clippy::disallowed_types)] // The export's own file.
struct Partial {
    file: std::fs::File,
    path: PathBuf,
    target: PathBuf,
}

impl Partial {
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The export's own file.
    fn beside(target: &Path) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let began = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let path = target.with_file_name(format!(".{name}.{}-{began}.partial", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            // It can hold the text of notes.
            .mode(0o600)
            .open(&path)?;
        Ok(Partial {
            file,
            path,
            target: target.to_owned(),
        })
    }

    fn write(&mut self, text: &str) -> io::Result<()> {
        self.file.write_all(text.as_bytes())
    }

    /// Put the finished file at its name, and answer whether the name is on
    /// the disk. The refusal of an export that has not got its name is the
    /// outer one.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The export's own file.
    fn publish(self, replace: bool) -> io::Result<io::Result<()>> {
        self.file.sync_all()?;
        if replace {
            std::fs::rename(&self.path, &self.target)?;
        } else {
            match std::fs::hard_link(&self.path, &self.target) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => return Err(error),
                // A file system without links.
                Err(_) => rename_to_a_free_name(&self.path, &self.target)?,
            }
        }
        let folder = self.target.parent().filter(|at| !at.as_os_str().is_empty());
        let folder = std::fs::File::open(folder.unwrap_or(Path::new(".")));
        Ok(folder.and_then(|folder| folder.sync_all()))
    }
}

/// Give the file at `from` the name `to`, and refuse where another has it. The
/// file system does both in one step, so none that comes meanwhile is replaced.
fn rename_to_a_free_name(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

impl Drop for Partial {
    #[allow(clippy::disallowed_methods)] // The export's own file.
    fn drop(&mut self) {
        // It is gone already where a rename took it.
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the case's own files.
mod tests {
    use norn_testkit::scratch::Scratch;

    use super::*;

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// **A file has its name only once it is whole, and takes no other's
    /// without being told**, also where that one came while it was written.
    #[test]
    fn a_file_is_published_whole_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("norn-client-export");
        let folder = scratch.join("");
        let target = scratch.join("audit.jsonl");
        demand_free(&target, false).unwrap();
        let mut partial = Partial::beside(&target).unwrap();
        partial.write("one\n").unwrap();
        assert!(names(&folder).iter().all(|name| name.ends_with(".partial")));
        partial.publish(false).unwrap().unwrap();
        assert_eq!(names(&folder), ["audit.jsonl"]);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "one\n");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        assert!(demand_free(&target, false).is_err());
        let mut other = Partial::beside(&target).unwrap();
        other.write("two\n").unwrap();
        let refused = other.publish(false).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "one\n");
        demand_free(&target, true).unwrap();
        let mut other = Partial::beside(&target).unwrap();
        other.write("three\n").unwrap();
        other.publish(true).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "three\n");

        // An unfinished one goes with its export, and a folder is no file.
        drop(Partial::beside(&target).unwrap());
        assert_eq!(names(&folder), ["audit.jsonl"]);
        for replace in [true, false] {
            assert!(demand_free(&folder, replace).is_err());
        }
        assert!(demand_free(Path::new("/dev/null"), true).is_err());
    }

    /// **A path that names a folder names no file to write**, also where the
    /// file of that name stands and may be replaced.
    #[test]
    fn a_path_that_ends_as_a_folder_is_refused() {
        let scratch = Scratch::new("norn-client-export-slash");
        let folder = scratch.join("");
        std::fs::write(scratch.join("x"), "another's\n").unwrap();
        std::os::unix::fs::symlink("x", scratch.join("link")).unwrap();
        for named in ["x/", "x/.", "x//", "link/", "new/", "new/.", "..", ""] {
            for replace in [false, true] {
                let refused = demand_free(&folder.join(named), replace);
                assert!(refused.is_err(), "{named:?}");
            }
        }
        for named in ["new", "./new", "x.", ".x"] {
            demand_free(&folder.join(named), false).unwrap();
        }
        demand_free(&folder.join("x"), true).unwrap();
    }

    /// **A file system without links loses no file either**: the rename that
    /// stands in for the link refuses a name another file has.
    #[test]
    fn a_rename_takes_only_a_free_name() {
        let scratch = Scratch::new("norn-client-export-rename");
        let (from, to) = (scratch.join("whole"), scratch.join("audit.jsonl"));
        std::fs::write(&from, "the export\n").unwrap();
        std::fs::write(&to, "another's\n").unwrap();
        let refused = rename_to_a_free_name(&from, &to).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "another's\n");

        std::fs::remove_file(&to).unwrap();
        rename_to_a_free_name(&from, &to).unwrap();
        assert_eq!(names(&scratch.join("")), ["audit.jsonl"]);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "the export\n");
    }

    /// **An export that has its name is never called unwritten**, though its
    /// folder cannot be synchronized, as one that nobody may list cannot.
    #[test]
    fn a_published_file_whose_folder_does_not_synchronize_is_told_apart() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("norn-client-export-folder");
        let folder = scratch.join("drop");
        std::fs::create_dir(&folder).unwrap();
        let chmod = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        chmod(0o300);
        let target = folder.join("audit.jsonl");
        let mut partial = Partial::beside(&target).unwrap();
        partial.write("one\n").unwrap();
        let published = partial.publish(false);
        chmod(0o700);
        assert!(published.unwrap().is_err());
        assert_eq!(names(&folder), ["audit.jsonl"]);
    }
}
