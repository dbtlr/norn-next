//! The store's own pinned scalars, and what the `meta` table they sit in
//! holds besides.
//!
//! The table is a key/value one and its shape is `norn-db`'s, because it is
//! the one table whose shape may never change: the store schema fingerprint is
//! read out of it in order to decide whether the rest of the database is the
//! shape this build writes, so a reader of `meta` cannot rely on any other
//! table's columns being what it expects. Adding a pinned scalar is a new key
//! rather than a new column.
//!
//! `value` is declared `BLOB`, which in SQLite means the column has no
//! affinity and every value keeps the type it was written with: the
//! fingerprint reads back as text, a generation as an integer, and the pinned
//! vault schema as the bytes it was read from.
//!
//! # What lives here, and what lives under the seam
//!
//! **The mechanics keys are `norn-db`'s** — the pinned store schema version,
//! the DDL fingerprint, the schema digest taken at create, the write
//! generation and the store epoch. Every database derived over the substrate
//! records them, so one spelling of each belongs to the crate every such
//! database is opened through. This module names the keys that are the store's
//! own: `vault_schema_bytes`, `vault_schema_fingerprint` and
//! `vault_schema_generation` — the pinned vault-schema projection —
//! `store_mode`, which is a fact about this crate's own two ways of opening
//! rather than about running a database, `path_order`, the case behaviour
//! every row was derived under, `derivation_version`, the derivation every
//! row was written by, `under_construction`, the mark a store carries from
//! the transaction that creates it until the build that fills it ends, and
//! `death_floor`, the highest generation of any death the death prune has
//! removed.
//!
//! # The vault-schema projection is derived state
//!
//! The vault schema is a file, and **the file is its sole authority**. What
//! sits here is a projection of the bytes that were pinned at attach, kept so
//! that a derivation can record which schema it ran under and so that a
//! reader can tell that the schema moved without going back to the
//! filesystem. Nothing resolves a schema question by reading this: it answers
//! *which schema was this derived state derived under*, never *what does the
//! schema say*.

/// The pinned vault schema's bytes, exactly as they were read.
pub(crate) const VAULT_SCHEMA_BYTES: &str = "vault_schema_bytes";

/// The fingerprint of the pinned vault schema, which is the invalidation key
/// the schema-dependent tables carry.
pub(crate) const VAULT_SCHEMA_FINGERPRINT: &str = "vault_schema_fingerprint";

/// The write generation the vault schema was pinned at.
pub(crate) const VAULT_SCHEMA_GENERATION: &str = "vault_schema_generation";

/// The pin generation of an in-DB schema reload whose derivation transaction
/// has not yet committed. Present only between `pin_vault_schema_for_reload`
/// and the atomic commit of `apply_schema_reload`, then deleted so a finished
/// store carries no extra `meta` keys.
pub(crate) const VAULT_SCHEMA_RELOAD_PENDING: &str = "vault_schema_reload_pending";

/// Whether this store's file outlives the store — durable or throwaway.
///
/// The values and what a disagreement between the recorded one and the one an
/// open asks for means are [`crate::StoreMode`]'s and [`crate::Store`]'s: the
/// substrate opens a file and never decides whether that file survives the
/// handle.
pub(crate) const STORE_MODE: &str = "store_mode";

/// The case behaviour the vault root was proven to have when this store's rows
/// were derived, spelled by [`crate::StoredPathOrder::as_str`].
///
/// It is a rebuild input beside the store fingerprint: document identity —
/// which spellings are one row — and the key space a finding's classes are
/// filed in both follow it, so an open under another order rebuilds from zero
/// rather than serving rows that root could not have produced.
/// [`crate::Store`] records it at create and judges it at every other open; a
/// store that records none is rebuilt as one that records another.
pub(crate) const PATH_ORDER: &str = "path_order";

/// The derivation this store's rows were written by, spelled as its decimal
/// digits.
///
/// It is a rebuild input beside the store fingerprint and the path order: what
/// derivation writes for unchanged input can move between builds while the DDL
/// does not, and an increment derives a file again only when its bytes move, so
/// rows an earlier derivation wrote would stand until each file was edited.
/// [`crate::Store`] records it at create and judges it at every other open; a
/// store that records none, or a value no build writes, is rebuilt as one that
/// records another.
pub(crate) const DERIVATION_VERSION: &str = "derivation_version";

/// The mark of a from-zero build that has not ended.
///
/// It is a rebuild input beside the path order and the derivation version
/// ([ADR 0026](../../../../docs/decisions/0026-a-derived-store-records-the-derivation-that-wrote-it.md),
/// ADR 0052): [`crate::Store`] writes it in the transaction that creates the
/// database and deletes it when the build that fills the store ends, and an open
/// that finds the key set, whatever it holds, rebuilds from zero. A store that
/// carries none is a finished one, so a build that was interrupted is never
/// resumed over what it left.
pub(crate) const UNDER_CONSTRUCTION: &str = "under_construction";

/// The death floor: the highest generation of any death the death prune has
/// removed ([ADR 0052]).
///
/// **Absent until the first death prune removes a death, and it only rises.**
/// A death-prune unit writes the higher of the recorded floor and the highest
/// generation it removed, in the transaction that deletes, so every snapshot
/// reads a floor that agrees with the deaths it holds. A store created from
/// zero carries a new epoch and no floor. A death-feed consumer whose
/// read-through generation stands below it reconciles against current state
/// instead of seeking forward, because deaths it never read may be gone; it is
/// read beside the epoch and the write generation into every
/// [`crate::StoreReading`], and into each page of a [`crate::FeedRead`].
///
/// [ADR 0052]: https://github.com/dbtlr/norn/blob/main/docs/decisions/0052-a-death-is-kept-only-while-lane-2-or-a-broken-link-needs-it.md
pub(crate) const DEATH_FLOOR: &str = "death_floor";
