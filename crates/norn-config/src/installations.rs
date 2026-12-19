//! Installation state: one receipt per managed copy of the executable, and
//! the safe replacement of that copy.
//!
//! **Separate from the host's files.** The receipts are what `norn install`
//! and `norn self-update` know about the copies they put on this
//! machine. The host's installation check reads the file only to classify its
//! format, no serving decision reads it, and the receipts grant nothing: no vault is
//! approved, opened or marked by a receipt. The installer in turn never reads
//! the registry or the transition ledger; what it knows about shared state it
//! learns from the target build's installation check.
//!
//! # The file
//!
//! `installations.toml` in the channel's config directory, beside the registry,
//! written through this crate's one locked read-modify-write and read under the
//! 1 MiB cap. It carries `version = 1` and one table per managed copy, keyed by
//! the copy's exact absolute path, `[copies."<destination>"]`:
//!
//! | Key | Holds |
//! |---|---|
//! | `owner` | The numeric user that installed the copy. |
//! | `target`, `class`, `release`, `build` | The verified release the copy came from: target triple, `stable` or `nightly`, version and build identity. |
//! | `sha256` | The digest of the executable as installed. |
//! | `preference` | The release class the copy updates to, `stable` or `nightly`; absent means `stable`. `norn self-update --channel` records it, an installation keeps it, and a verified return to the latest stable release records `stable`. |
//! | `replacing` | A replacement in progress, from the moment before the executable is renamed into place until the receipt names the new copy: `from_sha256` (the digest that stood at the path, absent where nothing did), the new copy's `owner`, `target`, `class`, `release`, `build` and `sha256`, and `preference` where the replacement records one, so the recovery that completes the receipt records it too. |
//!
//! A copy matches its receipt only when the file at the path is a regular file
//! with the receipt's owner and digest. A receipt never speaks for another
//! path: a copied or moved executable has no receipt at its new path, and a
//! changed one no longer matches the receipt at its old one, so both are
//! unmanaged. A `version` above 1 is refused, as every machine file of a later
//! build is, and `norn serve --check` blocks on it.
//!
//! `preference` was added to format 1: a build that predates it keeps the key
//! through its own rewrites, as it keeps any key it does not model, and reads
//! a copy's receipt beside it as before. A copy table that holds only a
//! `preference`, with no receipt, is read by this build and refused by a build
//! that predates the key, which finds the table records nothing. A value this
//! build does not know is refused, never read as `stable`.
//!
//! `replacing.preference` was added to format 1 the same way. A build that
//! predates it rebuilds the `replacing` table from the keys it models, so a
//! rewrite by such a build while a replacement is recorded drops the key, and
//! the recovery then completes the receipt with the copy's preference as it
//! was.
//!
//! # The replacement
//!
//! [`stage`] writes the new executable to a temporary name in the destination
//! directory, so the rename that activates it never crosses a filesystem, and
//! syncs it. [`activate`] then rechecks that the path still holds what the
//! caller judged, keeps the previous copy under a hard link
//! ([`previous_path`]) until the installation is confirmed, renames the staged
//! file over the path and syncs the directory. A reader of the path sees the
//! whole old executable or the whole new one, never a partial file. The caller
//! records `replacing` before [`activate`] and the new receipt after it, so an
//! interruption anywhere leaves a state the next run resolves by the digest at
//! the path: the new one completes the receipt, the old one (or nothing, where
//! nothing stood) abandons the replacement, and any third file is reported
//! and never accepted.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};
use toml::{Table, Value};

use crate::ConfigDirs;
use crate::document::{self, Document};
use crate::error::{ConfigError, corrupt, io, unconfirmed};
use crate::file::{Sensitivity, Stored};

/// The installations file's name inside the config directory.
const INSTALLATIONS_FILE: &str = "installations.toml";

/// The lock an installation holds for its whole run, so two installers never
/// interleave their checks and replacements.
const INSTALL_LOCK_FILE: &str = "install.lock";

const COPIES_KEY: &str = "copies";
const OWNER_KEY: &str = "owner";
const TARGET_KEY: &str = "target";
const CLASS_KEY: &str = "class";
const RELEASE_KEY: &str = "release";
const BUILD_KEY: &str = "build";
const SHA256_KEY: &str = "sha256";
const REPLACING_KEY: &str = "replacing";
const FROM_KEY: &str = "from_sha256";
const PREFERENCE_KEY: &str = "preference";

/// The receipt keys, which a copy carries all of or none of.
const RECEIPT_KEYS: [&str; 6] = [
    OWNER_KEY,
    TARGET_KEY,
    CLASS_KEY,
    RELEASE_KEY,
    BUILD_KEY,
    SHA256_KEY,
];

/// The mode an installed executable is created with.
const EXECUTABLE_MODE: u32 = 0o755;

/// The mode a destination directory this crate creates is given: the user's
/// own `bin` directory, which others may traverse.
const BIN_DIRECTORY_MODE: u32 = 0o755;

/// Distinguishes two staged files taken in the same process.
static SERIAL: AtomicU64 = AtomicU64::new(0);

/// What one managed copy was installed from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receipt {
    /// The numeric user that installed the copy.
    pub owner: u32,
    pub target: String,
    /// `stable` or `nightly`.
    pub class: String,
    /// The release version.
    pub release: String,
    /// The build identity, `<version>+<commit prefix>`.
    pub build: String,
    /// The installed executable's SHA-256, lowercase hex.
    pub sha256: String,
}

/// A replacement recorded before the executable was renamed into place.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Replacing {
    /// The digest that stood at the path; `None` where nothing did.
    pub from_sha256: Option<String>,
    /// The copy being installed.
    pub to: Receipt,
    /// The preference the replacement records when it commits; `None` where
    /// it keeps the copy's own.
    pub preference: Option<Preference>,
}

/// The release class a managed copy updates to.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Preference {
    /// Stable releases only: the default.
    #[default]
    Stable,
    /// Nightly releases, and a stable release newer than every nightly.
    Nightly,
}

impl Preference {
    /// The preference as the file spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Preference::Stable => "stable",
            Preference::Nightly => "nightly",
        }
    }

    /// The preference a word names, if it is one.
    pub fn parse(text: &str) -> Option<Preference> {
        match text {
            "stable" => Some(Preference::Stable),
            "nightly" => Some(Preference::Nightly),
            _ => None,
        }
    }
}

/// One destination's record: its receipt, a replacement in progress, the
/// update preference, or several of them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Copy {
    pub receipt: Option<Receipt>,
    pub replacing: Option<Replacing>,
    /// The recorded update preference; `None` where none was recorded.
    pub preference: Option<Preference>,
}

impl Copy {
    /// The update preference this copy follows: the recorded one, or stable.
    pub fn preference(&self) -> Preference {
        self.preference.unwrap_or_default()
    }
}

/// The installations file, as read.
#[derive(Clone, Debug)]
pub struct Installations {
    document: Document,
    raw: BTreeMap<PathBuf, Table>,
    copies: BTreeMap<PathBuf, Copy>,
}

impl Installations {
    /// The record for `destination`, if any.
    pub fn get(&self, destination: &Path) -> Option<&Copy> {
        self.copies.get(destination)
    }

    /// Every record, by destination.
    pub fn copies(&self) -> impl Iterator<Item = (&Path, &Copy)> {
        self.copies
            .iter()
            .map(|(path, copy)| (path.as_path(), copy))
    }

    /// Set the record for `destination`; an empty record removes it.
    pub fn set(&mut self, destination: &Path, copy: Copy) {
        if copy == Copy::default() {
            self.raw.remove(destination);
            self.copies.remove(destination);
        } else {
            self.copies.insert(destination.to_path_buf(), copy);
        }
    }

    /// Whether `a` and `b` hold the same content, the keys this build does
    /// not model included: what a mutation compares to see that it changed
    /// nothing.
    fn same(a: &Self, b: &Self) -> bool {
        a.copies == b.copies && a.raw == b.raw
    }

    fn load(
        path: &Path,
        bytes: Option<&[u8]>,
        sensitivity: Sensitivity,
    ) -> Result<Self, ConfigError> {
        let document = Document::read(path, bytes, sensitivity)?;
        let section = document.section(path, COPIES_KEY)?;
        let mut raw = BTreeMap::new();
        let mut copies = BTreeMap::new();
        for (key, value) in &section {
            let context = format!("copy `{key}`");
            let destination = PathBuf::from(key);
            if !destination.is_absolute() {
                return Err(corrupt(
                    path,
                    format!("{context}: the key is not an absolute path"),
                ));
            }
            let table = document::entry_table(path, &context, value)?;
            let receipt = read_receipt(path, &context, &table)?;
            let replacing = match table.get(REPLACING_KEY) {
                None => None,
                Some(Value::Table(replacing)) => {
                    let context = format!("{context}: `{REPLACING_KEY}`");
                    let to = read_receipt(path, &context, replacing)?.ok_or_else(|| {
                        corrupt(
                            path,
                            format!("{context}: the new copy's receipt is required"),
                        )
                    })?;
                    let from_sha256 =
                        document::optional_string(path, &context, replacing, FROM_KEY)?
                            .map(|digest| checked_digest(path, &context, digest))
                            .transpose()?;
                    let preference = read_preference(path, &context, replacing)?;
                    Some(Replacing {
                        from_sha256,
                        to,
                        preference,
                    })
                }
                Some(other) => {
                    return Err(corrupt(
                        path,
                        format!(
                            "{context}: `{REPLACING_KEY}` is {}, and it holds a table",
                            other.type_str()
                        ),
                    ));
                }
            };
            let preference = read_preference(path, &context, &table)?;
            if receipt.is_none() && replacing.is_none() && preference.is_none() {
                return Err(corrupt(path, format!("{context} records nothing")));
            }
            raw.insert(destination.clone(), table);
            copies.insert(
                destination,
                Copy {
                    receipt,
                    replacing,
                    preference,
                },
            );
        }
        Ok(Installations {
            document,
            raw,
            copies,
        })
    }

    fn render(&mut self, path: &Path) -> Result<String, ConfigError> {
        let mut section = Table::new();
        for (destination, copy) in &self.copies {
            let key = destination.to_str().ok_or_else(|| {
                corrupt(
                    path,
                    format!("the destination {} is not UTF-8", destination.display()),
                )
            })?;
            let mut table = self.raw.get(destination).cloned().unwrap_or_default();
            for key in RECEIPT_KEYS {
                table.remove(key);
            }
            if let Some(receipt) = &copy.receipt {
                write_receipt(&mut table, receipt);
            }
            match copy.preference {
                None => {
                    table.remove(PREFERENCE_KEY);
                }
                Some(preference) => {
                    table.insert(
                        PREFERENCE_KEY.to_string(),
                        Value::String(preference.as_str().to_owned()),
                    );
                }
            }
            match &copy.replacing {
                None => {
                    table.remove(REPLACING_KEY);
                }
                Some(replacing) => {
                    let mut out = Table::new();
                    if let Some(from) = &replacing.from_sha256 {
                        out.insert(FROM_KEY.to_string(), Value::String(from.clone()));
                    }
                    write_receipt(&mut out, &replacing.to);
                    if let Some(preference) = replacing.preference {
                        out.insert(
                            PREFERENCE_KEY.to_string(),
                            Value::String(preference.as_str().to_owned()),
                        );
                    }
                    table.insert(REPLACING_KEY.to_string(), Value::Table(out));
                }
            }
            section.insert(key.to_string(), Value::Table(table));
        }
        self.document.set_section(COPIES_KEY, section);
        self.document.render(path)
    }
}

/// The `preference` key of `table`, refused where it names no preference.
fn read_preference(
    path: &Path,
    context: &str,
    table: &Table,
) -> Result<Option<Preference>, ConfigError> {
    document::optional_string(path, context, table, PREFERENCE_KEY)?
        .map(|word| {
            Preference::parse(&word).ok_or_else(|| {
                corrupt(
                    path,
                    format!(
                        "{context}: `{PREFERENCE_KEY}` is {word:?}, and it is stable or nightly"
                    ),
                )
            })
        })
        .transpose()
}

fn read_receipt(path: &Path, context: &str, table: &Table) -> Result<Option<Receipt>, ConfigError> {
    let present = RECEIPT_KEYS
        .iter()
        .filter(|key| table.contains_key(**key))
        .count();
    if present == 0 {
        return Ok(None);
    }
    if present != RECEIPT_KEYS.len() {
        return Err(corrupt(
            path,
            format!(
                "{context}: a receipt carries all of {}",
                RECEIPT_KEYS.join(", ")
            ),
        ));
    }
    let owner = document::required_integer(path, context, table, OWNER_KEY)?;
    let owner = u32::try_from(owner)
        .map_err(|_| corrupt(path, format!("{context}: `{OWNER_KEY}` is not a user id")))?;
    let class = document::required_string(path, context, table, CLASS_KEY)?;
    if !matches!(class.as_str(), "stable" | "nightly") {
        return Err(corrupt(
            path,
            format!("{context}: `{CLASS_KEY}` is neither stable nor nightly"),
        ));
    }
    let sha256 = document::required_string(path, context, table, SHA256_KEY)?;
    Ok(Some(Receipt {
        owner,
        target: document::required_string(path, context, table, TARGET_KEY)?,
        class,
        release: document::required_string(path, context, table, RELEASE_KEY)?,
        build: document::required_string(path, context, table, BUILD_KEY)?,
        sha256: checked_digest(path, context, sha256)?,
    }))
}

fn checked_digest(path: &Path, context: &str, digest: String) -> Result<String, ConfigError> {
    if digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(digest)
    } else {
        Err(corrupt(
            path,
            format!("{context}: a digest is 64 lowercase hex digits"),
        ))
    }
}

fn write_receipt(table: &mut Table, receipt: &Receipt) {
    table.insert(
        OWNER_KEY.to_string(),
        Value::Integer(i64::from(receipt.owner)),
    );
    for (key, value) in [
        (TARGET_KEY, &receipt.target),
        (CLASS_KEY, &receipt.class),
        (RELEASE_KEY, &receipt.release),
        (BUILD_KEY, &receipt.build),
        (SHA256_KEY, &receipt.sha256),
    ] {
        table.insert(key.to_string(), Value::String(value.clone()));
    }
}

fn stored(dirs: &ConfigDirs) -> Stored<Installations> {
    Stored::new(
        dirs.config_dir().join(INSTALLATIONS_FILE),
        Sensitivity::Shared,
        Installations::load,
        Installations::render,
        Installations::same,
    )
    .capped()
}

/// Where the installations file sits, for a finding that names it.
pub fn path(dirs: &ConfigDirs) -> PathBuf {
    dirs.config_dir().join(INSTALLATIONS_FILE)
}

/// Read the installations file. Never writes. An absent file reads as no
/// managed copies.
pub fn read(dirs: &ConfigDirs) -> Result<Installations, ConfigError> {
    stored(dirs).read()
}

/// Read the installations file, hand it to `apply`, and write back what it
/// leaves, under the file's own lock. Unchanged bytes are not written back.
pub fn mutate<T>(
    dirs: &ConfigDirs,
    apply: impl FnOnce(&mut Installations) -> Result<T, ConfigError>,
) -> Result<T, ConfigError> {
    stored(dirs).mutate(apply)
}

/// The channel's installation lock, held for as long as the value lives.
///
/// Every installation run holds it from its first look at the destination to
/// its last receipt write, so the check, the recorded replacement, the rename
/// and the receipt of one run never interleave with another's.
#[derive(Debug)]
#[allow(clippy::disallowed_types)] // Installation state: this crate owns it.
pub struct InstallLock {
    _file: std::fs::File,
}

impl InstallLock {
    /// Take the lock, waiting for another installer to finish.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Installation state: this crate owns it.
    pub fn take(dirs: &ConfigDirs) -> Result<InstallLock, ConfigError> {
        let path = dirs.config_dir().join(INSTALL_LOCK_FILE);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dirs.config_dir())
            .map_err(|error| io("creating", dirs.config_dir(), error))?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|error| io("opening", &path, error))?;
        file.lock().map_err(|error| io("locking", &path, error))?;
        Ok(InstallLock { _file: file })
    }
}

/// What stands at a destination path, judged without following a link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Standing {
    /// Nothing is at the path.
    Absent,
    /// A regular file, with its owner and digest.
    File { owner: u32, sha256: String },
    /// A symbolic link: a destination that redirects is never followed.
    Link,
    /// A directory or another kind of entry.
    Other,
}

/// What stands at `destination`. Reads the file's bytes to digest it.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The managed executable: this crate owns its replacement.
pub fn inspect(destination: &Path) -> Result<Standing, ConfigError> {
    let metadata = match std::fs::symlink_metadata(destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Standing::Absent),
        Err(error) => return Err(io("reading the type of", destination, error)),
    };
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return Ok(Standing::Link);
    }
    if !kind.is_file() {
        return Ok(Standing::Other);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(destination)
        .map_err(|error| io("opening", destination, error))?;
    Ok(Standing::File {
        owner: metadata.uid(),
        sha256: digest_of(file, destination)?,
    })
}

/// The SHA-256 of `reader`, lowercase hex.
pub fn digest_of(mut reader: impl Read, path: &Path) -> Result<String, ConfigError> {
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => digest.update(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(io("reading", path, error)),
        }
    }
    Ok(digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// The process's own numeric user, which every copy it installs records as
/// its owner.
pub fn current_user() -> u32 {
    rustix::process::getuid().as_raw()
}

/// Where [`activate`] keeps the previous copy of `destination` until the
/// installation is confirmed: a hidden name beside it.
pub fn previous_path(destination: &Path) -> PathBuf {
    let name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    destination.with_file_name(format!(".{name}.previous"))
}

/// A new executable written beside its destination, not yet activated.
/// Dropping it unactivated removes the staged file.
#[derive(Debug)]
pub struct Staged {
    path: PathBuf,
    sha256: String,
    active: bool,
}

impl Staged {
    /// The staged executable's digest.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Where the staged executable sits.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staged {
    #[allow(clippy::disallowed_methods)] // The staged executable is this value's own.
    fn drop(&mut self) {
        if !self.active {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Write `bytes` as an executable under a temporary name in `directory`,
/// creating the directory where it is missing, and sync it to the disk.
///
/// The directory must be a directory, reached without a link at its own name
/// being an issue: a `bin` directory that is a link to another is the user's
/// layout. The staged file sits in the directory's canonical path, so a
/// destination built from [`Staged::path`] is one key however the directory
/// was spelled. A directory the process cannot write refuses here, before any
/// other state has changed.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The managed executable: this crate owns its replacement.
pub fn stage(directory: &Path, mut bytes: impl Read) -> Result<Staged, ConfigError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(BIN_DIRECTORY_MODE)
        .create(directory)
        .map_err(|error| io("creating", directory, error))?;
    let directory = &std::fs::canonicalize(directory)
        .map_err(|error| io("resolving the path of", directory, error))?;
    let path = directory.join(format!(
        ".norn.staged-{}-{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(EXECUTABLE_MODE)
        .open(&path)
        .map_err(|error| io("creating", &path, error))?;
    let mut staged = Staged {
        path,
        sha256: String::new(),
        active: false,
    };
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = match bytes.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io("reading the executable for", &staged.path, error)),
        };
        digest.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| io("writing", &staged.path, error))?;
    }
    file.sync_all()
        .map_err(|error| io("syncing", &staged.path, error))?;
    staged.sha256 = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(staged)
}

/// Why [`activate`] did not put the staged executable in place.
#[derive(Debug)]
pub enum ActivateError {
    /// The path no longer holds what the caller judged: someone changed it
    /// between the judgment and the replacement. Nothing was replaced.
    Moved { found: Standing },
    /// Nothing was replaced.
    Refused(ConfigError),
    /// The new executable is at the path, and syncing the directory failed:
    /// the replacement may not survive a power cut.
    Unconfirmed(ConfigError),
}

/// Put `staged` at `destination` in one rename, after confirming the path
/// still holds `expected` and keeping the previous copy at
/// [`previous_path`].
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The managed executable: this crate owns its replacement.
pub fn activate(
    mut staged: Staged,
    destination: &Path,
    expected: &Standing,
) -> Result<(), ActivateError> {
    let found = inspect(destination).map_err(ActivateError::Refused)?;
    if &found != expected {
        return Err(ActivateError::Moved { found });
    }
    let previous = previous_path(destination);
    match std::fs::remove_file(&previous) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(ActivateError::Refused(io("removing", &previous, error))),
    }
    if matches!(expected, Standing::File { .. }) {
        std::fs::hard_link(destination, &previous).map_err(|error| {
            ActivateError::Refused(io("keeping the previous copy at", &previous, error))
        })?;
    }
    std::fs::rename(&staged.path, destination)
        .map_err(|error| ActivateError::Refused(io("renaming onto", destination, error)))?;
    staged.active = true;
    let directory = destination.parent().unwrap_or(Path::new("/"));
    std::fs::File::open(directory)
        .and_then(|handle| handle.sync_all())
        .map_err(|error| {
            ActivateError::Unconfirmed(unconfirmed("syncing the directory of", destination, error))
        })
}

/// Remove the previous copy [`activate`] kept, once the installation is
/// confirmed. A copy already gone is not an error.
#[allow(clippy::disallowed_methods)] // The managed executable: this crate owns its replacement.
pub fn release_previous(destination: &Path) -> Result<(), ConfigError> {
    let previous = previous_path(destination);
    match std::fs::remove_file(&previous) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io("removing", &previous, error)),
    }
}

/// Append one directory line to the GitHub Actions path file at `file`, as a
/// workflow step does to put it on `PATH` for the steps after it.
///
/// The directory must be absolute and hold no line break, since the runner
/// reads one directory per line.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // A file the runner names for this step.
pub fn append_github_path(file: &Path, directory: &Path) -> Result<(), ConfigError> {
    let text = directory
        .to_str()
        .filter(|text| directory.is_absolute() && !text.contains(['\n', '\r']));
    let Some(text) = text else {
        return Err(ConfigError::Io {
            operation: "appending to",
            path: file.to_path_buf(),
            message: format!(
                "{} is not an absolute UTF-8 directory on one line",
                directory.display()
            ),
        });
    };
    let mut handle = std::fs::OpenOptions::new()
        .append(true)
        .open(file)
        .map_err(|error| io("appending to", file, error))?;
    handle
        .write_all(format!("{text}\n").as_bytes())
        .map_err(|error| io("appending to", file, error))
}

/// How a `PATH` value resolves the destination's file name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PathResolution {
    /// Whether one of the `PATH` directories is the destination's directory.
    pub on_path: bool,
    /// The first executable of that name a shell would run, if any.
    pub first: Option<PathBuf>,
    /// Whether that first executable is the destination itself.
    pub first_is_destination: bool,
}

/// Resolve `destination`'s file name along `path`, as a shell would, and
/// say whether its directory is on `path` at all. Entries are compared by
/// file identity, so a directory reached through a link is the same one.
#[allow(clippy::disallowed_methods)] // A look at the executables PATH names; nothing is opened.
pub fn resolve_on_path(path: &std::ffi::OsStr, destination: &Path) -> PathResolution {
    let identity = |at: &Path| std::fs::metadata(at).ok().map(|m| (m.dev(), m.ino()));
    let directory = destination.parent().and_then(identity);
    let file = identity(destination);
    let name = destination.file_name().unwrap_or_default();
    let mut resolution = PathResolution::default();
    for entry in std::env::split_paths(path) {
        if !entry.is_absolute() {
            continue;
        }
        if directory.is_some() && identity(&entry) == directory {
            resolution.on_path = true;
        }
        if resolution.first.is_none() {
            let candidate = entry.join(name);
            let executable =
                std::fs::metadata(&candidate).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0);
            if executable {
                resolution.first_is_destination = file.is_some() && identity(&candidate) == file;
                resolution.first = Some(candidate);
            }
        }
    }
    resolution
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::scratch::Scratch;

    fn receipt(release: &str, sha256: &str) -> Receipt {
        Receipt {
            owner: current_user(),
            target: "x86_64-unknown-linux-musl".to_owned(),
            class: "stable".to_owned(),
            release: release.to_owned(),
            build: format!("{release}+01234567"),
            sha256: sha256.to_owned(),
        }
    }

    fn dirs(scratch: &Scratch) -> ConfigDirs {
        ConfigDirs::new(scratch.root().join("config"), scratch.root().join("data")).unwrap()
    }

    /// A receipt and a replacement round-trip, a key this build does not
    /// know is kept, and an empty record removes the copy.
    #[test]
    fn receipts_round_trip_and_keep_unknown_keys() {
        let scratch = Scratch::new("installations-round-trip");
        let dirs = dirs(&scratch);
        let destination = Path::new("/home/someone/bin dir/norn");
        let old = receipt("0.51.0", &"a".repeat(64));
        let new = receipt("0.52.0", &"b".repeat(64));
        mutate(&dirs, |installations| {
            installations.set(
                destination,
                Copy {
                    receipt: Some(old.clone()),
                    replacing: Some(Replacing {
                        from_sha256: Some(old.sha256.clone()),
                        to: new.clone(),
                        preference: Some(Preference::Stable),
                    }),
                    preference: None,
                },
            );
            Ok(())
        })
        .unwrap();
        let read = read(&dirs).unwrap();
        let copy = read.get(destination).unwrap();
        assert_eq!(copy.receipt.as_ref(), Some(&old));
        assert_eq!(copy.replacing.as_ref().unwrap().to, new);
        assert_eq!(
            copy.replacing.as_ref().unwrap().preference,
            Some(Preference::Stable)
        );
        assert_eq!(copy.preference, None);

        #[allow(clippy::disallowed_methods)] // Arranging a later build's key.
        {
            let file = path(&dirs);
            let text = std::fs::read_to_string(&file).unwrap();
            let header = "[copies.\"/home/someone/bin dir/norn\"]\n";
            std::fs::write(
                &file,
                text.replacen(header, &format!("{header}future = 1\n"), 1),
            )
            .unwrap();
        }
        mutate(&dirs, |installations| {
            installations.set(
                destination,
                Copy {
                    receipt: Some(new.clone()),
                    replacing: None,
                    preference: None,
                },
            );
            Ok(())
        })
        .unwrap();
        #[allow(clippy::disallowed_methods)] // Reading what the write left.
        let text = std::fs::read_to_string(path(&dirs)).unwrap();
        assert!(text.contains("future = 1"), "{text}");
        assert!(!text.contains("replacing"), "{text}");

        mutate(&dirs, |installations| {
            installations.set(destination, Copy::default());
            Ok(())
        })
        .unwrap();
        assert!(read_dirs_empty(&dirs));
    }

    fn read_dirs_empty(dirs: &ConfigDirs) -> bool {
        read(dirs).unwrap().copies().next().is_none()
    }

    /// A later format, a partial receipt and a malformed digest are refused,
    /// never guessed at.
    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging the files a later build or a hand edit left.
    fn a_later_or_malformed_file_is_refused() {
        let scratch = Scratch::new("installations-refused");
        let dirs = dirs(&scratch);
        std::fs::create_dir_all(dirs.config_dir()).unwrap();
        let file = path(&dirs);
        std::fs::write(&file, "version = 2\n").unwrap();
        assert!(matches!(
            read(&dirs),
            Err(ConfigError::VersionAhead { found: 2, .. })
        ));
        for text in [
            "version = 1\n[copies.\"/bin/norn\"]\nowner = 1\n",
            "version = 1\n[copies.\"relative/norn\"]\nowner = 1\ntarget = \"t\"\nclass = \"stable\"\nrelease = \"1.0.0\"\nbuild = \"b\"\nsha256 = \"aa\"\n",
            "version = 1\n[copies.\"/bin/norn\"]\n",
        ] {
            std::fs::write(&file, text).unwrap();
            assert!(
                matches!(read(&dirs), Err(ConfigError::Corrupt { .. })),
                "{text}"
            );
        }
    }

    /// The update preference is an additive key of the copy's table: absent
    /// reads as stable, a recorded one round-trips beside the receipt and
    /// survives a receipt rewrite, and a value this build does not know is
    /// refused rather than read as stable.
    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging a later build's value.
    fn the_update_preference_is_an_additive_key_of_the_copy() {
        let scratch = Scratch::new("installations-preference");
        let dirs = dirs(&scratch);
        let destination = Path::new("/home/someone/bin/norn");
        let old = receipt("0.51.0", &"a".repeat(64));
        mutate(&dirs, |installations| {
            installations.set(
                destination,
                Copy {
                    receipt: Some(old.clone()),
                    ..Copy::default()
                },
            );
            Ok(())
        })
        .unwrap();
        let copy = read(&dirs).unwrap().get(destination).cloned().unwrap();
        assert_eq!(copy.preference, None);
        assert_eq!(copy.preference(), Preference::Stable);

        mutate(&dirs, |installations| {
            let mut copy = installations.get(destination).cloned().unwrap();
            copy.preference = Some(Preference::Nightly);
            installations.set(destination, copy);
            Ok(())
        })
        .unwrap();
        let text = std::fs::read_to_string(path(&dirs)).unwrap();
        assert!(text.contains("preference = \"nightly\""), "{text}");
        assert!(text.starts_with("version = 1\n"), "{text}");

        // A receipt rewrite, as an installation writes one, keeps it.
        let new = receipt("0.52.0", &"b".repeat(64));
        mutate(&dirs, |installations| {
            let mut copy = installations.get(destination).cloned().unwrap();
            copy.receipt = Some(new.clone());
            installations.set(destination, copy);
            Ok(())
        })
        .unwrap();
        let copy = read(&dirs).unwrap().get(destination).cloned().unwrap();
        assert_eq!(copy.receipt.as_ref(), Some(&new));
        assert_eq!(copy.preference(), Preference::Nightly);

        let text = std::fs::read_to_string(path(&dirs)).unwrap();
        std::fs::write(
            path(&dirs),
            text.replace("preference = \"nightly\"", "preference = \"beta\""),
        )
        .unwrap();
        assert!(matches!(read(&dirs), Err(ConfigError::Corrupt { .. })));
    }

    /// Staging lands beside the destination; activation replaces in one
    /// rename, keeps the previous copy until released, and refuses a path
    /// that changed after it was judged.
    #[test]
    #[allow(clippy::disallowed_methods)] // Arranging and reading the destination.
    fn activation_replaces_in_one_rename_and_refuses_a_changed_path() {
        let scratch = Scratch::new("installations-activate");
        let bin = scratch.root().join("a bin");
        let destination = bin.join("norn");
        let staged = stage(&bin, &b"new\n"[..]).unwrap();
        // Staged in the directory's canonical path, which a temporary
        // directory under a linked `/var` (macOS) is not as spelled.
        let canonical = std::fs::canonicalize(&bin).unwrap();
        assert_eq!(staged.path().parent(), Some(canonical.as_path()));
        activate(staged, &destination, &Standing::Absent).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"new\n");
        assert!(!previous_path(&destination).exists());

        let old = inspect(&destination).unwrap();
        let staged = stage(&bin, &b"newer\n"[..]).unwrap();
        activate(staged, &destination, &old).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"newer\n");
        assert_eq!(
            std::fs::read(previous_path(&destination)).unwrap(),
            b"new\n"
        );
        release_previous(&destination).unwrap();
        assert!(!previous_path(&destination).exists());

        let staged = stage(&bin, &b"third\n"[..]).unwrap();
        let staged_path = staged.path().to_path_buf();
        let moved = activate(staged, &destination, &old);
        assert!(
            matches!(moved, Err(ActivateError::Moved { .. })),
            "{moved:?}"
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"newer\n");
        assert!(!staged_path.exists(), "a refused stage is removed");
    }
}
