//! The statement the search builder emits, named, the one composer that spells
//! it with its parameters, and the reading of a plain-text query as the
//! full-text expression it binds.
//!
//! **One function writes the statement's text and binds its parameters.**
//! [`compose_lexical_page`] numbers each parameter as it writes the placeholder
//! for it, through the binder every read builder's composer numbers with, and
//! spells a conjunction's filters through the filter fragments every read
//! builder shares, so a part narrows a search exactly as it narrows a find.

use norn_db::rusqlite::types::Value;

use crate::error::StoreError;
use crate::find::path_list;
use crate::read::{Binder, Filter};

use super::words::holds_word;

/// Every statement shape the search builder runs, named.
///
/// The same discipline as [`crate::FindStatement`]: [`SearchStatement::all`]
/// holds each shape once, [`SearchStatement::slot`] is exhaustive over the
/// enum, and [`SEARCH_STATEMENTS`] is the count a census is checked against. A
/// search compiles its conjunction through the compilation every read builder
/// shares and hydrates a hit's document row through the hydration a find's
/// rows are read through, so the probes and the hydration it runs are
/// [`crate::FindStatement`]s and are named there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchStatement {
    /// A page of the lexical rung's hits: the documents whose body the
    /// full-text index matches every term of the query, each scored by BM25,
    /// in score order from the page's position.
    ///
    /// **The full-text index drives it**: `documents_fts` is read through its
    /// `MATCH` selection, which hands back each matching document's row id;
    /// each match is tested against the conjunction's filters, and each one
    /// they keep is scored and reaches its document by that row id. **Ranking
    /// costs the matched set**: every match the filters keep is scored, and
    /// the ones past the page's position and at or above the floor are sorted
    /// before the page's first hit is known — one temporary B-tree per page,
    /// whether the page is a first page or a continuation. A filter narrows
    /// what is scored and sorted, and never the matches the index hands back.
    LexicalPage,
    /// Which of a set of paths the snapshot holds as documents, each with its
    /// row id: the paths drive it — `CROSS JOIN` keeps their list the outer
    /// loop — and each reaches its document by one seek of `documents_path`,
    /// so it costs the paths it is handed and never the vault.
    HeldPaths,
    /// How many rows each change feed holds past a generation, counted to a
    /// bound: one range of `documents_change_feed` and one of
    /// `tombstones_change_feed` past each feed's generation, each stopped at
    /// the bound, so it costs at most twice the bound whatever the feeds hold.
    FeedRowsAfter,
}

/// How many statement shapes [`SearchStatement::all`] holds.
pub const SEARCH_STATEMENTS: usize = 3;

impl SearchStatement {
    /// Every statement shape, in slot order.
    pub fn all() -> [Self; SEARCH_STATEMENTS] {
        [Self::LexicalPage, Self::HeldPaths, Self::FeedRowsAfter]
    }

    /// Where this statement stands in [`Self::all`]. Exhaustive, so a shape
    /// added to the enum has to take a slot.
    pub fn slot(self) -> usize {
        let slot = match self {
            Self::LexicalPage => 0,
            Self::HeldPaths => 1,
            Self::FeedRowsAfter => 2,
        };
        assert!(
            slot < SEARCH_STATEMENTS,
            "slot {slot} is outside the enumeration: grow `all` and `SEARCH_STATEMENTS` with the \
             statement that took it"
        );
        slot
    }
}

/// The full-text expression a plain-text query reads as, or `None` where it
/// holds no word.
///
/// **Any string is a query, and none of its characters is syntax.** A term is
/// a run of characters between whitespace — every character Unicode reads as
/// whitespace — or NUL. A term holding no word, as [`holds_word`] reads words,
/// is dropped here; each other term is quoted — an embedded `"` doubled — so
/// FTS5 reads it as a string whatever it holds, and the terms are joined by
/// spaces, which FTS5 reads as a conjunction: a document matches where its
/// body holds every term. Inside a string, FTS5's tokenizer reads the term as
/// it reads a body, so a term holding several words — `foo-bar`, `body:foo` —
/// matches those words adjacent and in order. NUL separates terms because FTS5
/// reads a string up to its first NUL and would find it unterminated.
///
/// A query none of whose terms holds a word is `None`: FTS5 refuses an empty
/// expression, and a query naming no word matches nothing.
pub(crate) fn lexical_expression(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split(|character: char| character.is_whitespace() || character == '\0')
        .filter(|term| holds_word(term))
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// Where a lexical page resumes: the score and the path of the hit it stopped
/// after.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HitPosition<'a> {
    pub(crate) score: f64,
    pub(crate) path: &'a str,
}

/// What one lexical page reads: the full-text expression, where it resumes,
/// the least score a hit may carry, the filters it narrows by, and how many
/// hits.
#[derive(Clone, Copy)]
pub(crate) struct LexicalPage<'a> {
    pub(crate) expression: &'a str,
    pub(crate) after: Option<HitPosition<'a>>,
    pub(crate) floor: Option<f64>,
    pub(crate) filters: &'a [Filter],
    pub(crate) rows: usize,
}

/// [`SearchStatement::LexicalPage`] and its parameters, in the numbering the
/// text states.
///
/// It selects each hit's document id, its path and its score, `-bm25()` over
/// the match: FTS5's BM25 is lower for the more relevant match, and a score is
/// higher for it. The hits are ordered by score descending, then by path in
/// byte order, which makes the order total. The index is read as `ft`; FTS5
/// names the column a `MATCH` and `bm25()` take after its table, so both name
/// it `ft.documents_fts`, and the alias keeps the page's read of the index
/// apart from a `matches` filter's read of the same table in a plan.
///
/// **Where the page resumes is a bound on `(score, path)`**, compared against
/// the score the statement computes for each match — the same computation over
/// the same index, so the score a cursor carries compares equal to the score
/// its hit is computed at on the snapshot that minted it. Unused cursor and
/// floor clauses are omitted so SQLite evaluates `-bm25()` once per match on
/// unfloored first pages instead of re-evaluating the alias for dummy infinity
/// comparisons.
///
/// **The full-text index is the outer loop, and a filter tests its matches
/// before they are scored.** `CROSS JOIN` keeps the index before `documents`,
/// and indexed filters test the match's row id — which is its document's —
/// behind a unary `+`, which SQLite reads as the same value and never hands
/// the index as a constraint: a row-id constraint would have the index answer
/// the query once per document the filter kept. Excluded paths and prefixless
/// path globs test `d.path` directly via [`Filter::test_on_document`] instead
/// of scanning all documents in a subquery, and a suffix or a substring tests
/// the match's own values instead of every value of its key. The filters stand before the
/// score's terms, which read the index alone, so SQLite tests a match against
/// them first, and a match a filter rejects is not scored.
pub(crate) fn compose_lexical_page(page: &LexicalPage<'_>) -> (String, Vec<Value>) {
    let mut binder = Binder::default();
    let expression = binder.bind(Value::Text(page.expression.to_string()));
    let filters: String = page
        .filters
        .iter()
        .map(|filter| {
            let fragment = match filter {
                Filter::ExcludedPath(_) => filter.test_on_document("d", &mut binder),
                Filter::Path(part) if !part.has_literal_prefix() => {
                    filter.test_on_document("d", &mut binder)
                }
                _ if filter.shape().is_found_by_a_pass() => {
                    filter.test_on_document("d", &mut binder)
                }
                _ => filter.spell("+ft.rowid", &mut binder),
            };
            format!("\n               AND {fragment}")
        })
        .collect();
    let mut bounds = String::new();
    if let Some(at) = page.after {
        let after_score = binder.bind(Value::Real(at.score));
        let after_path = binder.bind(Value::Text(at.path.to_string()));
        bounds.push_str(&format!(
            "\n               AND (score < {after_score} OR (score = {after_score} AND d.path > {after_path}))"
        ));
    }
    if let Some(min) = page.floor {
        let floor = binder.bind(Value::Real(min));
        bounds.push_str(&format!("\n               AND score >= {floor}"));
    }
    let limit = binder.bind(Value::Integer(
        i64::try_from(page.rows).expect("a page's hit count fits i64"),
    ));
    (
        format!(
            "SELECT d.id, d.path, -bm25(ft.documents_fts) AS score
             FROM documents_fts AS ft CROSS JOIN documents AS d ON d.id = ft.rowid
             WHERE ft.documents_fts MATCH {expression}{filters}{bounds}
             ORDER BY score DESC, d.path
             LIMIT {limit}"
        ),
        binder.into_values(),
    )
}

/// [`SearchStatement::HeldPaths`]: each of `paths` the snapshot holds as a
/// document, as its row id and its path.
pub(crate) fn compose_held_paths(paths: &[&str]) -> Result<(String, Vec<Value>), StoreError> {
    Ok((
        "SELECT d.id, d.path FROM json_each(?1) AS j
             CROSS JOIN documents AS d ON d.path = j.value"
            .to_string(),
        vec![path_list(paths)?],
    ))
}

/// [`SearchStatement::FeedRowsAfter`]: how many document rows stand at a
/// generation past `documents_after`, and how many deaths at one past
/// `tombstones_after`, each counted to at most `bound`.
pub(crate) fn compose_feed_rows_after(
    documents_after: i64,
    tombstones_after: i64,
    bound: u64,
) -> (String, Vec<Value>) {
    (
        "SELECT
               (SELECT COUNT(*) FROM (SELECT 1 FROM documents AS d
                    WHERE d.generation > ?1 LIMIT ?3)),
               (SELECT COUNT(*) FROM (SELECT 1 FROM tombstones AS t
                    WHERE t.generation > ?2 LIMIT ?3))"
            .to_string(),
        vec![
            Value::Integer(documents_after),
            Value::Integer(tombstones_after),
            Value::Integer(i64::try_from(bound).unwrap_or(i64::MAX)),
        ],
    )
}
