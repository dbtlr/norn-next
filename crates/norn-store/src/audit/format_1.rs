//! A history as the build that wrote format 1 left it, for the tests of what
//! this build does with one.
//!
//! **The statements are that build's own, and are never edited.** A test holds
//! them to the digest it pinned. A history made here holds what it wrote: no
//! later statement of this crate runs on it.

use std::path::Path;

use norn_db::rusqlite::{Connection, params};
use norn_db::{DurableRefusal, DurableSchema};
use norn_wire::{AuditMaxAge, HistoryId, RootIdentity, VaultName, VaultRoot};

use super::{CREATED, MAX_AGE, VAULT_NAME, VAULT_ROOT, word};

pub(super) const STATEMENTS: &[&str] = &[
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
    observed_ms     INTEGER
) STRICT",
    "CREATE INDEX records_outcome ON records (outcome)",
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

/// The digest the build that wrote format 1 pinned of its statements.
#[cfg(test)]
pub(super) const DIGEST: &str = "4e98a660c0c4ea0c";

pub(super) fn schema() -> DurableSchema {
    DurableSchema {
        operations: norn_db::schema_operations!("audit history"),
        version: 1,
        statements: norn_db::meta::statements()
            .into_iter()
            .chain(STATEMENTS.iter().map(|statement| (*statement).to_owned()))
            .collect(),
        steps: Vec::new(),
    }
}

/// Make the history `id` of format 1 at `path`, closed and with its log folded
/// in. It holds a complete record of an edit of `notes/n<index>.md` for each of
/// `started`, in UTC milliseconds, and then a recovery mark. `limit` is the age
/// limit an archive saves.
pub fn write(
    path: &Path,
    id: &HistoryId,
    (vault, root): (&VaultName, &VaultRoot),
    limit: Option<AuditMaxAge>,
    started: &[i64],
) -> Result<(), DurableRefusal> {
    let filling = |error| DurableRefusal::of("filling a history of format 1", &error);
    norn_db::create_durable(path, &schema(), id.as_str(), |connection| {
        fill(connection, (vault, root), limit, started).map_err(filling)
    })
    .map(|_| ())
}

fn fill(
    connection: &Connection,
    (vault, root): (&VaultName, &VaultRoot),
    limit: Option<AuditMaxAge>,
    started: &[i64],
) -> norn_db::rusqlite::Result<()> {
    let put = |key: &str, value: &dyn norn_db::rusqlite::ToSql| {
        connection.execute(norn_db::meta::PUT_META_SQL, params![key, value])
    };
    put(VAULT_NAME, &vault.as_str())?;
    put(VAULT_ROOT, &root.as_str())?;
    put(CREATED, &1_i64)?;
    if let Some(limit) = limit {
        put(MAX_AGE, &i64::from(limit.days()))?;
    }
    for (index, at) in started.iter().enumerate() {
        connection.execute("INSERT INTO entries (at_ms) VALUES (?1)", [at])?;
        let position = connection.last_insert_rowid();
        connection.execute(
            "INSERT INTO records (position, id, ended_ms, command, forced, root, build, detail,
                                  outcome)
             VALUES (?1, randomblob(16), ?2, 'set', 0, ?3, '0.0.0+one', 'metadata', 'complete')",
            params![
                position,
                at + 1,
                word(&RootIdentity::from_device_and_inode(7, 42))
            ],
        )?;
        connection.execute(
            "INSERT INTO targets (position, ordinal, path, change, fields, before_hash,
                                  after_hash, result)
             VALUES (?1, 0, ?2, 'edit', '[\"status\"]', zeroblob(32), zeroblob(32), 'wrote')",
            params![position, format!("notes/n{index}.md")],
        )?;
    }
    connection.execute(
        "INSERT INTO entries (at_ms, mark, facts) VALUES (2, 'recovery', '{}')",
        [],
    )?;
    Ok(())
}
