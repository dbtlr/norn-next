//! Query-plan assertions, stated over the SQL that was actually emitted.
//!
//! A plan assertion is only worth anything against the statement the builder
//! produced: a gate written over hand-copied SQL tests a string nobody
//! executes. [`QueryPlan`] is the pairing that makes the coupling structural
//! — it holds the emitted statement together with the `EXPLAIN QUERY PLAN`
//! rows for *that* statement, and every assertion here is a method on the
//! pair, so there is no way to assert about a plan without naming the SQL it
//! came from. A failure prints the statement for the same reason.
//!
//! The pairing earns its keep twice over: SQLite reports a plan in terms of
//! the *aliases* the statement used, so `documents AS d` becomes `SCAN d`,
//! and only the statement says what `d` is. The alias resolution here reads
//! the SQL for exactly that.
//!
//! # What counts as unbounded
//!
//! A `SCAN` row reads its relation end to end, and it does so whether or not
//! it reads through an index: `SCAN t USING COVERING INDEX i` visits one
//! entry per row of `t`, which is the cost the bar is about. So **the scan
//! bar fails on any scan of a table**, covering index included, unless the
//! row's detail carries a constraint. Three forms are not table reads and do
//! not fail it:
//!
//! - `SCAN t VIRTUAL TABLE INDEX 1:` or `SCAN t VIRTUAL TABLE INDEX 0:M1` —
//!   a virtual table consulted through its own index selection, which is how
//!   an FTS5 `MATCH` or a table-valued function's argument is planned. The
//!   pair is `idxNum:idxStr`, and either half being non-trivial bounds the
//!   scan: a nonzero `idxNum` on its own, or a non-empty `idxStr` on its own.
//!   Only the exact pair `0:` constrains nothing, and that one is unbounded.
//! - `SCAN 2-ROW VALUES CLAUSE` — an inline list whose length is in the
//!   statement, not in the data.
//! - A scan of a co-routine or materialized subquery, whose own steps appear
//!   as separate rows and are judged there.
//!
//! # What a plan cannot say
//!
//! A plan names the relations a statement reaches and what it reaches each
//! through, and never which of a row's columns it reads: a probe that reads a
//! row's widest column by its row id plans exactly as one that reads the id
//! alone, and SQLite's step counters do not see the bytes either. [`StatementReads`]
//! pairs the emitted statement with the columns SQLite's authorizer reported
//! it reads at preparation, so a bar over *which columns* a statement may read
//! is stated over the same text a plan bar is.
//!
//! Nothing here opens a database. The rows and the reads are handed in by
//! whoever ran the `EXPLAIN`, which is the store's own API.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// One row of `EXPLAIN QUERY PLAN`, in SQLite's shape.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanRow {
    pub id: i64,
    pub parent: i64,
    pub detail: String,
}

/// What a `SCAN` row reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanTarget<'a> {
    /// A named relation: a table, an alias for one, or the name of a
    /// co-routine or materialized subquery.
    Relation(&'a str),
    /// A virtual table read through its own index, as
    /// `VIRTUAL TABLE INDEX <idxNum>:<idxStr>`.
    VirtualTable {
        name: &'a str,
        /// `idxNum`: the index the virtual table's module chose, by number.
        /// Nonzero bounds the scan on its own, whatever `idxStr` says.
        index_number: &'a str,
        /// `idxStr`: the virtual table's own encoding of the constraints it
        /// was given. Non-empty means it was given some.
        specification: &'a str,
    },
    /// An inline `VALUES` list. It names no relation.
    ValuesClause,
    /// The one row a `SELECT` without a `FROM` produces, which an `EXISTS`
    /// probe is the scalar of. It names no relation.
    ConstantRow,
}

/// What a `SEARCH` or `SCAN` row reads its relation through, where the row
/// says.
///
/// SQLite spells four of these after `USING`, and each is a different fact
/// about the step. Only a declared index carries a name; the other three are
/// named by what they are, so a bar can pin any of them without matching text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access<'a> {
    /// An index the schema declares, by its name: `USING INDEX i` or
    /// `USING COVERING INDEX i`.
    Index(&'a str),
    /// The primary key of a `WITHOUT ROWID` table: `USING PRIMARY KEY`. Such
    /// a table's rows live in its key b-tree, which the schema gives no name,
    /// so this is the only spelling a seek of that key has.
    PrimaryKey,
    /// The row id of a rowid table: `USING INTEGER PRIMARY KEY`.
    RowId,
    /// An index SQLite built for this one statement: `USING AUTOMATIC
    /// COVERING INDEX`, or its partial form. It has no name.
    AutomaticIndex,
}

impl fmt::Display for Access<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Access::Index(name) => write!(f, "index `{name}`"),
            Access::PrimaryKey => f.write_str("the primary key"),
            Access::RowId => f.write_str("the row id"),
            Access::AutomaticIndex => f.write_str("an automatic index"),
        }
    }
}

impl PlanRow {
    pub fn new(id: i64, parent: i64, detail: impl Into<String>) -> Self {
        PlanRow {
            id,
            parent,
            detail: detail.into(),
        }
    }

    /// What this row scans, if it scans anything.
    ///
    /// SQLite spells the older form `SCAN TABLE t` and the current one
    /// `SCAN t`. The name is whatever the statement called the relation, so
    /// it is an alias wherever the statement used one; [`QueryPlan`] resolves
    /// that against the SQL.
    pub fn scan_target(&self) -> Option<ScanTarget<'_>> {
        let rest = self.detail.strip_prefix("SCAN ")?;
        let rest = rest.strip_prefix("TABLE ").unwrap_or(rest);
        if rest.ends_with("VALUES CLAUSE") {
            return Some(ScanTarget::ValuesClause);
        }
        if rest == "CONSTANT ROW" {
            return Some(ScanTarget::ConstantRow);
        }
        let name = rest.split_whitespace().next()?;
        let tail = rest[name.len()..].trim_start();
        if let Some(spec) = tail.strip_prefix("VIRTUAL TABLE INDEX ") {
            let (index_number, specification) = spec.split_once(':').unwrap_or((spec, ""));
            return Some(ScanTarget::VirtualTable {
                name,
                index_number: index_number.trim(),
                specification: specification.trim(),
            });
        }
        Some(ScanTarget::Relation(name))
    }

    /// The relation this row scans, if it scans a named one. A `VALUES`
    /// clause and the constant row name nothing and report `None`.
    pub fn scans(&self) -> Option<&str> {
        match self.scan_target()? {
            ScanTarget::Relation(name) | ScanTarget::VirtualTable { name, .. } => Some(name),
            ScanTarget::ValuesClause | ScanTarget::ConstantRow => None,
        }
    }

    /// The relation this row searches, if it searches one. A search uses an
    /// index or a rowid to reach the rows it wants.
    pub fn searches(&self) -> Option<&str> {
        let rest = self.detail.strip_prefix("SEARCH ")?;
        let rest = rest.strip_prefix("TABLE ").unwrap_or(rest);
        rest.split_whitespace().next()
    }

    /// What this row reads its relation through, if it says.
    ///
    /// A row that says nothing reads the relation's own b-tree in key order:
    /// a plain `SCAN t`, including a scan of a `WITHOUT ROWID` table, whose
    /// primary key SQLite names only when it searches it.
    pub fn access(&self) -> Option<Access<'_>> {
        let (_, rest) = self.detail.split_once(" USING ")?;
        if rest.starts_with("AUTOMATIC ") {
            return Some(Access::AutomaticIndex);
        }
        if rest.starts_with("INTEGER PRIMARY KEY") {
            return Some(Access::RowId);
        }
        if rest.starts_with("PRIMARY KEY") {
            return Some(Access::PrimaryKey);
        }
        let rest = rest.strip_prefix("COVERING ").unwrap_or(rest);
        let rest = rest.strip_prefix("INDEX ")?;
        let name = rest.split_whitespace().next().unwrap_or(rest);
        (!name.starts_with('(')).then_some(Access::Index(name))
    }

    /// The declared index this row reads through, if it reads through one.
    /// Every other [`Access`] reports `None` here.
    pub fn index(&self) -> Option<&str> {
        match self.access()? {
            Access::Index(name) => Some(name),
            Access::PrimaryKey | Access::RowId | Access::AutomaticIndex => None,
        }
    }

    /// Whether this row reads through an index SQLite built for the
    /// statement rather than one the schema declares.
    pub fn uses_automatic_index(&self) -> bool {
        self.access() == Some(Access::AutomaticIndex)
    }

    /// The constraint the row was given, as SQLite prints it: the
    /// parenthesised tail of the detail, such as `(stem=?)`.
    ///
    /// The tail is read as one balanced group from its closing parenthesis
    /// back to the one that opens it, because a row-value constraint nests:
    /// `(key=? AND (raw,path)>(?,?))` is one constraint, not its last pair of
    /// parentheses.
    pub fn constraint(&self) -> Option<&str> {
        let close = self.detail.rfind(')')?;
        let mut depth = 0usize;
        for (at, character) in self.detail[..=close].char_indices().rev() {
            match character {
                ')' => depth += 1,
                '(' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&self.detail[at..=close]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Whether this row reads its relation end to end.
    ///
    /// True for any scan of a named relation that carries no constraint,
    /// index or no index, and for a virtual table asked for everything.
    /// False for a `VALUES` clause and for a constrained virtual-table read.
    pub fn is_unbounded_scan(&self) -> bool {
        match self.scan_target() {
            None | Some(ScanTarget::ValuesClause | ScanTarget::ConstantRow) => false,
            Some(ScanTarget::VirtualTable {
                index_number,
                specification,
                ..
            }) => index_number == "0" && specification.is_empty(),
            Some(ScanTarget::Relation(_)) => self.constraint().is_none(),
        }
    }

    /// Whether this row reads a table's own rows without an index — the
    /// weaker bar. A covering-index scan is not a table scan: it never
    /// touches the table's own pages, and it is unbounded all the same.
    pub fn is_table_scan(&self) -> bool {
        matches!(self.scan_target(), Some(ScanTarget::Relation(_))) && self.index().is_none()
    }
}

impl fmt::Display for PlanRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}|{}|{}", self.id, self.parent, self.detail)
    }
}

/// The statement a builder emitted, paired with its query plan.
#[derive(Clone, Debug)]
pub struct QueryPlan {
    sql: String,
    rows: Vec<PlanRow>,
    aliases: BTreeMap<String, String>,
}

impl QueryPlan {
    /// Pair an emitted statement with the plan SQLite reported for it.
    pub fn new(sql: impl Into<String>, rows: Vec<PlanRow>) -> Self {
        let sql = sql.into();
        let aliases = aliases(&sql);
        QueryPlan { sql, rows, aliases }
    }

    /// The statement the assertions are about.
    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub fn rows(&self) -> &[PlanRow] {
        &self.rows
    }

    /// The table a plan row's name refers to, resolved through the aliases
    /// the statement declared. SQLite echoes a schema qualifier back in the
    /// row (`SCAN main.documents`), so it is stripped here before the alias
    /// lookup, the same as it is read off the SQL side. A name the reader
    /// cannot bind is its own bare form.
    pub fn table_of<'a>(&'a self, name: &'a str) -> &'a str {
        let name = bare_name(name);
        self.aliases.get(name).map_or(name, String::as_str)
    }

    /// The names the statement's plan introduces for subqueries: a
    /// co-routine or a materialized common table expression. A scan of one is
    /// not a table read, and the subquery's own steps are separate rows.
    fn subqueries(&self) -> BTreeSet<&str> {
        self.rows
            .iter()
            .filter_map(|row| {
                let detail = &row.detail;
                detail
                    .strip_prefix("CO-ROUTINE ")
                    .or_else(|| detail.strip_prefix("MATERIALIZE "))
            })
            .map(str::trim)
            .collect()
    }

    /// Every step that reads a relation end to end.
    pub fn unbounded_steps(&self) -> Vec<&PlanRow> {
        let subqueries = self.subqueries();
        self.rows
            .iter()
            .filter(|row| row.is_unbounded_scan())
            .filter(|row| !row.scans().is_some_and(|name| subqueries.contains(name)))
            .collect()
    }

    /// Every step that reads a table's own rows without an index.
    pub fn table_scans(&self) -> Vec<&PlanRow> {
        let subqueries = self.subqueries();
        self.rows
            .iter()
            .filter(|row| row.is_table_scan())
            .filter(|row| !row.scans().is_some_and(|name| subqueries.contains(name)))
            .collect()
    }

    /// **The scan bar.** No step of this plan reads `table` end to end.
    pub fn assert_no_full_scan_of(&self, table: &str) {
        let table = bare_name(table);
        let scans: Vec<&PlanRow> = self
            .unbounded_steps()
            .into_iter()
            .filter(|row| row.scans().map(|name| self.table_of(name)) == Some(table))
            .collect();
        assert!(
            scans.is_empty(),
            "the plan reads `{table}` end to end: {}\nemitted SQL: {}",
            rows_display(&scans),
            self.sql
        );
    }

    /// No step of this plan reads any relation end to end.
    pub fn assert_no_full_scan(&self) {
        let scans = self.unbounded_steps();
        assert!(
            scans.is_empty(),
            "the plan reads a relation end to end: {}\nemitted SQL: {}",
            rows_display(&scans),
            self.sql
        );
    }

    /// The weaker bar: no step reads a table's own rows without an index. A
    /// covering-index scan passes this and fails [`QueryPlan::assert_no_full_scan`].
    pub fn assert_no_table_scan(&self) {
        let scans = self.table_scans();
        assert!(
            scans.is_empty(),
            "the plan reads a table without an index: {}\nemitted SQL: {}",
            rows_display(&scans),
            self.sql
        );
    }

    /// Every step that searches `table`, with each row's name resolved through
    /// the statement's aliases.
    pub fn searches_of(&self, table: &str) -> Vec<&PlanRow> {
        let table = bare_name(table);
        self.rows
            .iter()
            .filter(|row| row.searches().map(|name| self.table_of(name)) == Some(table))
            .collect()
    }

    /// **The search bar.** The plan reaches `table` by a search rather than a
    /// scan, which is the difference an index makes.
    pub fn assert_searches(&self, table: &str) {
        let table = bare_name(table);
        assert!(
            !self.searches_of(table).is_empty(),
            "the plan does not search `{table}`: {}\nemitted SQL: {}",
            rows_display(&self.rows.iter().collect::<Vec<_>>()),
            self.sql
        );
    }

    /// **The equality bar.** Every step that searches `table` was given this
    /// constraint, in the spelling SQLite prints it.
    ///
    /// A search is not a point read on its own. `path>?` opens a cursor on the
    /// same index as `path=?` and reports the same `SEARCH … USING INDEX` row,
    /// so [`QueryPlan::assert_searches_through`] and [`QueryPlan::assert_searches`]
    /// both green a reader that seeks to a key and then walks the rest of the
    /// table. The constraint text is where the two come apart.
    ///
    /// The constraint is read off the steps that search `table` and nowhere
    /// else, so an equality seek of some other relation in the same plan
    /// cannot answer for this one. A plan that does not search the table at all
    /// fails, for the same reason [`QueryPlan::assert_searches`] does.
    pub fn assert_search_constraint(&self, table: &str, constraint: &str) {
        let table = bare_name(table);
        self.assert_searches(table);
        let wrong: Vec<&PlanRow> = self
            .searches_of(table)
            .into_iter()
            .filter(|row| row.constraint() != Some(constraint))
            .collect();
        assert!(
            wrong.is_empty(),
            "a step searching `{table}` does not carry the constraint `{constraint}`: {}\n\
             emitted SQL: {}",
            rows_display(&wrong),
            self.sql
        );
    }

    /// **The access bar.** Some step that searches `table` reads it through
    /// `access`: a declared index, the primary key of a `WITHOUT ROWID` table,
    /// the row id, or an automatic index.
    ///
    /// It binds which b-tree a search runs through and nothing about the range
    /// it opens there, so it is paired with [`QueryPlan::assert_search_constraint`]
    /// wherever the constraint is what makes a search the one a bar means.
    ///
    /// The judgment is taken on the rows that search `table` and nowhere
    /// else. A plan names indexes on several rows, and an index named on some
    /// other row — the membership index a subquery seeks, say, while the outer
    /// table is reached by row id — says nothing about how `table` was
    /// reached. A plan that does not search `table` at all fails, for the
    /// reason [`QueryPlan::assert_searches`] does.
    ///
    /// One table can be searched more than once in one plan, each time for a
    /// different reason: a discard reads its membership rows through the class
    /// index, and the cascade it fires reaches the same table's rows by primary
    /// key. Each of those is a fact the plan states, so each is one assertion,
    /// and a search this bar is not asked about is left to the bar that is.
    pub fn assert_searches_through(&self, table: &str, access: Access<'_>) {
        let table = bare_name(table);
        self.assert_searches(table);
        let searches = self.searches_of(table);
        assert!(
            searches.iter().any(|row| row.access() == Some(access)),
            "no step searching `{table}` reads it through {access}: {}\n\
             emitted SQL: {}",
            rows_display(&searches),
            self.sql
        );
    }

    /// The plan sorts or groups without materializing a temporary B-tree.
    pub fn assert_no_temp_btree(&self) {
        let temporary: Vec<&PlanRow> = self
            .rows
            .iter()
            .filter(|row| row.detail.contains("TEMP B-TREE"))
            .collect();
        assert!(
            temporary.is_empty(),
            "the plan builds a temporary B-tree: {}\nemitted SQL: {}",
            rows_display(&temporary),
            self.sql
        );
    }
}

fn rows_display(rows: &[&PlanRow]) -> String {
    if rows.is_empty() {
        return "(no rows)".to_string();
    }
    rows.iter()
        .map(|row| row.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The alias-to-table bindings a statement declares, as `alias -> table`.
///
/// The reader takes the shape a builder emits: after `FROM` or `JOIN`, a bare
/// table name, optionally followed by `AS alias` or by a bare alias. A schema
/// qualifier is dropped here on the SQL side, and [`QueryPlan::table_of`]
/// drops it again from the plan row's name — SQLite echoes the qualifier
/// back as `SCAN main.documents` rather than reporting the bare name. Its
/// limits are exact and worth stating, because an alias it cannot bind is
/// left to stand for itself rather than guessed at:
///
/// - A subquery or table-valued function in a `FROM` clause binds nothing;
///   the reader stops at the `(` and resumes at the next `FROM` or `JOIN`.
/// - A quoted identifier holding whitespace is not understood.
/// - A comment is not recognized; its words are read as SQL.
/// - The reader does not scope aliases: a statement whose subquery reuses an
///   outer alias for a different table poisons that alias rather than
///   rebinding it — both bindings are dropped, and `table_of` falls back to
///   the alias itself. So a scoped bar (`assert_no_full_scan_of`,
///   `assert_searches`) neither greens the shadowed table nor blames the
///   wrong one; it simply cannot vouch for either name once it is ambiguous.
///   `assert_no_full_scan` is unscoped and judges every row by whether it
///   scans at all, so it is the bar that still catches a shadowed scan.
fn aliases(sql: &str) -> BTreeMap<String, String> {
    const AFTER_A_TABLE: &[&str] = &[
        "ON",
        "USING",
        "WHERE",
        "GROUP",
        "ORDER",
        "LIMIT",
        "HAVING",
        "WINDOW",
        "RETURNING",
        "SET",
        "VALUES",
        "UNION",
        "INTERSECT",
        "EXCEPT",
        "NATURAL",
        "LEFT",
        "RIGHT",
        "FULL",
        "INNER",
        "OUTER",
        "CROSS",
        "JOIN",
        "FROM",
        "INDEXED",
        "NOT",
        "AS",
        "SELECT",
    ];

    let mut bindings: BTreeMap<String, String> = BTreeMap::new();
    let mut poisoned: BTreeSet<String> = BTreeSet::new();
    let tokens = tokenize(sql);
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if !token.eq_ignore_ascii_case("FROM") && !token.eq_ignore_ascii_case("JOIN") {
            continue;
        }
        while let Some(&table) = tokens.get(index) {
            if table == "(" || AFTER_A_TABLE.iter().any(|k| table.eq_ignore_ascii_case(k)) {
                break;
            }
            index += 1;
            let table = bare_name(table);
            if let Some(&next) = tokens.get(index) {
                let alias = if next.eq_ignore_ascii_case("AS") {
                    index += 1;
                    tokens.get(index).copied()
                } else if next == "," || AFTER_A_TABLE.iter().any(|k| next.eq_ignore_ascii_case(k))
                {
                    None
                } else {
                    Some(next)
                };
                if let Some(alias) = alias {
                    index += 1;
                    let alias = bare_name(alias);
                    if is_identifier(alias) {
                        bind(&mut bindings, &mut poisoned, alias, table);
                    }
                }
            }
            // A comma-separated `FROM` clause names another table.
            match tokens.get(index) {
                Some(&",") => index += 1,
                _ => break,
            }
        }
    }
    bindings
}

/// Record `alias -> table`, unless `alias` already names a different table.
///
/// A statement whose subquery reuses an outer alias for a different table —
/// the shadowing shape SQL scoping allows — would otherwise get one binding,
/// the last one read, and misattribute every row spelled with that alias to
/// the wrong table. Poisoning it instead drops both bindings for good, so
/// [`QueryPlan::table_of`] falls back to the alias itself.
fn bind(
    bindings: &mut BTreeMap<String, String>,
    poisoned: &mut BTreeSet<String>,
    alias: &str,
    table: &str,
) {
    if poisoned.contains(alias) {
        return;
    }
    match bindings.get(alias) {
        Some(existing) if !existing.eq_ignore_ascii_case(table) => {
            bindings.remove(alias);
            poisoned.insert(alias.to_string());
        }
        Some(_) => {}
        None => {
            bindings.insert(alias.to_string(), table.to_string());
        }
    }
}

/// The statement split into words, with `(`, `)` and `,` standing alone. A
/// single-quoted string literal is read whole, quotes included, so a word
/// inside one — `' from links d '`, say — is never mistaken for SQL.
fn tokenize(sql: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if let Some(literal) = string_literal(rest) {
            tokens.push(literal);
            rest = &rest[literal.len()..];
            continue;
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',' || c == '\'')
            .unwrap_or(rest.len());
        let end = if end == 0 { 1 } else { end };
        tokens.push(&rest[..end]);
        rest = &rest[end..];
    }
    tokens
}

/// The single-quoted SQL string literal starting at `s`, quotes included, if
/// `s` starts with one. `''` inside it is the escaped quote, not the end.
fn string_literal(s: &str) -> Option<&str> {
    if !s.starts_with('\'') {
        return None;
    }
    let bytes = s.as_bytes();
    let mut end = 1;
    while end < bytes.len() {
        if bytes[end] == b'\'' {
            if bytes.get(end + 1) == Some(&b'\'') {
                end += 2;
                continue;
            }
            return Some(&s[..=end]);
        }
        end += 1;
    }
    // An unterminated literal: take the rest rather than looping forever.
    Some(s)
}

/// Whether `s` is a bare SQL identifier: a letter or underscore, then any
/// number of letters, digits or underscores. A token the reader would
/// otherwise treat as an alias but that fails this shape is punctuation the
/// surrounding syntax left behind — a stray `)`, say — not a name the
/// statement gave anything.
fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A name with its schema qualifier and its quoting stripped.
fn bare_name(token: &str) -> &str {
    let token = token.rsplit('.').next().unwrap_or(token);
    token.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']')
}

/// The statement a builder emitted, paired with every column it reads: a
/// `(table, column)` pair per read, the table as the schema names it.
#[derive(Clone, Debug)]
pub struct StatementReads {
    sql: String,
    reads: BTreeSet<(String, String)>,
}

impl StatementReads {
    pub fn new(sql: impl Into<String>, reads: impl IntoIterator<Item = (String, String)>) -> Self {
        StatementReads {
            sql: sql.into(),
            reads: reads.into_iter().collect(),
        }
    }

    /// The statement the reads were taken of.
    pub fn sql(&self) -> &str {
        &self.sql
    }

    /// Whether the statement reads `column` of `table`.
    pub fn reads(&self, table: &str, column: &str) -> bool {
        self.reads
            .iter()
            .any(|(read_table, read_column)| read_table == table && read_column == column)
    }

    /// Fail, naming the statement and what it reads, if it reads any of
    /// `columns`.
    pub fn assert_reads_none_of(&self, columns: &[(&str, &str)]) {
        let read: Vec<&(&str, &str)> = columns
            .iter()
            .filter(|(table, column)| self.reads(table, column))
            .collect();
        assert!(
            read.is_empty(),
            "a statement read {read:?}; it reads {:?}\nemitted SQL: {}",
            self.reads,
            self.sql
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_statement_reading_a_barred_column_fails_and_one_reading_none_passes() {
        let reads = |columns: &[(&str, &str)]| {
            StatementReads::new(
                "SELECT d.id FROM documents AS d",
                columns
                    .iter()
                    .map(|(table, column)| (table.to_string(), column.to_string())),
            )
        };
        let barred = [("documents", "body")];
        reads(&[("documents", "id"), ("document_tags", "body")]).assert_reads_none_of(&barred);
        let failure = std::panic::catch_unwind(|| {
            reads(&[("documents", "id"), ("documents", "body")]).assert_reads_none_of(&barred)
        })
        .expect_err("a statement reading a barred column passed");
        let message = failure
            .downcast_ref::<String>()
            .expect("the bar names what it saw");
        assert!(
            message.contains("emitted SQL: SELECT d.id FROM documents AS d"),
            "{message}"
        );
    }

    /// Canned rows in the shapes SQLite reports them.
    fn plan(details: &[&str]) -> QueryPlan {
        QueryPlan::new("SELECT path FROM documents WHERE stem = ?", rows(details))
    }

    fn rows(details: &[&str]) -> Vec<PlanRow> {
        details
            .iter()
            .enumerate()
            .map(|(i, detail)| PlanRow::new(i as i64 + 2, 0, *detail))
            .collect()
    }

    #[test]
    fn scan_and_covering_index_classification() {
        assert_eq!(
            PlanRow::new(2, 0, "SCAN documents").scans(),
            Some("documents")
        );
        assert_eq!(
            PlanRow::new(2, 0, "SCAN TABLE documents").scans(),
            Some("documents")
        );
        assert_eq!(PlanRow::new(2, 0, "SEARCH documents").scans(), None);

        let plain = PlanRow::new(2, 0, "SCAN documents");
        assert!(plain.is_unbounded_scan());
        assert!(plain.is_table_scan());

        let covering = PlanRow::new(2, 0, "SCAN documents USING COVERING INDEX documents_stem");
        assert_eq!(covering.index(), Some("documents_stem"));
        assert!(covering.is_unbounded_scan());
        assert!(!covering.is_table_scan());

        let covering_plan = plan(&["SCAN documents USING COVERING INDEX documents_stem"]);
        covering_plan.assert_no_table_scan();
        let failure = std::panic::catch_unwind(move || covering_plan.assert_no_full_scan())
            .expect_err("a covering-index scan is unbounded");
        let msg = failure.downcast_ref::<String>().unwrap();
        assert!(msg.contains("reads a relation end to end"), "{msg}");
        assert!(
            msg.contains("SELECT path FROM documents WHERE stem = ?"),
            "{msg}"
        );

        let table_scan = plan(&["SCAN documents"]);
        assert!(
            std::panic::catch_unwind({
                let p = table_scan.clone();
                move || p.assert_no_table_scan()
            })
            .expect_err("table scan fails weaker bar")
            .downcast_ref::<String>()
            .unwrap()
            .contains("reads a table without an index")
        );
        assert!(
            std::panic::catch_unwind(move || table_scan.assert_no_full_scan_of("documents"))
                .expect_err("table scan fails scoped bar")
                .downcast_ref::<String>()
                .unwrap()
                .contains("reads `documents` end to end")
        );
    }

    #[test]
    fn alias_and_schema_resolution_handles_joins_literals_and_shadowing() {
        let scan = QueryPlan::new(
            "SELECT d.path FROM documents AS d",
            rows(&["SCAN d USING COVERING INDEX documents_path"]),
        );
        assert_eq!(scan.table_of("d"), "documents");
        assert!(
            std::panic::catch_unwind(move || scan.assert_no_full_scan_of("documents"))
                .expect_err("aliased scan")
                .downcast_ref::<String>()
                .unwrap()
                .contains("reads `documents` end to end")
        );

        let qualified = QueryPlan::new(
            "SELECT path FROM main.documents WHERE stem = ?",
            rows(&["SCAN main.documents"]),
        );
        assert!(
            std::panic::catch_unwind(move || qualified.assert_no_full_scan_of("documents"))
                .expect_err("schema-qualified scan")
                .downcast_ref::<String>()
                .unwrap()
                .contains("reads `documents` end to end")
        );
        QueryPlan::new(
            "SELECT path FROM main.documents WHERE stem = ?",
            rows(&["SEARCH main.documents USING INDEX documents_stem (stem=?)"]),
        )
        .assert_searches("documents");

        let joined = QueryPlan::new(
            "SELECT * FROM main.documents AS d JOIN links l ON l.source = d.id",
            Vec::new(),
        );
        assert_eq!(joined.table_of("d"), "documents");
        assert_eq!(joined.table_of("l"), "links");

        let listed = QueryPlan::new("SELECT * FROM documents d, links l, tags", Vec::new());
        assert_eq!(listed.table_of("d"), "documents");
        assert_eq!(listed.table_of("l"), "links");
        assert_eq!(listed.table_of("tags"), "tags");

        let cte = QueryPlan::new("WITH x AS (SELECT 1 FROM t) SELECT * FROM x", Vec::new());
        assert_eq!(cte.table_of(")"), ")");

        // String literals (including escaped quotes) are not SQL; literals hugging operators end the token.
        for sql in [
            "SELECT * FROM documents WHERE note = ' from links d '",
            "SELECT * FROM documents WHERE note='it''s from links d '",
        ] {
            let p = QueryPlan::new(sql, Vec::new());
            assert_eq!(p.table_of("d"), "d", "for: {sql}");
        }
        let hugging = QueryPlan::new(
            "SELECT * FROM documents d WHERE note=' from links d '",
            Vec::new(),
        );
        assert_eq!(hugging.table_of("d"), "documents");

        // Shadowed alias is poisoned rather than misattributed; unscoped bar still catches it.
        let shadowed = QueryPlan::new(
            "SELECT * FROM documents d WHERE EXISTS (SELECT 1 FROM links d WHERE d.source = 1)",
            rows(&["SCAN d", "SCAN d"]),
        );
        assert_eq!(shadowed.table_of("d"), "d");
        shadowed.assert_no_full_scan_of("documents");
        assert!(
            std::panic::catch_unwind(move || shadowed.assert_no_full_scan())
                .expect_err("unbounded scan under shadowed alias")
                .downcast_ref::<String>()
                .unwrap()
                .contains("reads a relation end to end")
        );
    }

    #[test]
    fn virtual_table_values_constant_row_and_coroutine_classification() {
        let constrained = PlanRow::new(2, 0, "SCAN doc_fts VIRTUAL TABLE INDEX 0:M1");
        assert_eq!(constrained.scans(), Some("doc_fts"));
        assert!(!constrained.is_unbounded_scan());
        let idx_num = PlanRow::new(2, 0, "SCAN json_each VIRTUAL TABLE INDEX 1:");
        assert!(!idx_num.is_unbounded_scan());
        let unconstrained = PlanRow::new(2, 0, "SCAN doc_fts VIRTUAL TABLE INDEX 0:");
        assert!(unconstrained.is_unbounded_scan());
        assert!(
            std::panic::catch_unwind(|| {
                QueryPlan::new(
                    "SELECT rowid FROM doc_fts",
                    rows(&["SCAN doc_fts VIRTUAL TABLE INDEX 0:"]),
                )
                .assert_no_full_scan()
            })
            .is_err()
        );

        let values = PlanRow::new(2, 0, "SCAN 2-ROW VALUES CLAUSE");
        assert_eq!(values.scans(), None);
        assert_eq!(values.scan_target(), Some(ScanTarget::ValuesClause));
        assert!(!values.is_unbounded_scan());

        let constant = PlanRow::new(1, 0, "SCAN CONSTANT ROW");
        assert_eq!(constant.scan_target(), Some(ScanTarget::ConstantRow));
        assert!(!constant.is_unbounded_scan());
        assert_eq!(
            PlanRow::new(1, 0, "SCAN CONSTANT").scan_target(),
            Some(ScanTarget::Relation("CONSTANT"))
        );

        let coro_ok = QueryPlan::new(
            "SELECT * FROM (SELECT stem FROM documents GROUP BY stem) x",
            rows(&[
                "CO-ROUTINE x",
                "SEARCH documents USING INDEX documents_stem (stem=?)",
                "SCAN x",
            ]),
        );
        coro_ok.assert_no_full_scan();
        let coro_scan = QueryPlan::new(
            "SELECT * FROM (SELECT stem FROM documents GROUP BY stem) x",
            rows(&[
                "CO-ROUTINE x",
                "SCAN documents USING COVERING INDEX documents_stem",
                "SCAN x",
            ]),
        );
        assert_eq!(coro_scan.unbounded_steps().len(), 1);
    }

    #[test]
    fn search_access_kinds_including_primary_key_and_automatic_indexes() {
        let idx = PlanRow::new(3, 0, "SEARCH links USING INDEX links_target (target=?)");
        assert_eq!(idx.searches(), Some("links"));
        assert_eq!(idx.index(), Some("links_target"));
        assert_eq!(idx.constraint(), Some("(target=?)"));
        assert!(!idx.uses_automatic_index());

        let rowid = PlanRow::new(3, 0, "SEARCH documents USING INTEGER PRIMARY KEY (rowid=?)");
        assert_eq!(rowid.access(), Some(Access::RowId));
        assert_eq!(rowid.index(), None);

        let pk = PlanRow::new(3, 0, "SEARCH finding_classes USING PRIMARY KEY (finding=?)");
        assert_eq!(pk.access(), Some(Access::PrimaryKey));
        assert_eq!(pk.constraint(), Some("(finding=?)"));
        assert_eq!(PlanRow::new(3, 0, "SCAN finding_classes").access(), None);

        for detail in [
            "SEARCH b USING AUTOMATIC COVERING INDEX (x=?)",
            "SEARCH b USING AUTOMATIC PARTIAL COVERING INDEX (x=?)",
        ] {
            let auto = PlanRow::new(3, 0, detail);
            assert_eq!(auto.searches(), Some("b"));
            assert_eq!(auto.access(), Some(Access::AutomaticIndex));
            assert_eq!(auto.index(), None);
            assert_eq!(auto.constraint(), Some("(x=?)"));
            assert!(auto.uses_automatic_index());
        }
    }

    #[test]
    fn indexed_plan_and_access_bars_match_per_table() {
        let indexed = plan(&[
            "SEARCH documents USING INDEX documents_stem (stem=?)",
            "SEARCH links USING INDEX links_source (source=?)",
        ]);
        assert_eq!(indexed.sql(), "SELECT path FROM documents WHERE stem = ?");
        indexed.assert_no_full_scan();
        indexed.assert_no_table_scan();
        indexed.assert_no_full_scan_of("documents");
        indexed.assert_searches("documents");
        indexed.assert_searches_through("documents", Access::Index("documents_stem"));
        indexed.assert_no_temp_btree();

        // A table searched two ways answers for each access and no other.
        let multi = QueryPlan::new(
            "DELETE FROM findings WHERE id IN (SELECT finding FROM finding_classes WHERE class_key >= ?1)",
            rows(&[
                "SEARCH findings USING INTEGER PRIMARY KEY (rowid=?)",
                "LIST SUBQUERY 1",
                "SEARCH finding_classes USING COVERING INDEX finding_classes_class_key (class_key>?)",
                "SEARCH finding_classes USING PRIMARY KEY (finding=?)",
            ]),
        );
        multi.assert_searches_through(
            "finding_classes",
            Access::Index("finding_classes_class_key"),
        );
        multi.assert_searches_through("finding_classes", Access::PrimaryKey);
        multi.assert_searches_through("findings", Access::RowId);
        assert!(
            std::panic::catch_unwind({
                let p = multi.clone();
                move || p.assert_searches_through("finding_classes", Access::AutomaticIndex)
            })
            .is_err()
        );
        // An index on another table's row does not satisfy findings.
        assert!(
            std::panic::catch_unwind(move || {
                multi
                    .assert_searches_through("findings", Access::Index("finding_classes_class_key"))
            })
            .expect_err("wrong table's index")
            .downcast_ref::<String>()
            .unwrap()
            .contains(
                "no step searching `findings` reads it through index `finding_classes_class_key`"
            )
        );
    }

    #[test]
    fn primary_key_and_named_index_bars_refuse_each_other_and_scans() {
        let by_key = plan(&["SEARCH finding_classes USING PRIMARY KEY (finding=?)"]);
        by_key.assert_searches_through("finding_classes", Access::PrimaryKey);
        assert!(
            std::panic::catch_unwind(move || {
                by_key.assert_searches_through("finding_classes", Access::Index("other"))
            })
            .expect_err("pk is not index")
            .downcast_ref::<String>()
            .unwrap()
            .contains("reads it through index `other`")
        );

        let scanned = QueryPlan::new(
            "SELECT d.path FROM documents d JOIN links l ON l.target = d.stem",
            rows(&["SCAN d", "SEARCH l USING INDEX links_target (target=?)"]),
        );
        assert!(
            std::panic::catch_unwind(move || {
                scanned.assert_searches_through("documents", Access::Index("links_target"))
            })
            .expect_err("scanned table fails access bar")
            .downcast_ref::<String>()
            .unwrap()
            .contains("does not search `documents`")
        );
    }

    #[test]
    fn constraint_bar_separates_equality_range_row_value_and_other_tables() {
        let equality = plan(&["SEARCH documents USING INDEX documents_stem (stem=?)"]);
        equality.assert_search_constraint("documents", "(stem=?)");

        let range = plan(&["SEARCH documents USING INDEX documents_stem (stem>?)"]);
        assert!(
            std::panic::catch_unwind(
                move || range.assert_search_constraint("documents", "(stem=?)")
            )
            .expect_err("range is not equality")
            .downcast_ref::<String>()
            .unwrap()
            .contains("does not carry the constraint")
        );

        let keyset =
            plan(&["SEARCH f USING COVERING INDEX fields_least (key=? AND (raw,path)>(?,?))"]);
        assert_eq!(
            keyset.rows()[0].constraint(),
            Some("(key=? AND (raw,path)>(?,?))")
        );
        keyset.assert_search_constraint("f", "(key=? AND (raw,path)>(?,?))");

        let other_table = plan(&[
            "SEARCH documents USING INDEX documents_path (path>?)",
            "SEARCH links USING INDEX links_source (path=?)",
        ]);
        assert!(
            std::panic::catch_unwind(move || {
                other_table.assert_search_constraint("documents", "(path=?)")
            })
            .expect_err("another table's constraint")
            .downcast_ref::<String>()
            .unwrap()
            .contains("does not carry the constraint `(path=?)`")
        );

        assert!(
            std::panic::catch_unwind(|| {
                plan(&["SCAN documents"]).assert_search_constraint("documents", "(path=?)")
            })
            .expect_err("scan fails constraint bar")
            .downcast_ref::<String>()
            .unwrap()
            .contains("does not search `documents`")
        );
    }

    #[test]
    #[should_panic(expected = "builds a temporary B-tree")]
    fn a_sort_into_a_temporary_btree_fails_its_bar() {
        plan(&[
            "SEARCH documents USING INDEX documents_stem (stem=?)",
            "USE TEMP B-TREE FOR ORDER BY",
        ])
        .assert_no_temp_btree();
    }
}
