//! One vault's audit history: the tables, the statements, and what each write
//! promises (`docs/audit.md`).
//!
//! **A database of its own.** It shares no table, no transaction and no
//! connection with the projection in the rest of this crate, and it opens
//! through [`norn_db::open_durable`], which never rebuilds. Nothing the
//! projection does to its own file reaches this one.
//!
//! # What a caller cannot do
//!
//! - **Store text at the `metadata` level.** The level of a record is the
//!   [`Capture`] it is begun with, and [`Capture::Metadata`] has no place for
//!   text. No filter decides it, and no read hides anything.
//! - **Store the time of an approval.** A [`Change`] is handed the approval as
//!   it was sent, and the record keeps its random number and digest alone.
//! - **Store a value in a cause.** A [`Cause`] is a word from a closed
//!   vocabulary, a path and an operating system error number.
//! - **Lose an outcome quietly.** [`History::finish`] says when there is no
//!   pending record to finish, and accepts a repeat of the outcome it already
//!   saved, so a caller unsure of the last attempt asks again.
//!
//! # The tables, and what later readers can rely on
//!
//! `entries` is the history's order: one row for each record and each mark,
//! under a position that is never used again, even after a deletion, so a
//! cursor over positions stays valid. `records`, `targets` and `texts` hang
//! off it and leave with it. Text has a table of its own, so no list or
//! filter reads a page that holds any.
//!
//! Times are UTC milliseconds from the Unix epoch. The indexes cover a time
//! range, a record ID, an outcome, an approval, and every path a target is
//! stored with.
//!
//! JSON columns (`fields`, the folder lists, `skipped`, `cause`, `facts`) hold
//! what is shown and never filtered by, so they can gain a key without a
//! format change.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use norn_db::rusqlite::{self, Connection, OptionalExtension, Transaction, params};
use norn_db::{DurableDatabase, DurableSchema, DurableStep};
use norn_wire::{
    Approval, AuditDetail, AuditFault, AuditSettings, ContentHash, DocumentPath, FolderPath,
    HistoryId, RecordId, RootIdentity, SkipReason, VaultName, VaultRoot, Verb,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use norn_db::{
    Absence, DurableCheck, DurableRefusal, DurableStanding, EnvironmentCause, LastingCause,
    LeftFile,
};

mod age;
mod archive;
mod attempt;
mod check;
#[cfg(any(test, feature = "induced-failure"))]
pub(crate) mod format_1;
mod read;

pub use age::{AgeCutoff, Expirable, Expired, Governing, PAST_THE_LIMIT};
pub use archive::ArchiveSummary;
pub use attempt::Attempt;
pub use read::{Order, Reader, Selected, Span, Targets, TextBudget, Told};

/// The format this build writes. It changes only with a step in
/// [`schema`]'s list that brings the one before it here.
const FORMAT: i64 = 2;

/// The name the registration had when the history was archived, or created.
const VAULT_NAME: &str = "vault_name";
/// The root the registration had when the history was archived, or created.
const VAULT_ROOT: &str = "vault_root";
/// When the history was created.
const CREATED: &str = "created_ms";
/// The age limit in force when the history was archived, in days. Absent where
/// there was none, and in a history that is not archived.
const MAX_AGE: &str = "max_age_days";

/// Finds a record by its approval. One without an approval has no row here, and
/// neither has one of a change that wrote nothing, which answers no repeat. A
/// query uses the index only where it says [`MAY_HAVE_WRITTEN`] itself.
const BY_APPROVAL: &str = "CREATE INDEX records_approval ON records (approval)
    WHERE approval IS NOT NULL AND outcome <> 'refused' AND outcome <> 'failed'";

/// What a record says that may have written a file, over `records`.
const MAY_HAVE_WRITTEN: &str = "records.outcome <> 'refused' AND records.outcome <> 'failed'";

const STATEMENTS: &[&str] = &[
    "CREATE TABLE entries (
    position INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms    INTEGER NOT NULL,
    mark     TEXT,
    facts    TEXT
) STRICT",
    "CREATE INDEX entries_at ON entries (at_ms)",
    "CREATE INDEX entries_mark ON entries (mark) WHERE mark IS NOT NULL",
    "CREATE TABLE records (
    position        INTEGER PRIMARY KEY REFERENCES entries (position) ON DELETE CASCADE,
    id              BLOB NOT NULL UNIQUE,
    ended_ms        INTEGER,
    command         TEXT NOT NULL,
    forced          INTEGER NOT NULL,
    root            TEXT NOT NULL,
    build           TEXT NOT NULL,
    detail          TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    cause           TEXT,
    skipped         TEXT,
    folders_made    TEXT,
    folders_removed TEXT,
    observed_ms     INTEGER,
    approval        TEXT
) STRICT",
    "CREATE INDEX records_outcome ON records (outcome)",
    BY_APPROVAL,
    "CREATE TABLE targets (
    position     INTEGER NOT NULL REFERENCES records (position) ON DELETE CASCADE,
    ordinal      INTEGER NOT NULL,
    path         TEXT NOT NULL,
    outside_path TEXT,
    earlier_path TEXT,
    change       TEXT NOT NULL,
    fields       TEXT,
    before_hash  BLOB,
    after_hash   BLOB,
    result       TEXT,
    observed     TEXT,
    PRIMARY KEY (position, ordinal)
) STRICT, WITHOUT ROWID",
    "CREATE INDEX targets_path ON targets (path)",
    "CREATE INDEX targets_earlier_path ON targets (earlier_path) WHERE earlier_path IS NOT NULL",
    "CREATE INDEX targets_outside_path ON targets (outside_path) WHERE outside_path IS NOT NULL",
    "CREATE TABLE texts (
    position INTEGER NOT NULL,
    ordinal  INTEGER NOT NULL,
    before   BLOB,
    after    BLOB,
    PRIMARY KEY (position, ordinal)
) STRICT",
    // The records that are deleted and whose text is not yet, which can take
    // many steps.
    "CREATE TABLE texts_left (position INTEGER PRIMARY KEY) STRICT",
];

/// What tells one state of a history's files from another
/// ([`History::stamp_of_the_files`]).
pub type Stamp = Vec<(PathBuf, [i64; 5])>;

fn schema() -> DurableSchema {
    DurableSchema {
        operations: norn_db::schema_operations!("audit history"),
        version: FORMAT,
        statements: norn_db::meta::statements()
            .into_iter()
            .chain(STATEMENTS.iter().map(|statement| (*statement).to_owned()))
            .collect(),
        steps: vec![DurableStep {
            from: 1,
            statements: vec![
                "ALTER TABLE records ADD COLUMN approval TEXT".to_owned(),
                BY_APPROVAL.to_owned(),
            ],
        }],
    }
}

/// A closed vocabulary stored as text, with the words it is stored as.
macro_rules! stored_words {
    ($(#[$doc:meta])* $name:ident { $($(#[$member_doc:meta])* $member:ident => $word:literal,)+ }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
        pub enum $name {
            $($(#[$member_doc])* #[serde(rename = $word)] $member,)+
        }

        impl $name {
            /// Every member, in declaration order.
            pub const ALL: &[$name] = &[$($name::$member,)+];

            /// The word a history stores it as.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$member => $word,)+
                }
            }
        }
    };
}

stored_words! {
    /// What a change came to. A record is `pending` until one is saved.
    Outcome {
        /// Every target was written or already stood as the plan wanted, and
        /// at least one was written.
        Complete => "complete",
        /// Every target already stood as the plan wanted.
        Unchanged => "unchanged",
        /// A check refused the plan, and no target was written.
        Refused => "refused",
        /// Norn stopped before it wrote any target, for a cause other than a
        /// check.
        Failed => "failed",
        /// Norn stopped part-way and knows which targets it wrote.
        Interrupted => "interrupted",
        /// Norn cannot say what it wrote.
        Unknown => "unknown",
    }
}

/// The word a record stores until it has an [`Outcome`].
const PENDING: &str = "pending";

stored_words! {
    /// What a target came to.
    TargetResult {
        /// This change wrote it.
        Wrote => "wrote",
        /// It already stood as the plan wanted.
        Already => "already",
        /// This change did not write it.
        NotWritten => "not_written",
        /// Norn cannot say.
        Unknown => "unknown",
    }
}

stored_words! {
    /// What a target held when a record left pending was settled. It never
    /// says who wrote it.
    Observed {
        /// It matches the planned state.
        Planned => "planned",
        /// It matches the earlier state.
        Earlier => "earlier",
        /// It holds something else.
        Other => "other",
        /// Nothing stands there.
        Absent => "absent",
        /// It could not be read.
        Unreadable => "unreadable",
    }
}

stored_words! {
    /// What kind of change a target is.
    ChangeKind {
        /// A file where none stood.
        Create => "create",
        /// New content at the same path.
        Edit => "edit",
        /// The file moves here from its earlier path.
        Move => "move",
        /// The file goes.
        Delete => "delete",
    }
}

stored_words! {
    /// Why a change did not complete, in a closed vocabulary: a word here can
    /// carry no field value and no note text.
    CauseKind {
        /// A target held neither its earlier state nor its planned one.
        Drifted => "drifted",
        /// A condition the plan carried did not hold.
        ConditionFailed => "condition_failed",
        /// A result would break the vault's schema.
        SchemaViolation => "schema_violation",
        /// The plan is not what its own operations do.
        PlanInvalid => "plan_invalid",
        /// Something stood where a file was to be created.
        NameTaken => "name_taken",
        /// Other notes matched than the plan expected, or which matched was
        /// not known.
        MatchSet => "match_set",
        /// Another writer changed a target while it was being written.
        ForeignEdit => "foreign_edit",
        /// The vault's root was another directory.
        RootChanged => "root_changed",
        /// The file system or the database refused.
        Io => "io",
        /// The host was stopping, or its work was withdrawn.
        Stopped => "stopped",
        /// The host met a fault of its own.
        Fault => "fault",
    }
}

/// Why a change did not complete. It has no room for a message, since a
/// message can quote what a note holds.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Cause {
    pub kind: CauseKind,
    /// The target it was met at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<DocumentPath>,
    /// The earlier path of each moved file that still stands, where the
    /// change stopped after the file was written at its new path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<DocumentPath>,
    /// The operating system's error number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_error: Option<i32>,
}

impl Cause {
    /// A cause of `kind`, met at no one target.
    pub const fn of(kind: CauseKind) -> Self {
        Cause {
            kind,
            path: None,
            left: Vec::new(),
            os_error: None,
        }
    }

    /// The cause met at `path`.
    #[must_use]
    pub fn at(mut self, path: DocumentPath) -> Self {
        self.path = Some(path);
        self
    }

    /// The cause of a change that left the earlier paths `left` standing.
    #[must_use]
    pub fn leaving(mut self, left: Vec<DocumentPath>) -> Self {
        self.left = left;
        self
    }

    /// The cause with the operating system's error number.
    #[must_use]
    pub const fn with_os_error(mut self, code: i32) -> Self {
        self.os_error = Some(code);
        self
    }
}

/// One target of a change, as planned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    /// The file's vault path. For a schema outside the vault, the path the
    /// plan uses for it, where no file need stand.
    pub path: DocumentPath,
    /// The file itself, absolute, where it is a schema outside the vault, and
    /// `None` for every file in the vault. It is stored as text, and one that
    /// is not UTF-8 refuses the save: a record must not name another file.
    pub outside: Option<PathBuf>,
    /// Where the file stood before a move.
    pub earlier_path: Option<DocumentPath>,
    pub change: ChangeKind,
    /// The names of the fields the change touches, never their values.
    pub fields: Vec<String>,
    /// The hash of the whole file before, or `None` where none stood.
    pub before: Option<ContentHash>,
    /// The hash of the whole file after, or `None` where none stands.
    pub after: Option<ContentHash>,
}

/// One request to change a vault, as it reached the applier.
#[derive(Clone, Debug)]
pub struct Change<'a> {
    /// The record's ID, minted by the caller ([`mint_record_id`]), so a save
    /// that was refused and landed all the same can still be found.
    pub id: &'a RecordId,
    pub started: SystemTime,
    pub command: Verb,
    pub forced: bool,
    pub root: &'a RootIdentity,
    pub build: &'a str,
    /// The approval the request carried. Its time is not stored.
    pub approval: Option<&'a Approval>,
    /// How many findings a repair skipped, by reason. Empty for anything else.
    pub skipped: &'a [(SkipReason, u64)],
    pub targets: &'a [Target],
}

/// The whole text of one target, before and after.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TargetText {
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

/// How much a record stores, which decides its detail level.
pub enum Capture<'a> {
    /// What the [`Change`] itself says. There is nowhere to hand text over.
    Metadata,
    /// Also the text this answers for each target, asked once per target by
    /// its place in [`Change::targets`], so one target's text is held at a
    /// time.
    Full(&'a mut dyn FnMut(usize) -> TargetText),
}

impl Capture<'_> {
    fn detail(&self) -> AuditDetail {
        match self {
            Capture::Metadata => AuditDetail::Metadata,
            Capture::Full(_) => AuditDetail::Full,
        }
    }
}

/// How a change ended.
#[derive(Clone, Debug)]
pub struct Ending<'a> {
    pub ended: SystemTime,
    pub outcome: Outcome,
    pub cause: Option<&'a Cause>,
    /// What each target came to, in the order of [`Change::targets`].
    pub results: &'a [TargetResult],
    pub folders_made: &'a [FolderPath],
    pub folders_removed: &'a [FolderPath],
}

/// Why a change was saved without ever being pending.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unwritten {
    /// A check refused the plan.
    Refused,
    /// It failed before any target was written.
    Failed,
}

/// Something that happened to a history and is not a change. It is stored as
/// its kind and its facts, so the facts carry no tag.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Mark {
    /// The first entry of a history that replaced another.
    Gap {
        earlier: HistoryId,
        cause: AuditFault,
        /// The directory the earlier history's files are in.
        files: String,
        /// The outcomes the host still knew and the earlier history could not
        /// take. That history holds each of these records as pending, or not
        /// at all.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        unsaved: Vec<KnownOutcome>,
    },
    /// The registration's root moved.
    Root { from: VaultRoot, to: VaultRoot },
    /// The vault's audit settings changed.
    Settings {
        from: AuditSettings,
        to: AuditSettings,
    },
    /// A recovery found the history usable.
    Recovery {
        /// Why it had last refused, where that was known.
        #[serde(skip_serializing_if = "Option::is_none")]
        cause: Option<AuditFault>,
        /// Whether its log was gone, so entries saved before this mark may be
        /// missing.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        log_missing: bool,
        /// The outcomes the host still knew of changes this history has no
        /// record of, as one put back from a backup may not.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        unsaved: Vec<KnownOutcome>,
    },
}

/// The outcome of one change, known to a host and not to the change's record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct KnownOutcome {
    pub id: RecordId,
    pub outcome: Outcome,
}

impl Mark {
    /// The word a history stores the mark's kind as.
    pub const fn kind(&self) -> &'static str {
        match self {
            Mark::Gap { .. } => "gap",
            Mark::Root { .. } => "root",
            Mark::Settings { .. } => "settings",
            Mark::Recovery { .. } => "recovery",
        }
    }
}

/// One file of a history, as it stands on the disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryFile {
    pub name: String,
    pub bytes: u64,
    pub hash: ContentHash,
}

/// A record that has no saved outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingRecord {
    pub id: RecordId,
    /// The root the change was made against.
    pub root: RootIdentity,
    /// Its targets, in the order they were handed over.
    pub targets: Vec<Target>,
}

/// Why a history did not save or read something.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuditError {
    /// The database refused.
    Refused(DurableRefusal),
    /// No record of this ID is pending. Nothing was saved.
    NotPending,
    /// The caller named another number of targets than the record holds.
    /// Nothing was saved.
    TargetCount { recorded: usize, given: usize },
}

impl From<DurableRefusal> for AuditError {
    fn from(refusal: DurableRefusal) -> Self {
        AuditError::Refused(refusal)
    }
}

impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuditError::Refused(refusal) => refusal.fmt(f),
            AuditError::NotPending => f.write_str("no pending record has this ID"),
            AuditError::TargetCount { recorded, given } => write!(
                f,
                "the record holds {recorded} targets and {given} were named"
            ),
        }
    }
}

impl std::error::Error for AuditError {}

/// A random ID for a new history.
pub fn mint_history_id() -> Result<HistoryId, DurableRefusal> {
    norn_db::mint_an_identity()
        .map(|minted| HistoryId::new(minted).expect("a minted identity is 32 hex digits"))
}

/// A random ID for a new record.
pub fn mint_record_id() -> Result<RecordId, DurableRefusal> {
    norn_db::mint_an_identity()
        .map(|minted| RecordId::new(minted).expect("a minted identity is 32 hex digits"))
}

/// One vault's open audit history.
///
/// Every write is one commit that is on the disk when the call returns.
#[derive(Debug)]
pub struct History {
    database: DurableDatabase,
    id: HistoryId,
}

impl History {
    /// Create the history `id` at `path`, on the disk when this returns.
    pub fn create(
        path: &Path,
        id: &HistoryId,
        vault: &VaultName,
        root: &VaultRoot,
        at: SystemTime,
    ) -> Result<Self, AuditError> {
        Self::create_with(path, id, (vault, root), at, None)
    }

    /// [`History::create`], with `gap` as the history's first entry, in the
    /// commit that makes it.
    pub fn create_after_a_gap(
        path: &Path,
        id: &HistoryId,
        of: (&VaultName, &VaultRoot),
        at: SystemTime,
        gap: &Mark,
    ) -> Result<Self, AuditError> {
        Self::create_with(path, id, of, at, Some(gap))
    }

    fn create_with(
        path: &Path,
        id: &HistoryId,
        (vault, root): (&VaultName, &VaultRoot),
        at: SystemTime,
        first: Option<&Mark>,
    ) -> Result<Self, AuditError> {
        let database = norn_db::create_durable(path, &schema(), id.as_str(), |transaction| {
            put(transaction, VAULT_NAME, vault.as_str())?;
            put(transaction, VAULT_ROOT, root.as_str())?;
            put(transaction, CREATED, milliseconds(at))?;
            match first {
                Some(mark) => insert_mark(transaction, at, mark),
                None => Ok(()),
            }
        })?;
        Ok(History {
            database,
            id: id.clone(),
        })
    }

    /// Open the history `id` at `path`, migrating an older format. Every
    /// other disagreement is refused with the files as they stood.
    pub fn open(path: &Path, id: &HistoryId) -> Result<Self, DurableRefusal> {
        Ok(History {
            database: norn_db::open_durable(path, &schema(), id.as_str())?,
            id: id.clone(),
        })
    }

    /// [`History::open`], beside another handle of this process on the same
    /// history ([`norn_db::open_durable_beside`]).
    pub fn open_beside(path: &Path, id: &HistoryId) -> Result<Self, DurableRefusal> {
        Ok(History {
            database: norn_db::open_durable_beside(path, &schema(), id.as_str())?,
            id: id.clone(),
        })
    }

    /// [`History::open`] for a recovery, which has checked the history and
    /// opens it past what is remembered against it
    /// ([`norn_db::open_past_the_refusal`]).
    pub fn open_past_the_refusal(path: &Path, id: &HistoryId) -> Result<Self, DurableRefusal> {
        Ok(History {
            database: norn_db::open_past_the_refusal(path, &schema(), id.as_str())?,
            id: id.clone(),
        })
    }

    /// Check the whole history at `path`, whatever is remembered against it,
    /// and change none of its files ([`norn_db::check_durable`]).
    ///
    /// `held` says that this process holds an open handle on it.
    pub fn check(path: &Path, id: &HistoryId, held: bool) -> Result<DurableCheck, DurableRefusal> {
        norn_db::check_durable(path, &schema(), id.as_str(), held, check::hold_to_the_rules)
    }

    /// Every file in the directory of the history at `path`, by name. No
    /// handle of this process may hold the history
    /// ([`norn_db::read_each_file`]).
    pub fn files(path: &Path) -> Result<Vec<HistoryFile>, DurableRefusal> {
        let mut files = Vec::new();
        norn_db::read_each_file(path, |name, bytes, content| {
            let mut hasher = Sha256::new();
            let mut chunk = vec![0; 64 * 1024];
            loop {
                match content.read(&mut chunk)? {
                    0 => break,
                    read => hasher.update(&chunk[..read]),
                }
            }
            files.push(HistoryFile {
                name: name.to_string_lossy().into_owned(),
                bytes,
                hash: ContentHash::from_sha256(hasher.finalize().into()),
            });
            Ok(())
        })?;
        Ok(files)
    }

    /// Judge the history at `path` for [`History::open`] without changing a
    /// file ([`norn_db::inspect_durable_at_rest`]).
    pub fn inspect_at_rest(path: &Path, id: &HistoryId) -> Result<DurableStanding, DurableRefusal> {
        norn_db::inspect_durable_at_rest(path, &schema(), id.as_str())
    }

    /// [`History::inspect_at_rest`], whatever is remembered against the
    /// history: what stands there now.
    pub fn inspect_past_the_refusal(
        path: &Path,
        id: &HistoryId,
    ) -> Result<DurableStanding, DurableRefusal> {
        norn_db::inspect_past_the_refusal(path, &schema(), id.as_str())
    }

    /// Whether the log of the history at `path` is gone, so entries saved last
    /// may be missing ([`norn_db::log_is_missing`]).
    pub fn log_is_missing(path: &Path) -> Result<bool, DurableRefusal> {
        norn_db::log_is_missing(path)
    }

    /// Whether the history at `path` may lack entries saved last, because its
    /// log is gone, cut short or damaged. No handle of this process may hold
    /// the history ([`norn_db::log_lacks_entries`]).
    pub fn log_lacks_entries(path: &Path) -> Result<bool, DurableRefusal> {
        norn_db::log_lacks_entries(path)
    }

    /// What tells one state of the files of the history at `path` from
    /// another without reading them ([`norn_db::stamp_of_the_files`]).
    pub fn stamp_of_the_files(path: &Path) -> Result<Stamp, DurableRefusal> {
        norn_db::stamp_of_the_files(path)
    }

    /// What is remembered against the history at `path`.
    pub fn remembered_refusal(path: &Path) -> Result<Option<LastingCause>, DurableRefusal> {
        norn_db::remembered_refusal(path)
    }

    /// Remember that the history at `path` was found damaged or lost
    /// ([`norn_db::remember_refusal`]). Its own directory is not touched.
    pub fn remember_refusal(
        path: &Path,
        cause: LastingCause,
        detail: &str,
    ) -> Result<(), DurableRefusal> {
        norn_db::remember_refusal(path, cause, detail)
    }

    /// [`History::remember_refusal`], in place of what was remembered before
    /// ([`norn_db::replace_refusal`]).
    pub fn replace_refusal(
        path: &Path,
        cause: LastingCause,
        detail: &str,
    ) -> Result<(), DurableRefusal> {
        norn_db::replace_refusal(path, cause, detail)
    }

    /// Forget what [`History::remember_refusal`] recorded.
    pub fn forget_refusal(path: &Path) -> Result<(), DurableRefusal> {
        norn_db::forget_refusal(path)
    }

    /// Close the history with its files as they stand
    /// ([`DurableDatabase::abandon`]).
    pub fn abandon(self) {
        self.database.abandon();
    }

    pub fn id(&self) -> &HistoryId {
        &self.id
    }

    /// Whether the files this handle opened still stand at their names and
    /// are their owner's alone ([`DurableDatabase::stands`]).
    pub fn stands(&self) -> Result<bool, DurableRefusal> {
        self.database.stands()
    }

    /// Commits this handle has made.
    pub fn commits(&self) -> u64 {
        self.database.commits()
    }

    #[cfg(feature = "induced-failure")]
    pub(crate) fn connection_out_of_band(&self) -> &Connection {
        self.database.connection()
    }

    #[cfg(feature = "induced-failure")]
    pub(crate) fn database_out_of_band(&self) -> &norn_db::Database {
        self.database.database()
    }

    /// Rows this handle has inserted, updated or deleted.
    pub fn rows_changed(&self) -> u64 {
        self.database.rows_changed()
    }

    /// Save `change` as pending, with every target.
    ///
    /// Until this returns `Ok`, nothing of the change may be published. After
    /// an `Err` the record can still have landed ([`DurableDatabase::write`]):
    /// a caller that then writes nothing says so with [`History::finish`]
    /// before its next change, where [`AuditError::NotPending`] means it had
    /// not landed.
    pub fn begin(&mut self, change: &Change<'_>, capture: Capture<'_>) -> Result<(), AuditError> {
        self.database
            .write("saving a change record", |transaction| {
                insert_change(transaction, change, capture, PENDING, None, None)
            })
    }

    /// Save a change that never began writing, in one commit.
    pub fn save_unwritten(
        &mut self,
        change: &Change<'_>,
        capture: Capture<'_>,
        ended: SystemTime,
        why: Unwritten,
        cause: &Cause,
    ) -> Result<(), AuditError> {
        let outcome = match why {
            Unwritten::Refused => Outcome::Refused,
            Unwritten::Failed => Outcome::Failed,
        };
        self.database
            .write("saving a change record", |transaction| {
                insert_change(
                    transaction,
                    change,
                    capture,
                    outcome.as_str(),
                    Some((ended, cause)),
                    Some(TargetResult::NotWritten),
                )
            })
    }

    /// Save how the pending record `id` ended.
    ///
    /// Saving the outcome a record already has is no error, so a caller that
    /// does not know whether its last attempt landed makes it again.
    pub fn finish(&mut self, id: &RecordId, ending: &Ending<'_>) -> Result<(), AuditError> {
        const SAVING: &str = "saving a change's outcome";
        self.database.write(SAVING, |transaction| {
            let position = match record_state(transaction, id)? {
                Some((position, outcome)) if outcome == PENDING => position,
                Some((_, outcome)) if outcome == ending.outcome.as_str() => return Ok(()),
                _ => return Err(AuditError::NotPending),
            };
            run(
                transaction,
                SAVING,
                "UPDATE records SET ended_ms = ?2, outcome = ?3, cause = ?4, folders_made = ?5,
                        folders_removed = ?6
                  WHERE position = ?1",
                params![
                    position,
                    milliseconds(ending.ended),
                    ending.outcome.as_str(),
                    ending.cause.map(json),
                    json_list(ending.folders_made),
                    json_list(ending.folders_removed),
                ],
            )?;
            update_targets(
                transaction,
                position,
                "UPDATE targets SET result = ?3 WHERE position = ?1 AND ordinal = ?2",
                ending.results.iter().map(|result| result.as_str()),
            )
        })
    }

    /// Settle the record `id`, left pending by a host that stopped, as
    /// `unknown`, with what each target held at `at`.
    ///
    /// The observation is stored apart from the results, which become
    /// `unknown` whatever was seen.
    pub fn settle(
        &mut self,
        id: &RecordId,
        at: SystemTime,
        observed: &[Observed],
    ) -> Result<(), AuditError> {
        const SETTLING: &str = "settling a pending record";
        self.database.write(SETTLING, |transaction| {
            let position = match record_state(transaction, id)? {
                Some((position, outcome)) if outcome == PENDING => position,
                _ => return Err(AuditError::NotPending),
            };
            run(
                transaction,
                SETTLING,
                "UPDATE records SET outcome = 'unknown', observed_ms = ?2 WHERE position = ?1",
                params![position, milliseconds(at)],
            )?;
            update_targets(
                transaction,
                position,
                "UPDATE targets SET result = 'unknown', observed = ?3
                  WHERE position = ?1 AND ordinal = ?2",
                observed.iter().map(|seen| seen.as_str()),
            )
        })
    }

    /// Save `mark` as the history's newest entry.
    ///
    /// A change of settings also takes back a limit that an unregistration
    /// saved and then did not finish, so no later one can be judged by it.
    pub fn mark(&mut self, at: SystemTime, mark: &Mark) -> Result<(), AuditError> {
        self.database.write("saving a mark", |transaction| {
            if let Mark::Settings { .. } = mark {
                archive::forget_the_limit(transaction)?;
            }
            insert_mark(transaction, at, mark)
        })
    }

    /// Every pending record, oldest first. The work follows how many there
    /// are, never the length of the history.
    pub fn pending(&self) -> Result<Vec<PendingRecord>, AuditError> {
        const READING: &str = "reading the pending records";
        let refused = |error| DurableRefusal::of(READING, &error);
        let connection = self.database.connection();
        let mut records = connection.prepare_cached(PENDING_SQL).map_err(refused)?;
        let mut targets = connection
            .prepare_cached(PENDING_TARGETS_SQL)
            .map_err(refused)?;
        records
            .query_map([], |row| {
                let position: i64 = row.get(0)?;
                Ok(PendingRecord {
                    id: RecordId::from_bytes(row.get(1)?),
                    root: from_word(2, &row.get::<_, String>(2)?)?,
                    targets: targets
                        .query_map([position], read_target)?
                        .collect::<rusqlite::Result<_>>()?,
                })
            })
            .and_then(Iterator::collect)
            .map_err(|error| refused(error).into())
    }
}

const PENDING_SQL: &str =
    "SELECT position, id, root FROM records WHERE outcome = 'pending' ORDER BY position";

const PENDING_TARGETS_SQL: &str =
    "SELECT path, outside_path, earlier_path, change, fields, before_hash, after_hash
       FROM targets WHERE position = ?1 ORDER BY ordinal";

const RECORD_STATE_SQL: &str = "SELECT position, outcome FROM records WHERE id = ?1";

/// Where the record `id` stands in the order, and its outcome.
fn record_state(
    connection: &Connection,
    id: &RecordId,
) -> Result<Option<(i64, String)>, AuditError> {
    connection
        .prepare_cached(RECORD_STATE_SQL)
        .and_then(|mut statement| {
            statement
                .query_row([id.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
        })
        .map_err(|error| DurableRefusal::of("finding a change record", &error).into())
}

fn insert_change(
    transaction: &Transaction<'_>,
    change: &Change<'_>,
    mut capture: Capture<'_>,
    outcome: &str,
    ended: Option<(SystemTime, &Cause)>,
    result: Option<TargetResult>,
) -> Result<(), AuditError> {
    const SAVING: &str = "saving a change record";
    let position = insert_entry(transaction, change.started, None)?;
    let skipped: BTreeMap<String, u64> = change
        .skipped
        .iter()
        .map(|(reason, count)| (word(reason), *count))
        .collect();
    run(
        transaction,
        SAVING,
        "INSERT INTO records (position, id, ended_ms, command, forced, root, build, detail,
                              outcome, cause, skipped, approval)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            position,
            change.id.to_bytes(),
            ended.map(|(at, _)| milliseconds(at)),
            change.command.as_str(),
            change.forced,
            word(change.root),
            change.build,
            capture.detail().as_str(),
            outcome,
            ended.map(|(_, cause)| json(cause)),
            (!skipped.is_empty()).then(|| json(&skipped)),
            attempt::stored(change).as_ref().map(Approval::as_str),
        ],
    )?;
    for (ordinal, target) in change.targets.iter().enumerate() {
        let outside = target.outside.as_deref().map(outside_text).transpose()?;
        run(
            transaction,
            SAVING,
            "INSERT INTO targets (position, ordinal, path, outside_path, earlier_path, change,
                                  fields, before_hash, after_hash, result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                position,
                ordinal,
                target.path.as_str(),
                outside,
                target.earlier_path.as_ref().map(DocumentPath::as_str),
                target.change.as_str(),
                json_list(&target.fields),
                target.before.as_ref().map(digest),
                target.after.as_ref().map(digest),
                result.map(TargetResult::as_str),
            ],
        )?;
        if let Capture::Full(text) = &mut capture {
            let text = text(ordinal);
            run(
                transaction,
                SAVING,
                "INSERT INTO texts (position, ordinal, before, after) VALUES (?1, ?2, ?3, ?4)",
                params![position, ordinal, text.before, text.after],
            )?;
        }
    }
    Ok(())
}

/// The text a target's outside path is stored as, or a refusal where it has
/// none.
fn outside_text(path: &Path) -> Result<&str, DurableRefusal> {
    path.to_str().ok_or_else(|| DurableRefusal::Environment {
        cause: EnvironmentCause::Io,
        detail: "the path of the schema outside the vault is not UTF-8, so no record can name it"
            .to_owned(),
    })
}

/// Take the next place in the order, for a record or for a mark.
fn insert_entry(
    transaction: &Connection,
    at: SystemTime,
    mark: Option<(&str, &str)>,
) -> Result<i64, AuditError> {
    let (kind, facts) = mark.unzip();
    run(
        transaction,
        "taking a place in the history",
        "INSERT INTO entries (at_ms, mark, facts) VALUES (?1, ?2, ?3)",
        params![milliseconds(at), kind, facts],
    )?;
    Ok(transaction.last_insert_rowid())
}

fn insert_mark(transaction: &Connection, at: SystemTime, mark: &Mark) -> Result<(), AuditError> {
    insert_entry(transaction, at, Some((mark.kind(), &json(mark)))).map(|_| ())
}

/// Write one word to each target of the record at `position`, in order, or
/// nothing where the record holds another number of targets.
fn update_targets<'w>(
    transaction: &Transaction<'_>,
    position: i64,
    sql: &str,
    words: impl ExactSizeIterator<Item = &'w str>,
) -> Result<(), AuditError> {
    const SAVING: &str = "saving what the targets came to";
    let recorded: usize = transaction
        .prepare_cached("SELECT count(*) FROM targets WHERE position = ?1")
        .and_then(|mut statement| statement.query_row([position], |row| row.get(0)))
        .map_err(|error| DurableRefusal::of(SAVING, &error))?;
    if recorded != words.len() {
        return Err(AuditError::TargetCount {
            recorded,
            given: words.len(),
        });
    }
    for (ordinal, word) in words.enumerate() {
        run(transaction, SAVING, sql, params![position, ordinal, word])?;
    }
    Ok(())
}

fn run(
    connection: &Connection,
    operation: &'static str,
    sql: &str,
    parameters: impl rusqlite::Params,
) -> Result<(), AuditError> {
    connection
        .prepare_cached(sql)
        .and_then(|mut statement| statement.execute(parameters))
        .map(|_| ())
        .map_err(|error| DurableRefusal::of(operation, &error).into())
}

/// Write one of the history's pinned scalars.
fn put(connection: &Connection, key: &str, value: impl rusqlite::ToSql) -> Result<(), AuditError> {
    run(
        connection,
        "saving what the history knows of its vault",
        norn_db::meta::PUT_META_SQL,
        params![key, value],
    )
}

fn read_target(row: &rusqlite::Row<'_>) -> rusqlite::Result<Target> {
    let path = |column: usize, text: String| {
        DocumentPath::new(text).map_err(|error| unreadable(column, error))
    };
    let hash = |column: usize| -> rusqlite::Result<Option<ContentHash>> {
        Ok(row
            .get::<_, Option<[u8; 32]>>(column)?
            .map(ContentHash::from_sha256))
    };
    Ok(Target {
        path: path(0, row.get(0)?)?,
        outside: row.get::<_, Option<String>>(1)?.map(PathBuf::from),
        earlier_path: row
            .get::<_, Option<String>>(2)?
            .map(|text| path(2, text))
            .transpose()?,
        change: from_word(3, &row.get::<_, String>(3)?)?,
        fields: row
            .get::<_, Option<String>>(4)?
            .map(|text| from_json(4, &text))
            .transpose()?
            .unwrap_or_default(),
        before: hash(5)?,
        after: hash(6)?,
    })
}

/// A stored value no build of this format writes, which reads as damage.
fn unreadable(
    column: usize,
    error: impl std::error::Error + Send + Sync + 'static,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(error))
}

fn from_json<T: serde::de::DeserializeOwned>(column: usize, text: &str) -> rusqlite::Result<T> {
    serde_json::from_str(text).map_err(|error| unreadable(column, error))
}

/// The member of a flat vocabulary that `word` spells ([`word`]).
fn from_word<T: serde::de::DeserializeOwned>(column: usize, word: &str) -> rusqlite::Result<T> {
    from_json(column, &json(word))
}

fn json(value: &(impl Serialize + ?Sized)) -> String {
    serde_json::to_string(value).expect("an audit value is plain data with text keys")
}

/// A list as JSON, or nothing for an empty one, which most are.
fn json_list<T: Serialize>(list: &[T]) -> Option<String> {
    (!list.is_empty()).then(|| json(list))
}

/// The text a wire type that is one string serializes as.
fn word(member: &impl Serialize) -> String {
    match serde_json::to_value(member) {
        Ok(serde_json::Value::String(word)) => word,
        other => unreachable!("a flat vocabulary serializes as a string: {other:?}"),
    }
}

fn digest(hash: &ContentHash) -> [u8; 32] {
    norn_wire::hex::decode_array(hash.hex()).expect("a content hash is 64 hex digits")
}

/// `at` in UTC milliseconds from the Unix epoch, negative before it. A clock
/// past what the column holds is stored as the furthest time that fits.
pub fn milliseconds(at: SystemTime) -> i64 {
    let count = |span: std::time::Duration| i64::try_from(span.as_millis()).unwrap_or(i64::MAX);
    match at.duration_since(UNIX_EPOCH) {
        Ok(since) => count(since),
        Err(before) => -count(before.duration()),
    }
}

#[cfg(test)]
#[path = "audit/tests.rs"]
mod tests;
