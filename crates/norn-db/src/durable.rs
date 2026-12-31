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
//!   connection that writes. Rarely, a copy of part of an index entry, such as
//!   a path, stays in unused space: one that SQLite left behind when it moved
//!   the entry to another page earlier.
//! - **Only the owner can open the files.** A directory or a file others can
//!   open is refused, never repaired.
//!
//! # What stands beside the directory
//!
//! A database has a directory of its own, and five kinds of file beside that
//! directory, which a backup or a loss of the directory leaves standing:
//!
//! - **The anchor**, made with the database, says that one was put here. A
//!   database gone from beside its anchor is missing. One gone together with
//!   its anchor may be sound on a volume that is not mounted, and no look at
//!   the directories above can tell: a mount point stands empty, and other
//!   state is made anew in it ([`Absence`]).
//! - **A remembered refusal** ([`remember_refusal`]) says that the database
//!   was found damaged or lost, and why, until a recovery takes it away or
//!   finds another reason ([`replace_refusal`]).
//! - **The note of a missing log** ([`log_lacks_entries`]) keeps a sign the next
//!   open destroys, until a recovery takes it away too. It refuses nothing.
//! - **A new reason** on its way to take a remembered refusal's place, which
//!   says nothing yet. A process that stopped then leaves it, and the next
//!   replacement, a recovery or a purge takes it away.
//! - **The purge mark** ([`crate::mark_purged`]) says that a person approved
//!   the database's deletion. From then on nothing opens or reads it, and
//!   whoever finds the mark finishes the deletion.
//!
//! # The identity
//!
//! A durable database records the identity its creator chose, where a derived
//! one records an epoch it minted ([`meta::STORE_EPOCH`]). It is the same
//! fact, which database this is, so a reader opened through
//! [`crate::open_read_only`] reports it as its epoch.
//!
//! **The main file and its log can be those of two databases**, put together by
//! a mistake with a backup, and SQLite reads such a pair without a word. So an
//! open and a look ask both whose they are:
//!
//! - *The log* says it by the page that holds the identity, which every commit
//!   that saves something writes again ([`DurableDatabase::write`]). The pair
//!   read together then carries the identity of the log.
//! - *The main file* says it by the same page of its own, read by its bytes
//!   ([`identity_page`]). The pair cannot answer for it: the log's page covers
//!   that one.
//!
//! # No fingerprint of the statement list
//!
//! A derived database whose statement list was reworded is rebuilt. Here the
//! same rule would refuse a sound history over a comment, so the format
//! version alone says which shape this is and the schema digest says whether
//! the database still holds it. A client that edits its statements must raise
//! the version and add a [`DurableStep`].

use std::fmt;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};

use crate::ceremony::Operations;
use crate::database::{self, Database, database_paths};
use crate::error::{self, DbError};
use crate::identity_page;
use crate::log_look;
use crate::meta;
use crate::schema::schema_digest;

/// The mode of a durable database's own directory.
const DIRECTORY_MODE: u32 = 0o700;

/// The mode of a durable database's files.
const FILE_MODE: u32 = 0o600;

/// The mode bits that let anyone but the owner in.
const BEYOND_OWNER: u32 = 0o077;

/// What the name of an anchor adds to its database's directory's name.
pub(crate) const ANCHOR: &str = ".anchor";

/// What the name of the note of a log that lacks entries adds to it.
pub(crate) const LOG_MISSING: &str = ".log-missing";

/// What the name of a refusal's new reason adds to it, until that takes its
/// place ([`replace_refusal`]).
pub(crate) const NEW_REASON: &str = ".new-reason";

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
    /// Its deletion was approved and has begun, whatever is left of it.
    Purged,
}

/// The file of a database that belongs to another one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForeignFile {
    /// The main file, whoever the log is of.
    Main,
    /// The write-ahead log, beside a main file that is the right one.
    Log,
    /// One of them, and which one they do not say.
    Unknown,
}

/// A cause that stays until a person recovers the database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LastingCause {
    Damaged,
    Lost,
}

impl LastingCause {
    pub(crate) const ALL: [LastingCause; 2] = [LastingCause::Damaged, LastingCause::Lost];

    /// What the name of its record adds to the database's directory's name.
    pub(crate) const fn suffix(self) -> &'static str {
        match self {
            LastingCause::Damaged => ".damaged",
            LastingCause::Lost => ".lost",
        }
    }

    /// What an open of the database at `path` refuses with while it is
    /// remembered.
    fn refusal(self, path: &Path) -> DurableRefusal {
        let detail = "it was found damaged earlier, and no recovery has found it whole since";
        match self {
            LastingCause::Damaged => DurableRefusal::Damaged {
                detail: match remembered_reason(path, self) {
                    Some(reason) => format!("{detail}: {reason}"),
                    None => detail.to_owned(),
                },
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
    /// An earlier build wrote it, and what was asked reads this build's format
    /// alone. An open that writes migrates it.
    Older { found: i64, supported: i64 },
    /// It has another identity than the one asked for, or one of its files is
    /// that of a database that has.
    WrongIdentity {
        found: Option<String>,
        file: ForeignFile,
    },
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
                Absence::Purged => "it was purged, and what is left of it is being deleted",
            }),
            DurableRefusal::Damaged { detail } => write!(f, "{DAMAGED}{detail}"),
            DurableRefusal::Newer { found, supported } => write!(
                f,
                "the database is format {found}, and this build reads up to format {supported}"
            ),
            DurableRefusal::Older { found, supported } => write!(
                f,
                "the database is format {found}, and it is read only once it is migrated to \
                 format {supported}"
            ),
            DurableRefusal::WrongIdentity {
                found: Some(found),
                file,
            } => {
                let file = match file {
                    ForeignFile::Main => "its database file belongs",
                    ForeignFile::Log => {
                        "its log, the `-wal` file beside its database file, belongs"
                    }
                    ForeignFile::Unknown => "a file of it belongs",
                };
                write!(f, "{file} to another history, `{found}`")
            }
            DurableRefusal::WrongIdentity { found: None, .. } => {
                f.write_str("the database records no identity")
            }
            DurableRefusal::Environment { detail, .. } => f.write_str(detail),
        }
    }
}

/// What the words of [`DurableRefusal::Damaged`] begin with.
const DAMAGED: &str = "the database is damaged: ";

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
            DurableRefusal::Absent(Absence::Unanchored | Absence::Purged)
            | DurableRefusal::Newer { .. }
            | DurableRefusal::Older { .. }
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
            rusqlite::ffi::code_to_str(failure.extended_code.get())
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

    pub(crate) fn io(operation: &'static str, error: &std::io::Error) -> Self {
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

/// What a check found of a database that is whole ([`check_durable`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DurableCheck {
    pub standing: DurableStanding,
    /// Whether entries committed last may be missing, because the write-ahead
    /// log is gone, cut short or damaged ([`log_lacks_entries`]).
    pub log_missing: bool,
}

/// What a sound durable database is to this build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DurableStanding {
    /// The format this build writes.
    Current,
    /// An older format, which [`open_durable`] migrates without loss.
    Older { found: i64 },
}

const FOLDING: &str = "folding the log into the database";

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
    /// **A commit that saves something says whose it is**, by putting the
    /// identity into the log again, so no log of this database can pass for that
    /// of another. Where another database's files were written over this one's,
    /// it is refused before `write` runs, but only where this handle reads the
    /// identity from the files again. One that still holds that page in its
    /// cache commits: nothing tells it of files changed under it.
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
        let recorded = recorded_identity(&transaction).map_err(refused)?;
        if recorded.as_deref() != Some(self.identity()) {
            return Err(E::from(DurableRefusal::WrongIdentity {
                found: recorded,
                file: ForeignFile::Unknown,
            }));
        }
        let before = transaction.total_changes();
        let written = write(&transaction)?;
        if transaction.total_changes() != before {
            put_the_identity(&transaction, self.identity()).map_err(refused)?;
        }
        transaction.commit().map_err(refused)?;
        self.commits += 1;
        Ok(written)
    }

    /// Leave the write-ahead log to [`DurableDatabase::fold_log`] and
    /// [`DurableDatabase::empty_log`], where a commit of this handle would
    /// fold a long one in and make whoever waits for the commit wait for that.
    pub fn fold_only_when_asked(&self) -> Result<(), DurableRefusal> {
        self.connection()
            .pragma_update(None, "wal_autocheckpoint", 0)
            .map_err(|error| DurableRefusal::of("setting up the database connection", &error))
    }

    /// Fold what the write-ahead log holds into the database, as far as its
    /// readers allow. No writer waits for it.
    pub fn fold_log(&self) -> Result<(), DurableRefusal> {
        self.checkpoint("PASSIVE").map(|_| ())
    }

    /// Fold the log in and empty it where no one else is using either, and
    /// answer whether that was done. It waits for nobody, and a writer that
    /// comes meanwhile waits for it, so it comes after a
    /// [`DurableDatabase::fold_log`] has left it little to do.
    pub fn empty_log(&self) -> Result<bool, DurableRefusal> {
        let patience = |wait| {
            self.connection()
                .busy_timeout(wait)
                .map_err(|error| DurableRefusal::of(FOLDING, &error))
        };
        patience(Duration::ZERO)?;
        let emptied = self.checkpoint("TRUNCATE");
        patience(database::BUSY_TIMEOUT)?;
        emptied
    }

    fn checkpoint(&self, how: &str) -> Result<bool, DurableRefusal> {
        self.connection()
            .query_row(&format!("PRAGMA wal_checkpoint({how})"), [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|busy| busy == 0)
            .map_err(|error| DurableRefusal::of(FOLDING, &error))
    }

    /// Close the handle with the files as they stand, where an ordinary close
    /// folds the write-ahead log into the database. For a database found
    /// damaged, whose files are evidence.
    ///
    /// **A log that is no longer at its name is folded in all the same**: this
    /// handle alone still holds it, and what was committed to it goes with the
    /// handle.
    pub fn abandon(self) {
        let gone = matches!(log_file(self.database.path()), Ok(log) if log != self.log);
        if !gone {
            // A refusal here leaves an ordinary close, which loses nothing.
            let _ = leave_log_on_close(self.connection(), true);
        }
    }

    /// Whether the database and the log this handle opened still stand at
    /// their names, open to their owner alone, and are not being purged. `false` means that another file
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
        refuse_the_purged(path)?;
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

/// Open the database at `path`, which must be the one `identity` names. No
/// other connection of this process may hold it ([`log_lacks_entries`]).
///
/// An older format is migrated in one transaction. Anything else that is not
/// this build's format is refused with the files as they stood.
pub fn open_durable(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableDatabase, DurableRefusal> {
    refuse_the_remembered(path)?;
    open_past_the_refusal(path, schema, identity)
}

/// [`open_durable`], beside another connection of this process that holds the
/// database. Whether its log has lost entries is not looked for: whoever
/// opened it first has done that.
pub fn open_durable_beside(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableDatabase, DurableRefusal> {
    refuse_the_remembered(path)?;
    let found = look(path, identity)?;
    let blamed = whom_to_blame(path, identity, found)?;
    open_what_stands(path, schema, identity, blamed)
}

/// Open the database at `path` as [`open_durable`] does, whatever is
/// remembered against it. For the recovery that is to take the refusal back,
/// once [`check_durable`] has found the database whole.
pub fn open_past_the_refusal(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableDatabase, DurableRefusal> {
    let found = look(path, identity)?;
    let blamed = whom_to_blame(path, identity, found)?;
    if log_lacks_entries(path)? {
        // Another database's log has lost this one nothing, so whose it is
        // comes first. A look that this cannot take leaves that to the open.
        match connect_and_judge(path, schema, identity, Use::ByNobody) {
            Err(refusal) if refusal.lasting().is_some() => return Err(refusal),
            _ => {}
        }
        // Opening begins the log anew, and destroys the sign with it.
        place_beside(path, LOG_MISSING, "")?;
        synchronize_directory(parent_of(parent_of(path)?)?)?;
    }
    open_what_stands(path, schema, identity, blamed)
}

/// Open the database at `path`, which has been looked at. `blamed` is the file
/// that is another database's where the two together are.
fn open_what_stands(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    blamed: ForeignFile,
) -> Result<DurableDatabase, DurableRefusal> {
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
        judge(&snapshot, schema, identity, blamed)?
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
    refuse_the_remembered(path)?;
    inspect_past_the_refusal(path, schema, identity)
}

/// Judge the database at `path` as [`inspect_durable_at_rest`] does, whatever
/// is remembered against it: what stands there now.
pub fn inspect_past_the_refusal(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableStanding, DurableRefusal> {
    connect_and_judge(path, schema, identity, Use::ByAWriter).map(|looked| looked.standing)
}

/// Whether a look reads the main file at `path` alone, since its log holds
/// nothing yet and a look that writes nothing would wait for the writer.
fn reads_alone(path: &Path) -> Result<bool, DurableRefusal> {
    let [_, log, ..] = database_paths(path);
    log_look::holds_no_frame(&log).map_err(at_the_log)
}

/// Whose the main file is, by its own bytes.
enum MainFile {
    /// The one asked for.
    Own,
    /// Nobody's yet: its log was never folded in.
    Empty,
    /// It does not say. A checkpoint may be running, and one that a power cut
    /// ended leaves a page torn that the log still holds.
    Unclear,
}

/// Read the main file at `path` by itself, with no lock taken, and refuse it
/// where it is another database's. The start of the file comes with the answer.
///
/// **Only another identity on a page that is whole is held against it**
/// ([`identity_page`]), and then whatever the rest of the file is.
///
/// The bytes are read through a connection that runs no statement. The system
/// drops every lock this process holds on a file when any descriptor of it
/// closes, so a read beside SQLite would leave a writer here unlocked.
#[allow(clippy::disallowed_methods)] // The substrate seam: a connection that makes no file and takes no lock.
fn read_the_main_file(
    path: &Path,
    identity: &str,
) -> Result<(MainFile, [u8; identity_page::HEADER]), DurableRefusal> {
    let refused = |error| DurableRefusal::of("reading the database's header", &error);
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY.union(OpenFlags::SQLITE_OPEN_NO_MUTEX),
    )
    .map_err(refused)?;
    let mut header = [0; identity_page::HEADER];
    crate::at_rest_vfs::read_at(&connection, &mut header, 0).map_err(refused)?;
    reached("main file opened");
    for (size, reserved) in identity_page::sizes(&header) {
        let mut page = vec![0; size];
        crate::at_rest_vfs::read_at(&connection, &mut page, size).map_err(refused)?;
        match identity_page::identity_on(&page, reserved) {
            Some(found) if found.identity == identity => return Ok((MainFile::Own, header)),
            Some(found) if found.untorn => {
                return Err(DurableRefusal::WrongIdentity {
                    found: Some(found.identity),
                    file: ForeignFile::Main,
                });
            }
            _ => {}
        }
    }
    let found = match identity_page::holds_no_table(&header) {
        true => MainFile::Empty,
        false => MainFile::Unclear,
    };
    Ok((found, header))
}

/// Whether the main file at `path`, just `found` so, says that it is the one
/// asked for.
///
/// The file is read beside whoever writes to it, so one that is unclear is
/// looked at again, and is busy while it goes on changing. One that stays so is
/// left to the pair, which is read under SQLite's own locks.
///
/// **One that holds nothing yet needs a log that holds every page**, as the log
/// it was created with does. A log is begun again only once all of it is
/// folded in. So a main file that is still empty after its log was seen to
/// lack a page is not the one that log belongs to, whoever writes meanwhile.
fn names_itself(path: &Path, identity: &str, mut found: MainFile) -> Result<bool, DurableRefusal> {
    let [_, log, ..] = database_paths(path);
    let (mut lacking, mut seen) = (false, None);
    for _ in 0..STAMPS {
        match found {
            MainFile::Own => return Ok(true),
            MainFile::Empty if lacking => {
                return Err(DurableRefusal::Damaged {
                    detail: "its database file holds nothing, and its log lacks what was saved \
                             earlier"
                        .to_owned(),
                });
            }
            MainFile::Empty | MainFile::Unclear => {}
        }
        reached("main file found without an identity");
        if log_look::holds_every_page(&log).map_err(at_the_log)? {
            return Ok(false);
        }
        lacking = true;
        if let MainFile::Unclear = found {
            let stands = Some(settled(|| stamp_of_main(path))?);
            if seen == stands {
                return Ok(false);
            }
            seen = stands;
        }
        (found, _) = read_the_main_file(path, identity)?;
    }
    Err(still_written())
}

/// Which file is another database's where the main file at `path`, just `found`
/// so, and its log are read together and are.
fn whom_to_blame(
    path: &Path,
    identity: &str,
    found: MainFile,
) -> Result<ForeignFile, DurableRefusal> {
    let [_, log, ..] = database_paths(path);
    // With nothing in the log, the main file is all there is to read.
    if metadata(&log)?.is_none_or(|log| log.len() == 0) || reads_alone(path)? {
        return Ok(ForeignFile::Main);
    }
    Ok(match names_itself(path, identity, found)? {
        true => ForeignFile::Log,
        false => ForeignFile::Unknown,
    })
}

/// Take back a lasting refusal met in the main file at `path` where the file
/// has changed since it was `seen`: one read with no lock can have changed under
/// the reader. Damage that is there is met again by the next look.
fn demand_unchanged<T>(
    path: &Path,
    seen: &Stamps,
    answer: Result<T, DurableRefusal>,
) -> Result<T, DurableRefusal> {
    match &answer {
        Err(met) if met.lasting().is_some() && stamp_of_main(path)? != *seen => {
            Err(still_written())
        }
        _ => answer,
    }
}

/// What the main file at `path` is told by, before a look reads it.
///
/// Where the look will take no lock, because nothing is in the log to be read,
/// the last change is let grow old first, so any later one is told. **Beside a
/// writer it is not waited for**: a look there takes a lock, unless that writer
/// closes before the look opens the files. A second writer that then changes
/// the file within one tick of the change seen here is not told.
fn seen_before(path: &Path, alone: bool) -> Result<Stamps, DurableRefusal> {
    let seen = match alone || metadata(&shared_memory(path))?.is_none() {
        true => settled(|| stamp_of_main(path)),
        false => stamp_of_main(path),
    };
    reached("main file seen");
    seen
}

fn stamp_of_main(path: &Path) -> Result<Stamps, DurableRefusal> {
    let found = metadata(path)?;
    Ok(found
        .map(|found| (path.to_path_buf(), stamp_of(&found)))
        .into_iter()
        .collect())
}

/// Refuse what was read from the main file alone where a writer has begun the
/// log since: it may have changed that file under the reader.
fn demand_still_alone(path: &Path, alone: bool) -> Result<(), DurableRefusal> {
    if !alone || reads_alone(path)? {
        return Ok(());
    }
    Err(DurableRefusal::Environment {
        cause: EnvironmentCause::Busy,
        detail: "the database was written to while it was read".to_owned(),
    })
}

/// Who may open a database to write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Use {
    ByAWriter,
    ByNobody,
}

/// Judge the database at `path`, and keep the connection that read it.
fn connect_and_judge(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    used: Use,
) -> Result<Looked, DurableRefusal> {
    let found = look(path, identity)?;
    let blamed = whom_to_blame(path, identity, found)?;
    let alone = reads_alone(path)?;
    let seen = seen_before(path, alone)?;
    // The one place that decides which look reads a log without its index: only
    // that of a database no one else opens. A live one is left to its next open.
    let connection = if used == Use::ByNobody && !alone && log_stands_without_its_index(path)? {
        refuse_a_journal(path)?;
        connect_alone(path)?
    } else {
        let at_rest = match alone {
            true => database::connect_without_the_log(path),
            false => database::connect_at_rest(path),
        };
        at_rest
            .map_err(DurableRefusal::shared)?
            .ok_or(DurableRefusal::Absent(Absence::Unanchored))?
    };
    reached("pair opened");
    let standing = judge(&connection, schema, identity, blamed);
    demand_still_alone(path, alone)?;
    Ok(Looked {
        standing: demand_unchanged(path, &seen, standing)?,
        connection,
        alone,
        seen,
    })
}

/// A database that was judged at rest.
struct Looked {
    standing: DurableStanding,
    /// The connection that read it.
    connection: Connection,
    /// Whether that reads the main file past a log that holds nothing.
    alone: bool,
    /// How the main file stood before.
    seen: Stamps,
}

/// Which formats a read at rest takes. Every other is refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Formats {
    /// This build's own. An older one is refused as [`DurableRefusal::Older`],
    /// since only an open that writes migrates it.
    Current,
    /// Also every older one that an open would migrate, as it stands. The read
    /// asks for nothing that a later format added.
    Known,
}

/// Read the database at `path` as [`inspect_durable_at_rest`] judges it, and
/// change no file.
///
/// **What `read` found is answered only while the database still stands.** A
/// purge does not wait for a reader, whose open files outlive their names, so
/// the purge mark is looked for again once `read` is done.
///
/// Each statement of `read` sees the database as it is then. One that must
/// not see a change part-way asks for everything in one statement.
pub fn read_durable_at_rest<T>(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    formats: Formats,
    read: impl FnOnce(&Connection) -> Result<T, DurableRefusal>,
) -> Result<T, DurableRefusal> {
    refuse_the_remembered(path)?;
    read_in(path, schema, identity, (Use::ByAWriter, formats), read)
}

/// Judge a database that no writer keeps open, as [`inspect_durable_at_rest`]
/// does, and read a filled log without its shared-memory file as
/// [`read_durable_unused`] does.
pub fn inspect_durable_unused(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
) -> Result<DurableStanding, DurableRefusal> {
    refuse_the_remembered(path)?;
    let looked = connect_and_judge(path, schema, identity, Use::ByNobody)?;
    refuse_the_purged(path)?;
    Ok(looked.standing)
}

/// Read a database that no writer keeps open, as [`read_durable_at_rest`]
/// does. The caller keeps the opens that do write, which migrate it or delete
/// from it, apart from this.
///
/// **A filled log without its shared-memory file is read too**: no open that
/// writes need come, which would make that file. `found_whole` says
/// that [`check_durable`] has read all of it, so nothing remembered against it
/// counts.
pub fn read_durable_unused<T>(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    found_whole: bool,
    formats: Formats,
    read: impl FnOnce(&Connection) -> Result<T, DurableRefusal>,
) -> Result<T, DurableRefusal> {
    match found_whole {
        true => refuse_the_purged(path)?,
        false => refuse_the_remembered(path)?,
    }
    read_in(path, schema, identity, (Use::ByNobody, formats), read)
}

fn read_in<T>(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    (used, formats): (Use, Formats),
    read: impl FnOnce(&Connection) -> Result<T, DurableRefusal>,
) -> Result<T, DurableRefusal> {
    let looked = connect_and_judge(path, schema, identity, used)?;
    if let (DurableStanding::Older { found }, Formats::Current) = (looked.standing, formats) {
        return Err(DurableRefusal::Older {
            found,
            supported: schema.version,
        });
    }
    let answer = read(&looked.connection);
    refuse_the_purged(path)?;
    // One purged to the end meanwhile has no mark left either.
    main_file(path)?;
    demand_still_alone(path, looked.alone)?;
    demand_unchanged(path, &looked.seen, answer)
}

/// Check the whole database at `path`, whatever is remembered against it, and
/// change none of its files: what a recovery relies on before it opens the
/// database to write.
///
/// Every page, index and reference is read, and then `rules` reads what the
/// client's own readers rely on. They are told how the database stands, since
/// an older format, which a migration keeps every row of, can lack what a newer
/// one added.
///
/// `held` says that this process holds an open handle whose files stand at
/// their names ([`DurableDatabase::stands`]). It reads the log by the index it
/// holds, so a log cut under it is damage here. Without one, no connection of
/// this process may hold the database ([`log_lacks_entries`]).
pub fn check_durable(
    path: &Path,
    schema: &DurableSchema,
    identity: &str,
    held: bool,
    rules: impl FnOnce(&Connection, DurableStanding) -> Result<(), DurableRefusal>,
) -> Result<DurableCheck, DurableRefusal> {
    let found = look(path, identity)?;
    let [_, log, ..] = database_paths(path);
    refuse_a_journal(path)?;
    let blamed = whom_to_blame(path, identity, found)?;
    let log_missing = match held {
        true => log_is_missing(path)?,
        false => log_lacks_entries(path)?,
    };
    let log_len = metadata(&log)?.map(|log| log.len());
    let shared = metadata(&shared_memory(path))?.is_some();
    // An open reads nothing from a log without a frame, either. A handle that
    // holds the log reads it by its index.
    let unread =
        log_len.is_none() || !held && log_look::holds_no_frame(&log).map_err(at_the_log)?;
    let seen = seen_before(path, unread)?;
    let connection = if log_stands_without_its_index(path)? {
        connect_alone(path)?
    } else {
        let at_rest = if unread && shared {
            database::connect_without_the_log(path)
        } else {
            database::connect_at_rest_to_check(path)
        };
        at_rest
            .map_err(DurableRefusal::shared)?
            .ok_or(DurableRefusal::Absent(Absence::Unanchored))?
    };
    reached("pair opened");
    let standing = match judge(&connection, schema, identity, blamed) {
        // A log cut under its handle ends before what the index counts. One read
        // of it reports that as a failure to read, and the whole reading below
        // as the damage it is.
        Err(failed) if held && is_a_failure_to_read(&failed) => {
            demand_whole(&connection).and(Err(failed))
        }
        judged => judged,
    };
    let standing = standing.and_then(|standing| {
        demand_whole(&connection)?;
        rules(&connection, standing)?;
        Ok(standing)
    });
    Ok(DurableCheck {
        standing: demand_unchanged(path, &seen, standing)?,
        log_missing,
    })
}

/// Refuse a database with a rollback journal, which a connection that writes
/// would undo a change with.
fn refuse_a_journal(path: &Path) -> Result<(), DurableRefusal> {
    let [_, _, _, journal] = database_paths(path);
    match metadata(&journal)?.is_some_and(|journal| journal.len() > 0) {
        true => Err(DurableRefusal::Damaged {
            detail: "a rollback journal stands beside it, which it never has".to_owned(),
        }),
        false => Ok(()),
    }
}

/// Whether the log holds something and its index, the shared-memory file, is
/// not there, as in a backup made without it.
fn log_stands_without_its_index(path: &Path) -> Result<bool, DurableRefusal> {
    let [_, log, shared, _] = database_paths(path);
    Ok(metadata(&log)?.is_some_and(|log| log.len() > 0) && metadata(&shared)?.is_none())
}

fn is_a_failure_to_read(refusal: &DurableRefusal) -> bool {
    let cause = EnvironmentCause::Io;
    matches!(refusal, DurableRefusal::Environment { cause: found, .. } if *found == cause)
}

/// Refuse a database with a page, an index or a reference that does not hold.
fn demand_whole(connection: &Connection) -> Result<(), DurableRefusal> {
    const CHECKING: &str = "checking the database";
    let refused = |error| DurableRefusal::of(CHECKING, &error);
    let found: String = connection
        .query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))
        .map_err(refused)?;
    if found != "ok" {
        // SQLite names tables, indexes and row numbers here, and no value. It
        // begins with a line of its own, and a refusal is one line.
        return Err(DurableRefusal::Damaged {
            detail: found.replace('\n', " "),
        });
    }
    let unreferenced = connection
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut statement| statement.exists([]))
        .map_err(refused)?;
    if unreferenced {
        return Err(DurableRefusal::Damaged {
            detail: "a row refers to one that is not there".to_owned(),
        });
    }
    Ok(())
}

/// Whether the write-ahead log of the database at `path` is gone while its
/// shared-memory file remains, or was when an open found it so.
///
/// SQLite's own close removes the shared-memory file first, and an open makes
/// the log first, so neither leaves this pair. Whatever took the log took the
/// entries that were committed to it and not yet folded into the database.
/// With both files gone, nothing can tell. The next open makes both anew, so
/// it leaves a note beside the directory, which [`forget_refusal`] takes away.
pub fn log_is_missing(path: &Path) -> Result<bool, DurableRefusal> {
    if metadata(&beside_directory(path, LOG_MISSING)?)?.is_some() {
        return Ok(true);
    }
    let [main, log, ..] = database_paths(path);
    Ok(metadata(&main)?.is_some()
        && metadata(&shared_memory(path))?.is_some()
        && metadata(&log)?.is_none())
}

/// Whether the database at `path` may lack entries committed last, or did when
/// an open found it so: its log is gone ([`log_is_missing`]), cut short, or
/// damaged ahead of a committed entry. An open and a check read such a log up
/// to where it ends and pass over the rest.
///
/// **No other connection of this process may hold the database**: the look
/// opens its shared-memory file, and closing any descriptor of a file drops
/// every lock the process holds on it.
pub fn log_lacks_entries(path: &Path) -> Result<bool, DurableRefusal> {
    let [_, log, shared, _] = database_paths(path);
    Ok(log_is_missing(path)? || log_look::lacks_entries(&log, &shared).map_err(at_the_log)?)
}

/// The longest a file system takes to tell two changes of a file apart: a
/// kernel stamps a change with the time of its last clock tick.
const TICK: Duration = Duration::from_millis(20);

/// How often a stamp is taken again while a file goes on changing.
const STAMPS: u32 = 5;

/// What tells one state of the files in the directory of the database at
/// `path` from another without reading them: a file written, replaced, added
/// or taken away changes it. A directory that is not there has none.
///
/// **A change that follows at once is told too.** Two changes inside one tick
/// of the clock carry the same time, so a stamp is answered only once the last
/// change is a tick old. Files that go on changing are refused as busy.
pub fn stamp_of_the_files(path: &Path) -> Result<Stamps, DurableRefusal> {
    settled(|| stamps(path))
}

/// What tells one state of some files from another.
type Stamps = Vec<(PathBuf, [i64; 5])>;

/// What `stamps` answers once the last change it tells of is a tick old.
fn settled(stamps: impl Fn() -> Result<Stamps, DurableRefusal>) -> Result<Stamps, DurableRefusal> {
    for _ in 0..STAMPS {
        let stamps = stamps()?;
        let now = SystemTime::now();
        // A time to come is of a clock set back since, and no tick of now.
        let just_changed = |[.., seconds, nanoseconds]: &[i64; 5]| {
            let since = u64::try_from(*seconds)
                .ok()
                .zip(u32::try_from(*nanoseconds).ok());
            since
                .map(|(seconds, nanoseconds)| UNIX_EPOCH + Duration::new(seconds, nanoseconds))
                .and_then(|changed| now.duration_since(changed).ok())
                .is_some_and(|age| age < TICK)
        };
        if !stamps.iter().any(|(_, stamp)| just_changed(stamp)) {
            return Ok(stamps);
        }
        std::thread::sleep(TICK);
    }
    Err(still_written())
}

fn still_written() -> DurableRefusal {
    DurableRefusal::Environment {
        cause: EnvironmentCause::Busy,
        detail: "the database's files are being written".to_owned(),
    }
}

#[allow(clippy::disallowed_methods)] // The database's own directory; this crate owns the file lifecycle.
fn stamps(path: &Path) -> Result<Stamps, DurableRefusal> {
    let refused = |error| DurableRefusal::io("looking at the database's files", &error);
    let entries = match std::fs::read_dir(parent_of(path)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(refused(error)),
    };
    let mut stamps = Vec::new();
    for entry in entries {
        let file = entry.map_err(refused)?.path();
        if let Some(found) = metadata(&file)? {
            stamps.push((file, stamp_of(&found)));
        }
    }
    stamps.sort();
    Ok(stamps)
}

/// The inode's own time moves with every write, and no call sets it.
fn stamp_of(found: &std::fs::Metadata) -> [i64; 5] {
    let [inode, length] = [found.ino(), found.len()].map(|n| n as i64);
    let changed = [found.mtime_nsec(), found.ctime(), found.ctime_nsec()];
    let [set, seconds, nanoseconds] = changed;
    [inode, length, set, seconds, nanoseconds]
}

fn at_the_log(error: std::io::Error) -> DurableRefusal {
    DurableRefusal::io("reading the database's log", &error)
}

fn shared_memory(path: &Path) -> PathBuf {
    let [_, _, shared, _] = database_paths(path);
    shared
}

/// Read a database and its log where no shared-memory file stands, and make
/// none: a connection that holds the database alone keeps the log's index in
/// its own memory. It writes nothing and leaves the log as it stands.
fn connect_alone(path: &Path) -> Result<Connection, DurableRefusal> {
    let refused = |error| DurableRefusal::of("checking the database", &error);
    let connection = connect(path)?;
    leave_log_on_close(&connection, true)?;
    let mode: String = connection
        .query_row("PRAGMA locking_mode = EXCLUSIVE", [], |row| row.get(0))
        .map_err(refused)?;
    debug_assert_eq!(mode, "exclusive");
    connection
        .pragma_update(None, "query_only", true)
        .map_err(refused)?;
    Ok(connection)
}

/// The cause remembered for the database at `path`, if there is one.
pub fn remembered_refusal(path: &Path) -> Result<Option<LastingCause>, DurableRefusal> {
    for cause in LastingCause::ALL {
        if metadata(&beside_directory(path, cause.suffix())?)?.is_some() {
            return Ok(Some(cause));
        }
    }
    Ok(None)
}

/// The longest reason that is repeated.
const REASON: u64 = 4096;

/// Why the database at `path` was found damaged or lost, as it was written down
/// then, or `None` where nothing can be read of it.
fn remembered_reason(path: &Path, cause: LastingCause) -> Option<String> {
    // A refusal is one line.
    let text = written_down(path, cause)?.replace(char::is_control, " ");
    let reason = text.trim();
    let reason = reason.strip_prefix(DAMAGED).unwrap_or(reason);
    (!reason.is_empty()).then(|| reason.to_owned())
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Beside the database's own directory; this crate owns the file lifecycle.
fn written_down(path: &Path, cause: LastingCause) -> Option<String> {
    let mut text = Vec::new();
    let file = std::fs::File::open(beside_directory(path, cause.suffix()).ok()?).ok()?;
    file.take(REASON).read_to_end(&mut text).ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// Refuse what stands beside the directory against the database, its purge
/// before anything that was found earlier.
fn refuse_the_remembered(path: &Path) -> Result<(), DurableRefusal> {
    refuse_the_purged(path)?;
    match remembered_refusal(path)? {
        Some(cause) => Err(cause.refusal(path)),
        None => Ok(()),
    }
}

fn refuse_the_purged(path: &Path) -> Result<(), DurableRefusal> {
    match crate::is_purged(path)? {
        true => Err(DurableRefusal::Absent(Absence::Purged)),
        false => Ok(()),
    }
}

/// Record that the database at `path` was found damaged or lost, so every
/// later open and inspection refuses it for that cause, whichever process
/// asks and whatever stands at the name by then.
///
/// The record is a file beside the database's directory. Restoring the
/// directory from a backup therefore leaves it standing, and so what was
/// written after the backup is not passed over in silence. Only
/// [`forget_refusal`] takes it away. One that already stands is kept.
pub fn remember_refusal(
    path: &Path,
    cause: LastingCause,
    detail: &str,
) -> Result<(), DurableRefusal> {
    if remembered_refusal(path)?.is_some() {
        return Ok(());
    }
    place_beside(path, cause.suffix(), detail)?;
    synchronize_directory(parent_of(parent_of(path)?)?)
}

/// Record that the database at `path` was just read whole and found damaged or
/// lost, in place of whatever was recorded before: what a person did since can
/// have ended the first cause and brought this one.
///
/// **One of the two refuses at every moment.** The new one is written down under
/// a name that says nothing and then takes its own in one step, and an earlier
/// one of the other cause goes after that. Where any of it fails, or the process
/// stops, the earlier refusal or the new one stands.
#[allow(clippy::disallowed_methods)] // Beside the database's own directory; this crate owns the file lifecycle.
pub fn replace_refusal(
    path: &Path,
    cause: LastingCause,
    detail: &str,
) -> Result<(), DurableRefusal> {
    let refused = |error| DurableRefusal::io("saving why the database is refused", &error);
    let gone = |result: std::io::Result<()>| match result {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(refused(error)),
        _ => Ok(()),
    };
    let above = parent_of(parent_of(path)?)?;
    if written_down(path, cause).as_deref() != Some(detail) {
        let new = beside_directory(path, NEW_REASON)?;
        // One that a stopped process left.
        gone(std::fs::remove_file(&new))?;
        if let Err(refusal) = place_beside(path, NEW_REASON, detail) {
            let _ = std::fs::remove_file(&new);
            return Err(refusal);
        }
        reached("reason written");
        std::fs::rename(&new, beside_directory(path, cause.suffix())?).map_err(refused)?;
        synchronize_directory(above)?;
        reached("reason replaced");
    }
    for other in LastingCause::ALL
        .into_iter()
        .filter(|other| *other != cause)
    {
        let earlier = beside_directory(path, other.suffix())?;
        if metadata(&earlier)?.is_some() {
            gone(std::fs::remove_file(&earlier))?;
            synchronize_directory(above)?;
        }
    }
    Ok(())
}

/// Take back what [`remember_refusal`] recorded for the database at `path`,
/// and the note of a missing log, once a person has recovered it. Nothing
/// recorded is nothing to do.
#[allow(clippy::disallowed_methods)] // Beside the database's own directory; this crate owns the file lifecycle.
pub fn forget_refusal(path: &Path) -> Result<(), DurableRefusal> {
    let refusals = LastingCause::ALL.map(LastingCause::suffix);
    // The refusal goes last, so a stop between the two leaves it standing.
    for suffix in [LOG_MISSING, NEW_REASON].into_iter().chain(refusals) {
        let mark = beside_directory(path, suffix)?;
        match std::fs::remove_file(&mark) {
            // It is gone for every process by now, so this is no failure even
            // where the disk does not confirm it. A power cut can then bring
            // it back, and it refuses until it is cleared again.
            Ok(()) => drop(synchronize_directory(parent_of(&mark)?)),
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
pub(crate) fn synchronize_directory(directory: &Path) -> Result<(), DurableRefusal> {
    std::fs::File::open(directory)
        .and_then(|handle| handle.sync_all())
        .map_err(|error| DurableRefusal::io("synchronizing the database's directory", &error))
}

pub(crate) fn parent_of(path: &Path) -> Result<&Path, DurableRefusal> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| DurableRefusal::Environment {
            cause: EnvironmentCause::Io,
            detail: "the database's name has no directory".to_owned(),
        })
}

/// The file beside the directory of the database at `path` that `suffix`
/// names.
pub(crate) fn beside_directory(path: &Path, suffix: &str) -> Result<PathBuf, DurableRefusal> {
    let mut name = parent_of(path)?.as_os_str().to_os_string();
    name.push(suffix);
    Ok(PathBuf::from(name))
}

/// Make the anchor of the database at `path`, and answer its name where none
/// stood. The caller synchronizes the directory it is in.
fn place_anchor(path: &Path) -> Result<Option<PathBuf>, DurableRefusal> {
    place_beside(path, ANCHOR, "")
}

/// Put a file holding `text` beside the directory of the database at `path`,
/// and answer its name where none stood. One that stands is kept. The caller
/// synchronizes the directory it is in.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Beside the database's own directory; this crate owns the file lifecycle.
pub(crate) fn place_beside(
    path: &Path,
    suffix: &str,
    text: &str,
) -> Result<Option<PathBuf>, DurableRefusal> {
    let refused = |error| DurableRefusal::io("making a file beside the database", &error);
    let file = beside_directory(path, suffix)?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&file)
    {
        Ok(mut placed) => {
            if !text.is_empty() {
                placed.write_all(text.as_bytes()).map_err(refused)?;
                placed.sync_all().map_err(refused)?;
            }
            Ok(Some(file))
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(refused(error)),
    }
}

/// Hand `each` the name, the length and the content of every file in the
/// directory of the database at `path`, by name. A directory that is not
/// there holds none. Something that is no file is handed over with neither.
///
/// **Not beside a connection of this process to the same database.** Closing
/// any descriptor of a file drops every lock the process holds on it.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The database's own directory; this crate owns the file lifecycle.
pub fn read_each_file(
    path: &Path,
    mut each: impl FnMut(&std::ffi::OsStr, u64, &mut dyn std::io::Read) -> std::io::Result<()>,
) -> Result<(), DurableRefusal> {
    let refused = |error| DurableRefusal::io("reading the database's files", &error);
    let entries = match std::fs::read_dir(parent_of(path)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(refused(error)),
    };
    let mut names = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(refused)?;
    names.sort();
    for file in names {
        let name = file.file_name().unwrap_or_default().to_owned();
        let read = match metadata(&file)? {
            Some(found) if found.is_file() => std::fs::File::open(&file)
                .and_then(|mut content| each(&name, found.len(), &mut content)),
            _ => each(&name, 0, &mut std::io::empty()),
        };
        read.map_err(refused)?;
    }
    Ok(())
}

/// How the database at `path`, just found absent, is absent.
///
/// The name is looked at again between two sights of the anchor, so a volume
/// mounted or unmounted meanwhile is not taken for a loss.
fn absence(path: &Path) -> Result<DurableRefusal, DurableRefusal> {
    refuse_the_purged(path)?;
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
pub(crate) fn metadata(path: &Path) -> Result<Option<std::fs::Metadata>, DurableRefusal> {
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
///
/// The answer is what the main file says of itself. One of another database is
/// refused before anything else is held against it.
fn look(path: &Path, identity: &str) -> Result<MainFile, DurableRefusal> {
    refuse_the_purged(path)?;
    main_file(path)?;
    demand_private(path)?;
    if metadata(path)?.is_some_and(|found| found.len() == 0) {
        return Err(DurableRefusal::Damaged {
            detail: "its main file is empty".to_owned(),
        });
    }
    let (found, header) = read_the_main_file(path, identity)?;
    demand_a_known_header(&header)?;
    Ok(found)
}

/// Refuse a main file whose header holds what SQLite never writes there: a
/// write or read version (bytes 18 and 19) other than 1 or 2, or a schema
/// format (bytes 44 to 47) above 4. A connection reports the first as a
/// database that cannot be written and the last as an error of no kind, and
/// neither passes. A schema format of 0 is a new database whose log has not
/// been folded in yet.
fn demand_a_known_header(header: &[u8; identity_page::HEADER]) -> Result<(), DurableRefusal> {
    let versions_known = header[18..20]
        .iter()
        .all(|version| matches!(version, 1 | 2));
    if versions_known && header[44..47] == [0; 3] && header[47] <= 4 {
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
    let connection =
        crate::faults::trace_if_recording(connection).map_err(DurableRefusal::shared)?;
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
/// Another identity is refused whatever the format, as `blamed` tells it:
/// another database's later build is not what is missing. The version comes
/// before everything else, an identity that is not there included: a later
/// format may keep that elsewhere, and calling it damaged would be wrong.
fn judge(
    connection: &Connection,
    schema: &DurableSchema,
    identity: &str,
    blamed: ForeignFile,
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
    let recorded = recorded_identity(connection);
    let another = matches!(&recorded, Ok(Some(recorded)) if recorded != identity);
    if found > schema.version && !another {
        return Err(DurableRefusal::Newer {
            found,
            supported: schema.version,
        });
    }
    let recorded = recorded.map_err(refused)?;
    if recorded.as_deref() != Some(identity) {
        return Err(DurableRefusal::WrongIdentity {
            found: recorded,
            file: blamed,
        });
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
    let standing = judge(&transaction, schema, identity, ForeignFile::Unknown)?;
    if let DurableStanding::Older { found } = standing {
        for from in found..schema.version {
            for step in schema.steps.iter().filter(|step| step.from == from) {
                for statement in &step.statements {
                    transaction.execute_batch(statement).map_err(refused)?;
                }
            }
        }
        pin_shape(&transaction, schema)?;
        put_the_identity(&transaction, identity).map_err(refused)?;
    }
    transaction.commit().map_err(refused)
}

/// The identity `connection` reads.
fn recorded_identity(connection: &Connection) -> rusqlite::Result<Option<String>> {
    connection
        .prepare_cached(meta::META_READ_SQL)?
        .query_row([meta::STORE_EPOCH], |row| row.get(0))
        .optional()
}

/// Put the page that holds the identity into the log with this transaction.
///
/// **The row is changed and changed back**, since SQLite writes no page for a
/// row whose content stays as it is. Both changes keep its length, so SQLite
/// makes them in place, and the row stays where the main file's bytes tell most
/// of it ([`identity_page`]). `meta` is the first table of a database and never
/// grows past one page: only the text of a path has no bound, and SQLite keeps a
/// quarter of a page of that at most. So this page is at one place in every
/// database, and the one another's log covers.
fn put_the_identity(transaction: &Connection, identity: &str) -> rusqlite::Result<()> {
    let mut put = transaction.prepare_cached(meta::PUT_META_SQL)?;
    let filler = if identity.starts_with('-') { "+" } else { "-" };
    for value in [filler.repeat(identity.len()).as_str(), identity] {
        put.execute([meta::STORE_EPOCH, value])?;
    }
    Ok(())
}

/// Tell a suite that `step` is reached ([`crate::faults::before`]).
#[cfg(feature = "induced-failure")]
fn reached(step: &'static str) {
    crate::faults::reached(step);
}

#[cfg(not(feature = "induced-failure"))]
fn reached(_: &'static str) {}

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
