//! The field pillar — one row per key a document's frontmatter carries, and one
//! per value under it.
//!
//! What the rows are, and how they are derived, is [`crate::FieldRows`]'s to
//! state. This area is the table they are written to.
//!
//! # Two lane-1 index projections share the table
//!
//! The presence and value rows:
//!
//! - **Inputs.** The document's canonical frontmatter projection.
//! - **Determinism.** Deterministic: the rows are a function of the frontmatter
//!   value, computed by one pure function.
//! - **Maintenance.** Inside the document's changeset. The rows are written by
//!   the increment that writes the document row, replaced wholesale with the
//!   other fact rows on a re-derivation, and taken by the cascade when the
//!   document dies.
//! - **Invalidation key.** The document's content hash: the rows are written
//!   with the document's changeset and rewritten whenever the document is.
//!
//! The `typed` column, its `least_typed` marker and its `offset_stated` flag:
//!
//! - **Inputs.** The value rows and the schema content model's declared field
//!   types.
//! - **Determinism.** Deterministic: a typed value is a function of the raw
//!   value and its key's declared type.
//! - **Maintenance.** Inside the document's changeset, written by the same
//!   statement as the value it types. `offset_stated` is written beside a
//!   typed key its key's dated order read, and is `NULL` on every other row.
//! - **Invalidation key.** The standing schema pin, held in `meta`: the pin's
//!   own transaction clears every typed value, and the walk that follows
//!   refills them.
//!
//! The `folded` column, what a value row is compared by under a **folding
//! key**, which an equality part compares the key by: the tag the row names
//! under a **tag key** — the tag carrier `tags`, declared or not, or a key
//! declared `tags` — its `#` marker dropped and the tag fold applied, or the
//! link the row is under a key declared `link`, its alias dropped and nothing
//! else (the host hands the store the reading that makes it):
//!
//! - **Inputs.** The value rows, and, for a key other than the carrier, the
//!   schema content model's declared field types.
//! - **Determinism.** Deterministic: the fold is a function of the raw value,
//!   and whether a key folds a function of the key and its declared type.
//! - **Maintenance.** Inside the document's changeset, written by the same
//!   statement as the value it folds.
//! - **Invalidation key.** The carrier's is the document's content hash, as
//!   its raw value's is: the carrier is a tag key under every schema, so its
//!   fold is a parse fact no pin moves. A declared tag or link key's is the standing
//!   schema pin: the pin's own transaction clears every fold but the
//!   carrier's, beside the typed column, and the walk that follows refills
//!   them.
//!
//! # Why clearing the typed column at the pin is safe
//!
//! A pin clears `typed`, `least_typed` and `offset_stated` everywhere, and the
//! heal that follows a schema reload refills them for every document derived
//! before the pin, whether or not its bytes moved. Between the two, a reader could meet a column
//! that is half refilled. None does: a schema reload closes the reader and
//! publishes the vault as warming while the heal runs, and hands a reader back
//! only once the heal has converged — so no read observes the column between the
//! pin and the walk that refills it. A pin of a schema declaring no typed field
//! clears the column and owes no refill, which is the answer an undeclared key
//! has anyway.
//!
//! The rows carry no fingerprint column of their own, unlike `findings`: the
//! typed column's invalidation key is the one pin standing in `meta`, and the
//! pin clears what the previous one derived, so every typed value in the store
//! is derived under it and a per-row key would say the same thing on every row.
//!
//! # Shape
//!
//! `(document, key, ordinal)` is the primary key, and the table is `WITHOUT
//! ROWID`, so a document's rows are one contiguous run of the key's b-tree:
//! the wholesale replacement, the cascade and the stored read each seek it by
//! `document`. Ordinal zero is the presence row, the only one that carries a
//! container and the only one that carries no value; the `CHECK`s hold that
//! split, and hold that a marker stands only on a row with the value it marks.
//!
//! `path` is the document's own path, copied beside its id, so a row can be
//! ordered and compared by the path it stands at without a join to
//! `documents`. The copy cannot go stale: the document upsert conflicts on
//! `path` and never rewrites it, so a path never moves under an id, and a
//! document that moves is a death at one path and a birth at another, whose
//! rows the cascade takes and the birth writes again.
//!
//! # Indexes, each the seek one read makes
//!
//! Every index leads with `key`, because every read of the pillar is about one
//! key, and each is partial, holding only the rows its reads can match. The
//! table is `WITHOUT ROWID`, so each index also carries the primary key: a read
//! that wants the document id reads it off the index.
//!
//! - `document_fields_value_type` holds value rows by `(key, value_type,
//!   document)`: repair advisories seek one key's parsed types in this
//!   order and count each document once per type, without reading frontmatter
//!   or retaining the key's value rows. The type is a parse fact maintained
//!   inside the document's changeset and never cleared by a schema pin. `has`
//!   reads a key's non-null scalars off it, and a key's null count, asked
//!   before a `has` page drives from the presence rows, is one seek of it.
//! - `document_fields_raw` holds the value rows, by `(key, raw, path COLLATE
//!   NOCASE, path)`: an equality, a membership and a `before`/`after` bound on
//!   a key with no typed order are one seek on it, and an equality's or a
//!   membership's documents stand in the answer's path order at each value, so
//!   a page they drive seeks its documents from where it resumes. The dates
//!   written on one day are a few ranges of it on any key, declared or not. The
//!   values starting with a text are one range of it, and a suffix or a substring
//!   reads the key's whole range, since no index holds a value by its end or its
//!   middle.
//! - `document_fields_typed` holds the rows that carry a typed value, by
//!   `(key, typed, path COLLATE NOCASE, path)`: the same parts on a key with a
//!   typed order seek it, and it is the set a pin clears, so the clear reads
//!   that index and never the rest of the table.
//! - `document_fields_least_raw` and `document_fields_least_typed` hold the
//!   marker rows alone, one per document and key, by `(key, value, path
//!   COLLATE NOCASE, path)`: a field sort's valued section pages one of them
//!   from a `(value, path)` position with no sort step, its documents tied at
//!   one value in the answer's path order, and a document
//!   whose field holds a set is read once.
//! - `document_fields_presence` holds the presence rows alone, by `(key,
//!   container, path COLLATE NOCASE, path)`: `has` reads the lists and maps
//!   under a key off it, the keys the vault holds are its distinct leading
//!   column, and whether any document holds a key in a container is one seek
//!   of both — so the containers a key is observed in are read off the index,
//!   never the rows — and the documents holding a key in one container stand
//!   in the answer's path order, so a page `has` drives seeks them from where
//!   it resumes, one container after another, merged.
//! - `document_fields_offset` holds the typed dates alone, by `(key,
//!   offset_stated)`: whether a date key holds a value of either spelling is
//!   one seek of it, which is how a read learns that an order or a comparison
//!   over the key met both.
//! - `document_fields_folded` holds a folding key's value rows alone, by `(key,
//!   folded, path COLLATE NOCASE, path)`: an equality, an inequality and a
//!   membership on a tag key or a link key are one seek of it, its documents
//!   in the answer's path order at each fold, and the folds a pin clears are
//!   read off it. A prefix, a suffix and a substring of a link read it as those
//!   of any other value read the raw index.

use crate::fields::FieldContainer;

pub(crate) fn statements() -> Vec<String> {
    let containers = FieldContainer::ALL
        .iter()
        .map(|container| format!("'{}'", container.as_str()))
        .collect::<Vec<String>>()
        .join(", ");
    vec![
        format!(
            "CREATE TABLE document_fields (
    document    INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    key         TEXT    NOT NULL,
    ordinal     INTEGER NOT NULL CHECK (ordinal >= 0),
    path        TEXT    NOT NULL,
    container   TEXT    CHECK (container IN ({containers})),
    raw         TEXT,
    value_type  TEXT CHECK (value_type IN ('string', 'integer', 'real', 'boolean', 'null', 'map', 'sequence')),
    typed       TEXT,
    least_raw   INTEGER NOT NULL DEFAULT 0 CHECK (least_raw IN (0, 1)),
    least_typed INTEGER NOT NULL DEFAULT 0 CHECK (least_typed IN (0, 1)),
    offset_stated INTEGER CHECK (offset_stated IN (0, 1)),
    folded      TEXT,
    PRIMARY KEY (document, key, ordinal),
    CHECK ((ordinal = 0) = (container IS NOT NULL)),
    CHECK ((ordinal > 0) = (value_type IS NOT NULL)),
    CHECK (ordinal > 0 OR (raw IS NULL AND typed IS NULL AND least_raw = 0 AND least_typed = 0)),
    CHECK (least_raw = 0 OR raw IS NOT NULL),
    CHECK (least_typed = 0 OR typed IS NOT NULL),
    CHECK (offset_stated IS NULL OR typed IS NOT NULL),
    CHECK (folded IS NULL OR raw IS NOT NULL)
) WITHOUT ROWID"
        ),
        "CREATE INDEX document_fields_value_type ON document_fields(key, value_type, document)
    WHERE value_type IS NOT NULL"
            .to_string(),
        "CREATE INDEX document_fields_raw ON document_fields(
    key, raw, path COLLATE NOCASE, path
)
    WHERE raw IS NOT NULL"
            .to_string(),
        "CREATE INDEX document_fields_typed ON document_fields(
    key, typed, path COLLATE NOCASE, path
)
    WHERE typed IS NOT NULL"
            .to_string(),
        "CREATE INDEX document_fields_least_raw ON document_fields(
    key, raw, path COLLATE NOCASE, path
) WHERE least_raw = 1"
            .to_string(),
        "CREATE INDEX document_fields_least_typed ON document_fields(
    key, typed, path COLLATE NOCASE, path
) WHERE least_typed = 1"
            .to_string(),
        "CREATE INDEX document_fields_presence ON document_fields(
    key, container, path COLLATE NOCASE, path
)
    WHERE ordinal = 0"
            .to_string(),
        "CREATE INDEX document_fields_offset ON document_fields(key, offset_stated)
    WHERE offset_stated IS NOT NULL"
            .to_string(),
        "CREATE INDEX document_fields_folded ON document_fields(
    key, folded, path COLLATE NOCASE, path
)
    WHERE folded IS NOT NULL"
            .to_string(),
    ]
}
