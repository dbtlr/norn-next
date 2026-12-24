//! `documents` — one row per **live** vault document.
//!
//! A deleted document has no row here. Its death is recorded in `tombstones`
//! instead, so every query over this table reads the vault as it stands and no
//! predicate has to remember to exclude the dead.
//!
//! A re-derivation **updates** the row in place and keeps its `id`, so
//! deleting a row keeps exactly one meaning — the document died. A
//! delete-and-reinsert would read as a death and an arrival at the schema
//! seam, firing the cascade over fact rows the changeset replaces explicitly.
//! Identity is a rowid with a unique `path` rather than the path itself: the
//! path is the document's name, and a name is not an identity.
//!
//! # Path spelling and comparison keys
//!
//! `path` preserves the vault spelling and is unique under `BINARY`. Empty
//! paths are refused both here and by [`crate::DocumentPath`], so `''` is
//! below every path a page can seek. `suffix_key` is the segment-reversed
//! Markdown stem and ancestors; `path_key` is the complete path's comparison
//! key. [`crate::DocumentPath`] computes all three together. Resolution uses
//! [`crate::comparison_key`] on every root and seeks `documents_suffix_key`
//! or `documents_path_key`; the original spelling never wins a tie.
//!
//! The stem and depth are recomputed from the path rather than stored as
//! duplicate columns.
//!
//! # The admitting count is shaped by the declaration
//!
//! `admitting_segments` is the fewest target segments admitting this path
//! under the ambiguity-ignore set ([`crate::AmbiguityIgnore`]). Patterns and
//! paths compare under the resolution key. The changeset derives this count
//! under its pinned declaration; a changed declaration is followed by a heal.
//! `documents_admitted_suffix_key` leads with that count, then the suffix
//! key and path, so a bounded head seeks admitted candidates in ladder order
//! without stepping through an ignored subtree.
//!
//! # The exemption is shaped by the declaration too
//!
//! `validation_exempt` is 1 where the declaration exempts the path from
//! validation ([`crate::ContentModel::exempts`]), under the root's glob
//! fold, and 0 elsewhere. The changeset writes it under its pinned
//! declaration and an in-database reload rewrites it where the exemption
//! moved, so link health reads it off the holding row beside each link and
//! files no finding about a link an exempt document holds, and a target type
//! reads it off the row of the note a link reaches and files none about an
//! exempt one's type. It defaults to 0, which is a declaration exempting
//! nothing.
//!
//! # The directory is derived from the path, and indexed for the folder inventory
//!
//! `directory` is the vault-relative folder a document stands directly in,
//! without a trailing slash, and `.` for a document at the vault root. It is a
//! generated column of `path`, so no writer states it and it cannot disagree
//! with the path it is read from: a document moved to another folder is the
//! same upsert as any path change. The expression keeps everything before the
//! last `/`: `rtrim(path, replace(path, '/', ''))` strips the trailing
//! characters that are not a slash, which leaves the folder and its slash.
//!
//! `documents_directory` makes the folders a vault holds one seek each. A
//! `describe` folder page asks for the least directory after the last one it
//! reached, so its cost follows the folders it returns and not the documents
//! that stand in them. The index is the folder inventory's alone: it holds
//! documents, so a folder with only vault files, only descendants' notes or
//! nothing has no entry, and a document taken out of the vault, by exclusion
//! or a delete, takes its entry with it.
//!
//! # Two indexes over one column: the root's order and the answer's
//!
//! `documents_path` is unique and compares bytes, which is what the store's
//! default collation gives it. `documents_path_nocase` declares
//! `path COLLATE NOCASE, path`: ASCII case folded, ties broken bytewise.
//! SQLite's `NOCASE` maps `A`-`Z` to `a`-`z` and leaves every other byte
//! alone, which is the filesystem seam's fold exactly — including its refusal
//! to invent a Unicode policy over path bytes that need not be UTF-8. Nothing
//! here folds a value on its own account, and the column holds the one
//! spelling it was given.
//!
//! **A find's answer reads `documents_path_nocase` on every root.** It holds
//! the order every read answers paths in, the answer order: a find's path page
//! and a field sort's missing section seek it in page order, so a page seeks
//! into that order rather than sorting for it, which would read everything the
//! scope holds before returning its first row.
//!
//! **Where the root folds ASCII case, it is also the root's own order**, term
//! for term, which a heal and a path part read. The heal's ordered document
//! page merges a bounded page of rows against a walk that yields files in the
//! vault's own order, so the two sides need one total order: a folding root's
//! page seeks this index, and a root that tells spellings apart pages
//! `documents_path` bytewise. A path part of a find or a count, and a
//! bare-directory probe, seek the glob's literal prefix under `NOCASE` here
//! where the root folds, so a glob reaches every spelling of that prefix the
//! vault treats as one name, and `documents_path` where it does not. A
//! validate's path part judges a finding's path, and seeks the findings' folded
//! indexes ([`crate::ddl::findings`]). The index is declared for every store:
//! the schema is one statement list, the root's fold is a per-read parameter,
//! and DDL conditional on a vault the store has not been shown is a shape no
//! fingerprint could state.
//!
//! The bytewise tie-break is load-bearing rather than decorative. `documents_path`
//! is unique under `BINARY`, so `A.md` and `a.md` can both hold rows even on a
//! vault that folds them together. A watcher-driven increment re-spells the row
//! under a dirty root reported at the renamed path itself, so the pair stands
//! where nothing reported the rename that way: a tree renamed while nothing was
//! attached, and a coverage loss that widened to a rescan. The heal reaches
//! both by paging over exactly this order.
//!
//! # The rest of the row
//!
//! A broken document holds its names alone. Its content hash, body, body hash,
//! byte length, body offset and frontmatter are NULL, with zero diagnostics.
//! The body, body hash, byte length and body offset are present or absent
//! together; a content hash cannot stand beside an absent body. An empty
//! readable body is the empty string, so it stays distinct from unread bytes.
//!
//! - `content_hash` — the hash the filesystem seam computed over the bytes it
//!   read. **Only a content hash concludes "unchanged"**, so this is what a
//!   full tree heal compares against, and it is the same value a
//!   compare-and-swap confirmation rides on when a plan is applied.
//! - `byte_length` — the size of the document that hash was taken over.
//! - `body` — the document's body, frontmatter block excluded. It is here
//!   because the full-text pillar is an external-content FTS5 index over this
//!   column; see [`crate::ddl::fts`] for what that buys and what it costs.
//! - `body_hash` — the hash of `body`, in the value class `content_hash` holds.
//! - `body_offset` — where `body` begins inside the document. **Every span
//!   this schema stores is a position in the whole file**, frontmatter
//!   included, while `body` holds the body alone; this column is the offset
//!   between the two, and taking it away from a span's byte offset gives the
//!   position in `body`.
//! - `frontmatter` — the canonical JSON projection of the frontmatter block.
//!   `NULL` means **no projection exists**: either the document carries no
//!   frontmatter block, or it carries one that did not parse. An empty block
//!   projects to `{}`, which is a different value from `NULL`, so a second
//!   presence column would be a redundant answer to a question this one already
//!   settles. See [`crate::json`], and `frontmatter_diagnostic_count` for which
//!   of the two `NULL` means.
//! - `frontmatter_projection_hash` — the hash of `frontmatter`, and `NULL`
//!   exactly where `frontmatter` is. A `CHECK` holds the two together, because
//!   a hash beside no projection describes a projection this row does not carry
//!   and a projection beside no hash is a row the feed cannot triage.
//! - `frontmatter_diagnostic_count` — how many **frontmatter-scoped**
//!   diagnostics the parse raised, which is what discriminates the two things
//!   `frontmatter IS NULL` can mean: zero is "there was no block", and nonzero
//!   is "there was a block and it did not read". A count over every diagnostic
//!   a parse raised could not tell those apart the moment one diagnostic came
//!   from anywhere else, so the column holds the narrower fact. What a
//!   diagnostic *means* is a finding's question, not a parse fact.
//! - `generation` — the write generation this row was last derived at.
//! - `derived_at` — unix seconds, for a person reading a report. It orders
//!   nothing: `generation` does that.
//!
//! `documents_content_hash` lets move-following read live holders of a hash
//! in path order without sorting.
//!
//! # The sub-fingerprints are stamped where the row is derived
//!
//! `content_hash` answers whether the *document* changed, and that is the
//! question a heal asks. A change-feed consumer asks a narrower one: whether the
//! part it derives from changed. A consumer over bodies re-reads a document
//! whose frontmatter alone moved, and a consumer over frontmatter re-reads one
//! whose body alone moved, unless the row states the two separately.
//!
//! So the row carries both, in the same value class as `content_hash`, and the
//! increment stamps them from the values it is already writing — the body it
//! stores, and the canonical JSON projection it has just materialized. That is
//! what lets a feed consumer **triage before it fetches**: it compares hashes it
//! read off the feed and asks for a body only where the hash it holds no longer
//! matches.
//!
//! # The change feed is a query, and this index is what makes it one
//!
//! `documents_change_feed` orders by `generation` and breaks ties on `path`,
//! which is the order a consumer drains current state in, and then carries the
//! three fingerprints. So a page of the feed is a seek into the index and a walk
//! along it: the row itself is never read, nothing sorts, and a drain of the
//! whole table costs one pass over the index rather than one per page of it.
//!
//! The tie-break is load-bearing rather than decorative. One changeset stamps
//! many rows with one generation, so a generation is not a position — a cursor
//! that held one alone would either repeat every row of the changeset it stopped
//! inside or skip the rest of it.
//!
//! **What it costs.** A covering index is a second copy of the columns it
//! covers: three 64-character hashes and the path, per document, beside the
//! table's own. And `generation` leads the key, so an entry does not stay put —
//! every re-derivation moves its row's entry to the end of the index, and a full
//! heal, which re-derives every document, churns the whole index.

pub(crate) fn statements() -> Vec<String> {
    super::fixed(STATEMENTS)
}

const STATEMENTS: &[&str] = &[
    "CREATE TABLE documents (
    id                           INTEGER PRIMARY KEY,
    path                         TEXT    NOT NULL CHECK (path <> ''),
    suffix_key                   TEXT    NOT NULL,
    path_key                     TEXT    NOT NULL,
    admitting_segments           INTEGER NOT NULL CHECK (admitting_segments >= 1),
    validation_exempt            INTEGER NOT NULL DEFAULT 0 CHECK (validation_exempt IN (0, 1)),
    content_hash                 TEXT,
    byte_length                  INTEGER,
    body                         TEXT,
    body_hash                    TEXT,
    body_offset                  INTEGER,
    frontmatter                  TEXT,
    frontmatter_projection_hash  TEXT,
    frontmatter_diagnostic_count INTEGER NOT NULL,
    generation                   INTEGER NOT NULL,
    derived_at                   INTEGER NOT NULL,
    directory                    TEXT    GENERATED ALWAYS AS (
        CASE WHEN instr(path, '/') = 0 THEN '.'
             ELSE substr(path, 1, length(rtrim(path, replace(path, '/', ''))) - 1) END
    ) VIRTUAL,
    CHECK ((body IS NULL) = (body_hash IS NULL)),
    CHECK ((body IS NULL) = (byte_length IS NULL)),
    CHECK ((body IS NULL) = (body_offset IS NULL)),
    CHECK (body IS NOT NULL OR content_hash IS NULL),
    CHECK ((frontmatter IS NULL) = (frontmatter_projection_hash IS NULL))
)",
    "CREATE UNIQUE INDEX documents_path ON documents(path)",
    "CREATE INDEX documents_path_key ON documents(path_key, path)",
    "CREATE INDEX documents_content_hash ON documents(content_hash, path)",
    "CREATE INDEX documents_path_nocase ON documents(path COLLATE NOCASE, path)",
    "CREATE INDEX documents_suffix_key ON documents(suffix_key)",
    "CREATE INDEX documents_admitted_suffix_key
    ON documents(admitting_segments, suffix_key, path)",
    "CREATE INDEX documents_directory ON documents(directory)",
    "CREATE INDEX documents_change_feed ON documents(
    generation, path, content_hash, body_hash, frontmatter_projection_hash
)",
];
