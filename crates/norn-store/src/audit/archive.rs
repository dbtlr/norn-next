//! What a history keeps of its vault once no registration names it, and what a
//! list of archives shows of it.

use std::path::Path;

use norn_db::rusqlite::{self, Connection, named_params};
use norn_db::{DurableRefusal, LeftFile};
use norn_wire::{AuditMaxAge, HistoryId, VaultName, VaultRoot};

use super::age::saved_limit;
use super::{
    AgeCutoff, AuditError, CREATED, DurableStanding, History, MAX_AGE, PAST_THE_LIMIT, Reader,
    VAULT_NAME, VAULT_ROOT, put, run, unreadable,
};

/// What a history says of itself, without a record of it being read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveSummary {
    /// The vault's name when the history was archived, or when it was created
    /// where nothing was saved since.
    pub vault: VaultName,
    /// Its root, on the same terms.
    pub root: VaultRoot,
    /// The age limit saved in it. `None` keeps its records forever.
    pub max_age: Option<AuditMaxAge>,
    /// When it was created, in UTC milliseconds.
    pub created_ms: i64,
    /// The records the limit still keeps.
    pub records: u64,
    /// When the oldest and the newest of them started.
    pub started_ms: Option<(i64, i64)>,
    /// The last place in its order the history gave out. No deletion takes it
    /// back.
    pub last_position: i64,
}

impl History {
    /// Save what the history must still say once its registration is gone:
    /// the vault's last name and root, and the age limit in force.
    pub fn archive(
        &mut self,
        vault: &VaultName,
        root: &VaultRoot,
        limit: Option<AuditMaxAge>,
    ) -> Result<(), AuditError> {
        self.database
            .write("saving what the archive keeps", |transaction| {
                put(transaction, VAULT_NAME, vault.as_str())?;
                put(transaction, VAULT_ROOT, root.as_str())?;
                match limit {
                    Some(limit) => put(transaction, MAX_AGE, i64::from(limit.days())),
                    None => forget_the_limit(transaction),
                }
            })
    }

    /// Judge the archive at `path` without changing a file
    /// ([`norn_db::inspect_durable_unused`]).
    pub fn inspect_archive(path: &Path, id: &HistoryId) -> Result<DurableStanding, DurableRefusal> {
        norn_db::inspect_durable_unused(path, &super::schema(), id.as_str())
    }

    /// What the archive at `path` says of itself at `now`. It changes no file,
    /// and an older format says it as it stands. `found_whole` is as
    /// [`History::read_archive`] takes it.
    pub fn archive_summary(
        path: &Path,
        id: &HistoryId,
        found_whole: bool,
        now: std::time::SystemTime,
    ) -> Result<ArchiveSummary, DurableRefusal> {
        let known = norn_db::Formats::Known;
        let read = super::read::in_one_snapshot(|reader| reader.summary(now));
        norn_db::read_durable_unused(
            path,
            &super::schema(),
            id.as_str(),
            found_whole,
            known,
            read,
        )
    }

    /// Bring the archive at `path` to this build's format, whole or not at all,
    /// and close it. It opens the archive to write, so the caller keeps every
    /// reader of it away. `found_whole` is as [`History::read_archive`] takes
    /// it.
    pub fn migrate_archive(
        path: &Path,
        id: &HistoryId,
        found_whole: bool,
    ) -> Result<(), DurableRefusal> {
        match found_whole {
            true => History::open_past_the_refusal(path, id),
            false => History::open(path, id),
        }
        .map(drop)
    }

    /// What is left of the history at `path` on the disk
    /// ([`norn_db::files_left`]).
    pub fn files_left(path: &Path) -> Result<Vec<LeftFile>, DurableRefusal> {
        norn_db::files_left(path)
    }

    /// Whether the history at `path` is being purged ([`norn_db::is_purged`]).
    pub fn is_purged(path: &Path) -> Result<bool, DurableRefusal> {
        norn_db::is_purged(path)
    }

    /// Hide the history at `path` for good, ahead of its deletion
    /// ([`norn_db::mark_purged`]).
    pub fn mark_purged(path: &Path) -> Result<(), DurableRefusal> {
        norn_db::mark_purged(path)
    }

    /// Delete the marked history at `path` ([`norn_db::finish_purge`]).
    pub fn finish_purge(path: &Path, reached: impl Fn(&'static str)) -> Result<(), DurableRefusal> {
        norn_db::finish_purge(path, reached)
    }

    /// Every history in `above`, ascending: those with a directory, and those
    /// whose directory is gone while a file beside it stands. None that is
    /// being purged ([`norn_db::directories_known`]).
    pub fn ids_under(above: &Path) -> Result<Vec<HistoryId>, DurableRefusal> {
        let names = norn_db::directories_known(above)?;
        Ok(names
            .into_iter()
            .filter_map(|name| HistoryId::new(name).ok())
            .collect())
    }

    /// The name of every directory in `above` whose history is being purged
    /// ([`norn_db::purges_left`]).
    pub fn purges_left(above: &Path) -> Result<Vec<HistoryId>, DurableRefusal> {
        let names = norn_db::purges_left(above)?;
        Ok(names
            .into_iter()
            .filter_map(|name| HistoryId::new(name).ok())
            .collect())
    }
}

impl Reader<'_> {
    /// What the history says of itself at `now`. It reads no record beyond
    /// those past the limit, and nothing that a format after the first added.
    pub fn summary(&self, now: std::time::SystemTime) -> Result<ArchiveSummary, DurableRefusal> {
        summary(self.connection(), now)
            .map_err(|error| DurableRefusal::of("reading what the history says", &error))
    }
}

/// Take back a limit saved for an archive this history did not become.
pub(super) fn forget_the_limit(connection: &Connection) -> Result<(), AuditError> {
    run(
        connection,
        "clearing a saved age limit",
        "DELETE FROM meta WHERE key = ?1",
        [MAX_AGE],
    )
}

/// One statement, so a deletion that commits meanwhile is seen whole or not at
/// all. Both counts and both ends come from an index.
pub(super) fn summary_sql() -> String {
    format!(
        "SELECT (SELECT value FROM meta WHERE key = :name),
                (SELECT value FROM meta WHERE key = :root),
                (SELECT value FROM meta WHERE key = :created),
                (SELECT count(*) FROM records) -
                  (SELECT count(*) FROM entries CROSS JOIN records USING (position)
                    WHERE {PAST_THE_LIMIT}),
                (SELECT entries.at_ms FROM entries CROSS JOIN records USING (position)
                  WHERE NOT {PAST_THE_LIMIT} ORDER BY entries.at_ms LIMIT 1),
                (SELECT entries.at_ms FROM entries CROSS JOIN records USING (position)
                  WHERE NOT {PAST_THE_LIMIT} ORDER BY entries.at_ms DESC LIMIT 1),
                (SELECT coalesce(max(seq), 0) FROM sqlite_sequence WHERE name = 'entries')"
    )
}

fn summary(
    connection: &Connection,
    now: std::time::SystemTime,
) -> rusqlite::Result<ArchiveSummary> {
    let max_age = saved_limit(connection)?;
    connection.query_row(
        &summary_sql(),
        named_params! {
            ":cutoff": AgeCutoff::of(max_age, now).bound(),
            ":name": VAULT_NAME,
            ":root": VAULT_ROOT,
            ":created": CREATED,
        },
        |row| {
            let name: String = row.get(0)?;
            let root: String = row.get(1)?;
            let ends: (Option<i64>, Option<i64>) = (row.get(4)?, row.get(5)?);
            Ok(ArchiveSummary {
                vault: VaultName::new(name).map_err(|error| unreadable(0, error))?,
                root: VaultRoot::new(root).map_err(|error| unreadable(1, error))?,
                max_age,
                created_ms: row.get(2)?,
                records: row.get(3)?,
                started_ms: ends.0.zip(ends.1),
                last_position: row.get(6)?,
            })
        },
    )
}
