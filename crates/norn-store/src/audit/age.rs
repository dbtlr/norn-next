//! When a record is past its history's age limit, and its deletion then.
//!
//! **One rule, in two forms that agree.** [`AgeCutoff::passes`] decides it for
//! a time in hand, and [`PAST_THE_LIMIT`] is the same decision inside a
//! statement. A reader that leaves old records out uses one of them, so a
//! record disappears from every answer at the moment the limit passes,
//! whenever its deletion comes.
//!
//! **A deletion is a batch of bounded work** ([`History::expire`]), in one
//! transaction that first reads which limit is in force. What is deleted is
//! whole: the entry, its record, its targets and their text.
//!
//! **A record with much text goes at once, and its text after it.** No reader
//! meets a record that is partly there: the first batch deletes everything but
//! the text and notes that the text is left. Batches after it overwrite that,
//! whatever the limit is by then, since a deleted record does not come back.

use std::time::SystemTime;

use norn_db::DurableRefusal;
use norn_db::rusqlite::{self, Connection, OptionalExtension, named_params};
use norn_wire::AuditMaxAge;

use super::{AuditError, History, MAX_AGE, milliseconds, unreadable};

const DAY_MS: i64 = 86_400_000;

/// The rows one batch deletes at most, unless its first record alone holds
/// more: a record goes whole, and only its text can follow it.
const BATCH_ROWS: u64 = 1_000;

/// The stored text one batch deletes at most, unless one target's alone is
/// longer. Every page of it is overwritten.
const BATCH_BYTES: u64 = 1024 * 1024;

/// The time that divides what a limit keeps from what it does not, taken from
/// one reading of the clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AgeCutoff(i64);

impl AgeCutoff {
    /// The cutoff of a history without a limit.
    pub const NOTHING_PASSES: AgeCutoff = AgeCutoff(i64::MIN);

    /// The cutoff [`AgeCutoff::bound`] answered as `bound`.
    pub const fn at(bound: i64) -> Self {
        AgeCutoff(bound)
    }

    /// The cutoff of `limit` at `now`. No limit has one that nothing passes.
    pub fn of(limit: Option<AuditMaxAge>, now: SystemTime) -> Self {
        AgeCutoff(limit.map_or(i64::MIN, |limit| {
            milliseconds(now).saturating_sub(i64::from(limit.days()) * DAY_MS)
        }))
    }

    /// Whether a record that started at `started` is past the limit: it
    /// started more than the limit's days before now. One that started
    /// exactly that long ago is not. Times are whole milliseconds, as a
    /// history stores them.
    ///
    /// It is asked of a finished record alone. A pending one and a mark are
    /// never past the limit.
    pub fn passes(self, started: SystemTime) -> bool {
        milliseconds(started) < self.0
    }

    /// What a statement holding [`PAST_THE_LIMIT`] binds as `:cutoff`.
    pub const fn bound(self) -> i64 {
        self.0
    }
}

/// Whether a row is past the limit, over `entries` joined with `records`, also
/// where a mark's `records` side is NULL. It is true or false and never NULL,
/// so its negation keeps every other row. `:cutoff` is
/// [`AgeCutoff::bound`].
pub const PAST_THE_LIMIT: &str = "(entries.mark IS NULL AND records.outcome <> 'pending' AND \
                                  entries.at_ms < :cutoff)";

/// Which limit governs a deletion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Governing {
    /// The registration's, which the caller holds still.
    Registration(Option<AuditMaxAge>),
    /// The one saved in the history when it was archived.
    Saved,
}

/// What a look for records past the limit finds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Expirable {
    /// No limit is in force.
    KeptForever,
    /// None is past the limit now.
    NoneNow,
    Some,
}

/// What one batch deleted.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Expired {
    pub records: u64,
    pub rows: u64,
    /// Where the next batch goes on, or `None` once none is left.
    pub resume: Option<i64>,
}

impl History {
    /// Delete the oldest records past the limit `governing` names, at `now`,
    /// up to the bound of one batch, from `resume` on where an earlier batch
    /// answered it.
    ///
    /// Text that an earlier batch left goes first, and is a batch of its own.
    /// A limit that cannot be read deletes nothing and is the refusal.
    /// `deleted` runs once the rows are gone and before that is committed.
    pub fn expire(
        &mut self,
        governing: Governing,
        now: SystemTime,
        resume: Option<i64>,
        deleted: impl FnOnce(),
    ) -> Result<Expired, AuditError> {
        const EXPIRING: &str = "deleting records past the age limit";
        self.database.write(EXPIRING, |transaction| {
            let cutoff = AgeCutoff::of(limit(transaction, governing)?, now);
            let before = transaction.total_changes();
            let refused = |error| DurableRefusal::of(EXPIRING, &error);
            let (records, resume) = match text_left(transaction).map_err(refused)? {
                Some(position) => {
                    delete_text(transaction, position).map_err(refused)?;
                    (0, Some(resume.unwrap_or(i64::MIN)))
                }
                None => {
                    let batch = batch(transaction, cutoff, resume).map_err(refused)?;
                    for record in &batch.records {
                        delete(transaction, record).map_err(refused)?;
                    }
                    (batch.records.len() as u64, batch.resume)
                }
            };
            deleted();
            Ok(Expired {
                records,
                rows: transaction.total_changes() - before,
                resume,
            })
        })
    }

    /// Open the history for [`History::expire`], beside whoever writes to it:
    /// its log is folded in only when that is asked for. `held` says that this
    /// process holds it open already.
    pub fn open_to_expire(
        path: &std::path::Path,
        id: &norn_wire::HistoryId,
        held: bool,
    ) -> Result<Self, DurableRefusal> {
        let history = match held {
            true => Self::open_beside(path, id)?,
            false => Self::open(path, id)?,
        };
        history.database.fold_only_when_asked()?;
        Ok(history)
    }

    /// Fold what the log holds into the database, waiting for nobody and
    /// making no writer wait ([`norn_db::DurableDatabase::fold_log`]).
    pub fn fold_log(&self) -> Result<(), DurableRefusal> {
        self.database.fold_log()
    }

    /// Empty the log, where nobody else is using it
    /// ([`norn_db::DurableDatabase::empty_log`]). Deleted content can stand
    /// in it until then.
    pub fn empty_log(&self) -> Result<bool, DurableRefusal> {
        self.database.empty_log()
    }

    /// Whether the history at `path` holds a record past the limit
    /// `governing` names, at `now`, or text of one that is deleted. It
    /// changes no file, and answers for an older format as it stands.
    pub fn expirable_at_rest(
        path: &std::path::Path,
        id: &norn_wire::HistoryId,
        governing: Governing,
        now: SystemTime,
    ) -> Result<Expirable, DurableRefusal> {
        let known = norn_db::Formats::Known;
        norn_db::read_durable_at_rest(path, &super::schema(), id.as_str(), known, |connection| {
            let limit = limit(connection, governing)?;
            let looking = |error| DurableRefusal::of("looking for old records", &error);
            if text_left(connection).map_err(looking)?.is_some() {
                return Ok(Expirable::Some);
            }
            let Some(limit) = limit else {
                return Ok(Expirable::KeptForever);
            };
            let bound = AgeCutoff::of(Some(limit), now).bound();
            connection
                .prepare(&oldest("1"))
                .and_then(|mut statement| {
                    statement.exists(named_params! {":cutoff": bound, ":from": i64::MIN})
                })
                .map(|found| match found {
                    true => Expirable::Some,
                    false => Expirable::NoneNow,
                })
                .map_err(looking)
        })
    }
}

fn limit(
    connection: &Connection,
    governing: Governing,
) -> Result<Option<AuditMaxAge>, DurableRefusal> {
    match governing {
        Governing::Registration(limit) => Ok(limit),
        Governing::Saved => saved_limit(connection)
            .map_err(|error| DurableRefusal::of("reading the saved age limit", &error)),
    }
}

/// The limit saved when the history was archived. One that is out of range is
/// damage, never no limit.
pub(super) fn saved_limit(connection: &Connection) -> rusqlite::Result<Option<AuditMaxAge>> {
    connection
        .query_row("SELECT value FROM meta WHERE key = ?1", [MAX_AGE], |row| {
            row.get::<_, i64>(0)
        })
        .optional()?
        .map(|days| AuditMaxAge::new(days).map_err(|error| unreadable(0, error)))
        .transpose()
}

/// The records past the limit, oldest first by their start, as `columns`.
///
/// The join's order is fixed, so the start's index leads whatever SQLite
/// guesses. Marks and pending records are passed over and stay, so a later batch
/// starts from where the last one stopped, `:from`, and not over them again.
fn oldest(columns: &str) -> String {
    format!(
        "SELECT {columns} FROM entries CROSS JOIN records USING (position)
          WHERE {PAST_THE_LIMIT} AND entries.at_ms >= :from ORDER BY entries.at_ms"
    )
}

/// The records of one batch, and where the next goes on.
struct Batch {
    records: Vec<Old>,
    resume: Option<i64>,
}

/// One record to delete.
struct Old {
    position: i64,
    /// Whether its text is more than one batch deletes, so that it is left to
    /// the batches that follow.
    leaves_text: bool,
}

fn batch(
    connection: &Connection,
    cutoff: AgeCutoff,
    resume: Option<i64>,
) -> rusqlite::Result<Batch> {
    let mut statement = connection.prepare_cached(&oldest(
        "position, entries.at_ms,
         (SELECT count(*) FROM targets WHERE targets.position = entries.position)",
    ))?;
    let mut rows = statement.query(named_params! {
        ":cutoff": cutoff.bound(),
        ":from": resume.unwrap_or(i64::MIN),
    })?;
    let (mut records, mut deleted, mut bytes) = (Vec::new(), 0, 0);
    while let Some(row) = rows.next()? {
        let (position, at): (i64, i64) = (row.get(0)?, row.get(1)?);
        let targets: u64 = row.get(2)?;
        let text = first_texts(connection, position)?;
        deleted += 2 + targets + text.rows;
        bytes += text.bytes;
        let leaves_text = !text.all;
        let full = leaves_text || deleted > BATCH_ROWS || bytes > BATCH_BYTES;
        if full && !records.is_empty() {
            return Ok(Batch {
                records,
                resume: Some(at),
            });
        }
        records.push(Old {
            position,
            leaves_text,
        });
        if leaves_text {
            return Ok(Batch {
                records,
                resume: Some(at),
            });
        }
    }
    Ok(Batch {
        records,
        resume: None,
    })
}

/// The texts of one record that one batch deletes, by their order.
struct FirstTexts {
    rows: u64,
    bytes: u64,
    /// The last of them.
    last: i64,
    /// Whether the record holds no other.
    all: bool,
}

/// A length is read without its text, and no further than the bound.
fn first_texts(connection: &Connection, position: i64) -> rusqlite::Result<FirstTexts> {
    let mut statement = connection.prepare_cached(
        "SELECT ordinal, coalesce(length(before), 0) + coalesce(length(after), 0)
           FROM texts WHERE position = ?1 ORDER BY ordinal",
    )?;
    let mut rows = statement.query([position])?;
    let mut found = FirstTexts {
        rows: 0,
        bytes: 0,
        last: -1,
        all: true,
    };
    while let Some(row) = rows.next()? {
        let (ordinal, bytes): (i64, u64) = (row.get(0)?, row.get(1)?);
        if found.rows > 0 && (found.rows == BATCH_ROWS || found.bytes + bytes > BATCH_BYTES) {
            found.all = false;
            break;
        }
        found.rows += 1;
        found.bytes += bytes;
        found.last = ordinal;
    }
    Ok(found)
}

fn execute(connection: &Connection, sql: &str, values: &[&i64]) -> rusqlite::Result<()> {
    connection
        .prepare_cached(sql)?
        .execute(rusqlite::params_from_iter(values))
        .map(|_| ())
}

/// Delete `record` with everything it holds, but for text it leaves.
fn delete(connection: &Connection, record: &Old) -> rusqlite::Result<()> {
    let text = match record.leaves_text {
        true => "INSERT INTO texts_left (position) VALUES (?1)",
        false => "DELETE FROM texts WHERE position = ?1",
    };
    execute(connection, text, &[&record.position])?;
    // Its record and its targets go with it.
    let entry = "DELETE FROM entries WHERE position = ?1";
    execute(connection, entry, &[&record.position])
}

/// A record that is deleted and whose text is not.
fn text_left(connection: &Connection) -> rusqlite::Result<Option<i64>> {
    connection
        .prepare_cached("SELECT position FROM texts_left LIMIT 1")?
        .query_row([], |row| row.get(0))
        .optional()
}

/// Delete one batch of the text the deleted record at `position` left.
fn delete_text(connection: &Connection, position: i64) -> rusqlite::Result<()> {
    let first = first_texts(connection, position)?;
    let texts = "DELETE FROM texts WHERE position = ?1 AND ordinal <= ?2";
    execute(connection, texts, &[&position, &first.last])?;
    if first.all {
        let left = "DELETE FROM texts_left WHERE position = ?1";
        execute(connection, left, &[&position])?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "age_tests.rs"]
mod tests;
