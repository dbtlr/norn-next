//! Making a store operation fail without the environment cooperating.
//!
//! Three of this crate's contract claims are about conditions a test cannot
//! arrange: a disk with no room left under an increment, a process that ends
//! between two entries of a changeset, and a store schema whose statement list
//! meets a driver error. All three are real, all three are why the code around
//! them has the shape it has, and none of them is reachable by writing rows
//! into a temporary database.
//!
//! So the seam lives here. [`induced_failure`] is the arming surface a suite
//! calls, and the rest of this file is what the store's own paths read: the
//! thread-local and process-wide arms, the abort points the increment
//! checks, and the condition a store schema's statement list meets. **Three
//! arrangements are met at the driver seam rather than here** — the page cap an
//! open applies, the busy a pinned-scalar read reports, and the record of every
//! statement SQLite begins — so the arms behind them are `norn-db`'s and the
//! surface below forwards to them. The plan of a recorded statement is taken
//! out of band, on the store's own connection, so a suite plans what ran
//! without a statement of its own entering the record.
//!
//! **The seam is deliberately small.** It names *where* a store operation can be
//! made to fail, and *how* — a busy database, a full disk, a corrupt or refusing
//! creation, or the end of the process — and never what the store does next,
//! which is the code under test. One arrangement places a write rather than a
//! failure: a write committed right after a feed page is read, which is the
//! interleaving a lane-2 consumer's read order has to answer for and the one
//! timing cannot place.
//!
//! # The whole file is behind a feature
//!
//! `induced-failure` gates the module declaration in `lib.rs` and forwards to
//! `norn-db`'s feature of the same name, so a shipped build carries none of this
//! and none of the reads into it: the call sites in `store.rs`, `increment.rs`, `feed.rs`
//! and the substrate are gated on the same feature and compile to nothing
//! without it. Nothing above this crate reaches a store's database, so a store's
//! own crate is where the arming surface a suite calls has to live. The
//! substrate beneath it reaches the same database, which is why the two
//! arrangements met there are armed in `norn-db` and re-exposed from here.
//!
//! # Reaching it from outside
//!
//! This crate is its own dev-dependency with the feature on, which is what lets
//! the integration suite in `tests/` reach [`induced_failure`] as an external
//! crate. A host suite reaches it the same way, through its own dev-dependency
//! on this crate with the feature named — which is what a rung whose required
//! outcome is "this process does not survive here" needs, since the arm is read
//! by the process that dies and the assertion is made by the one that spawned
//! it.

use std::path::{Path, PathBuf};

use norn_db::rusqlite::{self, Connection};

use crate::error::{self, StoreError};
use crate::store::Store;

/// The arrangements a suite reaches past the store's own guarantees to make.
///
/// Every function here puts the database, or the connection to it, in a state no
/// store operation produces, and each of them exists because a rung, a refusal or
/// a verification cannot be reached from outside otherwise — nothing above this
/// crate reaches a store's database, so a suite arranges through this surface
/// rather than by writing into the file itself. Three of them are armed at the
/// driver seam below and forwarded from here, which keeps every arrangement a
/// suite makes in one vocabulary. **Nothing in a product path calls any of
/// this.** The module is hidden from the documentation and every name in it says
/// what it does.
///
/// The whole module lives behind the `induced-failure` feature, off by
/// default, so a shipped build carries none of the hooks these arrangements
/// reach: the out-of-band executor here, the busy-injection a pinned-scalar
/// read checks on every call, the tears the increment checks — between two
/// entries, at a changeset's own boundaries, and between two chunks of its
/// link-health re-decision — the page cap an open applies,
/// the damage the store schema's statement list meets, and the write a feed
/// page read checks for.
///
/// **Some of the arrangements are per-thread and the rest are per-process**, and
/// the split is not incidental. A tear armed and met on one thread is the
/// store's own suite arranging its own call. An arrangement a *host* has to
/// meet is armed by a suite thread and fires on a worker thread the host owns,
/// so nothing thread-local would ever be read; those are process-wide, and the
/// process either does not survive them or clears them by name.
#[doc(hidden)]
pub mod induced_failure {
    pub fn fail_next_result_page_as_busy() {
        super::RESULT_PAGE_BUSY.with(|armed| armed.set(true));
    }
    /// Arrange one interleaving after the next retained-result reader is acquired.
    pub fn before_next_result_page(hook: impl FnOnce() + 'static) {
        super::RESULT_PAGE_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }
    /// Arrange one interleaving after claiming a population, before its source SQL.
    pub fn before_next_result_population(hook: impl FnOnce() + 'static) {
        super::RESULT_POPULATION_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }
    /// Arrange one interleaving after a count summary has read its total and
    /// before it reads its first key's groups.
    pub fn before_next_summary_groups(hook: impl FnOnce() + 'static) {
        super::SUMMARY_GROUPS_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }
    use std::sync::atomic::Ordering;

    use norn_db::EmittedPlan;

    use super::{
        CHANGESETS_COMMITTED, DISARMED, Store, StoreError, TEAR_AFTER_COMMIT,
        TEAR_AT_CHUNK_BOUNDARY, error, rusqlite,
    };

    /// The environment variable naming the file fired arms record themselves in.
    ///
    /// A harness that names no file gets no record, so a suite asserting over an
    /// arm's absence has to point this at a live file to be asserting anything.
    pub const ARM_HITS: &str = "NORN_STORE_ARM_HITS";

    /// The seam the changeset tears record themselves under.
    pub const INCREMENT_SEAM: &str = "norn-store/increment";

    /// The seam the store schema's armed condition records itself under.
    ///
    /// Crate-private where [`INCREMENT_SEAM`] is public, because the two arms
    /// are judged by different processes. A changeset tear ends the process it
    /// fires in, so the only evidence a parent has that the arm fired rather
    /// than being deleted is the record — which is why the seam it is written
    /// under is a name another crate's suite reads. A store schema refused at a
    /// statement returns the refusal to its caller in the same process, and the
    /// case that arms it asserts on that error. The record is written for a
    /// reader that has to attribute an arm without a return value, and the
    /// export arrives with the first such reader.
    pub(crate) const CREATE_SEAM: &str = "norn-store/create";

    /// Record a store schema pair this build did not produce.
    ///
    /// The next open reads it, disagrees and rebuilds from zero — which is
    /// precisely the resolution the pair exists to trigger, and the only way to
    /// reach rung 3's fingerprint branch from outside. It is also what a
    /// migration will need once version 1 has frozen as the migratable baseline:
    /// a migration has to record the shape it migrated *to*.
    pub fn record_store_schema_out_of_band(
        store: &mut Store,
        version: i64,
        fingerprint: &str,
    ) -> Result<(), StoreError> {
        let transaction = store
            .database
            .deferred_transaction("opening the store schema transaction")?;
        norn_db::meta::put_meta(&transaction, norn_db::meta::STORE_SCHEMA_VERSION, version)?;
        norn_db::meta::put_meta(&transaction, norn_db::meta::DDL_FINGERPRINT, fingerprint)?;
        transaction
            .commit()
            .map_err(|error| error::sql("recording the store schema", error))
    }

    /// Run SQL against the store's own connection.
    ///
    /// Two kinds of arrangement, and both are the whole reason the fence exists.
    ///
    /// **Damage at rest**: dropping a trigger the full-text index depends on,
    /// editing a body behind that index's back, dropping the unique index that
    /// keeps paths unique, writing a value outside a closed vocabulary. All of it
    /// is state no store operation produces, and all of it is state a verification
    /// or an open has to be able to catch.
    ///
    /// **A condition on the connection**: `PRAGMA query_only`, which is what a
    /// revoked permission or a read-only mount looks like from inside a statement.
    /// That is not damage and the store must not answer it as damage — a verdict
    /// of `Damaged` authorizes discarding the database — so arranging it is how
    /// the distinction gets tested at all. `PRAGMA cache_size` is the other one:
    /// a page cache smaller than an open transaction's dirty pages is what makes
    /// that transaction spill into the write-ahead log, so an atomicity case can
    /// be about the file rather than about one process's memory.
    pub fn execute_out_of_band(store: &mut Store, sql: &str) -> Result<(), StoreError> {
        store
            .connection()
            .execute_batch(sql)
            .map_err(|error| error::sql("running SQL out of band", error))
    }

    /// Run SQL against an audit history's own connection: a later format's
    /// version, or a dropped table, which no history operation writes.
    pub fn execute_in_audit_history(
        history: &mut crate::audit::History,
        sql: &str,
    ) -> Result<(), StoreError> {
        history
            .connection_out_of_band()
            .execute_batch(sql)
            .map_err(|error| error::sql("running SQL out of band", error))
    }

    /// Make an audit history as the build that wrote format 1 left it
    /// (`audit/format_1.rs`).
    pub fn write_an_audit_history_of_format_1(
        path: &std::path::Path,
        id: &norn_wire::HistoryId,
        of: (&norn_wire::VaultName, &norn_wire::VaultRoot),
        limit: Option<norn_wire::AuditMaxAge>,
        started: &[i64],
    ) -> Result<(), norn_db::DurableRefusal> {
        crate::audit::format_1::write(path, id, of, limit, started)
    }

    /// Read WAL autocheckpoint, cache size and synchronous on the writer connection.
    /// Independent read-only connections do not share these connection settings.
    pub fn construction_pragmas(store: &Store) -> Result<[i64; 3], StoreError> {
        let mut values = [0; 3];
        for (value, name) in
            values
                .iter_mut()
                .zip(["wal_autocheckpoint", "cache_size", "synchronous"])
        {
            *value = store
                .connection()
                .pragma_query_value(None, name, |row| row.get(0))
                .map_err(|e| error::sql("reading construction pragmas out of band", e))?;
        }
        Ok(values)
    }

    /// Record a finding through no caller's door: one the store judges and
    /// files itself — a link's health, its note's type, or any other about a
    /// link — which
    /// [`crate::Request::record_finding`] refuses
    /// ([`StoreError::StoreJudged`]).
    ///
    /// The arrangement a reader's suite needs to stand such a finding exactly
    /// where its order is under test — at a chosen ordinal, filed in a chosen
    /// order — without the links a changeset would judge it from. It writes
    /// through the one write every finding is filed by, its bounds and key
    /// spaces checked as a caller's are, in a transaction of its own.
    pub fn record_finding_out_of_band(
        store: &mut Store,
        finding: &crate::FindingFacts,
    ) -> Result<(), StoreError> {
        crate::request::check_finding_bounds(finding)?;
        crate::request::check_finding_classes(finding)?;
        crate::request::check_finding_paths(finding)?;
        let transaction = store
            .database
            .immediate_transaction("opening the finding transaction")?;
        crate::request::write_finding(&transaction, finding)?;
        transaction
            .commit()
            .map_err(|error| error::sql("committing a finding out of band", error))
    }

    /// Make the next read of a pinned `meta` scalar fail as though the database
    /// were held by somebody else.
    ///
    /// A busy database is the shape of an environment failure that an open has to
    /// refuse rather than resolve: rebuilding from zero in response would destroy
    /// a sound database to fix nothing. Nothing else can arrange one
    /// deterministically — the store's timeout turns real contention into a wait.
    /// The arrangement is per-thread and one-shot.
    pub fn fail_next_meta_read_as_busy() {
        norn_db::faults::fail_next_meta_read_as_busy();
    }

    /// Take the busy arm back off the calling thread, consumed or not.
    ///
    /// **This is the arm's own disarm, and it is the one a caller that armed
    /// only this takes.** [`disarm`] resets it too, along with every
    /// process-wide arrangement in this module — a caller that reaches for
    /// that to put back a per-thread one-shot also clears a page cap and an
    /// armed creation it never made, for whatever else in the process is
    /// relying on them. So the pair a case arms with is the pair it puts back
    /// with, and the sweep is for a case that armed the sweep's subjects.
    pub fn clear_the_meta_read_arm() {
        norn_db::faults::clear_the_meta_read_arm();
    }

    /// Kill this process partway through the next changeset, once `entries` of
    /// its entries have been applied.
    ///
    /// **A process killed mid-increment is a rung-2 injection, and it cannot be
    /// arranged from outside.** The abort happens with the transaction open and
    /// nothing committed — no unwinding, no rollback, no destructor — which is
    /// what a `SIGKILL` between two entries looks like to the database, and the
    /// only way to put a store's file in that state deliberately. The
    /// arrangement is per-thread, and the process does not survive it, so there
    /// is nothing to clear.
    pub fn abort_after_changeset_entries(entries: u64) {
        super::TEAR_CHANGESET_AFTER.set(Some(entries));
    }

    /// Kill this process inside the next changeset's link-health
    /// re-decision, once `chunks` of its chunks have been judged and filed.
    ///
    /// **The re-decision runs inside the changeset's transaction**, after
    /// every entry is written and every finding it replaces discarded, so a
    /// process that ends here ends with the discard done, some findings
    /// re-filed and nothing committed — the state a tear inside the
    /// re-decision leaves, which only the rollback of the whole changeset
    /// answers. Per-thread, like [`abort_after_changeset_entries`], and the
    /// process does not survive it.
    pub fn abort_after_link_health_chunks(chunks: u64) {
        super::TEAR_REDECISION_AFTER.set(Some(chunks.max(1)));
    }

    /// Kill this process the moment `changesets` of them have committed.
    ///
    /// **One flush is a changeset and the findings its act derived, in one
    /// transaction**, so this arm stops at an act that is whole: the rows and
    /// what is wrong with them are both at rest, and the work the process had
    /// not reached was never begun. That is what it exists to hold — a build
    /// that moved the findings back out of the changeset's transaction would
    /// leave the increment landed with nothing beside it saying why, and this
    /// arm is where that is caught.
    ///
    /// Process-wide, because the flush this stops is a host worker's.
    pub fn abort_after_committing_changesets(changesets: u64) {
        TEAR_AFTER_COMMIT.store(changesets, Ordering::SeqCst);
    }

    /// Kill this process at the first statement of the changeset after
    /// `changesets` of them have completed whole.
    ///
    /// **A heal-scale increment is chunked into separately atomic changesets**,
    /// and this is the boundary between two of them: the chunk before it
    /// committed, findings included, and the chunk after it has not opened a
    /// transaction. What it leaves is every chunk that landed and no part of
    /// the one that had not begun — each generation whole, the vault's coverage
    /// short by whatever the walk had not reached.
    ///
    /// It is a different point from
    /// [`abort_after_committing_changesets`], which stops inside one flush, and
    /// from [`abort_after_changeset_entries`], which stops inside one
    /// transaction. Process-wide, for the same reason.
    pub fn abort_at_the_chunk_boundary(changesets: u64) {
        TEAR_AT_CHUNK_BOUNDARY.store(changesets, Ordering::SeqCst);
    }

    /// How many changesets have committed in this process so far.
    ///
    /// What a tear is armed against, so a case that has to tear the changeset
    /// carrying a particular document can read where the count stands rather
    /// than assume it.
    pub fn changesets_committed() -> u64 {
        CHANGESETS_COMMITTED.load(Ordering::SeqCst)
    }

    /// Hold every store this process opens from here on to `pages` pages.
    ///
    /// **This is a full disk, met by the engine rather than described to it.**
    /// Past the cap, every statement that has to grow the file reports
    /// `SQLITE_FULL` — the code a disk with no room left produces — so an
    /// increment refuses through the store's own error typing and everything
    /// downstream of it classifies a real condition rather than a fabricated
    /// one. It is not damage, and the store must not answer it as damage.
    ///
    /// The cap is read when a connection is opened, so it reaches a store a
    /// host opens for itself. Cap at the count a database already holds and it
    /// cannot grow at all; [`uncap_the_pages`] clears it, which is what a
    /// recovery case does before demanding the vault again.
    pub fn cap_the_pages(pages: u64) {
        norn_db::faults::set_page_cap(pages);
    }

    /// Let every store this process opens from here on grow again.
    pub fn uncap_the_pages() {
        norn_db::faults::set_page_cap(0);
    }

    /// How many pages this database is holding.
    ///
    /// What [`cap_the_pages`] is armed against: a cap is only a full disk when
    /// it is the count the file already stands at, and a number guessed from a
    /// file size is a number that leaves the case passing for the wrong reason.
    pub fn page_count(store: &mut Store) -> Result<u64, StoreError> {
        store
            .connection()
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .map_err(|error| error::sql("reading the page count", error))
    }

    /// Make the next store schema written at `database` meet a corrupt
    /// database partway through its statement list.
    ///
    /// **A database that cannot be created is the damage no rung resolves.**
    /// Rung 3's answer to damage is to discard the file and write the store
    /// schema again, so a creation that is itself damaged is the state above
    /// the top of the ladder — and the required behavior there is to give the
    /// entry back rather than to climb again.
    ///
    /// The arrangement is the error the statement meets, and nothing else: it
    /// is handed to the same `sql_at_statement` a real driver error goes to, so
    /// the typing, the message and the routing under it are the production
    /// ones. Corrupting the file on disk first reaches nothing — a create
    /// writes over whatever was there — which is why the condition is armed
    /// here rather than arranged on disk.
    ///
    /// **It is armed at one file rather than at the next creation anywhere.**
    /// A suite runs its cases on threads of one process, so an arrangement
    /// keyed on "next" is an arrangement whichever case happens to create a
    /// store next takes. One-shot at the file it names.
    pub fn corrupt_the_next_store_creation_at(database: &std::path::Path) {
        arm_the_store_schema(database, rusqlite::ffi::SQLITE_CORRUPT);
    }

    /// Make the next store schema written at `database` meet a **refusal**
    /// partway through its statement list: a read-only database, which says
    /// nothing about the file's contents.
    ///
    /// The pair with [`corrupt_the_next_store_creation_at`] is what holds the
    /// two halves of the creation's error handling apart. Damage is typed the
    /// same whichever statement met it, so the damage arm above says nothing
    /// about *which* statement failed. This arm does: a refusal carries the
    /// statement it was met at, and a creation that stopped naming it is a
    /// creation nobody can debug from the message it reports.
    pub fn refuse_the_next_store_creation_at(database: &std::path::Path) {
        arm_the_store_schema(database, rusqlite::ffi::SQLITE_READONLY);
    }

    /// Run `write` against the store the moment this thread has read `pages`
    /// more feed pages through [`crate::FeedRead`], before the consumer reads
    /// anything else.
    ///
    /// **A write that commits between two of a consumer's reads is an
    /// interleaving rather than a failure, and timing cannot place one.** The
    /// feed-read handle borrows its store exclusively, so a writer on another
    /// handle lands wherever the scheduler puts it. This arm lands it right
    /// after a page is read, which is where the order of a consumer's reads
    /// decides what the consumer records as covered. `write` runs on the
    /// handle's own store, so it is an ordinary committed write. Per-thread and
    /// one-shot; a count of zero fires after the next page, as one does.
    pub fn write_after_feed_pages(pages: u64, write: impl FnOnce(&mut Store) + 'static) {
        super::WRITE_AFTER_FEED_PAGES.set(Some((
            pages.max(1),
            Box::new(write) as Box<dyn FnOnce(&mut Store)>,
        )));
    }

    /// Unwind the next snapshot this thread establishes, after its `BEGIN`
    /// opened the transaction and before the snapshot is handed out.
    ///
    /// **A panic inside an establishment is the one moment a read's
    /// connection is inside a transaction and inside no snapshot**, so it is
    /// where a handle could be left empty, or handed a connection whose
    /// transaction is still open, and no statement the store runs panics
    /// there to arrange it. The arm is the panic and nothing else; what the
    /// turn does with its connection as the unwind passes is the code under
    /// test. Per-thread and one-shot.
    pub fn unwind_after_the_next_snapshot_opens() {
        super::UNWIND_AFTER_SNAPSHOT_OPENS.set(true);
    }

    /// Record the text of every statement SQLite begins on every store this
    /// process opens from here on, writer and readers alike, until
    /// [`stop_recording_statements`].
    ///
    /// **This is the census a plan bar is held to.** A bar states how one
    /// statement reaches its rows; whether every statement an operation runs
    /// is one a bar states is a fact only SQLite's statement trace holds,
    /// because it sees each statement whoever composed it. The record is met at
    /// the driver seam and forwarded from here, as the page cap is, and it is
    /// process-wide for the reason the cap is: a host runs its statements on
    /// threads the suite does not own. The trace names no connection, so the
    /// record holds whatever this process ran: a suite asserting over it runs
    /// alone in its process.
    pub fn record_statements_begun() {
        norn_db::faults::record_statements_begun();
    }

    /// Stop recording, and forget what was recorded.
    pub fn stop_recording_statements() {
        norn_db::faults::stop_recording_statements();
    }

    /// The text of every statement recorded since the record was last taken,
    /// in the order SQLite began them, as it was prepared, its parameters
    /// unbound. A statement run inside another — a trigger's, or one the
    /// full-text index runs for itself — is reported behind `-- `, and the
    /// start of a trigger's program as `-- TRIGGER <name>`.
    pub fn statements_begun() -> Vec<String> {
        norn_db::faults::take_recorded_statements()
    }

    /// The plan SQLite reports for `sql` on the store's own connection, and
    /// the columns it reads, with every parameter bound to `NULL`.
    ///
    /// The statement is any the record holds, so it is prepared on a
    /// connection that can prepare all of them: the writer, with the
    /// functions a reader registers registered on it as well. SQLite chooses
    /// a plan by a bound value only from gathered statistics or a `LIKE` or
    /// `GLOB` pattern, so where a statement has neither, the plan of its
    /// unbound text is the plan it ran with.
    pub fn explain_out_of_band(store: &Store, sql: &str) -> Result<EmittedPlan, StoreError> {
        let connection = store.connection();
        crate::read::register_functions(connection)?;
        let parameters = connection
            .prepare(sql)
            .map_err(|error| error::sql("preparing a recorded statement", error))?
            .parameter_count();
        let unbound = std::iter::repeat_n(rusqlite::types::Null, parameters);
        Ok(store
            .database
            .emitted_plan(sql, rusqlite::params_from_iter(unbound))?)
    }

    /// [`explain_out_of_band`] for a statement an audit history runs, on that
    /// history's own connection.
    pub fn explain_in_audit_history(
        history: &crate::audit::History,
        sql: &str,
    ) -> Result<EmittedPlan, StoreError> {
        let database = history.database_out_of_band();
        let parameters = database
            .connection()
            .prepare(sql)
            .map_err(|error| error::sql("preparing a recorded statement", error))?
            .parameter_count();
        let unbound = std::iter::repeat_n(rusqlite::types::Null, parameters);
        Ok(database.emitted_plan(sql, rusqlite::params_from_iter(unbound))?)
    }

    fn arm_the_store_schema(database: &std::path::Path, code: i32) {
        *super::ARMED_STORE_SCHEMA
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((database.to_path_buf(), code));
    }

    /// Disarm every process-wide arrangement above — the page cap, the
    /// statement record, the store schema's armed condition, and the two
    /// tears — plus the calling
    /// thread's busy one-shot, its armed feed-page write and its armed
    /// establishment unwind.
    ///
    /// The per-thread tears are absent by design: nothing survives the abort
    /// they arm. The busy one-shot is per-thread too but arms an error rather
    /// than an abort, so it is swept here for the calling thread, and so are
    /// the other per-thread arms a process survives — an arm a
    /// case left unconsumed must not fail whatever opens next on this thread. The committed-changeset count is absent for a different
    /// reason — it is a counter rather than an arm, it is what a tear is armed
    /// *against*, and a run that reset it would move the boundary every arm
    /// still standing in this process names. These are here because a suite in
    /// one process arms a cap, watches a request refuse under it, and then has
    /// to watch the same request converge without it.
    pub fn disarm() {
        norn_db::faults::set_page_cap(0);
        norn_db::faults::stop_recording_statements();
        norn_db::faults::clear_the_meta_read_arm();
        super::WRITE_AFTER_FEED_PAGES.set(None);
        super::UNWIND_AFTER_SNAPSHOT_OPENS.set(false);
        *super::ARMED_STORE_SCHEMA
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        TEAR_AFTER_COMMIT.store(DISARMED, Ordering::SeqCst);
        TEAR_AT_CHUNK_BOUNDARY.store(DISARMED, Ordering::SeqCst);
    }
}

thread_local! {
    static RESULT_PAGE_BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RESULT_PAGE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static RESULT_POPULATION_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static SUMMARY_GROUPS_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
pub(crate) fn result_page_failure() -> Option<rusqlite::Error> {
    RESULT_PAGE_BUSY
        .with(|armed| armed.replace(false))
        .then(|| {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )
        })
}
pub(crate) fn before_result_page() {
    let hook = RESULT_PAGE_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}
pub(crate) fn before_summary_groups() {
    let hook = SUMMARY_GROUPS_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}
pub(crate) fn before_result_population() {
    let hook = RESULT_POPULATION_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

std::thread_local! {
    /// How many entries a changeset applies before this process aborts. Set
    /// only by [`induced_failure::abort_after_changeset_entries`]; nothing
    /// clears it, because nothing runs after the abort it arms.
    static TEAR_CHANGESET_AFTER: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };

    /// How many more link-health chunks a re-decision files before this
    /// process aborts. Set only by
    /// [`induced_failure::abort_after_link_health_chunks`]; nothing clears it,
    /// because nothing runs after the abort it arms.
    static TEAR_REDECISION_AFTER: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };

    /// How many more feed pages this thread reads before the armed write runs,
    /// and the write. Set only by [`induced_failure::write_after_feed_pages`]
    /// and taken by the page read it fires after.
    static WRITE_AFTER_FEED_PAGES: std::cell::RefCell<Option<FeedPageWrite>> =
        const { std::cell::RefCell::new(None) };

    /// Whether the next establishment on this thread unwinds after its
    /// `BEGIN`. Set only by
    /// [`induced_failure::unwind_after_the_next_snapshot_opens`] and taken by
    /// the establishment it fires in.
    static UNWIND_AFTER_SNAPSHOT_OPENS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// Unwind this establishment where an arrangement asked for one after its
/// `BEGIN`.
pub(crate) fn unwind_if_the_snapshot_open_is_armed() {
    if UNWIND_AFTER_SNAPSHOT_OPENS.replace(false) {
        panic!("an establishment unwound after its BEGIN, as an arrangement asked");
    }
}

/// The countdown and the write a feed-page arm holds.
type FeedPageWrite = (u64, Box<dyn FnOnce(&mut Store)>);

/// Run the armed feed-page write where this page read is the one it waits for.
///
/// The arm is taken out of the thread-local before the write runs, so the
/// write is free to read the store however it likes.
pub(crate) fn write_if_the_feed_page_is_armed(store: &mut Store) {
    let due = WRITE_AFTER_FEED_PAGES.with_borrow_mut(|armed| {
        let (remaining, _) = armed.as_mut()?;
        *remaining -= 1;
        if *remaining > 0 {
            return None;
        }
        armed.take().map(|(_, write)| write)
    });
    if let Some(write) = due {
        write(store);
    }
}

/// The value the process-wide tears hold while nothing is armed. A count no run
/// reaches, so the comparison is one load and a mismatch.
const DISARMED: u64 = u64::MAX;

/// How many changesets have committed in this process.
static CHANGESETS_COMMITTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The committed-changeset count this process ends at, with the findings beside
/// that changeset unwritten.
static TEAR_AFTER_COMMIT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(DISARMED);

/// The completed-flush count after which this process ends at the next
/// changeset's first statement.
static TEAR_AT_CHUNK_BOUNDARY: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(DISARMED);

/// The database whose next store schema meets a driver error, and the code it
/// meets — or nothing, which is what every ordinary process holds.
static ARMED_STORE_SCHEMA: std::sync::Mutex<Option<(PathBuf, i32)>> = std::sync::Mutex::new(None);

/// End the process where an arrangement asked for a changeset to be torn after
/// this many entries.
///
/// The abort is deliberate rather than a panic: a panic unwinds, and an unwind
/// rolls the transaction back through the driver's own destructor — which is the
/// tidy end, not the one rung 2 has to survive. Every abort below is the same
/// act for the same reason.
pub(crate) fn abort_if_the_changeset_is_torn(applied: u64) {
    if TEAR_CHANGESET_AFTER.get() == Some(applied) {
        record_arm(induced_failure::INCREMENT_SEAM, "boundary=entries");
        std::process::abort();
    }
}

/// End the process where an arrangement asked for a changeset's link-health
/// re-decision to be torn once this many of its chunks were filed; each call
/// is one chunk filed.
pub(crate) fn abort_if_the_redecision_is_torn() {
    let Some(remaining) = TEAR_REDECISION_AFTER.get() else {
        return;
    };
    if remaining <= 1 {
        record_arm(induced_failure::INCREMENT_SEAM, "boundary=redecision");
        std::process::abort();
    }
    TEAR_REDECISION_AFTER.set(Some(remaining - 1));
}

/// End the process at a changeset's first statement, where the flushes before
/// it are as many as an arrangement asked to leave standing.
pub(crate) fn abort_if_the_chunk_boundary_is_torn() {
    use std::sync::atomic::Ordering;
    let committed = CHANGESETS_COMMITTED.load(Ordering::SeqCst);
    if TEAR_AT_CHUNK_BOUNDARY.load(Ordering::SeqCst) == committed {
        record_arm(
            induced_failure::INCREMENT_SEAM,
            &format!("boundary=chunk changesets={committed}"),
        );
        std::process::abort();
    }
}

/// Count an act that committed, and end the process where an arrangement asked
/// to stop the moment it was at rest.
pub(crate) fn note_the_changeset_committed() {
    use std::sync::atomic::Ordering;
    let committed = CHANGESETS_COMMITTED.fetch_add(1, Ordering::SeqCst) + 1;
    if TEAR_AFTER_COMMIT.load(Ordering::SeqCst) == committed {
        record_arm(
            induced_failure::INCREMENT_SEAM,
            &format!("boundary=after-commit changesets={committed}"),
        );
        std::process::abort();
    }
}

/// The error the store schema's statement list meets where an arrangement armed
/// one, or nothing where it did not.
///
/// One-shot, and matched against the database being created: the arm is taken
/// by the first statement written at the file it names, so a rung that creates a
/// database, fails, and is asked to create another one meets the condition once
/// rather than forever — and a case running beside it on another thread meets it
/// never.
pub(crate) fn failure_armed_for_the_store_schema(
    connection: &Connection,
) -> Option<rusqlite::Error> {
    let mut armed = ARMED_STORE_SCHEMA
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (database, code) = armed.as_ref()?;
    if !names_one_database(Path::new(connection.path()?), database) {
        return None;
    }
    let code = *code;
    *armed = None;
    drop(armed);
    record_arm(induced_failure::CREATE_SEAM, &format!("code={code}"));
    Some(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(code),
        Some("the store schema met an armed condition".to_string()),
    ))
}

/// Whether two spellings name one database file.
///
/// The path SQLite reports back is the one it opened, and a platform may
/// prefix that with components the caller never wrote — on macOS a temporary
/// directory under `/var` is reported under `/private/var`. So the comparison
/// is over the components from the file name back, with the root dropped, and
/// in one direction only: the reported spelling ends with the armed one. That
/// is the constraint the platform imposes, and it is the whole of it — an
/// armed path that merely ends with the reported one names a different file,
/// and matching it would arm a database nobody asked for. The scratch trees a
/// suite arms over carry a serial in their names, so no two of them share a
/// tail.
fn names_one_database(reported: &Path, armed: &Path) -> bool {
    fn relative(path: &Path) -> PathBuf {
        path.components()
            .filter(|component| {
                !matches!(
                    component,
                    std::path::Component::RootDir | std::path::Component::Prefix(_)
                )
            })
            .collect()
    }
    relative(reported).ends_with(relative(armed))
}

/// Append one record saying which arm fired, where a harness asked for one.
///
/// The process an arm fires in is usually about to end, so this opens, writes,
/// syncs and closes rather than buffering: a record still in memory when the
/// abort lands is a record the parent never reads. A harness that named no file
/// gets no record and pays one environment read for it.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // The arm's own record file, which is not a database.
fn record_arm(seam: &str, fields: &str) {
    use std::io::Write as _;
    static HITS: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(path) = HITS
        .get_or_init(|| std::env::var_os(induced_failure::ARM_HITS).map(std::path::PathBuf::from))
        .as_ref()
    else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "seam={seam} {fields}");
        let _ = file.sync_all();
    }
}
