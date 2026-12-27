//! Reading the records and marks of one history, for a page and for an
//! export (`docs/audit.md`, "Reading the history").
//!
//! **One look is one snapshot.** Everything a [`Reader`] answers is the history
//! as it stood when the look began, so a record that is settled or deleted
//! beside it is seen before that or after it, never part-way.
//!
//! # How a page is found
//!
//! The order is the position, and no index hands out the entries of a time
//! range or of a folder in that order. Two ways lead to a page:
//!
//! - *walk* the entries from the page's end of the order, and test each. It is
//!   short where matches are dense.
//! - go through *everything one filter selects*, by that filter's index, and
//!   sort it. It is short where matches are few.
//!
//! Neither is known to be short beforehand. So a search takes turns
//! ([`Reader::matching`]): it asks each index whether it selects fewer entries
//! than the next stretch of the walk is long, goes by the first that does, and
//! otherwise walks that stretch and makes the next one longer. The work follows
//! the shorter way, whichever it is.
//!
//! **A stretch is measured by the rows it reads**, since one record can have
//! many thousand targets. A file is looked for in a record by a seek of the
//! path index, so each place costs the same. A folder is looked for among the
//! record's own targets, so there a stretch ends after so many of those. Where
//! the matches took little to find, the first targets of a record answer for
//! it, and the next stretch is as many times longer in places as any is.
//!
//! The clock and the order mostly agree, so the entries of a time range lie
//! close together. A walk that has gone far and found too little asks the time
//! index where the first and the last of them are ([`Reader::spanned`]) and
//! goes on from there. A clock that was set back only makes that part longer.
//! It asks the path index the same where its last stretch found nothing.
//!
//! What still grows with the history: the first look at where a long time range
//! or a path with many targets lies reads all of its index rows, and a
//! selection whose filters each match much and seldom together walks far.
//!
//! An outcome alone needs neither: its index holds positions in order.
//!
//! **A gap mark and a recovery mark are looked for apart** where a filter
//! narrows a selection to records, by the index that holds marks alone.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_db::DurableRefusal;
use norn_db::rusqlite::{self, Connection, OptionalExtension, StatementStatus, types::Value};
use norn_wire::{
    Approval, AuditEntry, AuditMark, AuditMaxAge, AuditOutcome, AuditRecord, AuditTarget,
    AuditText, ContentHash, DocumentPath, HistoryId, RecordId, UtcTime, VaultName, VaultRoot,
};

use super::{
    AgeCutoff, History, PAST_THE_LIMIT, VAULT_NAME, VAULT_ROOT, from_json, from_word, schema,
    unreadable,
};

/// Whether one target is in a folder. No index is asked.
macro_rules! inside_the_folder {
    () => {
        "((+path >= :inside AND +path < :beyond)
          OR (+earlier_path >= :inside AND +earlier_path < :beyond)
          OR (+outside_path >= :inside AND +outside_path < :beyond))"
    };
}

/// The first stretch of a walk, in the rows it reads.
const FIRST_STRETCH: i64 = 1024;

/// How much longer each stretch is than the one before it.
const LONGER: i64 = 4;

/// The operations SQLite runs for each match, at most, where matches are dense.
const STEPS_OF_A_NEAR_MATCH: u64 = 256;

/// The stretch before which a walk that finds too little asks where the time
/// range or the path lies in the order.
const LONG_STRETCH: i64 = 65_536;

/// Which entries are asked for. Different filters must all match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selected {
    /// The first and the last start of a record, or time of a mark, in UTC
    /// milliseconds.
    pub range: (i64, i64),
    /// A path of a target, or a folder above one.
    pub path: Option<String>,
    pub record: Option<RecordId>,
    /// Any of these. Empty for all.
    pub outcomes: Vec<AuditOutcome>,
}

impl Default for Selected {
    /// Every entry.
    fn default() -> Self {
        Selected {
            range: EVER,
            path: None,
            record: None,
            outcomes: Vec::new(),
        }
    }
}

/// The time range that leaves nothing out.
const EVER: (i64, i64) = (i64::MIN, i64::MAX);

impl Selected {
    /// Whether a filter other than the time selects among records, so no mark
    /// can match it.
    fn narrows(&self) -> bool {
        self.path.is_some() || self.record.is_some() || !self.outcomes.is_empty()
    }
}

/// Which end of the order comes first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    NewestFirst,
    OldestFirst,
}

impl Order {
    const fn word(self) -> &'static str {
        match self {
            Order::NewestFirst => "DESC",
            Order::OldestFirst => "ASC",
        }
    }
}

/// A part of the order: the places after `after`, up to and with `through`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub after: i64,
    pub through: i64,
}

impl Span {
    /// The whole order.
    pub const ALL: Span = Span {
        after: 0,
        through: i64::MAX,
    };

    const fn is_empty(self) -> bool {
        self.after >= self.through
    }

    /// What the two spans share.
    fn within(self, other: Span) -> Span {
        Span {
            after: self.after.max(other.after),
            through: self.through.min(other.through),
        }
    }

    /// The first `length` places of the span in `order`, and the rest.
    fn split(self, order: Order, length: i64) -> (Span, Span) {
        match order {
            Order::NewestFirst => {
                let at = self.through.saturating_sub(length).max(self.after);
                (
                    Span { after: at, ..self },
                    Span {
                        through: at,
                        ..self
                    },
                )
            }
            Order::OldestFirst => {
                let at = self.after.saturating_add(length).min(self.through);
                (
                    Span {
                        through: at,
                        ..self
                    },
                    Span { after: at, ..self },
                )
            }
        }
    }
}

/// What a walk found in its last stretch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stretch {
    Empty,
    Mixed,
    /// Matches that took little to find, in so many places.
    Dense(i64),
}

/// An index that finds everything one filter selects.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Index {
    Time,
    Path,
    Outcome,
}

/// What a history says of itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Told {
    /// The vault's name when the history was archived, or created.
    pub vault: VaultName,
    /// Its root, on the same terms.
    pub root: VaultRoot,
    /// The age limit saved in it, which governs it once it is an archive.
    pub max_age: Option<AuditMaxAge>,
}

/// How much stored text an answer takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextBudget {
    /// The bytes of one text it takes at most.
    each: usize,
    /// The bytes it still takes.
    left: usize,
}

impl TextBudget {
    /// Everything.
    pub const WHOLE: TextBudget = TextBudget::new(usize::MAX, usize::MAX);

    /// At most `each` bytes of one text and `all` of them together. A text
    /// past either is cut, to nothing if need be, and still says how long it
    /// is.
    pub const fn new(each: usize, all: usize) -> Self {
        TextBudget { each, left: all }
    }
}

/// Which targets of a record are wanted.
#[derive(Clone, Copy, Debug, Default)]
pub struct Targets {
    /// The place in the plan of the first.
    pub from: u64,
    pub limit: usize,
}

impl Targets {
    /// A limit that leaves none out.
    pub const EVERY: usize = i64::MAX.unsigned_abs() as usize;
}

/// One look at a history, as it stood when the look began.
pub struct Reader<'c> {
    connection: &'c Connection,
    rows: Cell<u64>,
    steps: Cell<u64>,
}

type Bound<'b> = [(&'static str, Value)];

impl History {
    /// Read the history at `path` in one snapshot, and change no file
    /// ([`norn_db::read_durable_at_rest`]).
    ///
    /// **Where no handle holds the history, no lock is taken either.** Whoever
    /// may write to it must be kept away until this answers. Beside an open
    /// handle the read joins the log, and a writer goes on.
    pub fn read_at_rest<T>(
        path: &Path,
        id: &HistoryId,
        read: impl FnOnce(&Reader<'_>) -> Result<T, DurableRefusal>,
    ) -> Result<T, DurableRefusal> {
        let current = norn_db::Formats::Current;
        let read = in_one_snapshot(read);
        norn_db::read_durable_at_rest(path, &schema(), id.as_str(), current, read)
    }

    /// Read the archive at `path`, which no writer keeps open, as
    /// [`History::read_at_rest`] does ([`norn_db::read_durable_unused`]). One of
    /// an older format is refused as [`DurableRefusal::Older`] until
    /// [`History::migrate_archive`] has run.
    ///
    /// `found_whole` says that a check has read all of it, so nothing
    /// remembered against it counts.
    pub fn read_archive<T>(
        path: &Path,
        id: &HistoryId,
        found_whole: bool,
        read: impl FnOnce(&Reader<'_>) -> Result<T, DurableRefusal>,
    ) -> Result<T, DurableRefusal> {
        let read = in_one_snapshot(read);
        let current = norn_db::Formats::Current;
        norn_db::read_durable_unused(path, &schema(), id.as_str(), found_whole, current, read)
    }
}

/// `read`, over a connection that answers it from one snapshot.
pub(super) fn in_one_snapshot<T>(
    read: impl FnOnce(&Reader<'_>) -> Result<T, DurableRefusal>,
) -> impl FnOnce(&Connection) -> Result<T, DurableRefusal> {
    |connection| {
        let beginning = |error| DurableRefusal::of("beginning to read", &error);
        // The connection is sealed against `BEGIN`. A statement that has more
        // rows to give keeps its snapshot just the same.
        let mut held = connection
            .prepare("SELECT 1 FROM sqlite_schema")
            .map_err(beginning)?;
        let mut rows = held.query([]).map_err(beginning)?;
        rows.next().map_err(beginning)?;
        let answer = read(&Reader::over(connection));
        drop(rows);
        answer
    }
}

impl<'c> Reader<'c> {
    pub(super) fn over(connection: &'c Connection) -> Self {
        Reader {
            connection,
            rows: Cell::new(0),
            steps: Cell::new(0),
        }
    }

    pub(super) const fn connection(&self) -> &Connection {
        self.connection
    }

    /// The entries and index rows this look has gone over to find what it
    /// answered, at most.
    pub fn rows_read(&self) -> u64 {
        self.rows.get()
    }

    /// The operations SQLite ran to find them.
    pub fn steps(&self) -> u64 {
        self.steps.get()
    }

    /// What the history says of itself.
    pub fn told(&self) -> Result<Told, DurableRefusal> {
        let text = |key: &str| {
            let sql = "SELECT value FROM meta WHERE key = ?1";
            self.connection
                .query_row(sql, [key], |row| row.get::<_, String>(0))
        };
        let told = || -> rusqlite::Result<Told> {
            Ok(Told {
                vault: VaultName::new(text(VAULT_NAME)?).map_err(|error| unreadable(0, error))?,
                root: VaultRoot::new(text(VAULT_ROOT)?).map_err(|error| unreadable(0, error))?,
                max_age: super::age::saved_limit(self.connection)?,
            })
        };
        told().map_err(|error| DurableRefusal::of("reading what the history says", &error))
    }

    /// The last place in the order that is taken, or 0 where none is.
    pub fn last_position(&self) -> Result<i64, DurableRefusal> {
        self.edge("max")
    }

    /// What tells the entry at `position` from any other that could stand there
    /// once a backup is put back, and from itself before it ended: a mark's
    /// kind and time, or a record's ID, followed by its outcome and the time of
    /// that once it is no longer pending.
    pub fn identity(&self, position: i64) -> Result<Option<String>, DurableRefusal> {
        let sql = "SELECT CASE
                            WHEN id IS NULL THEN mark || ' ' || at_ms
                            WHEN outcome = 'pending' THEN lower(hex(id))
                            ELSE lower(hex(id)) || ' ' || outcome || ' '
                                 || coalesce(ended_ms, observed_ms)
                          END
                     FROM entries LEFT JOIN records USING (position) WHERE position = :position";
        let found = self.rows_of(sql, &[(":position", position.into())], |row| row.get(0))?;
        Ok(found.into_iter().next())
    }

    /// The first or the last place taken. SQLite finds either without a walk.
    fn edge(&self, which: &str) -> Result<i64, DurableRefusal> {
        let sql = format!("SELECT coalesce({which}(position), 0) FROM entries");
        self.connection
            .query_row(&sql, [], |row| row.get(0))
            .map_err(|error| refused(&error))
    }

    /// The place of every pending record, oldest first.
    pub fn pending_positions(&self) -> Result<Vec<i64>, DurableRefusal> {
        self.positions_of(
            "SELECT position FROM records WHERE outcome = 'pending' ORDER BY position",
            &[],
        )
    }

    /// The places in `span` of the entries `asked` selects, at most `limit` of
    /// them, from the end of the span that `order` puts first. A record past
    /// `cutoff` is not among them.
    pub fn positions(
        &self,
        asked: &Selected,
        cutoff: AgeCutoff,
        span: Span,
        order: Order,
        limit: usize,
    ) -> Result<Vec<i64>, DurableRefusal> {
        let span = span.within(Span {
            after: self.edge("min")?.saturating_sub(1),
            through: self.edge("max")?,
        });
        if span.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let search = Search {
            asked,
            cutoff,
            order,
            limit,
            folder: match &asked.path {
                Some(path) => self.is_a_folder(path)?,
                None => false,
            },
        };
        let mut found = self.matching(&search, span)?;
        if asked.narrows() {
            found.extend(self.always_shown(&search, span)?);
            search.arrange(&mut found);
        }
        Ok(found)
    }

    /// How many entries of `span` are selected, in memory that does not follow
    /// their number.
    pub fn count(
        &self,
        asked: &Selected,
        cutoff: AgeCutoff,
        mut span: Span,
    ) -> Result<u64, DurableRefusal> {
        const AT_ONCE: usize = 65_536;
        let mut count = 0;
        loop {
            let found = self.positions(asked, cutoff, span, Order::OldestFirst, AT_ONCE)?;
            count += found.len() as u64;
            match found.last() {
                Some(last) if found.len() == AT_ONCE => span.after = *last,
                _ => return Ok(count),
            }
        }
    }

    /// The entries that every filter matches (the module's documentation).
    fn matching(&self, search: &Search<'_>, span: Span) -> Result<Vec<i64>, DurableRefusal> {
        let asked = search.asked;
        if asked.record.is_some() {
            let from = "records CROSS JOIN entries USING (position)";
            return self.by(search, span, (from, "records"), "records.id = :record");
        }
        let timed = asked.range != EVER;
        if !asked.outcomes.is_empty() && asked.path.is_none() && !timed {
            return self.everything_in(Index::Outcome, search, span);
        }
        let indexes: Vec<Index> = [
            (Index::Path, asked.path.is_some()),
            (Index::Outcome, !asked.outcomes.is_empty()),
            (Index::Time, timed),
        ]
        .into_iter()
        .filter_map(|(index, has)| has.then_some(index))
        .collect();
        let (mut found, mut left, mut stretch) = (Vec::new(), span, FIRST_STRETCH);
        let mut last = Stretch::Mixed;
        loop {
            // Where matches are dense the walk is the short way.
            if !matches!(last, Stretch::Dense(_)) {
                for index in &indexes {
                    if self.selects_fewer(*index, search, stretch)? {
                        return self.everything_in(*index, search, span);
                    }
                }
            }
            if timed && stretch == LONG_STRETCH {
                left = self.spanned(Index::Time, search, left)?;
            }
            if asked.path.is_some() && last == Stretch::Empty && stretch >= LONG_STRETCH {
                left = self.spanned(Index::Path, search, left)?;
            }
            if left.is_empty() {
                return Ok(found);
            }
            let places = match last {
                Stretch::Dense(places) if search.folder => places.saturating_mul(LONGER),
                _ if search.folder => self.places(search, left, stretch)?,
                _ => stretch,
            };
            let (next, rest) = left.split(search.order, places);
            let wanted = search.limit - found.len();
            let before = self.steps.get();
            let walked = self.walk(&search.limited(wanted), next)?;
            let read = self.steps.get() - before;
            let hits = walked.len() as u64;
            last = if hits == 0 {
                Stretch::Empty
            } else if read / hits <= STEPS_OF_A_NEAR_MATCH {
                Stretch::Dense(places)
            } else {
                Stretch::Mixed
            };
            found.extend(walked);
            if found.len() == search.limit || rest.is_empty() {
                return Ok(found);
            }
            (left, stretch) = (rest, stretch.saturating_mul(LONGER));
        }
    }

    /// The matches in `span`, testing each of its entries in order until
    /// enough are found.
    fn walk(&self, search: &Search<'_>, span: Span) -> Result<Vec<i64>, DurableRefusal> {
        let from = if search.asked.narrows() {
            "entries NOT INDEXED CROSS JOIN records USING (position)"
        } else if search.cutoff.bound() == i64::MIN {
            // Nothing asks what a record says.
            "entries NOT INDEXED"
        } else {
            "entries NOT INDEXED LEFT JOIN records USING (position)"
        };
        let found = self.by(search, span, (from, "entries"), "true")?;
        let walked = match (found.last(), found.len() == search.limit, search.order) {
            (Some(last), true, Order::NewestFirst) => span.through - last + 1,
            (Some(last), true, Order::OldestFirst) => last - span.after,
            _ => span.through - span.after,
        };
        // Beside those `by` has counted.
        self.went_over(walked.unsigned_abs() - found.len() as u64);
        Ok(found)
    }

    /// How many places of `left` the next stretch goes over, so that it reads
    /// about `stretch` rows. A record is gone over whole.
    fn places(&self, search: &Search<'_>, left: Span, stretch: i64) -> Result<i64, DurableRefusal> {
        let sql = format!(
            "SELECT position FROM targets WHERE position > :after AND position <= :through
              ORDER BY position {} LIMIT 1 OFFSET :stretch",
            search.order.word()
        );
        let mut bound = search.bound(left);
        bound.push((":stretch", stretch.into()));
        let last = self.positions_of(&sql, &bound)?.first().copied();
        self.went_over(stretch.unsigned_abs());
        Ok(last.map_or(stretch, |last| {
            let places = match search.order {
                Order::NewestFirst => left.through - last + 1,
                Order::OldestFirst => last - left.after,
            };
            places.min(stretch)
        }))
    }

    /// A part of `left` that holds everything `index` selects there for its
    /// filter, and begins at the first of it. It reads the filter's rows in
    /// that index alone.
    fn spanned(
        &self,
        index: Index,
        search: &Search<'_>,
        left: Span,
    ) -> Result<Span, DurableRefusal> {
        // The walk comes from one side, so only that one passes over matches
        // that it has gone by.
        let (first, last) = match search.order {
            Order::NewestFirst => ("", "FILTER (WHERE position <= :through)"),
            Order::OldestFirst => ("FILTER (WHERE position > :after)", ""),
        };
        let sql = format!(
            "SELECT min(position) {first}, max(position) {last}, count(*) FROM ({})",
            search.selected_by(index)
        );
        let figures = |row: &rusqlite::Row<'_>| -> rusqlite::Result<_> {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        };
        let found: Vec<(Option<i64>, Option<i64>, i64)> =
            self.rows_of(&sql, &search.bound(left), figures)?;
        let (first, last, rows) = found[0];
        self.went_over(rows.unsigned_abs());
        Ok(left.within(match (first, last) {
            (Some(first), Some(last)) => Span {
                after: first - 1,
                through: last,
            },
            _ => Span {
                after: left.after,
                through: left.after,
            },
        }))
    }

    /// Whether a target was ever in the folder `path`.
    fn is_a_folder(&self, path: &str) -> Result<bool, DurableRefusal> {
        let sql = format!("SELECT EXISTS ({})", IN_THE_FOLDER.join(" UNION ALL "));
        let bound = [":path", ":inside", ":beyond"]
            .into_iter()
            .zip(within(path).map(Value::from))
            .collect::<Vec<_>>();
        Ok(self.positions_of(&sql, &bound)?[0] == 1)
    }

    /// Whether going through what `index` selects for its filter alone reads
    /// fewer than `bound` rows.
    fn selects_fewer(
        &self,
        index: Index,
        search: &Search<'_>,
        bound: i64,
    ) -> Result<bool, DurableRefusal> {
        let selected = search.selected_by(index);
        // The path index has answered for the folder. Any other's records are
        // still to be searched for it, target by target.
        let each = match search.folder && index != Index::Path {
            true => {
                "1 + coalesce((SELECT max(ordinal) + 1 FROM targets
                       WHERE targets.position = some.position), 0)"
            }
            false => "1",
        };
        let sql = format!(
            "SELECT coalesce(sum({each}), 0)
               FROM (SELECT position FROM ({selected}) LIMIT :bound) AS some"
        );
        let mut bound_values = search.bound(Span::ALL);
        bound_values.push((":bound", bound.into()));
        let count = self.positions_of(&sql, &bound_values)?[0];
        self.went_over(count.min(bound).unsigned_abs());
        Ok(count < bound)
    }

    /// The matches in `span`, out of everything `index` selects for its
    /// filter.
    fn everything_in(
        &self,
        index: Index,
        search: &Search<'_>,
        span: Span,
    ) -> Result<Vec<i64>, DurableRefusal> {
        let joined = if search.asked.narrows() {
            "CROSS JOIN records"
        } else {
            "LEFT JOIN records"
        };
        match index {
            Index::Time => {
                let from = format!("entries INDEXED BY entries_at {joined} USING (position)");
                self.by(search, span, (&from, "entries"), AT)
            }
            Index::Path => {
                let from = format!(
                    "({}) AS named CROSS JOIN entries USING (position)
                       CROSS JOIN records USING (position)",
                    named().join(" UNION ")
                );
                let asked = Selected {
                    path: None,
                    ..search.asked.clone()
                };
                // The index has answered for the path, which the statement
                // still names.
                let rest = Search {
                    asked: &asked,
                    ..*search
                };
                let sql = rest.statement((&from, "entries"), "true");
                let found = self.positions_of(&sql, &search.bound(span))?;
                self.went_over(found.len() as u64);
                Ok(found)
            }
            // One statement for each outcome, whose index hands the places out
            // in order, so each ends once it has enough.
            Index::Outcome => {
                let mut found = Vec::new();
                for outcome in &search.asked.outcomes {
                    let alone = Selected {
                        outcomes: vec![*outcome],
                        ..search.asked.clone()
                    };
                    let alone = Search {
                        asked: &alone,
                        ..*search
                    };
                    let from =
                        "records INDEXED BY records_outcome CROSS JOIN entries USING (position)";
                    let seek = format!("records.outcome = '{}'", outcome.as_str());
                    found.extend(self.by(&alone, span, (from, "records"), &seek)?);
                }
                search.arrange(&mut found);
                Ok(found)
            }
        }
    }

    /// The gap and recovery marks of the time range, which every other filter
    /// leaves in.
    fn always_shown(&self, search: &Search<'_>, span: Span) -> Result<Vec<i64>, DurableRefusal> {
        let mut found = Vec::new();
        for mark in ["gap", "recovery"] {
            let sql = format!(
                "SELECT position FROM entries INDEXED BY entries_mark
                  WHERE mark = '{mark}' AND position > :after AND position <= :through
                    AND +at_ms >= :since AND +at_ms <= :until
                  ORDER BY position {} LIMIT :limit",
                search.order.word()
            );
            found.extend(self.positions_of(&sql, &search.bound(span))?);
        }
        self.went_over(found.len() as u64);
        Ok(found)
    }

    /// The places in `span` of the rows of `from` that `seek` and every filter
    /// match. `led` is the table whose places put them in order.
    fn by(
        &self,
        search: &Search<'_>,
        span: Span,
        from: (&str, &str),
        seek: &str,
    ) -> Result<Vec<i64>, DurableRefusal> {
        let sql = search.statement(from, seek);
        let found = self.positions_of(&sql, &search.bound(span))?;
        self.went_over(found.len() as u64);
        Ok(found)
    }

    /// The one column of every row `sql` answers, bound to those of `bound`
    /// that it names.
    fn positions_of(&self, sql: &str, bound: &Bound<'_>) -> Result<Vec<i64>, DurableRefusal> {
        self.rows_of(sql, bound, |row| row.get(0))
    }

    /// What `read_row` makes of every row `sql` answers, bound as
    /// [`Reader::positions_of`] binds it.
    pub(super) fn rows_of<T>(
        &self,
        sql: &str,
        bound: &Bound<'_>,
        read_row: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, DurableRefusal> {
        let read = || -> rusqlite::Result<Vec<T>> {
            let mut statement = self.connection.prepare(sql)?;
            for (name, value) in bound {
                if let Some(index) = statement.parameter_index(name)? {
                    statement.raw_bind_parameter(index, value)?;
                }
            }
            let mut found = Vec::new();
            let mut rows = statement.raw_query();
            while let Some(row) = rows.next()? {
                found.push(read_row(row)?);
            }
            drop(rows);
            let steps = statement.get_status(StatementStatus::VmStep);
            self.steps
                .set(self.steps.get() + u64::from(steps.unsigned_abs()));
            Ok(found)
        };
        read().map_err(|error| refused(&error))
    }

    fn went_over(&self, rows: u64) {
        self.rows.set(self.rows.get() + rows);
    }

    /// The entries at `positions` as a list shows them: without text, and with
    /// at most `limit` targets of each record. Where that leaves some out,
    /// those that `named` names are kept before the others.
    pub fn listed(
        &self,
        positions: &[i64],
        limit: usize,
        named: Option<&str>,
    ) -> Result<Vec<AuditEntry>, DurableRefusal> {
        let mut entries = Vec::with_capacity(positions.len());
        for position in positions {
            let head = self.entry(*position, Targets::default(), None)?;
            entries.extend(head.map(|entry| (*position, entry)));
        }
        let cut: Vec<(i64, u64)> = entries
            .iter()
            .filter_map(|(position, entry)| match entry {
                AuditEntry::Record(record) if record.target_count > limit as u64 => {
                    Some((*position, record.target_count))
                }
                _ => None,
            })
            .collect();
        let kept = match named {
            Some(path) => self.kept(&cut, path, limit)?,
            None => BTreeMap::new(),
        };
        for (position, entry) in &mut entries {
            let AuditEntry::Record(record) = entry else {
                continue;
            };
            let first = Targets { from: 0, limit };
            record.targets = match kept.get(position).filter(|kept| !kept.is_empty()) {
                None => self.targets(*position, first, None)?,
                Some(kept) => {
                    let others = (0..).filter(|ordinal| !kept.contains(ordinal));
                    let mut shown: Vec<u64> =
                        kept.iter().copied().chain(others.take(limit)).collect();
                    shown.truncate(limit);
                    shown.sort_unstable();
                    self.targets_at(*position, &shown)?
                }
            };
        }
        Ok(entries.into_iter().map(|(_, entry)| entry).collect())
    }

    /// The first `limit` targets that `path` names of each record in
    /// `records`, given by its place and how many targets it has.
    fn kept(
        &self,
        records: &[(i64, u64)],
        path: &str,
        limit: usize,
    ) -> Result<BTreeMap<i64, BTreeSet<u64>>, DurableRefusal> {
        let mut kept: BTreeMap<i64, BTreeSet<u64>> = BTreeMap::new();
        let folder = self.is_a_folder(path)?;
        let bound = |position: i64, before: i64| {
            let names = [":path", ":inside", ":beyond"];
            let mut bound: Vec<(&'static str, Value)> = names
                .into_iter()
                .zip(within(path).map(Value::from))
                .collect();
            bound.push((":position", position.into()));
            bound.push((":before", before.into()));
            bound.push((":limit", i64::try_from(limit).unwrap_or(i64::MAX).into()));
            bound
        };
        let file = THE_FILE
            .map(|named| named.replacen("position", "ordinal", 1) + " AND position = :position")
            .join(" UNION ");
        let file = format!("{file} ORDER BY 1 LIMIT :limit");
        // A folder's files mostly stand together, and often at the start.
        let inside = format!(
            "SELECT ordinal FROM targets WHERE position = :position AND ordinal < :before
                AND {} ORDER BY ordinal LIMIT :limit",
            inside_the_folder!()
        );
        let mut left = Vec::new();
        for &(position, count) in records {
            let ordinals = kept.entry(position).or_default();
            ordinals.extend(ordinals_of(self.positions_of(&file, &bound(position, 0))?));
            if folder {
                let near = self.positions_of(&inside, &bound(position, FIRST_STRETCH))?;
                if near.len() < limit && count > FIRST_STRETCH.unsigned_abs() {
                    left.push((position, count));
                }
                ordinals.extend(ordinals_of(near));
            }
        }
        // The rest of those records is searched one by one, or the folder's
        // index rows are gone through once for all of them.
        let all: u64 = left.iter().map(|(_, count)| count).sum();
        let mut most = bound(0, 0);
        most.push((":most", i64::try_from(all).unwrap_or(i64::MAX).into()));
        let rows = format!(
            "SELECT count(*) FROM (SELECT 1 FROM ({}) LIMIT :most)",
            IN_THE_FOLDER.join(" UNION ALL ")
        );
        if !left.is_empty() && self.positions_of(&rows, &most)?[0].unsigned_abs() < all {
            let ordinals = left.iter().map(|(position, _)| *position).collect();
            self.kept_by_index(path, limit, &ordinals, &mut kept)?;
        } else {
            for (position, _) in left {
                let found = self.positions_of(&inside, &bound(position, i64::MAX))?;
                kept.entry(position).or_default().extend(ordinals_of(found));
            }
        }
        for ordinals in kept.values_mut() {
            while ordinals.len() > limit {
                ordinals.pop_last();
            }
        }
        Ok(kept)
    }

    /// Add to `kept` the first `limit` targets inside the folder `path` of each
    /// record in `records`, by going through every index row of the folder.
    fn kept_by_index(
        &self,
        path: &str,
        limit: usize,
        records: &BTreeSet<i64>,
        kept: &mut BTreeMap<i64, BTreeSet<u64>>,
    ) -> Result<(), DurableRefusal> {
        let [_, inside, beyond] = within(path);
        let mut read = || -> rusqlite::Result<()> {
            for named in IN_THE_FOLDER {
                let sql = named.replacen("position", "position, ordinal", 1);
                let mut statement = self.connection.prepare(&sql)?;
                let bound = rusqlite::named_params! {":inside": inside, ":beyond": beyond};
                let mut rows = statement.query(bound)?;
                while let Some(row) = rows.next()? {
                    let position = row.get(0)?;
                    if records.contains(&position) {
                        let ordinals = kept.entry(position).or_default();
                        ordinals.insert(row.get(1)?);
                        if ordinals.len() > 2 * limit {
                            ordinals.pop_last();
                        }
                    }
                }
            }
            Ok(())
        };
        read().map_err(|error| DurableRefusal::of("reading the targets", &error))
    }

    /// The entry at `position`, with those of a record's targets that
    /// `targets` asks for, or `None` where nothing stands there.
    pub fn entry(
        &self,
        position: i64,
        targets: Targets,
        text: Option<&mut TextBudget>,
    ) -> Result<Option<AuditEntry>, DurableRefusal> {
        let mut entry = self
            .connection
            .prepare_cached(ENTRY_SQL)
            .and_then(|mut statement| {
                statement
                    .query_row([position], |row| read_entry(position, row))
                    .optional()
            })
            .map_err(|error| DurableRefusal::of("reading an entry", &error))?;
        if let Some(AuditEntry::Record(record)) = &mut entry
            && targets.limit > 0
        {
            let text = text.filter(|_| record.holds_text);
            record.targets = self.targets(position, targets, text)?;
        }
        Ok(entry)
    }

    /// The targets `asked` asks for of the record at `position`, in the order
    /// of the plan, with as much of their text as `text` allows.
    pub fn targets(
        &self,
        position: i64,
        asked: Targets,
        mut text: Option<&mut TextBudget>,
    ) -> Result<Vec<AuditTarget>, DurableRefusal> {
        let mut read = || -> rusqlite::Result<Vec<AuditTarget>> {
            let bound = rusqlite::named_params! {
                ":position": position, ":from": asked.from, ":limit": asked.limit,
            };
            let mut statement = self.connection.prepare_cached(TARGETS_SQL)?;
            let mut rows = statement.query(bound)?;
            let mut targets = Vec::new();
            while let Some(row) = rows.next()? {
                let mut target = read_target(row)?;
                if let Some(text) = text.as_deref_mut() {
                    (target.before, target.after) = self.texts(position, row.get(9)?, text)?;
                }
                targets.push(target);
            }
            Ok(targets)
        };
        read().map_err(|error| DurableRefusal::of("reading the targets", &error))
    }

    /// The targets at the places `ordinals` of the record at `position`, in the
    /// order of the plan and without their text. One statement reads them all.
    fn targets_at(
        &self,
        position: i64,
        ordinals: &[u64],
    ) -> Result<Vec<AuditTarget>, DurableRefusal> {
        let places: Vec<String> = ordinals.iter().map(u64::to_string).collect();
        let places = format!("[{}]", places.join(","));
        self.connection
            .prepare_cached(CHOSEN_TARGETS_SQL)
            .and_then(|mut statement| {
                statement
                    .query_map(rusqlite::params![position, places], read_target)?
                    .collect()
            })
            .map_err(|error| DurableRefusal::of("reading the targets", &error))
    }

    /// The text a record stores of one target, before and after.
    fn texts(
        &self,
        position: i64,
        ordinal: u64,
        budget: &mut TextBudget,
    ) -> rusqlite::Result<(Option<AuditText>, Option<AuditText>)> {
        let mut side = |sql: &str| -> rusqlite::Result<Option<AuditText>> {
            let most = i64::try_from(budget.each.min(budget.left)).unwrap_or(i64::MAX);
            let found = self
                .connection
                .prepare_cached(sql)?
                .query_row(rusqlite::params![position, ordinal, most], |row| {
                    // SQLite answers no text for a part of an empty one, so
                    // its length is what says that there is one.
                    let head = row.get::<_, Option<Vec<u8>>>(0)?.unwrap_or_default();
                    Ok(row.get::<_, Option<u64>>(1)?.map(|whole| (head, whole)))
                })
                .optional()?
                .flatten();
            Ok(found.map(|(head, whole)| {
                budget.left -= head.len();
                AuditText::head(&head, whole)
            }))
        };
        Ok((side(BEFORE_SQL)?, side(AFTER_SQL)?))
    }
}

/// `path` as a statement compares it: itself, and the two ends of everything
/// in it where it is a folder. Each of those starts with the folder and a
/// slash, and `0` is the character after the slash.
fn within(path: &str) -> [String; 3] {
    let folder = path.trim_end_matches('/');
    [
        folder.to_owned(),
        format!("{folder}/"),
        format!("{folder}0"),
    ]
}

/// One search as every statement of it is bound.
#[derive(Clone, Copy)]
struct Search<'s> {
    asked: &'s Selected,
    cutoff: AgeCutoff,
    order: Order,
    limit: usize,
    /// Whether the path is a folder to any target, so that a record's targets
    /// have to be searched for what is in it.
    folder: bool,
}

impl Search<'_> {
    /// The place of every index row that `index` holds for its filter.
    fn selected_by(&self, index: Index) -> String {
        match index {
            Index::Time => format!("SELECT position FROM entries INDEXED BY entries_at WHERE {AT}"),
            Index::Path => named().join(" UNION ALL "),
            Index::Outcome => format!(
                "SELECT position FROM records WHERE outcome IN ({})",
                self.outcomes()
            ),
        }
    }

    /// What finds the rows of `from` that `seek` and every filter match. `led`
    /// is the table whose places put them in order.
    fn statement(&self, (from, led): (&str, &str), seek: &str) -> String {
        let mut sql = format!(
            "SELECT {led}.position FROM {from}
              WHERE {seek} AND {led}.position > :after AND {led}.position <= :through
                AND +entries.at_ms >= :since AND +entries.at_ms <= :until"
        );
        if self.cutoff.bound() != i64::MIN {
            sql.push_str(&format!(" AND NOT {PAST_THE_LIMIT}"));
        }
        if !self.asked.outcomes.is_empty() {
            sql.push_str(&format!(" AND +records.outcome IN ({})", self.outcomes()));
        }
        if self.asked.path.is_some() {
            let mut names: Vec<String> = THE_FILE
                .iter()
                .map(|named| format!("EXISTS ({named} AND position = entries.position)"))
                .collect();
            if self.folder {
                names.push(format!(
                    "EXISTS (SELECT 1 FROM targets WHERE targets.position = entries.position
                        AND {})",
                    inside_the_folder!()
                ));
            }
            sql.push_str(&format!(" AND ({})", names.join(" OR ")));
        }
        sql.push_str(&format!(
            " ORDER BY {led}.position {} LIMIT :limit",
            self.order.word()
        ));
        sql
    }

    fn limited(&self, limit: usize) -> Self {
        Search { limit, ..*self }
    }

    /// Put `found` in order and keep as many as are wanted.
    fn arrange(&self, found: &mut Vec<i64>) {
        match self.order {
            Order::NewestFirst => found.sort_unstable_by(|a, b| b.cmp(a)),
            Order::OldestFirst => found.sort_unstable(),
        }
        found.dedup();
        found.truncate(self.limit);
    }

    /// The outcomes as a statement lists them. Each is a word of a closed
    /// vocabulary.
    fn outcomes(&self) -> String {
        let words = self.asked.outcomes.iter();
        words
            .map(|outcome| format!("'{}'", outcome.as_str()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn bound(&self, span: Span) -> Vec<(&'static str, Value)> {
        let limit = i64::try_from(self.limit).unwrap_or(i64::MAX);
        let mut bound: Vec<(&'static str, Value)> = vec![
            (":after", span.after.into()),
            (":through", span.through.into()),
            (":since", self.asked.range.0.into()),
            (":until", self.asked.range.1.into()),
            (":cutoff", self.cutoff.bound().into()),
            (":limit", limit.into()),
        ];
        if let Some(record) = &self.asked.record {
            bound.push((":record", record.to_bytes().to_vec().into()));
        }
        if let Some(path) = &self.asked.path {
            let names = [":path", ":inside", ":beyond"];
            bound.extend(names.into_iter().zip(within(path).map(Value::from)));
        }
        bound
    }
}

const AT: &str = "entries.at_ms >= :since AND entries.at_ms <= :until";

/// Every place a file is named at, each by its own index, which holds the
/// places of one path in order.
const THE_FILE: [&str; 3] = [
    "SELECT position FROM targets INDEXED BY targets_path WHERE path = :path",
    "SELECT position FROM targets INDEXED BY targets_earlier_path WHERE earlier_path = :path",
    "SELECT position FROM targets INDEXED BY targets_outside_path WHERE outside_path = :path",
];

/// Every place something in a folder is named at, each by its own index.
const IN_THE_FOLDER: [&str; 3] = [
    "SELECT position FROM targets INDEXED BY targets_path
      WHERE path >= :inside AND path < :beyond",
    "SELECT position FROM targets INDEXED BY targets_earlier_path
      WHERE earlier_path >= :inside AND earlier_path < :beyond",
    "SELECT position FROM targets INDEXED BY targets_outside_path
      WHERE outside_path >= :inside AND outside_path < :beyond",
];

/// Every place a path is named at, as a file or as a folder.
fn named() -> [&'static str; 6] {
    let [a, b, c] = THE_FILE;
    let [d, e, f] = IN_THE_FOLDER;
    [a, b, c, d, e, f]
}

fn ordinals_of(found: Vec<i64>) -> impl Iterator<Item = u64> {
    found.into_iter().map(i64::unsigned_abs)
}

const ENTRY_SQL: &str =
    "SELECT entries.at_ms, entries.mark, entries.facts, id, command, outcome, root, build,
            detail, forced, ended_ms, cause, observed_ms, skipped, folders_made, folders_removed,
            EXISTS (SELECT 1 FROM texts WHERE texts.position = entries.position
                       AND (before IS NOT NULL OR after IS NOT NULL)),
            coalesce((SELECT max(ordinal) + 1 FROM targets
                       WHERE targets.position = entries.position), 0),
            approval
       FROM entries LEFT JOIN records USING (position) WHERE entries.position = ?1";

/// The columns [`read_target`] reads, and the place of each target.
macro_rules! target_columns {
    () => {
        "path, change, outside_path, earlier_path, fields, before_hash, after_hash, result,
         observed, ordinal"
    };
}

const TARGETS_SQL: &str = concat!(
    "SELECT ",
    target_columns!(),
    " FROM targets WHERE position = :position AND ordinal >= :from
      ORDER BY ordinal LIMIT :limit"
);

const CHOSEN_TARGETS_SQL: &str = concat!(
    "SELECT ",
    target_columns!(),
    " FROM targets WHERE position = ?1 AND ordinal IN (SELECT value FROM json_each(?2))
      ORDER BY ordinal"
);

const BEFORE_SQL: &str =
    "SELECT substr(before, 1, ?3), length(before) FROM texts WHERE position = ?1 AND ordinal = ?2";

const AFTER_SQL: &str =
    "SELECT substr(after, 1, ?3), length(after) FROM texts WHERE position = ?1 AND ordinal = ?2";

fn refused(error: &rusqlite::Error) -> DurableRefusal {
    DurableRefusal::of("looking for entries", error)
}

fn read_entry(position: i64, row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditEntry> {
    let place = position.unsigned_abs();
    let at = UtcTime::from_unix_ms(row.get(0)?);
    if let Some(mark) = row.get::<_, Option<String>>(1)? {
        let facts = from_json(2, &row.get::<_, String>(2)?)?;
        return Ok(AuditEntry::Mark(AuditMark::new(place, at, mark, facts)));
    }
    let mut record = AuditRecord::new(
        RecordId::from_bytes(row.get(3)?),
        (place, at),
        row.get::<_, String>(4)?,
        row.get::<_, String>(5)?,
        (
            from_word(6, &row.get::<_, String>(6)?)?,
            row.get(7)?,
            from_word(8, &row.get::<_, String>(8)?)?,
        ),
    );
    let time = |column| -> rusqlite::Result<Option<UtcTime>> {
        Ok(row
            .get::<_, Option<i64>>(column)?
            .map(UtcTime::from_unix_ms))
    };
    record.forced = row.get(9)?;
    record.ended = time(10)?;
    record.cause = shown(row, 11)?;
    record.settled = time(12)?;
    record.skipped = shown::<BTreeMap<String, u64>>(row, 13)?.unwrap_or_default();
    record.folders_made = shown(row, 14)?.unwrap_or_default();
    record.folders_removed = shown(row, 15)?.unwrap_or_default();
    record.holds_text = row.get(16)?;
    record.target_count = row.get(17)?;
    record.approval = approval(row, 18)?;
    Ok(AuditEntry::Record(Box::new(record)))
}

/// The approval `column` holds, of whichever version.
pub(super) fn approval(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<Approval>> {
    row.get::<_, Option<String>>(column)?
        .map(|text| Approval::new(text).map_err(|error| unreadable(column, error)))
        .transpose()
}

/// A column of JSON that is only shown.
pub(super) fn shown<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(column)?
        .map(|text| from_json(column, &text))
        .transpose()
}

fn read_target(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditTarget> {
    let path =
        |column, text: String| DocumentPath::new(text).map_err(|error| unreadable(column, error));
    let hash = |column| -> rusqlite::Result<Option<ContentHash>> {
        let bytes = row.get::<_, Option<[u8; 32]>>(column)?;
        Ok(bytes.map(ContentHash::from_sha256))
    };
    let mut target = AuditTarget::new(path(0, row.get(0)?)?, row.get::<_, String>(1)?);
    target.outside_path = row.get(2)?;
    target.earlier_path = row
        .get::<_, Option<String>>(3)?
        .map(|text| path(3, text))
        .transpose()?;
    target.fields = shown(row, 4)?.unwrap_or_default();
    target.before_hash = hash(5)?;
    target.after_hash = hash(6)?;
    target.result = row.get(7)?;
    target.observed = row.get(8)?;
    Ok(target)
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;
