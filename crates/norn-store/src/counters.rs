//! Derivation counters, scoped to one request.
//!
//! A counter says how much work a request did, and unlike a clock it says the
//! same thing on a loaded machine. Two bars are built on them — a warm request
//! derives nothing, and the same operation costs the same whatever the vault
//! around it weighs — and both are statements about **one request**.
//!
//! # There is no process-global counter, and there cannot be one
//!
//! A counter set is created by opening a request and travels with it. Nothing
//! accumulates outside one, so "how much did this request derive" is answerable
//! without subtracting two readings of a shared number and hoping nothing else
//! ran in between. That matters as soon as a second request exists: a global
//! counter attributes concurrent work to whoever read it last.
//!
//! **The prohibition is over this vocabulary.** It says that derivation is
//! counted per request and nowhere else; it does not say that nothing in the
//! workspace may accumulate. `norn-host` keeps a cumulative account of what its
//! own jobs spent and did — reads, changesets, rungs — which is a different
//! subject read a different way: those are acts of a host rather than
//! derivation by a request, they are attributed by the window a job holds open
//! rather than by the request it opened, and no counter here is spelled from
//! them or they from it.
//!
//! The reading is what a harness compares. Every counter is always present,
//! whatever its value, because a counter that appears in one reading and not
//! another is a difference rather than a zero: reading a missing counter as zero
//! is how a renamed counter compares equal to the one it replaced.
//!
//! # What is counted is derivation, and only derivation
//!
//! Reading rows back derives nothing, so no read moves a counter. That is the
//! whole mechanism behind the zero-on-warm bar: a request that only reads
//! finishes with every counter at zero, and it does so by construction rather
//! than by a rule the read paths have to keep.
//!
//! An *act* is not a counter either. Nothing counts increments applied or
//! requests opened: those are things that happened, not work that was done, and
//! a counter that moves for an act nobody paid for makes the readings answer a
//! different question than the bars ask of them.
//!
//! # The Composed bar, and why the projection is not on the wrong side of it
//!
//! A changeset carries a mark saying where its post-state came from
//! ([`crate::IncrementProvenance`]), and **a `Composed` increment must record no
//! store-side recomputation of state the applier already composed.** The bar is
//! read off these counters, so which of them can move under `Composed` is the
//! whole of it.
//!
//! [`Counter::FrontmatterProjections`] is the only counter here that names a
//! computation over what the caller handed over, and **canonical-JSON
//! projection is storage encoding rather than recomputation.** A value tree is what the caller
//! supplied; projecting it to canonical JSON is how a value tree is written into
//! a `TEXT` column, the same act as binding a length to an integer column and
//! only larger. It learns nothing about the document that the caller did not
//! hand over, so it derives nothing — and it is the identical code path under
//! either mark, which means a reading that counted it as derivation would fail
//! the bar for every document with frontmatter regardless of where its facts
//! came from.
//!
//! The link counters — [`Counter::LinksRedecided`], [`Counter::LinksJudged`],
//! [`Counter::LinkHealthKeysResolved`], [`Counter::LinkHealthCandidatesRead`],
//! [`Counter::TargetTypesJudged`] — name the store's own judgment, which no applier composes: the store
//! judges the links a changeset reaches, or every link once after a from-zero
//! build, against the documents it holds
//! and files what it finds, identically under either mark. They
//! count its work, so a write-work bar reads how far a write's re-decision
//! reached rather than a clock.
//!
//! So the bar binds where the two marks could differ, and today they do not:
//! **the same changeset reads the same counters under either mark.** That is the
//! statement the store makes true by composing supplied facts under both and
//! re-deriving under neither, and it is what a suite asserts rather than a
//! promise a reviewer has to take.

/// One derivation counter.
///
/// The list is the vocabulary: adding a counter is an edit here, and every
/// reading carries all of them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Counter {
    DocumentsNamed,
    ContentRowsWritten,
    StructureRowsWritten,
    DocumentsUpserted,
    /// Document rows indexed by the from-zero full-text pass, including NULL bodies.
    FullTextRowsIndexed,
    DocumentsDeleted,
    LinkRowsWritten,
    HeadingRowsWritten,
    BlockRowsWritten,
    TagRowsWritten,
    FieldRowsWritten,
    TrigramRowsWritten,
    FactRowsDiscarded,
    /// Frontmatter value trees written as canonical JSON. **Storage encoding,
    /// not derivation** — see this module's Composed bar.
    FrontmatterProjections,
    TombstonesRecorded,
    FindingsWritten,
    FindingsDiscarded,
    /// Typed field values a schema pin cleared.
    TypedValuesDiscarded,
    VaultSchemaPins,
    /// Links a changeset re-decided the link health of, each once however
    /// many ways the changeset reached it.
    LinksRedecided,
    /// Links judged by the complete from-zero judgment, each stored link once.
    LinksJudged,
    /// Keys the re-decision resolved: each once across a run of consecutive
    /// chunks holding it, and once more for each later run.
    LinkHealthKeysResolved,
    /// Candidates the re-decision's resolution read: a filled key's whole
    /// total the first time the changeset resolves it, and the head's rows at
    /// every other resolution.
    LinkHealthCandidatesRead,
    /// Links held to a target type: each constrained link a judgment reached
    /// that named exactly one document, one whose `type` is not judged, as an
    /// exempt document's is not, included.
    TargetTypesJudged,
}

impl Counter {
    /// Every counter, in the order a reading reports them.
    const ALL: &'static [Counter] = &[
        Counter::DocumentsNamed,
        Counter::ContentRowsWritten,
        Counter::StructureRowsWritten,
        Counter::DocumentsUpserted,
        Counter::FullTextRowsIndexed,
        Counter::DocumentsDeleted,
        Counter::LinkRowsWritten,
        Counter::HeadingRowsWritten,
        Counter::BlockRowsWritten,
        Counter::TagRowsWritten,
        Counter::FieldRowsWritten,
        Counter::TrigramRowsWritten,
        Counter::FactRowsDiscarded,
        Counter::FrontmatterProjections,
        Counter::TombstonesRecorded,
        Counter::FindingsWritten,
        Counter::FindingsDiscarded,
        Counter::TypedValuesDiscarded,
        Counter::VaultSchemaPins,
        Counter::LinksRedecided,
        Counter::LinksJudged,
        Counter::LinkHealthKeysResolved,
        Counter::LinkHealthCandidatesRead,
        Counter::TargetTypesJudged,
    ];

    /// The name the counter is compared by. A harness matches readings on these
    /// strings, so a rename is a deliberate break rather than a silent one.
    const fn name(self) -> &'static str {
        match self {
            Counter::DocumentsNamed => "documents_named",
            Counter::ContentRowsWritten => "content_rows_written",
            Counter::StructureRowsWritten => "structure_rows_written",
            Counter::DocumentsUpserted => "documents_upserted",
            Counter::FullTextRowsIndexed => "full_text_rows_indexed",
            Counter::DocumentsDeleted => "documents_deleted",
            Counter::LinkRowsWritten => "link_rows_written",
            Counter::HeadingRowsWritten => "heading_rows_written",
            Counter::BlockRowsWritten => "block_rows_written",
            Counter::TagRowsWritten => "tag_rows_written",
            Counter::FieldRowsWritten => "field_rows_written",
            Counter::TrigramRowsWritten => "trigram_rows_written",
            Counter::FactRowsDiscarded => "fact_rows_discarded",
            Counter::FrontmatterProjections => "frontmatter_projections",
            Counter::TombstonesRecorded => "tombstones_recorded",
            Counter::FindingsWritten => "findings_written",
            Counter::FindingsDiscarded => "findings_discarded",
            Counter::TypedValuesDiscarded => "typed_values_discarded",
            Counter::VaultSchemaPins => "vault_schema_pins",
            Counter::LinksRedecided => "links_redecided",
            Counter::LinksJudged => "links_judged",
            Counter::LinkHealthKeysResolved => "link_health_keys_resolved",
            Counter::LinkHealthCandidatesRead => "link_health_candidates_read",
            Counter::TargetTypesJudged => "target_types_judged",
        }
    }
}

/// What one request derived.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DerivationCounters {
    values: [u64; Counter::ALL.len()],
}

impl DerivationCounters {
    /// The whole reading, name by name, every counter present.
    ///
    /// This is the shape a counter snapshot is built from: a sequence of
    /// `(name, value)` pairs, which is why the names are `'static` and the
    /// order is fixed. It is also the whole vocabulary, so anything that needs
    /// the names has them.
    pub fn readings(&self) -> impl Iterator<Item = (&'static str, u64)> + '_ {
        Counter::ALL
            .iter()
            .enumerate()
            .map(|(index, counter)| (counter.name(), self.values[index]))
    }

    /// One counter's value, or `None` for a name this vocabulary does not carry.
    ///
    /// Absent rather than zero, because reading a missing counter as zero is how
    /// a renamed counter compares equal to the one it replaced — which is the
    /// drift the fixed reading order exists to prevent.
    pub fn get(&self, name: &str) -> Option<u64> {
        self.readings()
            .find(|(counter, _)| *counter == name)
            .map(|(_, value)| value)
    }

    /// Whether this request derived nothing at all.
    pub fn is_all_zero(&self) -> bool {
        self.values.iter().all(|value| *value == 0)
    }

    /// Findings this request wrote: the ones its caller handed it and the
    /// link-health findings its re-decision filed.
    pub fn findings_written(&self) -> u64 {
        self.value(Counter::FindingsWritten)
    }

    /// Links this request re-decided the link health of, each once however
    /// many ways it was reached.
    pub fn links_redecided(&self) -> u64 {
        self.value(Counter::LinksRedecided)
    }

    /// Links this request's complete from-zero judgment judged.
    pub fn links_judged(&self) -> u64 {
        self.value(Counter::LinksJudged)
    }

    /// Keys this request's re-decision resolved.
    pub fn link_health_keys_resolved(&self) -> u64 {
        self.value(Counter::LinkHealthKeysResolved)
    }

    /// Candidates this request's re-decision read.
    pub fn link_health_candidates_read(&self) -> u64 {
        self.value(Counter::LinkHealthCandidatesRead)
    }

    /// Links this request held to a target type.
    pub fn target_types_judged(&self) -> u64 {
        self.value(Counter::TargetTypesJudged)
    }

    /// Fact rows deleted before replacement or withdrawal.
    pub fn fact_rows_discarded(&self) -> u64 {
        self.value(Counter::FactRowsDiscarded)
    }

    /// Provisional document names inserted during construction.
    pub fn documents_named(&self) -> u64 {
        self.value(Counter::DocumentsNamed)
    }

    /// Document rows filled by the content step.
    pub fn content_rows_written(&self) -> u64 {
        self.value(Counter::ContentRowsWritten)
    }

    /// Documents whose structure facts were appended.
    pub fn structure_rows_written(&self) -> u64 {
        self.value(Counter::StructureRowsWritten)
    }

    /// Document rows indexed by the from-zero full-text pass.
    pub fn full_text_rows_indexed(&self) -> u64 {
        self.value(Counter::FullTextRowsIndexed)
    }

    pub(crate) fn add(&mut self, counter: Counter, amount: u64) {
        let index = Self::index(counter);
        self.values[index] = self.values[index].saturating_add(amount);
    }

    fn value(&self, counter: Counter) -> u64 {
        self.values[Self::index(counter)]
    }

    fn index(counter: Counter) -> usize {
        Counter::ALL
            .iter()
            .position(|candidate| *candidate == counter)
            .expect("every counter is in the reading order")
    }
}

/// What one read's snapshot cost, which is not derivation.
///
/// These sit beside the derivation vocabulary and deliberately outside it. A derivation
/// counter says what a request derived, every read leaves all of them at zero,
/// and the zero-on-warm bar is read off exactly that; a read that opened a
/// snapshot derived nothing, so a snapshot counted among them would fail that
/// bar for every warm read while saying nothing about derivation. What these
/// count is the read's own act.
///
/// The scope is one snapshot, for the reason a derivation counter's scope is
/// one request: a reading that accumulated across reads would attribute
/// concurrent work to whoever read it last. **One snapshot answers one
/// request**, so `snapshots_opened` reads one on every request that reached a
/// database and zero on every request that did not.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SnapshotCounters {
    snapshots_opened: u64,
    statements_executed: u64,
    vm_steps: u64,
    full_scan_steps: u64,
}

impl SnapshotCounters {
    /// The whole reading, name by name, every counter present — the shape a
    /// harness compares, for the reason [`DerivationCounters::readings`] gives.
    pub fn readings(&self) -> impl Iterator<Item = (&'static str, u64)> + '_ {
        [
            ("snapshots_opened", self.snapshots_opened),
            ("statements_executed", self.statements_executed),
            ("vm_steps", self.vm_steps),
            ("full_scan_steps", self.full_scan_steps),
        ]
        .into_iter()
    }

    /// Snapshots this reading opened, which is one per request that reached a
    /// database.
    pub fn snapshots_opened(&self) -> u64 {
        self.snapshots_opened
    }

    /// Statements run against the vault's rows on the snapshot's connection.
    ///
    /// The transaction control that opens and ends the snapshot is not one:
    /// `BEGIN DEFERRED` takes no snapshot and reads no row, which is why the
    /// establishing statement exists at all, and a reading that counted the
    /// `BEGIN` could not state how many statements a read ran.
    pub fn statements_executed(&self) -> u64 {
        self.statements_executed
    }

    /// Virtual-machine operations SQLite ran stepping the read's statements:
    /// every statement a read builder ran on the snapshot, whichever part of
    /// the read it answered. The establishing statement is not among them.
    pub fn vm_steps(&self) -> u64 {
        self.vm_steps
    }

    /// Steps SQLite took through a loop no constraint bounds, over the same
    /// statements [`SnapshotCounters::vm_steps`] counts.
    pub fn full_scan_steps(&self) -> u64 {
        self.full_scan_steps
    }

    pub(crate) fn count_snapshot(&mut self) {
        self.snapshots_opened = self.snapshots_opened.saturating_add(1);
    }

    pub(crate) fn count_statement(&mut self) {
        self.statements_executed = self.statements_executed.saturating_add(1);
    }

    /// Add what SQLite counted stepping one statement a read builder ran.
    pub(crate) fn count_steps(&mut self, vm_steps: u64, full_scan_steps: u64) {
        self.vm_steps = self.vm_steps.saturating_add(vm_steps);
        self.full_scan_steps = self.full_scan_steps.saturating_add(full_scan_steps);
    }
}

/// Process-cumulative store-level performance telemetry (statement preparation
/// mode and verification WAL peak). Not a derivation counter and never used to
/// assert semantic truth.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StorePerfCounters {
    /// Statements compiled through raw `Connection::prepare` (for example
    /// one-shot verification queries).
    pub statements_prepared_uncached: u64,
    /// Statements obtained through `Connection::prepare_cached` across
    /// snapshot reads, count results, increments, and `Request` reads.
    pub statements_prepared_cached: u64,
    /// Peak `-wal` file size in bytes observed during store verification.
    pub verification_wal_bytes_peak: u64,
}

#[repr(align(64))]
struct CachePaddedAtomicU64(std::sync::atomic::AtomicU64);

static STATEMENTS_PREPARED_UNCACHED: CachePaddedAtomicU64 =
    CachePaddedAtomicU64(std::sync::atomic::AtomicU64::new(0));
static STATEMENTS_PREPARED_CACHED: CachePaddedAtomicU64 =
    CachePaddedAtomicU64(std::sync::atomic::AtomicU64::new(0));
static VERIFICATION_WAL_BYTES_PEAK: CachePaddedAtomicU64 =
    CachePaddedAtomicU64(std::sync::atomic::AtomicU64::new(0));

pub(crate) fn count_prepare_uncached() {
    STATEMENTS_PREPARED_UNCACHED
        .0
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn count_prepare_cached() {
    STATEMENTS_PREPARED_CACHED
        .0
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn observe_verification_wal_bytes(bytes: u64) {
    VERIFICATION_WAL_BYTES_PEAK
        .0
        .fetch_max(bytes, std::sync::atomic::Ordering::Relaxed);
}

/// Current process-cumulative store performance counters.
pub fn perf_counters() -> StorePerfCounters {
    use std::sync::atomic::Ordering::Relaxed;
    StorePerfCounters {
        statements_prepared_uncached: STATEMENTS_PREPARED_UNCACHED.0.load(Relaxed),
        statements_prepared_cached: STATEMENTS_PREPARED_CACHED.0.load(Relaxed),
        verification_wal_bytes_peak: VERIFICATION_WAL_BYTES_PEAK.0.load(Relaxed),
    }
}
