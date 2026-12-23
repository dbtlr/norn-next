//! `cat`: one vault document's whole source, read from disk as the request is
//! answered.
//!
//! **The index names the document; the disk supplies the text.** The target
//! resolves on the hold's snapshot exactly as a `get`'s does, so `cat` reaches
//! a document of the vault or nothing, and the file standing at that
//! document's path is then read once through `norn-fs`. The text can
//! therefore be newer than the index, and nothing of it is taken from there.
//!
//! **Two checks keep the read inside the vault**, and neither trusts the
//! index: the vault's own descent to the path ([`norn_fs::Vault`]), under the
//! exclusions the entry serves, which follows no link and enters no excluded
//! place; and `norn-fs`'s contained read below the root, which follows none
//! either.
//!
//! **Never cut, and refused where it is seen changing.** A file longer than
//! [`SOURCE_CEILING`], one that is not UTF-8, and one that would not stand
//! still to be read are refused under `vault/source-refused`, never cut or
//! decoded lossily. `norn-fs` waits out a save in progress first; an in-place
//! save that pauses part-way for longer can still be read part-written
//! ([`norn_fs::read_whole_within`]).

use std::path::Path;

use norn_fs::{ExclusionSpec, Opened, PathKind, SkipReason, WholeRead, walk::Reach};
use norn_store::{GetWork, Snapshot};
use norn_wire::{
    AnswerShape, CatParams, CatReport, DOCUMENT_EXTENSION, DocumentPath, ErrorDetail,
    ErrorEnvelope, ReasonCode, RequestPart, ResolutionTarget, SourceRefusal, VaultAnswer,
    VaultName,
};

use crate::apply::vault_unreadable;
use crate::lifecycle::{EntryOps, Host, ReadSource, SnapshotSource};
use crate::planner::view::{document_path, wire_hash};
use crate::read::{Answered, Built};
use crate::refusal::reader_unavailable;

/// The longest file `cat` returns, in bytes: 8 MiB. A longer one is refused
/// with its size.
///
/// JSON spells a control character in six bytes, so a report over the ceiling
/// is at most six times it, and a tool result, which carries the report twice
/// and escapes one of them again, at most thirteen: about 104 MiB. No
/// transport between the host and a caller of its own bounds an answer below
/// that.
pub const SOURCE_CEILING: u64 = 8 * 1024 * 1024;

/// Why a place's source was not read.
enum Unread {
    /// What stands there, or does not, refuses it.
    Source(SourceRefusal),
    /// The vault itself could not be opened.
    Vault(ErrorEnvelope),
}

impl From<SourceRefusal> for Unread {
    fn from(reason: SourceRefusal) -> Self {
        Unread::Source(reason)
    }
}

impl<O> Host<O>
where
    O: EntryOps,
    <O::Attachment as SnapshotSource>::Reader: ReadSource<Snapshot = Snapshot>,
{
    /// Answer a `cat`: the whole source of the one document `params.target`
    /// names in the vault it addresses, and the hash of exactly that text.
    ///
    /// The target is refused as a `get` refuses it where it names several
    /// documents or none, and refused outright where it names a place inside
    /// one. One case differs from `get`: a target naming no document, which
    /// spells a path from the vault root whose file is excluded, unreadable,
    /// too long or not UTF-8, is refused as `vault/source-refused` with that
    /// reason. The work answered is the resolution's; the source is one
    /// bounded read of one file beside it.
    ///
    /// **The hold ends before the file is read.** It lends what resolved the
    /// target and the ground the read stands on, and a slow disk, or the wait
    /// for a save in progress, then holds no snapshot another read could be
    /// waiting for.
    pub fn cat(&self, params: &CatParams) -> Result<Answered<CatReport, GetWork>, ErrorEnvelope> {
        whole_document(&params.target)?;
        let name = params.vault.registered_name();
        let mut ground = None;
        let resolved = self.answer_read_on_hold(&params.vault, |_, hold| {
            ground = hold.plan_ground().cloned();
            let (path, work) = hold
                .snapshot()
                .document_named(&params.target, hold.content_model())?;
            Ok(Built {
                unsatisfied: Vec::new(),
                advisories: Vec::new(),
                report: path,
                work,
            })
        });
        // Only an unknown target asks the disk why; every other refusal is
        // the read seam's own.
        let resolved = match resolved {
            Err(refused) if refused.code() != &ReasonCode::VaultUnknownTarget => {
                return Err(refused);
            }
            resolved => resolved,
        };
        let ground = ground.ok_or_else(|| {
            reader_unavailable("the entry's ops record no root to read a source below")
        })?;
        ground.standing_for_a_read(name)?;
        let source = |path: &DocumentPath| source_at(&ground.root, &ground.exclusions, name, path);
        let resolved = match resolved {
            Ok(resolved) => resolved,
            Err(refused) => {
                return Err(place_spelled(params.target.address())
                    .and_then(|path| unindexed(source(&path), path))
                    .unwrap_or(refused));
            }
        };
        let Answered {
            answer,
            work,
            snapshot,
        } = resolved;
        let report = source(&answer.report).map_err(|unread| match unread {
            Unread::Source(reason) => source_refused(answer.report, reason),
            Unread::Vault(envelope) => envelope,
        })?;
        Ok(Answered {
            answer: VaultAnswer::new(answer.reading, answer.unsatisfied, report)
                .with_advisories(answer.advisories),
            work,
            snapshot,
        })
    }
}

/// Refuse a target naming a place inside a document. An empty anchor names
/// none, as a `get` reads it.
fn whole_document(target: &ResolutionTarget) -> Result<(), ErrorEnvelope> {
    match target.anchor() {
        Some(anchor) if !anchor.is_empty() => Err(ErrorEnvelope::new(
            format!(
                "cat returns a whole document, and `{target}` names a place inside one; use get \
                 to read a section or a block"
            ),
            ErrorDetail::part_not_taken(RequestPart::Anchor, Some(AnswerShape::Source)),
        )),
        _ => Ok(()),
    }
}

/// The refusal of a target no indexed document answers, where it spells
/// `path` and reading there says why the index holds none: excluded by the
/// schema, unreadable, too long, or not UTF-8, which the index quarantines.
/// `None` for anything else, a readable file the index has not met yet
/// included: that target stays unknown.
fn unindexed(read: Result<CatReport, Unread>, path: DocumentPath) -> Option<ErrorEnvelope> {
    match read {
        Err(Unread::Source(
            reason @ (SourceRefusal::Excluded { .. }
            | SourceRefusal::PermissionDenied { .. }
            | SourceRefusal::Unreadable { .. }
            | SourceRefusal::NotUtf8 { .. }
            | SourceRefusal::TooLarge { .. }),
        )) => Some(source_refused(path, reason)),
        _ => None,
    }
}

/// The document path `address` spells from the vault root, its `.md` added
/// where it carries none, or `None` where it spells no document path: one
/// climbing out of the vault among them.
fn place_spelled(address: &str) -> Option<DocumentPath> {
    let address = address.strip_prefix('/').unwrap_or(address);
    let spelled = Path::new(address)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(DOCUMENT_EXTENSION));
    let path = if spelled {
        address.to_owned()
    } else {
        format!("{address}.{DOCUMENT_EXTENSION}")
    };
    DocumentPath::new(path).ok()
}

/// The whole source of the document at `path` in the vault `name` at `root`,
/// or why it was not read.
fn source_at(
    root: &Path,
    exclusions: &ExclusionSpec,
    name: &VaultName,
    path: &DocumentPath,
) -> Result<CatReport, Unread> {
    let unopened = |error: &dyn std::fmt::Display| Unread::Vault(vault_unreadable(name, error));
    let vault = exclusions.open(root).map_err(|error| unopened(&error))?;
    let reached = vault
        .reach_or_unreadable(Path::new(path.as_str()))
        .map_err(|error| unopened(&error))?;
    let at = match reached {
        Err(unreadable) => return Err(unread(unreadable.operation(), unreadable.cause()).into()),
        Ok(Reach::Refused(skipped)) => return Err(nothing_read_under(skipped.reason()).into()),
        Ok(Reach::Stands { kind, at }) => match kind {
            PathKind::RegularFile => at,
            PathKind::Missing => return Err(SourceRefusal::missing().into()),
            PathKind::Directory | PathKind::Other => {
                return Err(SourceRefusal::not_a_file().into());
            }
        },
    };
    let read = match norn_fs::read_whole_within(root, at.as_path(), SOURCE_CEILING)
        .map_err(|error| unopened(&error))?
    {
        Opened::Read(WholeRead::Whole(read)) => read,
        Opened::Read(WholeRead::TooLarge { len }) => {
            return Err(SourceRefusal::too_large(len, SOURCE_CEILING).into());
        }
        Opened::Read(WholeRead::Changed) => return Err(SourceRefusal::changed().into()),
        // Taken away between the descent and the read.
        Opened::Nothing => return Err(SourceRefusal::missing().into()),
        Opened::UnreadableFolder {
            operation, cause, ..
        }
        | Opened::Unreadable { operation, cause } => return Err(unread(operation, &cause).into()),
    };
    let (bytes, hash) = read.into_parts();
    // The verdict `document_source` gives the same bytes, without a copy.
    let text = String::from_utf8(bytes)
        .map_err(|error| SourceRefusal::not_utf8(error.utf8_error().valid_up_to() as u64))?;
    // The spelling the tree lists, which a rename in case alone moves before
    // the index does.
    let path = document_path(at.as_path()).unwrap_or_else(|| path.clone());
    Ok(CatReport::new(path, wire_hash(hash), text))
}

/// What a place the vault's descent stopped at says of a source there.
fn nothing_read_under(reason: SkipReason) -> SourceRefusal {
    match reason {
        SkipReason::Declared => SourceRefusal::excluded(),
        SkipReason::SymbolicLink(_) | SkipReason::SpecialFile(_) => SourceRefusal::not_a_file(),
        SkipReason::HostExclusion
        | SkipReason::Mechanism
        | SkipReason::DotLed
        | SkipReason::Shadow
        | SkipReason::UnderAnEntry
        | SkipReason::Vanished => SourceRefusal::missing(),
    }
}

/// A file or folder the machine would not let the host read, in words naming
/// no path outside the vault.
fn unread(operation: &str, cause: &std::io::Error) -> SourceRefusal {
    match cause.kind() {
        std::io::ErrorKind::PermissionDenied => SourceRefusal::permission_denied(),
        _ => SourceRefusal::unreadable(format!("{operation} it failed: {cause}")),
    }
}

/// The envelope the document at `path` is refused with for `reason`.
fn source_refused(path: DocumentPath, reason: SourceRefusal) -> ErrorEnvelope {
    let why = match &reason {
        SourceRefusal::Excluded { .. } => {
            "is excluded from the vault by the schema's `paths.exclude`".to_owned()
        }
        SourceRefusal::Missing { .. } => {
            "is in the index, and no file stands there any more".to_owned()
        }
        SourceRefusal::NotAFile { .. } => {
            "is a symbolic link or no regular file, and the vault reads no document through one"
                .to_owned()
        }
        SourceRefusal::PermissionDenied { .. } => {
            "cannot be read: the host was denied permission".to_owned()
        }
        SourceRefusal::Unreadable { detail, .. } => format!("cannot be read: {detail}"),
        SourceRefusal::NotUtf8 { valid_up_to, .. } => format!(
            "is not UTF-8 after its first {valid_up_to} bytes, so its text cannot be returned \
             exactly"
        ),
        SourceRefusal::TooLarge { bytes, limit, .. } => {
            format!("holds {bytes} bytes, over the limit of {limit} for a whole document")
        }
        SourceRefusal::Changed { .. } => "is changing; ask again".to_owned(),
        _ => "was not read".to_owned(),
    };
    ErrorEnvelope::new(
        format!("`{path}` {why}"),
        ErrorDetail::source_refused(path, reason),
    )
}

#[cfg(test)]
mod tests {
    use norn_testkit::scratch::Scratch;

    use super::*;

    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the files a case reads.
    fn vault(label: &str, files: &[(&str, &[u8])]) -> Scratch {
        let scratch = Scratch::new(&format!("norn-host-cat-{label}"));
        for (path, bytes) in files {
            let at = scratch.join("vault").join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, bytes).unwrap();
        }
        scratch
    }

    fn read(scratch: &Scratch, path: &str) -> Result<CatReport, SourceRefusal> {
        let schema = norn_config::schema::VaultSchema::parse(
            b"version: 1\npaths:\n  exclude: [\"archive/**\"]\n",
        )
        .unwrap();
        let exclusions =
            ExclusionSpec::new(Vec::new(), crate::exclusion::SchemaExclusion::of(&schema));
        source_at(
            &scratch.join("vault"),
            &exclusions,
            &VaultName::new("notes").unwrap(),
            &DocumentPath::new(path).unwrap(),
        )
        .map_err(|unread| match unread {
            Unread::Source(reason) => reason,
            Unread::Vault(envelope) => panic!("the vault did not open: {envelope:?}"),
        })
    }

    /// Whatever the index still says, what stands at the path decides, and a
    /// place holding no file of the vault says which way it holds none.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: links out of the vault, and a mode.
    fn what_stands_at_the_path_decides_the_answer() {
        let scratch = vault(
            "standing",
            &[
                ("note.md", "caf\u{e9}\r\n".as_bytes()),
                ("latin.md", b"caf\xe9\n"),
                ("archive/old.md", b"old\n"),
                ("folder.md/inner.md", b"inner\n"),
                ("../outside/secret.md", b"secret\n"),
            ],
        );
        for (target, link) in [
            ("outside/secret.md", "vault/link.md"),
            ("outside", "vault/linked"),
        ] {
            std::os::unix::fs::symlink(scratch.join(target), scratch.join(link)).unwrap();
        }
        let report = read(&scratch, "note.md").unwrap();
        assert_eq!(report.text, "caf\u{e9}\r\n");
        assert_eq!(report.path.as_str(), "note.md");
        for (path, reason) in [
            ("latin.md", SourceRefusal::not_utf8(3)),
            ("archive/old.md", SourceRefusal::excluded()),
            ("archive/never-there.md", SourceRefusal::excluded()),
            ("gone.md", SourceRefusal::missing()),
            ("gone/deep.md", SourceRefusal::missing()),
            ("note.md/beneath.md", SourceRefusal::missing()),
            ("folder.md", SourceRefusal::not_a_file()),
            ("link.md", SourceRefusal::not_a_file()),
            ("linked/secret.md", SourceRefusal::not_a_file()),
        ] {
            assert_eq!(read(&scratch, path).unwrap_err(), reason, "{path}");
        }

        // A folder the host may not enter says nothing of what stands in it.
        use std::os::unix::fs::PermissionsExt;
        let shut = scratch.join("vault/folder.md");
        let mode = |mode| {
            std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o000);
        let refused = read(&scratch, "folder.md/inner.md").unwrap_err();
        mode(0o755);
        assert_eq!(refused, SourceRefusal::permission_denied());
        assert_eq!(
            read(&scratch, "folder.md/inner.md").unwrap().text,
            "inner\n"
        );
    }

    #[test]
    fn a_failed_read_is_told_from_a_denied_one() {
        let failed = |kind| unread("reading", &std::io::Error::from(kind));
        assert_eq!(
            failed(std::io::ErrorKind::PermissionDenied),
            SourceRefusal::permission_denied()
        );
        assert!(matches!(
            failed(std::io::ErrorKind::TimedOut),
            SourceRefusal::Unreadable { .. }
        ));
    }

    #[test]
    fn a_target_spells_a_place_only_inside_the_vault() {
        for (address, place) in [
            ("latin", Some("latin.md")),
            ("notes/latin", Some("notes/latin.md")),
            ("/notes/latin.md", Some("notes/latin.md")),
            ("notes/LATIN.MD", Some("notes/LATIN.MD")),
            ("scan.pdf", Some("scan.pdf.md")),
            ("../outside/secret.md", None),
            ("notes/../../outside/secret", None),
            ("//etc/passwd", None),
        ] {
            assert_eq!(
                place_spelled(address).as_ref().map(DocumentPath::as_str),
                place,
                "{address}"
            );
        }
    }
}
