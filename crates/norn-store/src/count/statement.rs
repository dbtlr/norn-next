//! The statements the count builder emits, named, and the one composer that
//! spells each of them with its parameters.
//!
//! **One function writes a statement's text and binds its parameters.**
//! [`compose_tallies`] numbers each parameter as it writes the placeholder for
//! it, through the binder every read builder's composer numbers with, and
//! spells a conjunction's filters through the filter fragments every read
//! builder shares, so a part narrows a count exactly as it narrows a find.

use norn_db::rusqlite::types::{Value, ValueRef};
use norn_db::rusqlite::{self, Row};
use norn_wire::GroupEntry;

use crate::read::{Binder, Driver, FieldOrder, Filter, shows_held};

/// Every statement shape the count builder runs, named.
///
/// The same discipline as [`crate::FindStatement`]: [`CountStatement::all`]
/// holds each shape once, [`CountStatement::slot`] is exhaustive over the
/// enum, and [`COUNT_STATEMENTS`] is the count a census is checked against. A
/// count compiles its conjunction through the compilation every read builder
/// shares, whose probes are [`crate::FindStatement`]s and are named there.
///
/// A grouped count reads its tallies in two sections, split on the grouping's
/// leading member: the tallies whose leading member is no value first — the
/// missing ones, then the ones with no usable value — and then the ones whose
/// leading member is a value, which is the order the entries sort in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CountStatement {
    /// The one tally of a count grouped by nothing: the documents the
    /// conjunction matches, counted over `documents`. With no filter it is a
    /// count of that table, which SQLite answers from the b-tree's own count
    /// through its narrowest index, and with one it reaches the documents the
    /// filter's seek hands it by row id.
    Total,
    /// The tallies whose leading member is no value: the readable documents
    /// carrying nothing to group by under the leading key, split into the ones
    /// missing it and the ones with no usable value, and grouped by the rest
    /// of the tuple. One walk of the documents answers both — the matched ones
    /// whenever a part keeps what it seeks, every one otherwise. It probes
    /// each for a value under the leading key, so no read of the leading key's
    /// rows passes a document that does not hold it, and probes one without a
    /// value once more for the key held as anything but null. A grouping by
    /// one key reads the two groups as two counts on one row, grouping and
    /// sorting nothing. The member names what the leading key is read from.
    UnvaluedLead(GroupMember),
    /// The tallies whose leading member holds a value, grouped by the whole
    /// tuple. A part keeping at most the page drive's budget drives from its
    /// matched documents, each reaching its leading values by the document;
    /// otherwise a seek of the leading value index tests every part at each
    /// document, within the walk's window. The member names what the leading
    /// key is read from.
    ValuedLead(GroupMember),
    /// One leading value at an offset past a section's position, read from
    /// its value index with no document part: where a walk's window ends.
    ValuedWindow(GroupMember),
}

/// How many statement shapes [`CountStatement::all`] holds.
pub const COUNT_STATEMENTS: usize = 4;

impl CountStatement {
    /// Every statement shape, in slot order.
    ///
    /// The member a section's leading key is read from is not part of its
    /// slot: a bar that cares about that axis ranges over it itself.
    pub fn all() -> [Self; COUNT_STATEMENTS] {
        [
            Self::Total,
            Self::UnvaluedLead(GroupMember::Field(FieldOrder::Raw)),
            Self::ValuedLead(GroupMember::Field(FieldOrder::Raw)),
            Self::ValuedWindow(GroupMember::Field(FieldOrder::Raw)),
        ]
    }

    /// Where this statement stands in [`Self::all`]. Exhaustive, so a shape
    /// added to the enum has to take a slot.
    pub fn slot(self) -> usize {
        let slot = match self {
            Self::Total => 0,
            Self::UnvaluedLead(_) => 1,
            Self::ValuedLead(_) => 2,
            Self::ValuedWindow(_) => 3,
        };
        assert!(
            slot < COUNT_STATEMENTS,
            "slot {slot} is outside the enumeration: grow `all` and `COUNT_STATEMENTS` with the \
             statement that took it"
        );
        slot
    }
}

/// What one member of a grouping tuple is read from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GroupMember {
    /// A frontmatter field's value rows in `document_fields`, grouped and
    /// ordered under the order: the raw text, or the typed sort key where the
    /// declaration gives the key a typed order.
    Field(FieldOrder),
    /// The document's tags in `document_tags`, by folded name: every
    /// spelling of one tag under the tag fold is one group.
    Tag,
}

impl GroupMember {
    /// Every member, in the order a bar ranging over them reads them.
    pub const ALL: [GroupMember; 3] = [
        GroupMember::Field(FieldOrder::Raw),
        GroupMember::Field(FieldOrder::Typed),
        GroupMember::Tag,
    ];

    /// The table the member's rows live in.
    pub const fn table(self) -> &'static str {
        match self {
            GroupMember::Field(_) => "document_fields",
            GroupMember::Tag => "document_tags",
        }
    }

    /// The column the member groups and orders by.
    fn sort(self) -> &'static str {
        match self {
            GroupMember::Field(FieldOrder::Raw) => "raw",
            GroupMember::Field(FieldOrder::Typed) => "typed",
            GroupMember::Tag => "folded_name",
        }
    }

    /// The aggregate a group's label is selected by, over the member's rows
    /// under `alias`. `path` is the holding document's path where the
    /// statement already joins `documents` to each row, and `None` where it
    /// reads the member's rows alone (in which case a tag reads `{alias}.path`
    /// directly from `document_tags`).
    ///
    /// A field's label is the least raw spelling in the group. A tag's is the
    /// spelling written first in the answer order — the holding document's
    /// path under `COLLATE NOCASE`, then its bytes, then the tag's position
    /// in the document — which is the least of one text per row that orders
    /// as that tuple does and carries the name after it:
    /// `hex(lower(path)) hex(path) ordinal name`, space-separated. `lower`
    /// folds ASCII alone, as `NOCASE` does; a hex digit sorts above the space,
    /// so a shorter path sorts first as it does unencoded; and the ordinal is
    /// zero-padded to a fixed width. [`GroupMember::read_entry`] reads the
    /// name back off the least one.
    fn label(self, alias: &str, path: Option<&str>) -> String {
        let ordered_path = |path: &str| format!("hex(lower({path})) || ' ' || hex({path})");
        match self {
            GroupMember::Field(_) => format!("MIN({alias}.raw)"),
            GroupMember::Tag => {
                // `document_tags` carries `path NOT NULL` directly (including in
                // `document_tags_folded_name`), so no correlated lookup against
                // `documents` is needed when `documents` is not already joined.
                let path = match path {
                    Some(path) => ordered_path(path),
                    None => ordered_path(&format!("{alias}.path")),
                };
                format!(
                    "MIN({path} || ' ' || printf('%020d', {alias}.ordinal) || ' ' || {alias}.name)"
                )
            }
        }
    }

    /// The entry a group reads as, from the value a tally statement selected
    /// for this member at `column`: the label [`GroupMember::label`] spells,
    /// or a special group's place.
    pub(crate) fn read_entry(self, row: &Row<'_>, column: usize) -> rusqlite::Result<GroupEntry> {
        let entry = read_entry(row, column)?;
        Ok(match (self, entry.as_value()) {
            (GroupMember::Tag, Some(ordered)) => GroupEntry::value(
                ordered
                    .splitn(4, ' ')
                    .nth(3)
                    .expect("a tag label carries its name after three ordering fields"),
            ),
            _ => entry,
        })
    }
}

/// Where the missing group stands among a member's groups, and the group with
/// no usable value after it: integers, which SQLite orders before every text,
/// so a value's text is never either of them.
const MISSING_PLACE: i64 = 0;
const NO_USABLE_VALUE_PLACE: i64 = 1;

/// `entry` as a statement binds it or a retained result stores it: a special
/// group's place, or the value's text.
pub(crate) fn entry_value(entry: &GroupEntry) -> Value {
    match entry {
        GroupEntry::Missing {} => Value::Integer(MISSING_PLACE),
        GroupEntry::NoUsableValue {} => Value::Integer(NO_USABLE_VALUE_PLACE),
        GroupEntry::Value { value, .. } => Value::Text(value.clone()),
        _ => unreachable!("a cursor holding an entry this build does not know is refused"),
    }
}

/// The entry [`entry_value`] spelled at `column`.
pub(crate) fn read_entry(row: &Row<'_>, column: usize) -> rusqlite::Result<GroupEntry> {
    match row.get_ref(column)? {
        ValueRef::Integer(MISSING_PLACE) => Ok(GroupEntry::missing()),
        ValueRef::Integer(NO_USABLE_VALUE_PLACE) => Ok(GroupEntry::no_usable_value()),
        ValueRef::Text(_) => row.get::<_, String>(column).map(GroupEntry::value),
        other => Err(rusqlite::Error::InvalidColumnType(
            column,
            "a group entry".to_string(),
            other.data_type(),
        )),
    }
}

/// One member of a grouping tuple as a statement reads it: what it is read
/// from, and the key a field member reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Member<'a> {
    pub(crate) shape: GroupMember,
    /// The frontmatter key, for a field member.
    pub(crate) key: Option<&'a str>,
}

impl Member<'_> {
    /// The rows of this member, under `alias`, that belong to the document
    /// `id` names and hold a value, as a probe's `WHERE`.
    ///
    /// The value test stands behind a unary `+`, which SQLite reads as the
    /// same value and never as an index constraint, so the rows are reached by
    /// the document: a field's by its primary key's `(document, key)` prefix,
    /// a tag's by its `(document, ordinal)` index.
    fn values_of(self, alias: &str, id: &str, binder: &mut Binder) -> String {
        match self.shape {
            GroupMember::Field(_) => {
                let key = binder.bind(key_value(self.key));
                format!(
                    "{alias}.document = {id} AND {alias}.key = {key} AND +{alias}.{sort} IS NOT NULL",
                    sort = self.shape.sort()
                )
            }
            GroupMember::Tag => format!("{alias}.document = {id}"),
        }
    }

    /// The row of this member, under `alias`, that shows the document `id`
    /// names holds the key as anything but null. Beside a document that holds
    /// no value to group by, it is what sets no usable value apart from
    /// missing. A tag has none: a document holding a tag holds a value.
    ///
    /// **It is one row a document at most**: a list's presence row and its
    /// first value can both show it, so a value row counts only beside a
    /// scalar's presence row. A join on both would double a document's rows
    /// for every such key a grouping names.
    fn held_by(self, alias: &str, id: &str, binder: &mut Binder) -> String {
        match self.shape {
            GroupMember::Field(_) => {
                let key = binder.bind(key_value(self.key));
                format!(
                    "{alias}.document = {id} AND {alias}.key = {key} AND {}
                       AND ({alias}.ordinal = 0
                            OR 'scalar' = (SELECT {alias}p.container FROM document_fields AS {alias}p
                                WHERE {alias}p.document = {id} AND {alias}p.key = {key}
                                  AND {alias}p.ordinal = 0))",
                    shows_held(alias)
                )
            }
            GroupMember::Tag => format!("{alias}.document = {id}"),
        }
    }

    /// The rows of this member, under `alias`, that a document's entries are
    /// read from, as a left join's condition: its values; where it holds none,
    /// the row showing it holds the key ([`Member::held_by`]); and no row
    /// where the key is missing. Only a list's or a map's presence row, and a
    /// first value the member's order does not read, ask whether the document
    /// holds a value, so a document holding one readable scalar costs its own
    /// rows alone.
    fn entries_of(self, alias: &str, id: &str, binder: &mut Binder) -> String {
        match self.shape {
            GroupMember::Field(_) => {
                let key = binder.bind(key_value(self.key));
                let value = format!("{alias}v");
                let sort = self.shape.sort();
                format!(
                    "{alias}.document = {id} AND {alias}.key = {key}
                       AND (+{alias}.{sort} IS NOT NULL
                            OR ({held}
                                AND NOT EXISTS (SELECT 1 FROM document_fields AS {value}
                                    WHERE {value}.document = {id} AND {value}.key = {key} AND {value}.ordinal > 0
                                      AND +{value}.{sort} IS NOT NULL)))",
                    held = self.held_by(alias, id, binder)
                )
            }
            GroupMember::Tag => format!("{alias}.document = {id}"),
        }
    }
}

/// What the rows a grouped statement reads one member from hold.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Reads {
    /// A value on every row: a valued section's leading member.
    Values,
    /// No value on any row: an unvalued section's leading member, left-joined
    /// to the rows showing the key held ([`Member::held_by`]).
    NoValue,
    /// Either, or no row where the key is missing: any other member,
    /// left-joined to its entries ([`Member::entries_of`]).
    Entries,
}

/// One member as a grouped statement reads it, under its rows' alias.
struct Grouped<'a> {
    member: Member<'a>,
    alias: String,
    reads: Reads,
}

impl Grouped<'_> {
    /// Whether every row of the statement stands in the member's missing
    /// group, as a tag's does where the document holds none: it joins no row
    /// and groups nothing.
    fn is_missing(&self) -> bool {
        self.reads == Reads::NoValue && self.member.shape == GroupMember::Tag
    }

    /// The left join the member is read through, and nothing where the
    /// statement reads its rows already or needs none.
    fn join(&self, id: &str, binder: &mut Binder) -> String {
        let on = match self.reads {
            Reads::Values => return String::new(),
            Reads::NoValue if self.is_missing() => return String::new(),
            Reads::NoValue => self.member.held_by(&self.alias, id, binder),
            Reads::Entries => self.member.entries_of(&self.alias, id, binder),
        };
        format!(
            "\n                     LEFT JOIN {table} AS {alias} ON {on}",
            table = self.member.shape.table(),
            alias = self.alias
        )
    }

    /// The column the member's values group and order by.
    fn column(&self) -> String {
        format!("{}.{}", self.alias, self.member.shape.sort())
    }

    /// The special group a row holding no value stands in.
    fn special(&self) -> String {
        if self.is_missing() {
            MISSING_PLACE.to_string()
        } else {
            format!("{}.document IS NOT NULL", self.alias)
        }
    }

    /// What the member groups and orders by: its column, or a special group's
    /// place. The place is read off the joined row, never through a subquery,
    /// which SQLite would not match between the grouping and the order and so
    /// would sort twice.
    fn sort(&self) -> String {
        match self.reads {
            Reads::Values => self.column(),
            Reads::NoValue => self.special(),
            Reads::Entries => format!("COALESCE({}, {})", self.column(), self.special()),
        }
    }

    /// The member's selected entry: its group's label
    /// ([`GroupMember::label`]), or a special group's place. Every row of one
    /// group agrees on whether it holds a value, so the test reads any of
    /// them; the label alone could not answer it, since a value the typed
    /// order does not read has a raw text.
    fn entry(&self, path: Option<&str>) -> String {
        let label = || self.member.shape.label(&self.alias, path);
        match self.reads {
            Reads::Values => label(),
            Reads::NoValue => self.special(),
            Reads::Entries => format!(
                "CASE WHEN {} IS NOT NULL THEN {} ELSE {} END",
                self.column(),
                label(),
                self.special()
            ),
        }
    }
}

/// A field member's key as a bound value.
fn key_value(key: Option<&str>) -> Value {
    Value::Text(key.expect("a field member names its key").to_string())
}

/// What one tally statement reads: the statement, the grouping tuple's
/// members, where it resumes, the filters it narrows by, and how many tallies.
pub(crate) struct Tallies<'a> {
    pub(crate) statement: CountStatement,
    /// Every member of the grouping tuple, in the request's order.
    pub(crate) members: &'a [Member<'a>],
    /// Each member's entry that the statement resumes after, a value as its
    /// sort key. `None` starts at its first tally. The two counts of an
    /// [`CountStatement::UnvaluedLead`] over one key are read whole, and their
    /// reader drops the passed ones.
    pub(crate) after: Option<&'a [GroupEntry]>,
    pub(crate) filters: &'a [Filter],
    pub(crate) driver: Driver,
    /// A round resumes past this whole leading group, independently of the
    /// tuple position the page started at.
    pub(crate) past: Option<&'a str>,
    /// The leading group the walk reads through, every row at it included.
    pub(crate) until: Option<&'a str>,
    /// Source rows passed before a window reads its one leading value.
    pub(crate) offset: usize,
    /// None streams the complete relation into retained storage.
    pub(crate) rows: Option<usize>,
}

/// One tally statement and its parameters, in the numbering the text states.
///
/// Every grouped statement selects each member's entry — the least raw
/// spelling in a field's group, the first-written spelling in a tag's
/// ([`GroupMember::label`]), or a special group's place — and then how many
/// distinct documents the group holds, grouped and ordered by the members'
/// sort columns in the request's order, a special group's place standing in
/// for the column. A document holding several values under a key joins once
/// per value, so a group counts distinct documents and one document may stand
/// in several groups.
///
/// **The unvalued section of one key groups nothing**: its one row is how many
/// documents hold no value, and how many of those hold the key as anything but
/// null, which are its two tallies.
///
/// **Where a statement resumes is a bound on the grouped tuple.** Each member
/// compares as what it groups by, a special group's place being an integer
/// SQLite orders before every text, and an unset position binds `-1` to every
/// member, which orders before both. The valued section's leading member is
/// also a seek: a single-key continuation and a resumed round seek strictly
/// past their position; a tuple with trailing members includes its leading
/// value so those members can resume within it. An unset position starts at
/// the empty text.
///
/// **The page drive chooses which part drives a grouped statement.** A part
/// keeping at most its budget drives from its matched documents: the outer
/// loop, every member reached by its document, every other part tested there.
/// Otherwise the statement walks its leading index from the position and
/// tests every part at each document, through the window's leading value
/// inclusive. A round resumes past that whole leading group. A window reads
/// one value at an offset on the same seek, narrowed by no part and grouped
/// by nothing.
pub(crate) fn compose_tallies(tallies: &Tallies<'_>) -> (String, Vec<Value>) {
    let mut binder = Binder::default();
    let driving = match tallies.driver {
        Driver::Matched(at) => Some(at),
        Driver::Walked => None,
        Driver::Ordered(_) => unreachable!("a grouped order is not a path order"),
    };
    let driven = driving.is_some();
    let lead = tallies.members.first().copied();
    let unvalued = matches!(tallies.statement, CountStatement::UnvaluedLead(_));
    let grouped: Vec<Grouped<'_>> = if matches!(tallies.statement, CountStatement::Total) {
        Vec::new()
    } else {
        tallies
            .members
            .iter()
            .enumerate()
            .map(|(at, member)| Grouped {
                member: *member,
                alias: format!("g{}", at + 1),
                reads: match at {
                    0 if unvalued => Reads::NoValue,
                    0 => Reads::Values,
                    _ => Reads::Entries,
                },
            })
            .collect()
    };

    let mut conditions: Vec<String> = Vec::new();
    // The document path is `d.path` in every form that joins `documents` as
    // `d`, and `None` in the one that reads the leading member's rows alone.
    let (from, id, path) = match (tallies.statement, lead) {
        (CountStatement::Total, _) => (
            "FROM documents AS d".to_string(),
            "d.id".to_string(),
            Some("d.path"),
        ),
        (CountStatement::UnvaluedLead(_), Some(lead)) => {
            // Unknown content is not absence. Keep readability a test of the
            // documents the existing drive reaches, rather than a new range.
            conditions.push("+d.content_hash IS NOT NULL".to_string());
            let probe = lead.values_of("m", "d.id", &mut binder);
            conditions.push(format!(
                "NOT EXISTS (SELECT 1 FROM {table} AS m WHERE {probe})",
                table = lead.shape.table()
            ));
            (
                "FROM documents AS d".to_string(),
                "d.id".to_string(),
                Some("d.path"),
            )
        }
        (CountStatement::ValuedLead(_) | CountStatement::ValuedWindow(_), Some(lead)) => {
            let (table, sort) = (lead.shape.table(), lead.shape.sort());
            let from_position = binder.bind(Value::Text(
                tallies
                    .past
                    .map(str::to_string)
                    .or_else(|| {
                        tallies
                            .after
                            .and_then(|after| after.first()?.as_value())
                            .map(str::to_string)
                    })
                    .unwrap_or_default(),
            ));
            let comparison = if tallies.past.is_some()
                || (tallies.members.len() == 1 && tallies.after.is_some())
            {
                ">"
            } else {
                ">="
            };
            if driven {
                let key = match lead.shape {
                    GroupMember::Field(_) => {
                        format!(" AND g1.key = {}", binder.bind(key_value(lead.key)))
                    }
                    GroupMember::Tag => String::new(),
                };
                (
                    format!(
                        "FROM documents AS d
                     CROSS JOIN {table} AS g1
                       ON g1.document = d.id{key} AND +g1.{sort} {comparison} {from_position}"
                    ),
                    "d.id".to_string(),
                    Some("d.path"),
                )
            } else {
                if let GroupMember::Field(_) = lead.shape {
                    conditions.push(format!("g1.key = {}", binder.bind(key_value(lead.key))));
                }
                conditions.push(format!("g1.{sort} {comparison} {from_position}"));
                (
                    format!("FROM {table} AS g1"),
                    "g1.document".to_string(),
                    None,
                )
            }
        }
        (
            CountStatement::UnvaluedLead(_)
            | CountStatement::ValuedLead(_)
            | CountStatement::ValuedWindow(_),
            None,
        ) => {
            unreachable!("a grouped section groups by a leading member")
        }
    };
    if let Some(lead) = lead
        && matches!(
            tallies.statement,
            CountStatement::ValuedLead(_) | CountStatement::ValuedWindow(_)
        )
    {
        let sort = lead.shape.sort();
        if let Some(until) = tallies.until {
            let until = binder.bind(Value::Text(until.to_string()));
            conditions.push(format!("g1.{sort} <= {until}"));
        }
        if matches!(tallies.statement, CountStatement::ValuedWindow(_)) {
            let offset = binder.bind(Value::Integer(
                i64::try_from(tallies.offset).expect("a window offset fits i64"),
            ));
            return (
                format!(
                    "SELECT g1.{sort} {from} WHERE {} ORDER BY g1.{sort} LIMIT 1 OFFSET {offset}",
                    conditions.join(" AND "),
                ),
                binder.into_values(),
            );
        }
    }
    // One key's two special groups are two counts over the walk itself.
    let counted_apart = match lead {
        Some(lead) if unvalued && tallies.members.len() == 1 => Some(match lead.shape {
            GroupMember::Field(_) => format!(
                "COALESCE(SUM(EXISTS (SELECT 1 FROM {table} AS h WHERE {held})), 0)",
                table = lead.shape.table(),
                held = lead.held_by("h", "d.id", &mut binder)
            ),
            GroupMember::Tag => "0".to_string(),
        }),
        _ => None,
    };
    let joins: String = if counted_apart.is_some() {
        String::new()
    } else {
        grouped
            .iter()
            .map(|member| member.join(&id, &mut binder))
            .collect()
    };
    conditions.extend(tallies.filters.iter().enumerate().map(|(at, filter)| {
        if matches!(tallies.statement, CountStatement::Total) || driving == Some(at) {
            filter.spell(&id, &mut binder)
        } else if id == "d.id" {
            filter.test_on_document("d", &mut binder)
        } else {
            filter.test(&id, &mut binder)
        }
    }));

    let whole = match (tallies.statement, &counted_apart) {
        // One row per document: the table's own count.
        (CountStatement::Total, _) => Some("COUNT(*)".to_string()),
        (_, Some(held)) => Some(format!("COUNT(*), {held}")),
        _ => None,
    };
    if let Some(columns) = whole {
        let mut sql = format!("SELECT {columns}\n                     {from}");
        if !conditions.is_empty() {
            sql.push_str(&where_clause(&conditions));
        }
        return (sql, binder.into_values());
    }

    let sorts: Vec<String> = grouped.iter().map(Grouped::sort).collect();
    let mut columns: Vec<String> = grouped.iter().map(|member| member.entry(path)).collect();
    columns.push(format!("COUNT(DISTINCT {id})"));

    let bound: Vec<String> = (0..sorts.len())
        .map(|at| {
            binder.bind(match tallies.after {
                None => Value::Integer(-1),
                Some(after) => entry_value(&after[at]),
            })
        })
        .collect();
    // The call keeps a bare column's text affinity off the position's
    // integers, which would otherwise compare as text.
    let tuple: Vec<String> = sorts
        .iter()
        .map(|sort| format!("COALESCE({sort}, 0)"))
        .collect();

    let mut sql = format!(
        "SELECT {}\n                     {from}{joins}",
        columns.join(", ")
    );
    sql.push_str(&where_clause(&conditions));
    // SQLite reads an integer alone in a grouping as a column's number.
    let grouping: Vec<String> = grouped
        .iter()
        .filter(|member| !member.is_missing())
        .map(Grouped::sort)
        .collect();
    sql.push_str(&format!(
        "\n                     GROUP BY {grouping}
                     HAVING COUNT(*) > 0 AND ({tuple}) > ({bound})
                     ORDER BY {grouping}",
        grouping = grouping.join(", "),
        tuple = tuple.join(", "),
        bound = bound.join(", ")
    ));
    if let Some(rows) = tallies.rows {
        let limit = binder.bind(Value::Integer(
            i64::try_from(rows).expect("a page's tally count fits i64"),
        ));
        sql.push_str(&format!("\n                     LIMIT {limit}"));
    }
    (sql, binder.into_values())
}

/// `conditions` as a statement's `WHERE`.
fn where_clause(conditions: &[String]) -> String {
    format!(
        "\n                     WHERE {}",
        conditions.join("\n                       AND ")
    )
}
