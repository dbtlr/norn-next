//! The durable open: a database nothing can rebuild, so an open creates,
//! keeps or refuses, and never removes or replaces one.
//!
//! [`crate::open`] is for a projection: whatever it meets, the answer can be
//! computed again, so damage and a format it does not know both end in a
//! rebuild. The databases here are evidence. Every disagreement is a typed
//! [`DurableRefusal`], and what to do about it is a person's decision.
//!
//! # What an open promises
//!
//! - **A refused database keeps its bytes.** The verdict is taken before any
//!   setting is applied, on a connection that neither checkpoints nor deletes
//!   the write-ahead log when it closes. SQLite may still rebuild the
//!   shared-memory file (`-shm`), which holds nothing of its own.
//! - **A commit is on the disk when it returns**: `synchronous = FULL`, with a
//!   full flush where the platform separates one from a sync. A new database
//!   and every directory made for it are synchronized before
//!   [`create_durable`] returns.
//! - **Deleted content is overwritten**: `secure_delete` stands on every
//!   connection that writes.
//! - **Only the owner can open the files.** A directory or a file others can
//!   open is refused, never repaired.
//!
//! # What stands beside the directory
//!
//! A database has a directory of its own, and two kinds of file beside that
//! directory, which a backup or a loss of the directory leaves standing:
//!
//! - **The anchor**, made with the database, says that one was put here. A
//!   database gone from beside its anchor is missing. One gone together with
//!   its anchor may be sound on a volume that is not mounted, and no look at
//!   the directories above can tell: a mount point stands empty, and other
//!   state is made anew in it ([`Absence`]).
//! - **A remembered refusal** ([`remember_refusal`]) says that the database
//!   was found damaged or lost, until a recovery takes it away.
//!
//! # The identity
//!
//! A durable database records the identity its creator chose, where a derived
//! one records an epoch it minted ([`meta::STORE_EPOCH`]). It is the same
//! fact, which database this is, so a reader opened through
//! [`crate::open_read_only`] reports it as its epoch.
//!
//! # No fingerprint of the statement list
//!
//! A derived database whose statement list was reworded is rebuilt. Here the
//! same rule would refuse a sound history over a comment, so the format
//! version alone says which shape this is and the schema digest says whether
//! the database still holds it. A client that edits its statements must raise
//! the version and add a [`DurableStep`].

use std::fmt;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::ceremony::Operations;
use crate::database::{self, Database, database_paths};
use crate::error::{self, DbError};
use crate::meta;
use crate::schema::schema_digest;

/// The mode of a durable database's own directory.
const DIRECTORY_MODE: u32 = 0o700;

/// The mode of a durable database's files.
const FILE_MODE: u32 = 0o600;

/// The mode bits that let anyone but the owner in.
const BEYOND_OWNER: u32 = 0o077;

/// What the name of an anchor adds to its database's directory's name.
const ANCHOR: &str = ".anchor";

/// What a client hands the durable open: the shape it writes, and how an
/// older one becomes it.
pub struct DurableSchema {
    /// What a refusal met while running this schema's ceremony names.
    pub operations: Operations,
    /// The format version this build reads and writes, from 1.
    pub version: i64,
    /// The statements that create this version, run in order.
    pub statements: Vec<String>,
    /// How each older version becomes the next. Empty while only the first
    /// version exists.
    pub steps: Vec<DurableStep>,
}

/// The statements that bring format `from` to `from + 1`.
pub struct DurableStep {
    pub from: i64,
    pub statements: Vec<String>,
}

/// An environment that refused, for a cause that can pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnvironmentCause {
    /// Another connection holds the database.
    Busy,
    /// The disk or a quota is full.
    NoSpace,
    /// A mode, an owner or a read-only file system is in the way.
    NotPermitted,
    /// Any other failure to read or write.
    Io,
}

/// How a database is not at its name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Absence {
    /// Its anchor stands and it does not: it was removed.
    Missing,
    /// Neither stands, so what was looked at may not be the place it was put.
    /// Never remembered.
    Unanchored,
    /// It was found missing earlier, whatever stands there now.
    Remembered,
}

/// A cause that stays until a person recovers the database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LastingCause {
    Damaged,
    Lost,
}

impl LastingCause {
    const ALL: [LastingCause; 2] = [LastingCause::Damaged, LastingCause::Lost];

    /// What the name of its record adds to the database's directory's name.
    const fn suffix(self) -> &'static str {
        match self {
            LastingCause::Damaged => ".damaged",
            LastingCause::Lost => ".lost",
        }
    }

    /// What an open refuses with while it is remembered.
    fn refusal(self) -> DurableRefusal {
        match self {
            LastingCause::Damaged => DurableRefusal::Damaged {
                detail: "it was found damaged earlier, and no recovery has found it whole since"
                    .to_owned(),
            },
            LastingCause::Lost => DurableRefusal::Absent(Absence::Remembered),
        }
    }
}

/// Why a durable database was not opened, created or written.
///
/// No detail quotes a stored value, except the identity a database records.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DurableRefusal {
    /// The database is not at its name, or was not when last looked for.
    Absent(Absence),
    /// The database's own contents are wrong.
    Damaged { detail: String },
    /// A later build wrote it.
    Newer { found: i64, supported: i64 },
    /// It is a sound database with another identity than the one asked for.
    WrongIdentity { found: Option<String> },
    /// The environment refused, which says nothing about the database.
    Environment {
        cause: EnvironmentCause,
        detail: String,
    },
}

impl fmt::Display for DurableRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DurableRefusal::Absent(absence) => f.write_str(match absence {
                Absence::Missing => "no database stands at its name",
                Absence::Unanchored => {
                    "no database stands at its name, and nothing beside it shows that one did: \
                     the directory above may have been removed, or be on a volume that is not \
                     mounted"
                }
                Absence::Remembered => {
                    "it was found lost earlier, and no recovery has found it whole since"
                }
            }),
            DurableRefusal::Damaged { detail } => write!(f, "the database is damaged: {detail}"),
            DurableRefusal::Newer { found, supported } => write!(
                f,
                "the database is format {found}, and this build reads up to format {supported}"
            ),
            DurableRefusal::WrongIdentity { found: Some(found) } => {
                write!(
                    f,
                    "the database is `{found}`, which is not the one asked for"
                )
            }
            DurableRefusal::WrongIdentity { found: None } => {
                f.write_str("the database records no identity")
            }
            DurableRefusal::Environment { detail, .. } => f.write_str(detail),
        }
    }
}

impl std::error::Error for DurableRefusal {}

impl DurableRefusal {
    /// The cause to remember this refusal as, or `None` for one that can pass
    /// or that says nothing certain about the database.
    pub fn lasting(&self) -> Option<LastingCause> {
        match self {
            DurableRefusal::Damaged { .. } | DurableRefusal::WrongIdentity { .. } => {
                Some(LastingCause::Damaged)
            }
            DurableRefusal::Absent(Absence::Missing | Absence::Remembered) => {
                Some(LastingCause::Lost)
            }
            DurableRefusal::Absent(Absence::Unanchored)
            | DurableRefusal::Newer { .. }
            | DurableRefusal::Environment { .. } => None,
        }
    }

    /// The refusal for a driver error met while `operation` was running.
    ///
    /// The words are SQLite's own for the result code, which name no file and
    /// no value. An error with no code is a value of a type its column never
    /// holds, so the contents are wrong.
    pub fn of(operation: &'static str, error: &rusqlite::Error) -> Self {
        use rusqlite::ErrorCode;
        let rusqlite::Error::SqliteFailure(failure, _) = error else {
            return DurableRefusal::Damaged {
                detail: format!("{operation} met a value this format never holds"),
            };
        };
        let detail = format!(
            "{operation} failed: {}",
            rusqlite::ffi::code_to_str(failure.extended_code)
        );
        if error::is_damaged(error) {
            return DurableRefusal::Damaged { detail };
        }
        let cause = match failure.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => EnvironmentCause::Busy,
            ErrorCode::DiskFull => EnvironmentCause::NoSpace,
            ErrorCode::PermissionDenied | ErrorCode::ReadOnly => EnvironmentCause::NotPermitted,
            _ => EnvironmentCause::Io,
        };
        DurableRefusal::Environment { cause, detail }
    }

    fn io(operation: &'static str, error: &std::io::Error) -> Self {
        let cause = match error.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
                EnvironmentCause::NotPermitted
            }
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => EnvironmentCause::NoSpace,
            _ => EnvironmentCause::Io,
        };
        DurableRefusal::Environment {
            cause,
            detail: format!("{operation} failed: {error}"),
        }
    }

    /// A refusal the shared connection code reported.
    fn shared(error: DbError) -> Self {
        match error {
            DbError::Damaged { what } => DurableRefusal::Damaged { detail: what },
            DbError::Lifecycle {
                operation, message, ..
            } => DurableRefusal::Environment {
                cause: EnvironmentCause::Io,
                detail: format!("{operation} failed: {message}"),
            },
            DbError::Sql {
                operation,
                condition,
                ..
            } => DurableRefusal::Environment {
                cause: EnvironmentCause::Io,
                detail: format!(
                    "{operation} failed: {}",
                    condition.unwrap_or("the driver refused it")
                ),
            },
        }
    }
}

/// What a sound durable database is to this build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DurableStanding {
    /// The format this build writes.
    Current,
    /// An older format, which [`open_durable`] migrates without loss.
    Older { found: i64 },
}

/// An open durable database.
///
/// Every write goes through [`DurableDatabase::write`], one transaction that
/// is on the disk when it returns.
#[derive(Debug)]
pub struct DurableDatabase {
    database: Database,
    /// The device and inode of the main file the connection was opened on.
    file: (u64, u64),
    /// Those of its write-ahead log, which stands from the first read of a
    /// connection until the last one closes.
    log: Option<(u64, u64)>,
    commits: u64,
}

impl DurableDatabase {
    fn bind(connection: Connection, path: &Path) -> Result<Self, DurableRefusal> {
        let (file, log) = (main_file(path)?, log_file(path)?);
        Ok(DurableDatabase {
            database: Database::adopt(connection, path).map_err(DurableRefusal::shared)?,
            file,
            log,
            commits: 0,
        })
    }

    /// The connection reads run on.
    pub fn connection(&self) -> &Connection {
        self.database.connection()
    }

    /// The database's own handle, for a plan of a statement it runs.
    pub fn database(&self) -> &Database {
        &self.database
    }

    /// The identity the database was created with.
    pub fn identity(&self) -> &str {
        self.database.epoch()
    }

    /// Commits this handle has made, each of which waited for the disk.
    pub fn commits(&self) -> u64 {
        self.commits
    }

    /// Rows this handle has inserted, updated or deleted.
    pub fn rows_changed(&self) -> u64 {
        self.connection().total_changes()
    }

    /// Run `write` in one transaction and commit it to the disk.
    ///
    /// A refusal from `write` rolls the transaction back. **A refused commit
    /// is not proof that nothing was saved**: a disk that failed the last
    /// flush can still hold the transaction, and a later open can find it.
    pub fn write<T, E: From<DurableRefusal>>(
        &mut self,
        operation: &'static str,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let refused = |error| E::from(DurableRefusal::of(operation, &error));
        let transaction =
            Transaction::new_unchecked(self.database.connection(), TransactionBehavior::Immediate)
                .map_err(refused)?;
        let written = write(&transaction)?;
        transaction.commit().map_err(refused)?;
        self.commits += 1;
        Ok(written)
    }

    /// Close the handle with the files as they stand, where an ordinary close
    /// folds the write-ahead log into the database. For a database found
    /// damaged, whose files are evidence.
    pub fn abandon(self) {
        // A refusal here leaves an ordinary close, which loses nothing.
        let _ = leave_log_on_close(self.connection(), true);
    }

    /// Whether the database and the log this handle opened still stand at
    /// their names, open to their owner alone. `false` means that another file
    /// has taken either name or that the log is gone, and the caller drops
    /// this handle and opens again.
    ///
    /// Dropping it is safe. Beside a database that is no longer at its name,
    /// SQLite touches no log. Where only the log is not, commits went to a
    /// file no one else can find, and the close folds that file, which this
    /// handle still holds open, into the database. It does not while another
    /// connection holds the database.
    pub fn stands(&self) -> Result<bool, DurableRefusal> {
        let path = self.database.path();
        if main_file(path)? != self.file || self.log.is_none() || log_file(path)? != self.log {
            return Ok(false);
        }
        demand_private(path)?;
        Ok(true)
    }
}

/// Create the database at `path` with `identity`, and return once it and
/// every directory made for it are on the disk.
///
/// `record` writes the client's own pinned scalars inside the create
/// transaction. Something already standing at the name is refused. A create
/// that fails removes the files and directories this call made, none of which
/// was ever a database anyone was handed.
pub fn create_durable<E: From<DurableRefusal>>(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    record: impl FnOnce(&Connection) -> Result<(), E>,
) -> Result<DurableDatabase, E> {
    let mut made = Made::default();
    match create_in(path, schema, identity, record, &mut made) {
        Ok(database) => Ok(database),
        Err(refusal) => {
            made.remove();
            Err(refusal)
        }
    }
}

fn create_in<E: From<DurableRefusal>>(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    record: impl FnOnce(&Connection) -> Result<(), E>,
    made: &mut Made,
) -> Result<DurableDatabase, E> {
    made.directories(path)?;
    made.file(path)?;
    demand_private(path)?;
    let connection = connect(path)?;
    settle_for_writing(&connection)?;
    let operations = &schema.operations;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| DurableRefusal::of(operations.opening_the_transaction, &error))?;
    for statement in &schema.statements {
        transaction
            .execute_batch(statement)
            .map_err(|error| DurableRefusal::of(operations.creating, &error))?;
    }
    pin_shape(&transaction, schema)?;
    meta::put_meta(&transaction, meta::STORE_EPOCH, identity).map_err(DurableRefusal::shared)?;
    record(&transaction)?;
    transaction
        .commit()
        .map_err(|error| DurableRefusal::of(operations.committing, &error))?;
    made.anchor(path)?;
    made.synchronize(path)?;
    Ok(DurableDatabase::bind(connection, path)?)
}

/// Open the database at `path`, which must be the one `identity` names.
///
/// An older format is migrated in one transaction. Anything else that is not
/// this build's format is refused with the files as they stood.
pub fn open_durable(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableDatabase, DurableRefusal> {
    look(path)?;
    // A refusal must not fold a log that holds content into the database.
    // Where none does, the close removes the empty one this open makes.
    let [_, log, ..] = database_paths(path);
    let holds_content = metadata(&log)?.is_some_and(|log| log.len() > 0);
    let connection = connect(path)?;
    leave_log_on_close(&connection, holds_content)?;
    let standing = {
        let snapshot = connection
            .unchecked_transaction()
            .map_err(|error| DurableRefusal::of(schema.operations.reading, &error))?;
        judge(&snapshot, schema, identity)?
    };
    settle_for_writing(&connection)?;
    if let DurableStanding::Older { .. } = standing {
        migrate(&connection, schema, identity)?;
    }
    leave_log_on_close(&connection, false)?;
    // A copy brought from elsewhere came without one.
    if place_anchor(path)?.is_some() {
        synchronize_directory(parent_of(parent_of(path)?)?)?;
    }
    DurableDatabase::bind(connection, path)
}

/// Judge the database at `path` for [`open_durable`], and change no file.
///
/// The connection is the one [`crate::inspect_at_rest`] reads through. Only
/// what an open reads is read, so damage deeper in the file is not found.
///
/// **A database this cannot read may still open.** A filled log without its
/// shared-memory file is refused here as [`EnvironmentCause::Io`], since only
/// a connection that writes can read it, and an open does.
pub fn inspect_durable_at_rest(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableStanding, DurableRefusal> {
    look(path)?;
    let connection = database::connect_at_rest(path)
        .map_err(DurableRefusal::shared)?
        .ok_or(DurableRefusal::Absent(Absence::Unanchored))?;
    judge(&connection, schema, identity)
}

/// Record that the database at `path` was found damaged or lost, so every
/// later open and inspection refuses it for that cause, whichever process
/// asks and whatever stands at the name by then.
///
/// The record is a file beside the database's directory. Restoring the
/// directory from a backup therefore leaves it standing, and so what was
/// written after the backup is not passed over in silence. Only
/// [`forget_refusal`] takes it away. One that already stands is kept.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Beside the database's own directory; this crate owns the file lifecycle.
pub fn remember_refusal(
    path: &Path,
    cause: LastingCause,
    detail: &str,
) -> Result<(), DurableRefusal> {
    if remembered(path)?.is_some() {
        return Ok(());
    }
    let refused = |error| DurableRefusal::io("recording what the database refused for", &error);
    let mark = beside_directory(path, cause.suffix())?;
    let mut mark_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&mark)
        .map_err(refused)?;
    mark_file.write_all(detail.as_bytes()).map_err(refused)?;
    mark_file.sync_all().map_err(refused)?;
    synchronize_directory(parent_of(&mark)?)
}

/// Take back what [`remember_refusal`] recorded for the database at `path`,
/// once a person has recovered it. Nothing recorded is nothing to do.
#[allow(clippy::disallowed_methods)] // Beside the database's own directory; this crate owns the file lifecycle.
pub fn forget_refusal(path: &Path) -> Result<(), DurableRefusal> {
    for cause in LastingCause::ALL {
        let mark = beside_directory(path, cause.suffix())?;
        match std::fs::remove_file(&mark) {
            Ok(()) => synchronize_directory(parent_of(&mark)?)?,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(DurableRefusal::io(
                    "clearing what the database refused for",
                    &error,
                ));
            }
        }
    }
    Ok(())
}

/// Draw 128 random bits as 32 lowercase hex digits, from SQLite's generator,
/// which the operating system seeds.
#[allow(clippy::disallowed_methods)] // The substrate seam: a connection that names no file.
pub fn mint_an_identity() -> Result<String, DurableRefusal> {
    Connection::open_in_memory()
        .and_then(|connection| {
            connection.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
        })
        .map_err(|error| DurableRefusal::of("drawing a random identity", &error))
}

/// The files and directories one create made, to synchronize or to remove.
#[derive(Default)]
struct Made {
    /// Outermost first.
    directories: Vec<PathBuf>,
    /// The first directory above the database that already stood.
    entered: Option<PathBuf>,
    database: Option<PathBuf>,
    anchor: Option<PathBuf>,
}

impl Made {
    /// Make every missing directory above `path`, for its owner alone.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The database's own directory; this crate owns the file lifecycle.
    fn directories(&mut self, path: &Path) -> Result<(), DurableRefusal> {
        let refused = |error| DurableRefusal::io("creating the database's directory", &error);
        let mut missing = Vec::new();
        for directory in parent_of(path)?.ancestors() {
            match std::fs::symlink_metadata(directory) {
                Ok(_) => {
                    self.entered = Some(directory.to_path_buf());
                    break;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    missing.push(directory.to_path_buf());
                }
                Err(error) => return Err(refused(error)),
            }
        }
        for directory in missing.into_iter().rev() {
            match std::fs::DirBuilder::new()
                .mode(DIRECTORY_MODE)
                .create(&directory)
            {
                Ok(()) => self.directories.push(directory),
                // Another create made the shared parent first.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(refused(error)),
            }
        }
        Ok(())
    }

    /// Make the database's empty file, so SQLite takes its mode for the files
    /// it adds beside it.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The database's own file; this crate owns the file lifecycle.
    fn file(&mut self, path: &Path) -> Result<(), DurableRefusal> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(FILE_MODE)
            .open(path)
            .map_err(|error| DurableRefusal::io("creating the database's file", &error))?;
        self.database = Some(path.to_path_buf());
        Ok(())
    }

    /// Make the anchor, once there is a database for it to speak of.
    fn anchor(&mut self, path: &Path) -> Result<(), DurableRefusal> {
        self.anchor = place_anchor(path)?;
        Ok(())
    }

    /// Synchronize every directory a name was added to, innermost first: from
    /// the database's own up to the first that already stood. One another
    /// create made meanwhile is among them, since that create may not have
    /// synchronized it yet.
    fn synchronize(&self, path: &Path) -> Result<(), DurableRefusal> {
        for directory in parent_of(path)?.ancestors() {
            synchronize_directory(directory)?;
            if self.entered.as_deref() == Some(directory) {
                break;
            }
        }
        Ok(())
    }

    /// Take back what a failed create made. A file that will not go is left:
    /// nothing names it.
    #[allow(clippy::disallowed_methods)] // The database's own directory; this crate owns the file lifecycle.
    fn remove(&self) {
        if let Some(path) = &self.database {
            for file in database_paths(path) {
                let _ = std::fs::remove_file(file);
            }
        }
        if let Some(anchor) = &self.anchor {
            let _ = std::fs::remove_file(anchor);
        }
        for directory in self.directories.iter().rev() {
            let _ = std::fs::remove_dir(directory);
        }
    }
}

/// Take a directory's entries to the disk.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The database's own directory; this crate owns the file lifecycle.
fn synchronize_directory(directory: &Path) -> Result<(), DurableRefusal> {
    std::fs::File::open(directory)
        .and_then(|handle| handle.sync_all())
        .map_err(|error| DurableRefusal::io("synchronizing the database's directory", &error))
}

fn parent_of(path: &Path) -> Result<&Path, DurableRefusal> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: "the database's name has no directory".to_owned(),
        })
}

/// The file beside the directory of the database at `path` that `suffix`
/// names.
fn beside_directory(path: &Path, suffix: &str) -> Result<PathBuf, DurableRefusal> {
    let mut name = parent_of(path)?.as_os_str().to_os_string();
    name.push(suffix);
    Ok(PathBuf::from(name))
}

/// Make the anchor of the database at `path`, and answer its name where none
/// stood. The caller synchronizes the directory it is in.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Beside the database's own directory; this crate owns the file lifecycle.
fn place_anchor(path: &Path) -> Result<Option<PathBuf>, DurableRefusal> {
    let anchor = beside_directory(path, ANCHOR)?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&anchor)
    {
        Ok(_) => Ok(Some(anchor)),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(DurableRefusal::io("making the database's anchor", &error)),
    }
}

/// The cause remembered for the database at `path`, if there is one.
fn remembered(path: &Path) -> Result<Option<LastingCause>, DurableRefusal> {
    for cause in LastingCause::ALL {
        if metadata(&beside_directory(path, cause.suffix())?)?.is_some() {
            return Ok(Some(cause));
        }
    }
    Ok(None)
}

/// How the database at `path`, just found absent, is absent.
///
/// The name is looked at again between two sights of the anchor, so a volume
/// mounted or unmounted meanwhile is not taken for a loss.
fn absence(path: &Path) -> Result<DurableRefusal, DurableRefusal> {
    let anchor = beside_directory(path, ANCHOR)?;
    if metadata(&anchor)?.is_none() {
        return Ok(DurableRefusal::Absent(Absence::Unanchored));
    }
    let came_back = metadata(path)?.is_some();
    if metadata(&anchor)?.is_none() {
        return Ok(DurableRefusal::Absent(Absence::Unanchored));
    }
    if came_back {
        return Ok(DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: "the database's files came back while they were looked for".to_owned(),
        });
    }
    Ok(DurableRefusal::Absent(Absence::Missing))
}

/// What a file's metadata says, without following a link at its name, or
/// `None` where nothing stands there.
#[allow(clippy::disallowed_methods)] // The substrate seam: the stats of its own files.
fn metadata(path: &Path) -> Result<Option<std::fs::Metadata>, DurableRefusal> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(DurableRefusal::io(
            "looking at the database's files",
            &error,
        )),
    }
}

/// The device and inode of the regular file at `path`.
fn main_file(path: &Path) -> Result<(u64, u64), DurableRefusal> {
    let Some(found) = metadata(path)? else {
        return Err(absence(path)?);
    };
    if !found.is_file() {
        return Err(DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: "the database's name holds something that is not a file".to_owned(),
        });
    }
    Ok((found.dev(), found.ino()))
}

/// The device and inode of the write-ahead log beside the database at `path`.
fn log_file(path: &Path) -> Result<Option<(u64, u64)>, DurableRefusal> {
    let [_, log, ..] = database_paths(path);
    Ok(metadata(&log)?.map(|found| (found.dev(), found.ino())))
}

/// Judge the files at `path` before any connection opens them.
///
/// An empty main file is refused here because SQLite would take it for a new
/// database, and would delete a write-ahead log standing beside it.
fn look(path: &Path) -> Result<(), DurableRefusal> {
    if let Some(cause) = remembered(path)? {
        return Err(cause.refusal());
    }
    main_file(path)?;
    demand_private(path)?;
    if metadata(path)?.is_some_and(|found| found.len() == 0) {
        return Err(DurableRefusal::Damaged {
            detail: "its main file is empty".to_owned(),
        });
    }
    look_at_the_header(path)
}

/// Refuse a main file whose header holds what SQLite never writes there: a
/// write or read version (bytes 18 and 19) other than 1 or 2, or a schema
/// format (bytes 44 to 47) above 4. A connection reports the first as a
/// database that cannot be written and the last as an error of no kind, and
/// neither passes. A schema format of 0 is a new database whose log has not
/// been folded in yet.
///
/// The bytes are read through a connection that runs no statement. The system
/// drops every lock this process holds on a file when any descriptor of it
/// closes, so a read beside SQLite would leave a writer here unlocked.
#[allow(clippy::disallowed_methods)] // The substrate seam: a connection that makes no file and takes no lock.
fn look_at_the_header(path: &Path) -> Result<(), DurableRefusal> {
    let header: [u8; 48] = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY.union(OpenFlags::SQLITE_OPEN_NO_MUTEX),
    )
    .and_then(|connection| crate::at_rest_vfs::first_bytes(&connection))
    .map_err(|error| DurableRefusal::of("reading the database's header", &error))?;
    let versions_known = header[18..20]
        .iter()
        .all(|version| matches!(version, 1 | 2));
    let [.., a, b, c, d] = header;
    if versions_known && u32::from_be_bytes([a, b, c, d]) <= 4 {
        return Ok(());
    }
    Err(DurableRefusal::Damaged {
        detail: "its main file's header holds a value no SQLite writes".to_owned(),
    })
}

/// Refuse a database whose directory or files anyone but the owner can open,
/// or that the owner cannot.
fn demand_private(path: &Path) -> Result<(), DurableRefusal> {
    demand_mode(parent_of(path)?, "directory", DIRECTORY_MODE)?;
    let [main, beside @ ..] = database_paths(path);
    demand_mode(&main, "file", FILE_MODE)?;
    beside
        .iter()
        .try_for_each(|file| demand_mode(file, "file", FILE_MODE))
}

fn demand_mode(path: &Path, what: &str, needed: u32) -> Result<(), DurableRefusal> {
    let Some(found) = metadata(path)? else {
        return Ok(());
    };
    let mode = found.mode() & 0o777;
    if mode & BEYOND_OWNER == 0 && mode & needed == needed {
        return Ok(());
    }
    Err(DurableRefusal::Environment {
        cause: EnvironmentCause::NotPermitted,
        detail: format!(
            "its {what} has mode {mode:04o}: the directory needs mode {DIRECTORY_MODE:04o} and \
             each file in it {FILE_MODE:04o}, so only the owner can open them"
        ),
    })
}

/// Open a connection that writes a database already there. Nothing is set
/// and nothing is written yet.
#[allow(clippy::disallowed_methods)] // The substrate seam: this is the one place a SQLite connection is opened.
fn connect(path: &Path) -> Result<Connection, DurableRefusal> {
    const OPENING: &str = "opening the database";
    let refused = |error| DurableRefusal::of(OPENING, &error);
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE.union(OpenFlags::SQLITE_OPEN_NO_MUTEX),
    )
    .map_err(refused)?;
    connection
        .busy_timeout(database::BUSY_TIMEOUT)
        .map_err(refused)?;
    connection.set_prepared_statement_cache_capacity(database::PREPARED_STATEMENT_CACHE);
    // SQLite falls back to reading where it may not write.
    if connection.is_readonly(rusqlite::MAIN_DB).map_err(refused)? {
        return Err(DurableRefusal::Environment {
            cause: EnvironmentCause::NotPermitted,
            detail: "the database can be read and not written".to_owned(),
        });
    }
    #[cfg(feature = "induced-failure")]
    crate::faults::cap_the_pages(&connection).map_err(DurableRefusal::shared)?;
    #[cfg(feature = "induced-failure")]
    crate::faults::trace_if_recording(&connection);
    Ok(connection)
}

/// Whether a closing connection leaves the write-ahead log as it stands,
/// rather than copying it into the database and deleting it.
fn leave_log_on_close(connection: &Connection, leave: bool) -> Result<(), DurableRefusal> {
    connection
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, leave)
        .map(|_| ())
        .map_err(|error| DurableRefusal::of("opening the database", &error))
}

/// Put a connection in the state every write relies on. The flushes are set
/// first, so the change to write-ahead logging is itself synchronized.
fn settle_for_writing(connection: &Connection) -> Result<(), DurableRefusal> {
    const SETTING: &str = "setting up the database connection";
    let refused = |error| DurableRefusal::of(SETTING, &error);
    let set =
        |name: &str, value: &str| connection.pragma_update(None, name, value).map_err(refused);
    set("synchronous", "FULL")?;
    // Both matter on macOS alone, where a sync does not reach the disk.
    set("fullfsync", "ON")?;
    set("checkpoint_fullfsync", "ON")?;
    set("foreign_keys", "ON")?;
    let overwrites: i64 = connection
        .query_row("PRAGMA secure_delete = ON", [], |row| row.get(0))
        .map_err(refused)?;
    let journal: String = connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(refused)?;
    if overwrites != 1 || !journal.eq_ignore_ascii_case("wal") {
        return Err(DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: "the database refused a setting its durability needs".to_owned(),
        });
    }
    Ok(())
}

/// Read what the database says it is, and decide whether it is the one asked
/// for. An open runs this in one snapshot. An inspection cannot open one, so
/// a migration committing between its reads could be reported as damage once;
/// the next inspection reads the migrated database.
///
/// The version is read first: a later format may keep everything else
/// elsewhere, and calling it damaged would be wrong.
fn judge(
    connection: &Connection,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableStanding, DurableRefusal> {
    let reading = schema.operations.reading;
    let refused = |error| DurableRefusal::of(reading, &error);
    let damaged = |detail: &str| DurableRefusal::Damaged {
        detail: detail.to_owned(),
    };
    let tables: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name = 'meta'",
            [],
            |row| row.get(0),
        )
        .map_err(refused)?;
    if tables == 0 {
        return Err(damaged("it holds no `meta` table"));
    }
    let found: i64 = meta::read_meta(connection, meta::STORE_SCHEMA_VERSION)
        .map_err(refused)?
        .ok_or_else(|| damaged("it records no format version"))?;
    if found > schema.version {
        return Err(DurableRefusal::Newer {
            found,
            supported: schema.version,
        });
    }
    let recorded: Option<String> =
        meta::read_meta(connection, meta::STORE_EPOCH).map_err(refused)?;
    if recorded.as_deref() != Some(identity) {
        return Err(DurableRefusal::WrongIdentity { found: recorded });
    }
    let digest: Option<String> =
        meta::read_meta(connection, meta::SCHEMA_DIGEST).map_err(refused)?;
    if digest != Some(schema_digest(connection).map_err(refused)?) {
        return Err(damaged(
            "its tables or indexes are not the ones it was created with",
        ));
    }
    if found == schema.version {
        return Ok(DurableStanding::Current);
    }
    if (found..schema.version).all(|from| schema.steps.iter().any(|step| step.from == from)) {
        return Ok(DurableStanding::Older { found });
    }
    Err(damaged("it records a format version no build wrote"))
}

/// Bring an older database to this build's format, whole or not at all. The
/// verdict is taken again under the write lock, since another process may
/// have migrated it meanwhile.
fn migrate(
    connection: &Connection,
    schema: &DurableSchema,
    identity: &str,
) -> Result<(), DurableRefusal> {
    const MIGRATING: &str = "migrating the database";
    let refused = |error| DurableRefusal::of(MIGRATING, &error);
    let transaction =
        Transaction::new_unchecked(connection, TransactionBehavior::Immediate).map_err(refused)?;
    if let DurableStanding::Older { found } = judge(&transaction, schema, identity)? {
        for from in found..schema.version {
            for step in schema.steps.iter().filter(|step| step.from == from) {
                for statement in &step.statements {
                    transaction.execute_batch(statement).map_err(refused)?;
                }
            }
        }
        pin_shape(&transaction, schema)?;
    }
    transaction.commit().map_err(refused)
}

/// Record the version and the digest of the schema as it now stands.
fn pin_shape(transaction: &Connection, schema: &DurableSchema) -> Result<(), DurableRefusal> {
    let digest = schema_digest(transaction)
        .map_err(|error| DurableRefusal::of(schema.operations.digesting, &error))?;
    meta::put_meta(transaction, meta::STORE_SCHEMA_VERSION, schema.version)
        .and_then(|()| meta::put_meta(transaction, meta::SCHEMA_DIGEST, digest))
        .map_err(DurableRefusal::shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
    }

    /// Each driver code is the cause a person would act on, and only a code
    /// about the file's own contents is damage.
    #[test]
    fn a_driver_error_is_typed_by_what_would_correct_it() {
        use EnvironmentCause::*;
        for (code, expected) in [
            (rusqlite::ffi::SQLITE_BUSY, Busy),
            (rusqlite::ffi::SQLITE_LOCKED, Busy),
            (rusqlite::ffi::SQLITE_FULL, NoSpace),
            (rusqlite::ffi::SQLITE_PERM, NotPermitted),
            (rusqlite::ffi::SQLITE_READONLY, NotPermitted),
            (rusqlite::ffi::SQLITE_IOERR, Io),
            (rusqlite::ffi::SQLITE_CANTOPEN, Io),
        ] {
            let refusal = DurableRefusal::of("writing", &failure(code));
            assert!(
                matches!(refusal, DurableRefusal::Environment { cause, .. } if cause == expected),
                "{code}: {refusal:?}"
            );
        }
        for code in [rusqlite::ffi::SQLITE_CORRUPT, rusqlite::ffi::SQLITE_NOTADB] {
            assert!(matches!(
                DurableRefusal::of("writing", &failure(code)),
                DurableRefusal::Damaged { .. }
            ));
        }
    }

    /// A filesystem refusal is typed the same way.
    #[test]
    fn a_filesystem_error_is_typed_by_what_would_correct_it() {
        for (kind, expected) in [
            (ErrorKind::StorageFull, EnvironmentCause::NoSpace),
            (ErrorKind::QuotaExceeded, EnvironmentCause::NoSpace),
            (ErrorKind::PermissionDenied, EnvironmentCause::NotPermitted),
            (
                ErrorKind::ReadOnlyFilesystem,
                EnvironmentCause::NotPermitted,
            ),
            (ErrorKind::Other, EnvironmentCause::Io),
        ] {
            let refusal = DurableRefusal::io("creating", &std::io::Error::from(kind));
            assert!(
                matches!(refusal, DurableRefusal::Environment { cause, .. } if cause == expected),
                "{kind:?}: {refusal:?}"
            );
        }
    }
}
