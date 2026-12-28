#![deny(unsafe_code)]
//! The mechanics of running a SQLite database, and nothing about what one
//! holds.
//!
//! **No other crate opens a SQLite connection.** This is the substrate seam:
//! connection ownership and the pragmas a schema is designed to be read under,
//! the pinned-scalar `meta` pattern, the DDL fingerprint and the schema digest
//! that answer whether a database is still the shape a build wrote, the store
//! epoch a database carries from creation to discard, the two transaction
//! spellings — immediate for changesets, deferred for read snapshots —
//! damage typing at the driver seam, the
//! `EXPLAIN` plan handout, and the database file's own lifecycle.
//!
//! # A client owns the meaning; this crate owns the machinery
//!
//! A statement list arrives from the crate that owns what the statements mean,
//! and comes back out as a fingerprint. Nothing here reads a document, a vault,
//! a wire type or a lane.
//!
//! **The mechanics verdict is taken here, and the client's own is not.**
//! Whether a database is one this build wrote — it holds a `meta` table, the
//! pinned version, the DDL fingerprint, the schema digest and an epoch agree —
//! is a fact about the machinery every client shares, so [`open`] reads it once
//! and types the disagreement as a [`RebuildReason`]. What a client's *own*
//! pinned keys mean is not knowable here: the client takes that verdict through
//! [`Client::adopt`], and answers keep, rebuild or refuse.
//!
//! # Where to start
//!
//! - [`connect`] — the durable writable open, and [`Database`], the
//!   handle that binds an open connection to its file and its epoch;
//!   [`connect_read_only`] is the same act in the shape a snapshot reader is
//!   opened in, where the connection can only read, and [`open_read_only`] is
//!   that open and its adoption together, reporting what they ran against the
//!   database for a caller that holds a lock across them.
//! - [`TemporaryDatabase`] — bounded disposable result storage, removed by
//!   SQLite on close, without the ceremony or epoch of a durable domain.
//! - [`open`] — the ceremony every durable database runs: connect, judge, and create,
//!   adopt or rebuild; with [`Schema`], what a client hands it, and [`Client`],
//!   the three hooks it calls back into.
//! - [`inspect_at_rest`] — what [`open`] would do with a database, judged
//!   over a connection that only reads and can neither create nor delete a
//!   file, for a check that must change nothing.
//! - [`open_durable`] and [`create_durable`] — the open for a database
//!   nothing can rebuild: it creates, keeps, migrates or refuses, and never
//!   removes one. [`inspect_durable_at_rest`] is its judgment over files it
//!   does not change, [`read_durable_at_rest`] reads rows so, and
//!   [`check_durable`] reads the whole database so.
//! - [`mark_purged`] and [`finish_purge`] — the one way such a database is
//!   ever deleted, in two steps that a stopped process can be finished from.
//! - [`meta`] — the pinned scalars an open reads before it trusts anything
//!   else, the mechanics keys among them, and the read and write of one.
//! - [`digest`] and [`schema_digest`] — which statement list produced this
//!   database, and whether it still holds what that list created.
//! - [`Database::immediate_transaction`] — the transaction discipline every
//!   changeset runs in, and [`Database::deferred_transaction`], the read
//!   snapshot a multi-statement read answers from;
//!   [`Database::open_snapshot`] is that same read snapshot for a read that
//!   outlives the stack frame that opened it.
//! - [`sql`] and [`is_damaged`] — the one judgment made about a driver error:
//!   damaged state, which authorizes a rebuild, or a broken environment, which
//!   does not.
//! - [`Database::emitted_plan`] — the plan SQLite reported for a statement a
//!   client emitted and the columns it reads, as plain data a bar can be
//!   asserted against.
//! - [`prepare_parent`], [`remove_database`] — the parts of a database file's
//!   lifecycle the driver does not cover.
//!
//! # The driver is re-exported rather than declared twice
//!
//! A client composes SQL, so it names driver types. It reaches them through
//! [`rusqlite`] here rather than declaring the dependency for itself, which is
//! what makes "one crate knows SQL" a fact about the manifests and not only
//! about the code.

pub use rusqlite;

mod at_rest_vfs;
mod ceremony;
mod database;
mod durable;
mod error;
#[cfg(feature = "induced-failure")]
pub mod faults;
mod identity_page;
mod log_look;
pub mod meta;
mod plan;
#[cfg(feature = "induced-failure")]
pub mod profiling;
mod purge;
mod schema;
mod temporary;

pub use ceremony::initialize_disposable;
pub use ceremony::{
    Adoption, AtRest, Client, OpenOutcome, Operations, RebuildReason, Schema, inspect_at_rest,
    open, rebuild,
};
pub use database::{
    Attempt, Database, ReadOnlyOpen, connect, connect_read_only, mint_an_epoch, open_read_only,
    open_read_only_to_copy, open_read_only_to_verify, open_read_only_until, prepare_parent,
    remove_database, statements_begun_on_this_thread, wal_bytes,
};
pub use durable::{
    Absence, DurableCheck, DurableDatabase, DurableRefusal, DurableSchema, DurableStanding,
    DurableStep, EnvironmentCause, ForeignFile, Formats, LastingCause, check_durable,
    create_durable, forget_refusal, inspect_durable_at_rest, inspect_durable_unused,
    inspect_past_the_refusal, log_is_missing, log_lacks_entries, mint_an_identity, open_durable,
    open_durable_beside, open_past_the_refusal, read_durable_at_rest, read_durable_unused,
    read_each_file, remember_refusal, remembered_refusal, replace_refusal, stamp_of_the_files,
};
pub use error::{DbError, damage_or_fail, is_damaged, sql, sql_at_statement};
pub use plan::{ColumnRead, EmittedPlan, PlanStep};
pub use purge::{
    LeftFile, directories_known, files_left, finish_purge, is_purged, mark_purged, purges_left,
};
pub use schema::{digest, schema_digest};
pub use temporary::{
    TemporaryCleanupReceipt, TemporaryCleanupStatus, TemporaryDatabase, TemporaryFile,
    TemporaryReadError, TemporarySetup, sweep_temporary_directory, temporary_store_parents,
};

#[cfg(feature = "induced-failure")]
pub use temporary::RetirementCheck;
