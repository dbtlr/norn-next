//! What every reader of a history relies on beyond a sound database: the
//! rules the tables cannot state, read over the whole of one history.
//!
//! **A word outside a vocabulary this format closes is damage**, as it is to a
//! reader. A command, a kind of mark, and what is only shown can gain a member
//! in a later build without a change of format, so only their shape is held
//! to: calling a sound history damaged is what offers to stop it.

use norn_db::DurableRefusal;
use norn_db::rusqlite::{self, Connection};
use norn_wire::{AuditDetail, RootIdentity, VaultName, VaultRoot};
use serde_json::Value;

use super::{
    CREATED, ChangeKind, Observed, Outcome, PENDING, TargetResult, VAULT_NAME, VAULT_ROOT,
    from_json, from_word, read_target, unreadable,
};

const CHECKING: &str = "checking the entries";

/// Refuse as damaged a history that breaks a rule its readers rely on. The
/// work follows the length of the history, and one row is held at a time.
pub(super) fn hold_to_the_rules(connection: &Connection) -> Result<(), DurableRefusal> {
    for (broken, sql) in rules() {
        let found = connection
            .prepare(&sql)
            .and_then(|mut statement| statement.exists([]))
            .map_err(|error| DurableRefusal::of(CHECKING, &error))?;
        if found {
            return Err(damaged(broken));
        }
    }
    known_scalars(connection)
        .and_then(|()| readable_marks(connection))
        .and_then(|()| readable_records(connection))
        .and_then(|()| each_row(connection, TARGETS_SQL, |row| read_target(row).map(|_| ())))
        .map_err(|error| DurableRefusal::of(CHECKING, &error))
}

fn damaged(broken: &str) -> DurableRefusal {
    DurableRefusal::Damaged {
        detail: broken.to_owned(),
    }
}

const TARGETS_SQL: &str =
    "SELECT path, outside_path, earlier_path, change, fields, before_hash, after_hash FROM targets";

/// Each rule as what is wrong where it is broken, and a query that finds a row
/// breaking it.
fn rules() -> [(&'static str, String); 15] {
    let words = |known: Vec<&str>| format!("('{}')", known.join("', '"));
    let results = words(TargetResult::ALL.iter().map(|word| word.as_str()).collect());
    let seen = words(Observed::ALL.iter().map(|word| word.as_str()).collect());
    let changes = words(ChangeKind::ALL.iter().map(|word| word.as_str()).collect());
    let details = words(AuditDetail::ALL.map(AuditDetail::as_str).to_vec());
    let outcomes = words(
        Outcome::ALL
            .iter()
            .map(|word| word.as_str())
            .chain([PENDING])
            .collect(),
    );
    let of_record = "FROM targets JOIN records USING (position)";
    [
        (
            "an entry is neither a record nor a mark, or it is both",
            "SELECT 1 FROM entries LEFT JOIN records USING (position)
              WHERE (mark IS NULL) = (id IS NULL) OR (mark IS NULL) <> (facts IS NULL)"
                .to_owned(),
        ),
        (
            "an entry stands past the last place the history gave out",
            "SELECT 1 FROM entries WHERE position >
               (SELECT coalesce(max(seq), 0) FROM sqlite_sequence WHERE name = 'entries')"
                .to_owned(),
        ),
        (
            "a record has a value no build writes",
            format!(
                "SELECT 1 FROM records WHERE length(id) <> 16 OR forced NOT IN (0, 1)
                   OR outcome NOT IN {outcomes} OR detail NOT IN {details}
                   OR command = '' OR command GLOB '*[^a-z_]*'"
            ),
        ),
        (
            "a pending record has an end",
            "SELECT 1 FROM records WHERE outcome = 'pending'
                AND (ended_ms IS NOT NULL OR observed_ms IS NOT NULL)"
                .to_owned(),
        ),
        (
            "an unknown outcome was neither saved nor settled, or it was both",
            "SELECT 1 FROM records WHERE outcome = 'unknown'
                AND (ended_ms IS NULL) = (observed_ms IS NULL)"
                .to_owned(),
        ),
        (
            "a finished record has no end, or was settled",
            "SELECT 1 FROM records WHERE outcome NOT IN ('pending', 'unknown')
                AND (ended_ms IS NULL OR observed_ms IS NOT NULL)"
                .to_owned(),
        ),
        (
            "a record does not hold all of its targets",
            "SELECT 1 FROM targets GROUP BY position
              HAVING min(ordinal) <> 0 OR max(ordinal) <> count(*) - 1"
                .to_owned(),
        ),
        (
            "a target has a value no build writes",
            format!(
                "SELECT 1 FROM targets WHERE change NOT IN {changes}
                   OR result NOT IN {results} OR observed NOT IN {seen}"
            ),
        ),
        (
            "a target's hash is no hash",
            "SELECT 1 FROM targets WHERE length(before_hash) <> 32 OR length(after_hash) <> 32"
                .to_owned(),
        ),
        (
            "a target has a result and its record has no outcome, or the other way round",
            format!("SELECT 1 {of_record} WHERE (result IS NULL) <> (outcome = 'pending')"),
        ),
        (
            "a target was observed and its record was not settled, or the other way round",
            format!("SELECT 1 {of_record} WHERE (observed IS NULL) <> (observed_ms IS NULL)"),
        ),
        (
            "a record that stores no text holds some",
            "SELECT 1 FROM texts JOIN records USING (position) WHERE detail <> 'full'".to_owned(),
        ),
        (
            "a record that stores the text of its targets lacks one",
            format!(
                "SELECT 1 {of_record} WHERE detail = 'full' AND NOT EXISTS
                   (SELECT 1 FROM texts WHERE texts.position = targets.position
                       AND texts.ordinal = targets.ordinal)"
            ),
        ),
        (
            "a text belongs to no target",
            "SELECT 1 FROM texts WHERE NOT EXISTS
               (SELECT 1 FROM targets WHERE targets.position = texts.position
                   AND targets.ordinal = texts.ordinal)
               AND position NOT IN (SELECT position FROM texts_left)"
                .to_owned(),
        ),
        (
            "a record whose text is being deleted still stands",
            "SELECT 1 FROM texts_left JOIN entries USING (position)".to_owned(),
        ),
    ]
}

/// The scalars a history records of its vault are there and legal.
fn known_scalars(connection: &Connection) -> rusqlite::Result<()> {
    let sql = "SELECT value FROM meta WHERE key = ?1";
    let text = |key: &str| connection.query_row(sql, [key], |row| row.get::<_, String>(0));
    VaultName::new(text(VAULT_NAME)?).map_err(|error| unreadable(0, error))?;
    VaultRoot::new(text(VAULT_ROOT)?).map_err(|error| unreadable(0, error))?;
    connection.query_row(sql, [CREATED], |row| row.get::<_, i64>(0))?;
    super::age::saved_limit(connection)?;
    Ok(())
}

/// Each mark holds facts, and one of a kind this build writes holds the facts
/// that kind is shown with.
fn readable_marks(connection: &Connection) -> rusqlite::Result<()> {
    let sql = "SELECT mark, facts FROM entries WHERE mark IS NOT NULL";
    each_row(connection, sql, |row| {
        let needed: &[&str] = match row.get::<_, String>(0)?.as_str() {
            "gap" => &["earlier", "cause", "files"],
            "root" | "settings" => &["from", "to"],
            _ => &[],
        };
        let facts: Value = from_json(1, &row.get::<_, String>(1)?)?;
        let holds = facts.is_object() && needed.iter().all(|key| facts.get(key).is_some());
        shaped(1, holds)
    })
}

fn readable_records(connection: &Connection) -> rusqlite::Result<()> {
    let sql = "SELECT root, cause, skipped, folders_made, folders_removed FROM records";
    let shapes: [fn(&Value) -> bool; 4] = [
        |cause| cause.get("kind").is_some_and(Value::is_string),
        Value::is_object,
        Value::is_array,
        Value::is_array,
    ];
    each_row(connection, sql, |row| {
        from_word::<RootIdentity>(0, &row.get::<_, String>(0)?)?;
        for (column, shape) in (1..).zip(shapes) {
            if let Some(text) = row.get::<_, Option<String>>(column)? {
                shaped(column, shape(&from_json(column, &text)?))?;
            }
        }
        Ok(())
    })
}

fn shaped(column: usize, holds: bool) -> rusqlite::Result<()> {
    let error = || unreadable(column, std::io::Error::other("another shape"));
    holds.then_some(()).ok_or_else(error)
}

fn each_row(
    connection: &Connection,
    sql: &str,
    mut read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<()>,
) -> rusqlite::Result<()> {
    let mut statement = connection.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        read(row)?;
    }
    Ok(())
}
