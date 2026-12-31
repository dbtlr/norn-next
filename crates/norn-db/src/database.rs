//! One database file, one connection, and the lifecycle of both.
//!
//! # Write-ahead logging, foreign keys, and why they are set in one place
//!
//! Both are **per-connection** settings in SQLite rather than properties of the
//! file — foreign keys are off by default in every new connection — and the
//! cascade a client's wholesale row replacement depends on needs them on. Two
//! functions open durable domain connections — [`connect`] for the writer,
//! [`connect_read_only`] for a reader beside it — under the same schema settings.
//! [`crate::TemporaryDatabase`] is the separate, bounded open for disposable
//! results; it has no durable schema ceremony or epoch.
//!
//! The open flags are named rather than defaulted, and the one that is left out
//! is the point: **URI filenames are off**. With them on, a path is a
//! mini-language — `file:...?mode=memory` opens a database that is not the file
//! the caller named, and the file-lifecycle operations here would then remove a
//! path nothing was ever written to and report success. A path handed to this
//! crate is a filesystem path, all of it, and the two spellings SQLite treats
//! specially whatever the flags say (`:memory:` and the empty name) are refused
//! as caller errors.
//!
//! # The epoch, and why it is read once
//!
//! [`mint_an_epoch`] draws 128 random bits through the connection a create
//! already holds, and the value goes into `meta` inside the create's own
//! transaction. [`Database::adopt`] reads it back at open and holds it, because
//! it is never rewritten: the value read at open is the value for as long as
//! the handle is open, and a consumer that compares its recorded epoch against
//! the database's before every read should not pay a `meta` query to do it.
//! A database that records none is damage — it was written by something else,
//! and every consumer's record of progress is keyed by the reading.
//!
//! # What this module refuses to decide
//!
//! Whether a database's recorded shape is the one a build writes, and what a
//! disagreement means, are the client's. This module opens, mints, hands back
//! and removes; the verdicts are read one layer up.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::error::{self, DbError};
use crate::meta;
use crate::plan::ColumnRead;

/// How long a connection waits on a lock before reporting the database busy.
///
/// Serialization is the caller's job, so contention here means two processes
/// have one database open. The timeout is the backstop that turns a race into
/// a wait rather than an error.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The flags every connection is opened with.
///
/// Named rather than defaulted so that `SQLITE_OPEN_URI` is *absent*: a path is
/// a filesystem path and never a URI with parameters in it.
const OPEN_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_WRITE
    .union(OpenFlags::SQLITE_OPEN_CREATE)
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

/// The flags a read-only connection is opened with.
///
/// Create is absent as well as write: a read-only open answers for a database
/// that is already there, so a path that names no file is a refusal rather
/// than an empty database nothing wrote. `SQLITE_OPEN_URI` is absent for the
/// reason it is absent above; a copy connection adds it and spells each of
/// its names as a URI with no parameter in it (see [`ReadOnlyRole::Copying`]).
const READ_ONLY_FLAGS: OpenFlags =
    OpenFlags::SQLITE_OPEN_READ_ONLY.union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

/// The two names SQLite reads as something other than a file, whatever the URI
/// flag says: the in-memory database, and the anonymous temporary one.
const NOT_A_FILE: &[&str] = &[":memory:", ""];

/// How many compiled statements a connection keeps.
///
/// Compiling SQL is a material share of what a small write costs, and a
/// client's widest write path re-prepares its whole statement set every time it
/// runs. The cache is what makes that a per-connection cost rather than a
/// per-write one, so the capacity is set above the widest path any client has —
/// a changeset that writes a row per table takes more than the driver's default
/// of sixteen — rather than left where the next statement to join one would
/// take that client over.
pub(crate) const PREPARED_STATEMENT_CACHE: usize = 128;

/// What connecting to a path produced.
pub enum Attempt {
    /// The connection is open and in the state a schema is designed to be read
    /// under.
    Connected(Connection),
    /// The file is there and is not a database this build can read. The detail
    /// is what the driver said, for a rebuild to report.
    Unreadable { detail: String },
}

/// An open database, bound to the file it came from and the epoch it records.
#[derive(Debug)]
pub struct Database {
    connection: Connection,
    /// Disposable domain connections carry their file through every pool handoff.
    /// Declared after the connection so SQLite closes before the owner can unlink.
    pub(crate) temporary_file: Option<Arc<crate::TemporaryFile>>,
    path: PathBuf,
    epoch: String,
    /// Raised while this handle runs its own transaction control, and down
    /// everywhere else. A sealed read-only connection reads it through its
    /// authorizer; a writable one admits every action.
    /// See [`arm_the_snapshot_control`].
    snapshot_control: Arc<AtomicBool>,
    recorder: Arc<ReadRecorder>,
    /// The URI filename of the one target a copy connection writes a copy
    /// to, and `None` on every other connection: [`Database::copy_into`]
    /// refuses a connection without one, or another target.
    copy_target: Option<String>,
}

#[cfg(test)]
thread_local! {
    /// Count captured reads independently of policy decisions, so a test can
    /// detect a recording window that outlived a panic or preparation error.
    static RECORDER_INVOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Database {
    #[cfg(feature = "induced-failure")]
    pub fn retirement_check(&self) -> crate::RetirementCheck {
        crate::RetirementCheck::database(&self.path)
    }

    /// Bind an open connection to the file it was opened on, reading the epoch
    /// the database records.
    ///
    /// **A database that records no epoch is damage.** Create mints one, so a
    /// file without one was written by something else — and it is what every
    /// consumer's record of progress is keyed by, so adopting it absent would
    /// let a cursor into a discarded database read as a position in this one.
    pub fn adopt(connection: Connection, path: &Path) -> Result<Self, DbError> {
        Self::adopt_counting(connection, path, &mut 0)
    }

    /// [`Database::adopt`], reporting what it ran against the database.
    ///
    /// The count is taken beside the epoch read and before it is run, for the
    /// reason [`connect_read_only_counting`] gives.
    fn adopt_counting(
        mut connection: Connection,
        path: &Path,
        statements: &mut u64,
    ) -> Result<Self, DbError> {
        *statements += 1;
        let epoch = meta::get_meta::<String>(&connection, meta::STORE_EPOCH)?.ok_or_else(|| {
            DbError::Damaged {
                what: "the database records no store epoch, so nothing it holds can be progressed \
                       against"
                    .to_string(),
            }
        })?;
        let snapshot_control = Arc::new(AtomicBool::new(false));
        let sealed = connection
            .is_readonly(rusqlite::MAIN_DB)
            .map_err(|error| error::sql("reading the mode the database is open in", error))?;
        let recorder = if sealed {
            arm_the_snapshot_control(&mut connection, Arc::clone(&snapshot_control))?
        } else {
            ReadRecorder::for_writer(&mut connection)?
        };
        Ok(Database {
            connection,
            temporary_file: None,
            path: path.to_path_buf(),
            epoch,
            snapshot_control,
            recorder,
            copy_target: None,
        })
    }

    /// The connection every statement runs on. A client composes its own SQL
    /// and runs it here; opening is the act it may not perform for itself.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Run `prepare`, reporting every column a statement it prepares reads.
    ///
    /// The authorizer reports columns while SQLite prepares the statement.
    /// Recording ends before the caller binds or steps it, even though the
    /// prepared statement still borrows this connection.
    pub(crate) fn recording_reads<'a, T>(
        &'a self,
        prepare: impl FnOnce(&'a Connection) -> Result<T, DbError>,
    ) -> Result<(T, BTreeSet<ColumnRead>), DbError> {
        self.recorder.record(|| prepare(&self.connection))
    }

    /// Count every statement SQLite begins on this connection from here on,
    /// on the thread that begins it. [`statements_begun_on_this_thread`] reads
    /// the count.
    ///
    /// **SQLite is what counts.** The count moves in SQLite's statement trace,
    /// which fires as SQLite begins running a statement, so a statement run on
    /// the connection is counted whoever composed it and whether or not it
    /// answered, and nothing beside the statement has to remember to count it.
    /// Transaction control is among what it counts: a `BEGIN`, a `COMMIT` and
    /// a `ROLLBACK` are each a statement SQLite runs. So are the statements a
    /// virtual table such as FTS5 runs on the connection inside a statement of
    /// the caller's: the trace reports each as a statement of its own. A
    /// statement refused before SQLite begins it, at preparation or by a
    /// caller that answered without running it, is not counted, and neither
    /// is an `EXPLAIN`, which compiles its query and does not run it, or the
    /// reading of its schema SQLite runs when it loads the schema again: the
    /// trace reports neither.
    ///
    /// **The count is the running thread's**, and a connection is `!Sync`, so
    /// a thread that holds a connection's only turn and reads the count on
    /// both sides of a stretch has, in the difference, what SQLite began on
    /// that thread in that stretch. Statements this connection ran before this
    /// call are not counted, which is how an open's own statements stay out of
    /// the count of a connection that starts counting once it is opened.
    pub fn count_statements_begun(&mut self) -> Result<(), DbError> {
        count_statements_on(&mut self.connection)
    }

    /// Let a verification stop an in-flight statement without granting it
    /// mutable access to the connection's authorizer.
    pub fn interrupt_when(
        &mut self,
        interval: i32,
        stopped: impl FnMut() -> bool + Send + 'static,
    ) -> rusqlite::Result<()> {
        self.connection.progress_handler(interval, Some(stopped))
    }

    /// Replace the statement trace for a test observing execution or close.
    #[cfg(feature = "induced-failure")]
    pub fn trace_for_test(
        &mut self,
        events: TraceEventCodes,
        observe: fn(TraceEvent<'_>),
    ) -> rusqlite::Result<()> {
        self.connection.trace_v2(events, Some(observe))
    }

    /// The database file this handle is holding.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The identity this database carries from creation to discard, read at
    /// open and never rewritten.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Open a transaction that takes the write lock at `BEGIN`.
    ///
    /// **Every changeset a client commits runs in one of these**, and one
    /// spelling of the discipline is what keeps that true. A schema creation
    /// runs before this handle exists, in one transaction on the connection
    /// the create act still holds, and is not a changeset. A deferred
    /// transaction takes the lock at its first write, so two writers that both
    /// read first can each hold a read lock and deadlock on the upgrade; an
    /// immediate one either takes the lock or reports the database busy, which
    /// the busy timeout turns into a wait. `operation` names what the write is,
    /// because a refusal to begin says which lock was held and never which
    /// write wanted it.
    ///
    /// [`Database::deferred_transaction`] is the sibling a read snapshot takes.
    /// No shipped write takes that one; the induced-failure out-of-band
    /// arrangement is the deliberate exception, writing through it to put a
    /// database in states no store operation produces.
    pub fn immediate_transaction(
        &mut self,
        operation: &'static str,
    ) -> Result<Transaction<'_>, DbError> {
        self.connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error::sql(operation, error))
    }

    /// Open a transaction that takes no lock at `BEGIN` — `BEGIN DEFERRED`.
    ///
    /// **This is what a multi-statement read runs in**, so that every statement
    /// in it answers from one write-ahead-log snapshot rather than from
    /// whatever is committed when each of them runs. A read takes no write
    /// lock, so the upgrade deadlock [`Database::immediate_transaction`] exists
    /// to rule out is not reachable from here; a write inside one is, which is
    /// why the two spellings are separate and named for the lock they take.
    ///
    /// The behavior is pinned at the call rather than read from the
    /// connection's default, which is a value SQLite lets anything holding the
    /// connection mutably change, and the mutable borrow rules out a second
    /// live transaction opened through either spelling at compile time.
    /// `operation` names what the read is, for the same reason the write's
    /// does.
    pub fn deferred_transaction(
        &mut self,
        operation: &'static str,
    ) -> Result<Transaction<'_>, DbError> {
        self.connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|error| error::sql(operation, error))
    }

    /// Open the deferred transaction a snapshot read answers from, without
    /// borrowing the handle for its length.
    ///
    /// [`Database::deferred_transaction`] is the same `BEGIN DEFERRED` and is
    /// the spelling a read that ends inside one statement scope takes; this is
    /// the spelling a read that **outlives its caller's stack frame** takes —
    /// a snapshot established under one lock and read under none. The mutable
    /// borrow is what rules out a second live transaction either way: a
    /// handle in a snapshot is a handle nothing else can begin a transaction
    /// on, and beginning one over a transaction that is already open is
    /// refused here rather than reported by the driver.
    ///
    /// **A deferred `BEGIN` takes no snapshot.** The transaction is open when
    /// this returns and the first statement run on the connection is what
    /// establishes the write-ahead-log snapshot every later statement reads
    /// from, which is why the caller runs one and why where it runs it is a
    /// contract rather than an ordering detail.
    pub fn open_snapshot(&mut self) -> Result<(), DbError> {
        if !self.connection.is_autocommit() {
            return Err(DbError::Lifecycle {
                operation: "opening a read snapshot",
                path: self.path.clone(),
                message: "a transaction is already open on this handle".to_string(),
            });
        }
        let _control = SnapshotControl::raise(&self.snapshot_control);
        self.connection
            .execute_batch("BEGIN DEFERRED")
            .map_err(|error| error::sql("opening a read snapshot", error))
    }

    /// Replace a previous borrower's timeout before acquiring any SQLite lock.
    /// Installing the driver busy handler executes no SQL.
    pub fn bound_busy_waits_until(&self, deadline: std::time::Instant) -> Result<(), DbError> {
        self.connection
            .busy_timeout(
                deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .min(BUSY_TIMEOUT),
            )
            .map_err(|error| error::sql("bounding snapshot acquisition waits", error))
    }

    /// End the snapshot [`Database::open_snapshot`] opened, by rolling it
    /// back.
    ///
    /// A snapshot writes nothing, so rolling back and committing leave the
    /// database in the same state and the rollback is the one that says so. A
    /// handle with no transaction open ends nothing and reports success: the
    /// call is what a reader runs on its way out, and a reader that already
    /// closed its snapshot is in the state this leaves it in.
    pub fn close_snapshot(&mut self) -> Result<(), DbError> {
        if self.connection.is_autocommit() {
            return Ok(());
        }
        let _control = SnapshotControl::raise(&self.snapshot_control);
        self.connection
            .execute_batch("ROLLBACK")
            .map_err(|error| error::sql("ending a read snapshot", error))
    }
}

thread_local! {
    /// Statements SQLite has begun on this thread over every connection that
    /// counts them. See [`Database::count_statements_begun`].
    static STATEMENTS_BEGUN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn count_statements_on(connection: &mut Connection) -> Result<(), DbError> {
    connection
        .trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(count_one_statement_begun),
        )
        .map_err(|error| error::sql("counting statements begun", error))
}

/// The statement trace [`Database::count_statements_begun`] installs: one
/// statement begun, counted on the thread SQLite began it on. Where
/// `induced-failure` keeps a statement record, its text is recorded too.
#[cfg_attr(not(feature = "induced-failure"), allow(unused_variables))]
fn count_one_statement_begun(event: TraceEvent<'_>) {
    if let TraceEvent::Stmt(_, sql) = event {
        STATEMENTS_BEGUN.with(|begun| begun.set(begun.get().saturating_add(1)));
        #[cfg(feature = "induced-failure")]
        crate::faults::record_the_statement_begun(sql);
    }
}

/// Statements SQLite has begun on the calling thread over every connection
/// that counts them, over the thread's life.
///
/// The count only grows, so a caller reads it twice and subtracts. A
/// connection that does not count its statements moves nothing here, so the
/// difference is what the counting connections the thread ran statements on
/// began between the two readings.
pub fn statements_begun_on_this_thread() -> u64 {
    STATEMENTS_BEGUN.with(std::cell::Cell::get)
}

/// Refuse a name SQLite would read as something other than the file it spells.
///
/// `:memory:` and the empty name are special to SQLite whatever the open flags
/// say, and neither is a file the lifecycle operations here could remove or
/// rebuild. A caller that passed one made a mistake about what a database is,
/// which is a refusal — never a verdict about stored state.
///
/// **Both entry points that take a path call this for themselves** — [`connect`]
/// and [`remove_database`] — so the refusal is the substrate's rather than a
/// step each client remembers to run first. A client that forgot one would
/// otherwise open an in-memory database and be told it succeeded. `operation`
/// is the caller's own, because the two of them refuse the same name for the
/// same reason and report different acts.
fn refuse_a_name_that_is_not_a_file(operation: &'static str, path: &Path) -> Result<(), DbError> {
    let spelled = path.to_string_lossy();
    if NOT_A_FILE.contains(&spelled.as_ref()) {
        return Err(DbError::Lifecycle {
            operation,
            path: path.to_path_buf(),
            message: "a database is a file, and this names one that is not".to_string(),
        });
    }
    Ok(())
}

/// Open a connection and put it in the state a schema is designed to be read
/// under.
///
/// Every connection this workspace holds comes from here. The journal mode is
/// read back rather than assumed, because a database that refuses write-ahead
/// logging is not a database a caller can keep its promises on.
///
/// A name SQLite reads as something other than a file — `:memory:` and the
/// empty name — is refused here rather than opened, so a client that never
/// checks one for itself cannot be told an in-memory database is its file.
#[allow(clippy::disallowed_methods)] // The substrate seam: this is the one place a SQLite connection is opened.
pub fn connect(path: &Path) -> Result<Attempt, DbError> {
    refuse_a_name_that_is_not_a_file("opening the database", path)?;
    let connection =
        Connection::open_with_flags(path, OPEN_FLAGS).map_err(|error| DbError::Lifecycle {
            operation: "opening the database",
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    connection
        .busy_timeout(BUSY_TIMEOUT)
        .map_err(|error| error::sql("setting the busy timeout", error))?;
    connection.set_prepared_statement_cache_capacity(PREPARED_STATEMENT_CACHE);

    let journal: String =
        match connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0)) {
            Ok(mode) => mode,
            Err(error) => {
                return error::damage_or_fail("reading the store schema", error)
                    .map(|detail| Attempt::Unreadable { detail });
            }
        };
    if !journal.eq_ignore_ascii_case("wal") {
        return Err(DbError::Damaged {
            what: format!("the database refused write-ahead logging and reports `{journal}`"),
        });
    }
    connection
        .pragma_update(None, "synchronous", "NORMAL")
        .map_err(|error| error::sql("setting the synchronous mode", error))?;
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(|error| error::sql("turning foreign keys on", error))?;
    #[cfg(feature = "induced-failure")]
    crate::faults::cap_the_pages(&connection)?;
    #[cfg(feature = "induced-failure")]
    let connection = crate::faults::trace_if_recording(connection)?;
    Ok(Attempt::Connected(connection))
}

/// Open a **read-only** connection to a database that is already there.
///
/// This is the shape a snapshot reader is opened in, beside the writer its
/// client holds.
///
/// **The read-only open flag is what refuses every write.** It is a property
/// of the connection that no statement run on the connection can withdraw, and
/// it covers the main database and every database attached to it: a write to
/// either is refused by SQLite before the statement runs. That is the
/// guarantee a caller composing statements here may rely on.
///
/// Two settings stand on top of it, and neither is that guarantee. `query_only`
/// is a pragma, and a pragma is defeasible: `PRAGMA query_only = 0` on this
/// connection would succeed on its own. What it buys is a second refusal for
/// statements the file mode does not reach — a write to a temporary table, for
/// one — stated at the connection rather than left to the read paths. The
/// authorizer is what makes the pair stand: it refuses every action but
/// reading rows, planning them, the transaction control a snapshot runs on,
/// and the one read-only pragma FTS5 issues for itself, so every setting
/// `PRAGMA`, `ATTACH`, and temporary-object creation are refused at statement
/// preparation and the connection cannot disarm itself. The authorizer states
/// which pragma passes and why it is not a pragma opening.
///
/// Write-ahead logging is **read back rather than set** — setting the journal
/// mode is a write — so a database in any other mode is refused here instead
/// of being read under settings its writer is not using. The refusal is an
/// environmental one: the mode is a fact about how the file is being used
/// rather than about the contents of its pages, and discarding a sound
/// database over it would destroy work to fix nothing.
///
/// A path that names no database is a refusal: without the create flag there
/// is nothing to open, and a reader that created an empty database would
/// answer every read with no rows rather than saying the file is gone.
pub fn connect_read_only(path: &Path) -> Result<Connection, DbError> {
    connect_read_only_counting(path, &mut 0)
}

/// [`connect_read_only`], reporting what it ran against the database.
///
/// The count is taken beside each statement and before it is run, so a
/// statement that waited out the busy timeout and then failed is one of these:
/// the caller paid for it. `statements` is added to rather than assigned, so a
/// caller counting a whole open passes one tally through every step of it.
#[allow(clippy::disallowed_methods)] // The substrate seam: this is the one place a SQLite connection is opened.
fn connect_read_only_counting(path: &Path, statements: &mut u64) -> Result<Connection, DbError> {
    connect_read_only_bounded(path, statements, None, ReadOnlyRole::Reading)
}

/// What a read-only connection is opened for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadOnlyRole {
    /// Reading: `query_only` is set, and the path is a filesystem path.
    Reading,
    /// Copying through `VACUUM INTO`. `query_only` is not set, because it
    /// refuses the write to the copy too, while the read-only open flag still
    /// refuses every write to the database copied. `SQLITE_OPEN_URI` is set,
    /// and the database is opened by its [`uri_filename`]: the copy's target
    /// reaches SQLite as SQL text, and a URI is the one spelling of a path
    /// that is not UTF-8 SQL text can carry.
    Copying,
}

#[allow(clippy::disallowed_methods)] // All connection opens are substrate-owned.
fn connect_read_only_bounded(
    path: &Path,
    statements: &mut u64,
    deadline: Option<std::time::Instant>,
    role: ReadOnlyRole,
) -> Result<Connection, DbError> {
    refuse_a_name_that_is_not_a_file("opening the database read-only", path)?;
    let opened = match role {
        ReadOnlyRole::Reading => Connection::open_with_flags(path, READ_ONLY_FLAGS),
        ReadOnlyRole::Copying => Connection::open_with_flags(
            uri_filename(path),
            READ_ONLY_FLAGS.union(OpenFlags::SQLITE_OPEN_URI),
        ),
    };
    let mut connection = opened.map_err(|error| DbError::Lifecycle {
        operation: "opening the database read-only",
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    connection
        .busy_timeout(deadline.map_or(BUSY_TIMEOUT, |end| {
            end.saturating_duration_since(std::time::Instant::now())
                .min(BUSY_TIMEOUT)
        }))
        .map_err(|error| error::sql("setting the busy timeout", error))?;
    connection.set_prepared_statement_cache_capacity(PREPARED_STATEMENT_CACHE);

    *statements += 1;
    let journal: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|error| error::sql("reading the journal mode", error))?;
    if !journal.eq_ignore_ascii_case("wal") {
        return Err(DbError::Lifecycle {
            operation: "opening the database read-only",
            path: path.to_path_buf(),
            message: format!(
                "a read-only handle needs write-ahead logging and the database reports `{journal}`"
            ),
        });
    }
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(|error| error::sql("turning foreign keys on", error))?;
    if role == ReadOnlyRole::Reading {
        connection
            .pragma_update(None, "query_only", true)
            .map_err(|error| error::sql("making the connection read-only", error))?;
    }
    // Last, because it refuses the pragmas above: everything this function had
    // to set is set before the connection stops accepting settings at all.
    connection
        .authorizer(Some(refuse_everything_but_reading))
        .map_err(|error| error::sql("sealing the read-only connection", error))?;
    #[cfg(feature = "induced-failure")]
    let connection = crate::faults::trace_if_recording(connection)?;
    Ok(connection)
}

/// A read-only open of a database, and what that open ran against it.
///
/// **The statements are reported whichever way the open ended.** A caller that
/// holds a lock across the open waits for a statement that took the busy
/// timeout and then failed exactly as it waits for one that answered, so a
/// report only a successful open made would leave the expensive failures
/// unaccounted.
#[derive(Debug)]
pub struct ReadOnlyOpen {
    /// The database this open bound to its file, or why there is none.
    pub adopted: Result<Database, DbError>,
    /// Statements this open ran against the database: the journal-mode read
    /// that checks the file is in write-ahead logging, and the store-epoch
    /// read that binds the connection to the file it was opened on. The
    /// settings the open applies read no rows and are not among them, and a
    /// refusal reports the statements that ran before it.
    pub statements: u64,
}

/// Open a read-only connection over a database and bind it to its file,
/// reporting what the open ran against that database.
///
/// This is the spelling a caller takes where the cost of the open is part of
/// what it answers for — a mint under a lock every other holder of the thing
/// being minted for waits behind. [`connect_read_only`] and
/// [`Database::adopt`] are the same two acts for a caller that answers for
/// neither.
pub fn open_read_only(path: &Path) -> ReadOnlyOpen {
    let mut statements = 0;
    let adopted = connect_read_only_counting(path, &mut statements)
        .and_then(|connection| Database::adopt_counting(connection, path, &mut statements));
    ReadOnlyOpen {
        adopted,
        statements,
    }
}

/// Open a read-only connection a database verifies its own consistency
/// through, bound to its file.
///
/// It is [`open_read_only`]'s connection, sealed the same way, and admits two
/// pragmas besides: `integrity_check` and `foreign_key_check`, each asked
/// with no value. Both read pages and set nothing, so the connection stays
/// one that can only read: every setting is still refused, and so is a
/// pragma asked with a value, which is how `integrity_check` would be told
/// to stop after a count or to check one table only. A read connection a
/// request is answered on admits neither, because no read answers with them.
pub fn open_read_only_to_verify(path: &Path) -> Result<Database, DbError> {
    let mut database = open_read_only(path).adopted?;
    let control = Arc::clone(&database.snapshot_control);
    database.recorder = ReadRecorder::install(&mut database.connection, move |context| {
        verification_verdict(&control, context)
    })
    .map_err(|error| error::sql("sealing the verification connection", error))?;
    Ok(database)
}

/// Open a read-only connection a database is copied through into `target`,
/// bound to its file.
///
/// **The read-only open flag is what keeps the database itself unwritten**, as
/// it is for every read-only connection. The connection is sealed as a read
/// connection is, and admits one act besides, and only while
/// [`Database::copy_into`] runs it: the `VACUUM INTO` that writes a copy of
/// the database's snapshot to `target`. That statement attaches `target`,
/// which is the one attachment admitted, runs its own transaction, and writes
/// only into the schema SQLite names for the copy. `query_only` is not set,
/// because it refuses that write to the copy too.
///
/// **Both names reach SQLite as percent-encoded `file:` URIs**, so a path
/// that is not UTF-8 is opened and written at exactly the bytes it holds, and
/// no name is read as carrying a parameter.
///
/// Reading the database to copy it is one snapshot read, so the writer is
/// never held behind the copy.
pub fn open_read_only_to_copy(path: &Path, target: &Path) -> Result<Database, DbError> {
    let mut statements = 0;
    let mut database =
        connect_read_only_bounded(path, &mut statements, None, ReadOnlyRole::Copying)
            .and_then(|connection| Database::adopt_counting(connection, path, &mut statements))?;
    let control = Arc::clone(&database.snapshot_control);
    let target = uri_filename(target);
    let admitted = target.clone();
    database.recorder = ReadRecorder::install(&mut database.connection, move |context| {
        copy_verdict(&control, &admitted, context)
    })
    .map_err(|error| error::sql("sealing the copy connection", error))?;
    database.copy_target = Some(target);
    Ok(database)
}

/// `path` as a SQLite URI filename: `file:` and every byte of the path, each
/// outside the unreserved characters and `/` percent-encoded.
///
/// SQLite decodes the escapes back into the bytes they stand for, so the name
/// it opens is the path's own, a name that is not UTF-8 included, and a `?`
/// or `#` in the path is part of the name rather than the start of a
/// parameter. An absolute path takes the empty authority, `file:///…`.
fn uri_filename(path: &Path) -> String {
    use std::fmt::Write as _;

    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().into_owned().into_bytes();
    let mut uri = String::from(if bytes.first() == Some(&b'/') {
        "file://"
    } else {
        "file:"
    });
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

/// What a copy connection's authorizer answers: while its own copy runs, the
/// attachment of `target`, the copy's transaction and every act on the schema
/// SQLite writes the copy through; otherwise [`sealed_verdict`].
fn copy_verdict(control: &AtomicBool, target: &str, context: AuthContext<'_>) -> Authorization {
    if control.load(Ordering::SeqCst) {
        let copying = match context.action {
            AuthAction::Attach { filename } => filename == target,
            _ => context
                .database_name
                .is_some_and(|schema| schema.starts_with("vacuum_")),
        };
        if copying {
            return Authorization::Allow;
        }
    }
    sealed_verdict(control, context)
}

impl Database {
    /// Write a copy of this database, as one snapshot of it reads, to
    /// `target`: a `VACUUM INTO`, which never holds the database's writer.
    ///
    /// **Only a connection [`open_read_only_to_copy`] opened for `target`
    /// copies.** Any other connection — the store's writer, a read or a
    /// verification connection — and any other target is refused here, as a
    /// [`DbError::Lifecycle`] naming the copy, before anything is run; the
    /// copy connection's authorizer refuses every other attachment besides.
    /// `target` must not exist. A driver error that describes the database's
    /// own contents is damage; every other failure — the target's directory
    /// refusing the file, a full disk — is the refused operation.
    pub fn copy_into(&mut self, target: &Path) -> Result<(), DbError> {
        let target_uri = uri_filename(target);
        if self.copy_target.as_deref() != Some(target_uri.as_str()) {
            return Err(DbError::Lifecycle {
                operation: "copying the database",
                path: target.to_path_buf(),
                message: "only a copy connection opened for this target writes a copy to it"
                    .to_string(),
            });
        }
        let _control = SnapshotControl::raise(&self.snapshot_control);
        self.connection
            .execute("VACUUM INTO ?1", [target_uri])
            .map(|_| ())
            .map_err(|error| error::sql("copying the database", error))
    }
}

/// What a verification connection's authorizer answers: the two verification
/// pragmas, asked with no value, and otherwise [`sealed_verdict`].
fn verification_verdict(control: &AtomicBool, context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Pragma {
            pragma_name: "integrity_check" | "foreign_key_check",
            pragma_value: None,
        } => Authorization::Allow,
        _ => sealed_verdict(control, context),
    }
}

/// All SQLite busy waits in a cold open consume the caller's remaining deadline.
pub fn open_read_only_until(path: &Path, deadline: std::time::Instant) -> ReadOnlyOpen {
    let mut statements = 0;
    let adopted =
        connect_read_only_bounded(path, &mut statements, Some(deadline), ReadOnlyRole::Reading)
            .and_then(|connection| {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(DbError::Lifecycle {
                        operation: "opening a snapshot reader",
                        path: path.to_path_buf(),
                        message: "the reader acquisition deadline passed".into(),
                    });
                }
                connection
                    .busy_timeout(remaining.min(BUSY_TIMEOUT))
                    .map_err(|error| error::sql("bounding reader open", error))?;
                Database::adopt_counting(connection, path, &mut statements)
            });
    ReadOnlyOpen {
        adopted,
        statements,
    }
}

/// Permission for one act of transaction control on a sealed read-only
/// connection, withdrawn where it drops.
///
/// The permission covers the one statement the handle runs under it. That
/// statement runs on a connection the caller borrows mutably, so nothing else
/// can be running inside the window, and the withdrawal is a destructor so an
/// unwind out of the statement closes it too.
struct SnapshotControl<'a>(&'a AtomicBool);

impl<'a> SnapshotControl<'a> {
    fn raise(control: &'a AtomicBool) -> Self {
        control.store(true, Ordering::SeqCst);
        SnapshotControl(control)
    }
}

impl Drop for SnapshotControl<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Bind a sealed read-only connection's transaction control to the handle that
/// owns it.
///
/// **A request is answered from one snapshot, and this is what makes that
/// structural.** The authorizer below denies transaction control outright, so
/// the only `BEGIN`, `COMMIT` or `ROLLBACK` that reaches such a connection is
/// one [`Database::open_snapshot`] or [`Database::close_snapshot`] issues:
/// those two raise `control` around their own statement and lower it again,
/// and it is down everywhere else. Without it a caller composing SQL over a
/// snapshot's connection could run `ROLLBACK`, end the snapshot the read was
/// adjudicated for, and go on reading whatever is committed next — while the
/// reading that read carries still named the generation it started at.
///
/// The writable policy ignores the flag, so writer transactions are unaffected.
pub(crate) fn arm_the_snapshot_control(
    connection: &mut Connection,
    control: Arc<AtomicBool>,
) -> Result<Arc<ReadRecorder>, DbError> {
    ReadRecorder::install(connection, move |context| sealed_verdict(&control, context))
        .map_err(|error| error::sql("binding the snapshot control to its handle", error))
}

/// The connection's authorizer stays installed across explains, so recording
/// cannot change its policy or expire prepared statements. The connection is
/// Send but not Sync. The hook runs synchronously on its borrower's thread,
/// so the relaxed flag only keeps ordinary prepares out of the mutex.
#[derive(Debug, Default)]
pub(crate) struct ReadRecorder {
    active: AtomicBool,
    reads: Mutex<BTreeSet<ColumnRead>>,
}

impl ReadRecorder {
    pub(crate) fn for_writer(connection: &mut Connection) -> Result<Arc<Self>, DbError> {
        Self::install(connection, |_| Authorization::Allow)
            .map_err(|error| error::sql("installing the read recorder", error))
    }

    fn install(
        connection: &mut Connection,
        policy: impl Fn(AuthContext<'_>) -> Authorization + Send + 'static,
    ) -> rusqlite::Result<Arc<Self>> {
        let recorder = Arc::new(Self::default());
        let sink = Arc::clone(&recorder);
        connection.authorizer(Some(move |context: AuthContext<'_>| {
            if let AuthAction::Read {
                table_name,
                column_name,
            } = context.action
                && sink.active.load(Ordering::Relaxed)
            {
                #[cfg(test)]
                RECORDER_INVOCATIONS.with(|count| count.set(count.get() + 1));
                sink.reads().insert(ColumnRead {
                    table: table_name.to_string(),
                    column: column_name.to_string(),
                });
            }
            policy(context)
        }))?;
        Ok(recorder)
    }

    fn reads(&self) -> std::sync::MutexGuard<'_, BTreeSet<ColumnRead>> {
        self.reads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Only the uncached prepare of this explain runs inside the guard.
    pub(crate) fn record<T>(
        &self,
        prepare: impl FnOnce() -> Result<T, DbError>,
    ) -> Result<(T, BTreeSet<ColumnRead>), DbError> {
        self.active.store(true, Ordering::Relaxed);
        let _recording = Recording(self);
        let value = prepare()?;
        let reads = std::mem::take(&mut *self.reads());
        Ok((value, reads))
    }
}

/// Discard partial reads on a preparation error or unwind.
struct Recording<'a>(&'a ReadRecorder);

impl Drop for Recording<'_> {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::Relaxed);
        self.0.reads().clear();
    }
}

/// What a sealed connection's authorizer answers: transaction control while
/// `control` is raised, and otherwise [`refuse_everything_but_reading`].
fn sealed_verdict(control: &AtomicBool, context: AuthContext<'_>) -> Authorization {
    if matches!(context.action, AuthAction::Transaction { .. }) && control.load(Ordering::SeqCst) {
        return Authorization::Allow;
    }
    refuse_everything_but_reading(context)
}

/// The one thing a read-only connection may do: read rows.
///
/// **Deny by default.** The allowed set is reading a column, the `SELECT` that
/// reads it, the functions a predicate applies, and the one pragma named
/// below. Everything else is refused at statement preparation — the writes the
/// file mode already refuses, and, past those, every setting `PRAGMA` so the
/// connection cannot relax its own settings, `ATTACH` so it cannot reach a
/// database that is writable, and temporary objects so there is no writable
/// table inside the connection either.
///
/// **Transaction control is denied here**, so the snapshot a read is
/// adjudicated for cannot be ended by a statement composed over its
/// connection. The handle's own `BEGIN` and `ROLLBACK` are what
/// [`arm_the_snapshot_control`] admits, for the length of one statement each.
///
/// **The one pragma is `data_version`, asked with no value.** It reports
/// whether another connection has committed to this file since this one last
/// looked; it sets nothing and it takes no value. It is also the pragma FTS5
/// runs on the connection for itself, once for every `MATCH` and every
/// `fts5vocab` read, so refusing it does not narrow a read surface — it
/// removes one. On a connection that refuses it every full-text statement
/// fails with an authorization refusal while `EXPLAIN QUERY PLAN` over that
/// same statement still returns a clean plan, because explaining a virtual
/// table never runs it. The entry is that one name with that one shape, so it
/// opens no pragma surface: `PRAGMA query_only = 0`, `PRAGMA foreign_keys =
/// OFF` and every other setting are refused exactly as they were.
///
/// **The table-valued pragma form is a pragma here, and is refused.** `SELECT
/// ... FROM pragma_table_info('documents')` reaches this as the pragma it
/// spells rather than as a read of a table, so it is denied with the rest.
/// Nothing a read answers needs it: a read answers about a client's rows, and
/// the schema facts a read reports are rows of the client's own meta table and
/// of `sqlite_master`, both of which this connection reads.
///
/// A new action SQLite gains arrives as an action this refuses, which is the
/// direction an allow-list is chosen for: a read builder that needs one is
/// refused loudly here rather than served through a hole nobody added.
fn refuse_everything_but_reading(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Read { .. }
        | AuthAction::Select
        | AuthAction::Function { .. }
        | AuthAction::Recursive
        | AuthAction::Pragma {
            pragma_name: "data_version",
            pragma_value: None,
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }
}

/// What an at-rest connection is sealed with.
type Seal = fn(AuthContext<'_>) -> Authorization;

/// [`refuse_everything_but_reading`], admitting the two pragmas that read the
/// whole database for a check. Neither sets anything.
fn refuse_everything_but_checking(context: AuthContext<'_>) -> Authorization {
    match context.action {
        AuthAction::Pragma {
            pragma_name: "integrity_check" | "foreign_key_check",
            ..
        } => Authorization::Allow,
        _ => refuse_everything_but_reading(context),
    }
}

/// Mint an epoch for a database being created.
///
/// **128 random bits, drawn through the connection the create already holds.**
/// Two epochs are equal when they name one database lifetime, so what the value
/// has to carry is identity and nothing else: a clock reading has a platform's
/// resolution to argue about and a process id is reused, while randomness this
/// wide makes a collision a thing nobody has to reason about.
///
/// It states no fact about the database and is never parsed back. What a reader
/// does with it is compare it against one it recorded.
pub fn mint_an_epoch(connection: &Connection) -> Result<String, DbError> {
    connection
        .query_row("SELECT hex(randomblob(16))", [], |row| row.get(0))
        .map_err(|error| error::sql("minting a store epoch", error))
}

/// Prepare the directory a database file sits in.
///
/// A failure here is environmental — a permission, a path that is a file — so
/// it is reported and nothing is discarded.
#[allow(clippy::disallowed_methods)] // The database's own directory; this crate owns the file lifecycle.
pub fn prepare_parent(path: &Path) -> Result<(), DbError> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };
    std::fs::create_dir_all(parent).map_err(|error| DbError::Lifecycle {
        operation: "preparing the database directory",
        path: parent.to_path_buf(),
        message: error.to_string(),
    })
}

/// Remove the database and every sidecar a journal leaves beside it.
///
/// All four, because a rebuilt database beside a stale journal is a database
/// with somebody else's committed pages in it. `-wal` and `-shm` are write-ahead
/// logging's, and `-journal` is the rollback journal's: a database opened here
/// is in WAL mode, but a file this crate did not write may carry one, and a
/// rebuild is reached for exactly those files. A file that is already gone is
/// not a failure.
///
/// A name SQLite reads as something other than a file is refused here too,
/// before anything is removed: nothing on disk answers to `:memory:` or to the
/// empty name, so removing four files that were never there and reporting
/// success would tell a caller a database it can still read is gone.
#[allow(clippy::disallowed_methods)] // Discarding a database, and tearing a disposable one down.
pub fn remove_database(path: &Path) -> Result<(), DbError> {
    refuse_a_name_that_is_not_a_file("removing the database", path)?;
    for candidate in database_paths(path) {
        match std::fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(DbError::Lifecycle {
                    operation: "removing the database",
                    path: candidate,
                    message: error.to_string(),
                });
            }
        }
    }
    Ok(())
}

/// How many times an at-rest inspection looks at files that keep changing.
const AT_REST_LOOKS: usize = 5;

/// How long an at-rest inspection leaves a closing writer between two looks.
/// A close removes its two companion files one straight after the other.
const AT_REST_PAUSE: Duration = Duration::from_millis(50);

/// What stands at a database's name and beside it, as far as it decides how an
/// at-rest inspection opens it.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Standing {
    main: FileStanding,
    log: FileStanding,
    shared: FileStanding,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FileStanding {
    Absent,
    Empty,
    Filled,
}

/// Look at the database at `path` and its two write-ahead companions.
#[allow(clippy::disallowed_methods)] // The substrate seam: the stats of its own files.
fn standing(path: &Path) -> Result<Standing, DbError> {
    let look = |candidate: &Path| match std::fs::symlink_metadata(candidate) {
        Ok(metadata) if candidate == path && !metadata.is_file() => {
            Err(at_rest(path, "the name holds something that is not a file"))
        }
        Ok(metadata) if metadata.len() == 0 => Ok(FileStanding::Empty),
        Ok(_) => Ok(FileStanding::Filled),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(FileStanding::Absent),
        Err(error) => Err(at_rest(path, error.to_string())),
    };
    Ok(Standing {
        main: look(path)?,
        shared: look(&sidecar(path, "-shm"))?,
        log: look(&sidecar(path, "-wal"))?,
    })
}

const AT_REST: &str = "inspecting the database at rest";

fn at_rest(path: &Path, message: impl Into<String>) -> DbError {
    DbError::Lifecycle {
        operation: AT_REST,
        path: path.to_path_buf(),
        message: message.into(),
    }
}

/// A connection over the database at `path` that reads it as it stands and
/// changes no file, or `None` where nothing stands at the name.
///
/// **SQLite cannot create or delete a file here.** Every open goes through
/// [`crate::at_rest_vfs`], because a read-only connection still creates a
/// missing log and deletes one beside an empty database. How the database
/// opens follows what stands beside it ([`open_standing`]).
///
/// **A writer may close between the look and the first read.** Its close
/// removes both companions, so a read that expected them fails, and a look
/// taken between the two removals finds an incomplete pair. A refusal
/// therefore stands only once a second look finds the same files; otherwise
/// the inspection starts again from the new look, a bounded number of times.
/// The connection returned has made its first read: over a complete pair it
/// holds the shared lock that keeps a closing writer from removing either.
///
/// The connection is sealed as every read-only connection is: it can only
/// read rows.
pub(crate) fn connect_at_rest(path: &Path) -> Result<Option<Connection>, DbError> {
    connect_at_rest_sealed(path, refuse_everything_but_reading)
}

/// [`connect_at_rest`], for a check of the whole database: the two pragmas
/// that read every page and every reference run on it too.
pub(crate) fn connect_at_rest_to_check(path: &Path) -> Result<Option<Connection>, DbError> {
    connect_at_rest_sealed(path, refuse_everything_but_checking)
}

/// Read the main file at `path` alone, as [`connect_at_rest`] reads one no
/// connection is writing, though a shared-memory file stands beside it
/// without its log.
pub(crate) fn connect_without_the_log(path: &Path) -> Result<Option<Connection>, DbError> {
    let main = standing(path)?.main;
    let alone = Standing {
        main,
        log: FileStanding::Absent,
        shared: FileStanding::Absent,
    };
    open_standing(path, alone, refuse_everything_but_checking)
}

fn connect_at_rest_sealed(path: &Path, seal: Seal) -> Result<Option<Connection>, DbError> {
    refuse_a_name_that_is_not_a_file(AT_REST, path)?;
    let mut seen = standing(path)?;
    let mut looks = 1;
    loop {
        let refusal = match open_standing(path, seen, seal) {
            Ok(connection) => return Ok(connection),
            Err(refusal) => refusal,
        };
        std::thread::sleep(AT_REST_PAUSE);
        let now = standing(path)?;
        if now == seen || looks == AT_REST_LOOKS {
            return Err(refusal);
        }
        seen = now;
        looks += 1;
    }
}

/// Open the database at `path` as `seen` calls for, and make its first read.
///
/// Where no shared-memory file stands, no connection is writing, so the
/// database is opened immutable, which takes no lock and reads no log. A
/// complete pair is opened with `readonly_shm`, so another process's shared
/// memory is never written: a host serving the database is joined as a reader,
/// and the remnant a crashed host left is read through a wal-index SQLite
/// builds in memory. Inside the process that serves the database, SQLite
/// shares that process's own mapping instead, and the inspection sets a read
/// mark in it as any reader there does. What neither can judge truthfully is refused: a filled log without
/// shared memory needs a writable open to recover its pages, shared memory
/// without a log has lost whatever the log held, and an empty main file says
/// nothing about the log beside it.
#[allow(clippy::disallowed_methods)] // The substrate seam: this is the one place a SQLite connection is opened.
fn open_standing(path: &Path, seen: Standing, seal: Seal) -> Result<Option<Connection>, DbError> {
    use FileStanding::{Absent, Empty, Filled};
    let parameter = match (seen.main, seen.shared, seen.log) {
        (Absent, _, _) => return Ok(None),
        (_, Empty | Filled, Absent) => {
            return Err(at_rest(
                path,
                "the database has a shared-memory file (-shm) but no write-ahead log (-wal). \
                 To recover, restore a complete copy taken after a clean shutdown",
            ));
        }
        (Empty, Empty | Filled, Empty | Filled) => {
            return Err(at_rest(
                path,
                "the database's main file is empty beside a write-ahead log (-wal) and a \
                 shared-memory file (-shm), so what the log holds is unknown. To recover, \
                 restore a complete copy taken after a clean shutdown",
            ));
        }
        (Filled, Empty | Filled, Empty | Filled) => "readonly_shm=1",
        (_, Absent, Absent | Empty) => "immutable=1",
        (_, Absent, Filled) => {
            return Err(at_rest(
                path,
                "the database has a write-ahead log and no shared-memory file, which only a \
                 writable open recovers",
            ));
        }
    };
    crate::at_rest_vfs::register().map_err(|code| {
        at_rest(
            path,
            format!("SQLite refused the read-only file layer (code {code})"),
        )
    })?;
    let mut connection = Connection::open_with_flags_and_vfs(
        format!("{}?{parameter}", uri_filename(path)),
        READ_ONLY_FLAGS.union(OpenFlags::SQLITE_OPEN_URI),
        crate::at_rest_vfs::NAME,
    )
    .map_err(|error| at_rest(path, error.to_string()))?;
    connection
        .busy_timeout(BUSY_TIMEOUT)
        .map_err(|error| error::sql("setting the busy timeout", error))?;
    connection
        .pragma_update(None, "query_only", true)
        .map_err(|error| error::sql("making the connection read-only", error))?;
    connection
        .authorizer(Some(seal))
        .map_err(|error| error::sql("sealing the read-only connection", error))?;
    match connection.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(())) {
        Ok(()) => Ok(Some(connection)),
        // Damage is the caller's verdict, which it takes by its own read.
        Err(error) if error::is_damaged(&error) => Ok(Some(connection)),
        Err(error) => Err(at_rest(path, error.to_string())),
    }
}

/// Current byte length of `path`'s write-ahead log (`-wal`), or `0` if absent
/// or unreadable.
#[allow(clippy::disallowed_methods)] // Substrate-owned WAL file telemetry beside remove_database.
pub fn wal_bytes(path: &Path) -> u64 {
    std::fs::metadata(sidecar(path, "-wal")).map_or(0, |meta| meta.len())
}

pub(crate) fn database_paths(path: &Path) -> [PathBuf; 4] {
    [
        path.to_path_buf(),
        sidecar(path, "-wal"),
        sidecar(path, "-shm"),
        sidecar(path, "-journal"),
    ]
}

/// The path SQLite writes a sidecar to: the database's own path with a suffix
/// appended to the file name.
fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use std::panic::{self, AssertUnwindSafe};

    use norn_testkit::scratch::Scratch;

    use super::*;

    #[test]
    fn a_reused_connection_replaces_its_previous_busy_wait_budget() {
        let (_scratch, mut database) = sealed_database("reused-busy-budget", "trial", "value");
        database
            .bound_busy_waits_until(std::time::Instant::now() + std::time::Duration::from_secs(5))
            .unwrap();
        database
            .bound_busy_waits_until(
                std::time::Instant::now() + std::time::Duration::from_millis(30),
            )
            .unwrap();
        database
            .connection
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
            .unwrap();
        let milliseconds: u64 = database
            .connection
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert!(
            milliseconds <= 30,
            "a reused connection kept an earlier request's timeout: {milliseconds}"
        );
    }

    /// A sealed, single-table database a case can hand to
    /// [`Database::recording_reads`] directly. `table` and `column` are the
    /// case's own choice, so a read of them is unmistakably its own.
    fn sealed_database(label: &str, table: &str, column: &str) -> (Scratch, Database) {
        let scratch = Scratch::new(label);
        let path = scratch.join("trial.sqlite3");
        let database = sealed_database_at(&path, table, column);
        (scratch, database)
    }

    /// [`sealed_database`], written at `path`.
    fn sealed_database_at(path: &Path, table: &str, column: &str) -> Database {
        let path = path.to_path_buf();
        let connection = match connect(&path).expect("opening the database for setup") {
            Attempt::Connected(connection) => connection,
            Attempt::Unreadable { detail } => {
                panic!("a freshly created database read as unreadable: {detail}")
            }
        };
        for statement in meta::statements() {
            connection
                .execute_batch(&statement)
                .expect("creating the meta table");
        }
        meta::put_meta(&connection, meta::STORE_EPOCH, "recording-reads-trial")
            .expect("writing the store epoch");
        connection
            .execute_batch(&format!("CREATE TABLE {table} ({column} TEXT)"))
            .expect("creating the trial table");
        connection
            .execute(&format!("INSERT INTO {table} ({column}) VALUES ('x')"), [])
            .expect("seeding the trial table");
        drop(connection);

        let read_only = connect_read_only(&path).expect("opening the trial database read-only");
        let database =
            Database::adopt(read_only, &path).expect("adopting the read-only trial database");
        assert!(
            database
                .connection()
                .is_readonly(rusqlite::MAIN_DB)
                .unwrap(),
            "a read-only open is what recording_reads records against a seal"
        );
        database
    }

    /// **A copy lands at the bytes its target names, UTF-8 or not.** A data
    /// directory whose name is not UTF-8 holds the store and its copy, and
    /// the copy connection opens the one and writes the other at exactly
    /// those names: a target spelled lossily would name a directory that is
    /// not there, and the verification would be refused every time it ran.
    /// Gated to the platforms whose filesystems take such a name.
    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging the directory and reading the copy.
    fn a_copy_connection_copies_where_the_path_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt;

        let scratch = Scratch::new("copy-not-utf8");
        let directory = scratch.join(std::ffi::OsStr::from_bytes(b"derived-\xff?#%41"));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("trial.sqlite3");
        drop(sealed_database_at(&path, "trial", "value"));
        let target = directory.join("copy.sqlite3");

        let mut copying = open_read_only_to_copy(&path, &target).expect("a copy connection");
        copying.copy_into(&target).expect("the copy");
        let copied = Connection::open(&target).unwrap();
        let value: String = copied
            .query_row("SELECT value FROM trial", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "x");
    }

    /// **Only a copy connection copies.** The store's writer, a read
    /// connection and a verification connection are each refused
    /// [`Database::copy_into`] as the refused operation, before anything is
    /// written at the target.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: finding a copy no connection should write.
    fn a_connection_not_opened_to_copy_is_refused_the_copy() {
        let (scratch, sealed) = sealed_database("copy-refused", "trial", "value");
        let path = sealed.path().to_path_buf();
        let target = scratch.join("copy.sqlite3");
        let Attempt::Connected(writable) = connect(&path).expect("the writer") else {
            panic!("the trial database read as unreadable");
        };
        let writer = Database::adopt(writable, &path).expect("the writer adopted");
        let verifying = open_read_only_to_verify(&path).expect("a verification connection");
        for (label, mut database) in [
            ("the writer", writer),
            ("a read connection", sealed),
            ("a verification connection", verifying),
        ] {
            let refused = database.copy_into(&target);
            assert!(
                matches!(
                    refused,
                    Err(DbError::Lifecycle {
                        operation: "copying the database",
                        ..
                    })
                ),
                "{label}: {refused:?}"
            );
            assert!(!target.exists(), "{label} wrote a copy");
        }
    }

    /// **A copy connection copies, and does nothing else.** Inside
    /// [`Database::copy_into`] it writes a copy of the database to the target
    /// it was opened for; outside it, it reads as a sealed connection does.
    /// It never copies to another target, never attaches anything, and never
    /// writes the database it copies.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: reading the copy the case wrote.
    fn a_copy_connection_copies_to_its_own_target_alone() {
        let (scratch, sealed) = sealed_database("copy-connection", "trial", "value");
        let path = sealed.path().to_path_buf();
        drop(sealed);
        let target = scratch.join("copy.sqlite3");
        let elsewhere = scratch.join("elsewhere.sqlite3");
        let mut copying = open_read_only_to_copy(&path, &target).expect("a copy connection");

        let plan = copying.emitted_plan("SELECT value FROM trial", []).unwrap();
        assert_eq!(plan.reads.len(), 1);
        let refused = copying.copy_into(&elsewhere);
        assert!(refused.is_err() && !elsewhere.exists(), "{refused:?}");
        for statement in [
            format!("ATTACH '{}' AS other", elsewhere.display()),
            format!("VACUUM INTO '{}'", target.display()),
            "INSERT INTO trial (value) VALUES ('y')".to_string(),
            "PRAGMA query_only = 0".to_string(),
        ] {
            assert!(
                copying.connection().execute_batch(&statement).is_err(),
                "`{statement}` ran outside the copy"
            );
        }
        assert!(
            !target.exists(),
            "a statement outside the copy wrote the target"
        );

        copying.copy_into(&target).expect("the copy");
        let copied = Connection::open(&target).unwrap();
        let value: String = copied
            .query_row("SELECT value FROM trial", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "x");
        let rows: i64 = copying
            .connection()
            .query_row("SELECT count(*) FROM trial", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1, "the copy wrote the database it copied");
    }

    #[test]
    fn explaining_keeps_the_verification_seal_even_after_a_refusal() {
        let (_scratch, sealed) = sealed_database("verify-after-plan", "trial", "value");
        let verifying = open_read_only_to_verify(sealed.path()).unwrap();
        let plan = verifying
            .emitted_plan("SELECT value FROM trial", [])
            .unwrap();
        assert_eq!(
            plan.reads,
            BTreeSet::from([ColumnRead {
                table: "trial".into(),
                column: "value".into(),
            }])
        );
        assert!(verifying.emitted_plan("PRAGMA query_only = 0", []).is_err());
        let connection = verifying.connection();
        RECORDER_INVOCATIONS.set(0);
        connection.prepare("SELECT value FROM trial").unwrap();
        assert_eq!(
            RECORDER_INVOCATIONS.get(),
            0,
            "a refusal kept recording reads"
        );
        assert!(connection.prepare("PRAGMA query_only = 0").is_err());
        assert!(connection.prepare("PRAGMA integrity_check(1)").is_err());
        let verdict: String = connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(verdict, "ok");
    }

    #[test]
    fn explaining_does_not_expire_a_cached_statement() {
        let (_scratch, database) = sealed_database("plan-cache", "trial", "value");
        let sql = "SELECT value FROM trial";
        let mut cached = database.connection().prepare_cached(sql).unwrap();
        let plan = database.emitted_plan(sql, []).unwrap();
        assert_eq!(plan.reads.len(), 1);
        let value: String = cached.query_row([], |row| row.get(0)).unwrap();
        assert_eq!(value, "x");
        assert_eq!(cached.get_status(rusqlite::StatementStatus::RePrepare), 0);
    }

    /// Capture a read before unwinding to check both the recording window
    /// and the fate of the partially collected columns.
    fn panicking_prepare(connection: &Connection) -> Result<(), DbError> {
        connection.prepare("SELECT label FROM trial").unwrap();
        panic!("a plan whose preparation panics")
    }

    #[test]
    fn a_panic_out_of_prepare_ends_recording_and_keeps_the_seal() {
        let (_scratch, database) =
            sealed_database("norn-db-recording-reads-panic", "trial", "label");

        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            database.recording_reads(panicking_prepare)
        }));
        assert!(
            outcome.is_err(),
            "the prepare closure's panic should propagate out of recording_reads"
        );

        RECORDER_INVOCATIONS.with(|count| count.set(0));
        database
            .connection()
            .prepare("SELECT label FROM trial")
            .expect("a read is still allowed on a sealed connection after the panic");
        assert_eq!(
            RECORDER_INVOCATIONS.with(|count| count.get()),
            0,
            "the panicked call kept recording reads"
        );
        assert!(
            database
                .connection()
                .prepare("PRAGMA query_only = 0")
                .is_err()
        );
        assert!(
            database
                .emitted_plan("SELECT 1", [])
                .unwrap()
                .reads
                .is_empty()
        );

        let write = database.connection().execute("DELETE FROM trial", []);
        assert!(
            write.is_err(),
            "a write is still refused on a sealed connection after the panic"
        );
    }

    /// **A counting connection counts what SQLite begins on it, on the thread
    /// that begins it.** A snapshot's `BEGIN`, the read inside it and the
    /// `ROLLBACK` that ends it are three statements SQLite runs, and each is
    /// counted. The controls are what the count does not move for: a statement
    /// run before the connection counted, a statement refused at preparation,
    /// and a statement run on the connection by another thread, which is
    /// counted on that thread instead.
    #[test]
    fn a_counting_connection_counts_each_statement_sqlite_begins_on_the_thread_running_it() {
        let (_scratch, mut database) = sealed_database("statements-begun", "trial", "value");
        let read_the_epoch = |database: &Database| {
            meta::get_meta::<String>(database.connection(), meta::STORE_EPOCH)
                .expect("the trial database records an epoch")
        };

        let before = statements_begun_on_this_thread();
        read_the_epoch(&database);
        assert_eq!(
            statements_begun_on_this_thread(),
            before,
            "a connection that does not count its statements moved the count"
        );

        database.count_statements_begun().unwrap();
        let before = statements_begun_on_this_thread();
        database.open_snapshot().expect("a snapshot opens");
        read_the_epoch(&database);
        database.close_snapshot().expect("the snapshot closes");
        assert_eq!(
            statements_begun_on_this_thread() - before,
            3,
            "the count is not the BEGIN, the read and the ROLLBACK SQLite ran"
        );

        let before = statements_begun_on_this_thread();
        assert!(
            database
                .connection()
                .execute_batch("PRAGMA query_only = 0")
                .is_err(),
            "a sealed connection relaxed its own settings"
        );
        assert_eq!(
            statements_begun_on_this_thread(),
            before,
            "a statement refused at preparation was counted as begun"
        );

        let (database, elsewhere) = std::thread::spawn(move || {
            let before = statements_begun_on_this_thread();
            read_the_epoch(&database);
            let elsewhere = statements_begun_on_this_thread() - before;
            (database, elsewhere)
        })
        .join()
        .expect("the other thread read the epoch");
        assert_eq!(
            (elsewhere, statements_begun_on_this_thread()),
            (1, before),
            "a statement was counted on a thread other than the one that ran it"
        );
        drop(database);
    }
}
