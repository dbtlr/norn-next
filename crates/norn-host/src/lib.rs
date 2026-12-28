#![forbid(unsafe_code)]
//! Protocol-blind orchestration for registered vaults.
//!
//! [`Host`] owns registry semantics and the lifecycle of each vault entry. It
//! deliberately delegates vault and store effects through [`EntryOps`]: the
//! host decides *when* attach, reconciliation and detach happen, while the
//! filesystem and store crates remain the only owners of those effects.

mod applier;
mod apply;
mod approval;
mod audit;
mod cat;
#[cfg(test)]
mod child_gate;
mod clock;
mod compatibility;
mod derivation;
mod evidence;
mod exclusion;
mod init;
mod lifecycle;
mod locale;
mod migrate;
#[cfg(feature = "induced-failure")]
pub mod migration_fixture;
mod planner;
mod production;
mod read;
mod rebuild;
mod refusal;
mod registry;
mod reload;
mod repair_advisories;
mod request_tally;
mod search;
mod semantic;
mod status;
mod text;
mod today;
mod transition;
mod verification;

pub use apply::PlanGround;
pub use cat::SOURCE_CEILING;
pub use compatibility::{check_installation, check_installation_with_identities};
pub use derivation::DERIVATION_VERSION;
pub use evidence::{
    EarlyReadsServed, LinkJudgmentCost, PlanningHoldCost, ReadReading, ReadsSince,
    RepairAdvisoryCost, RepairBatchCost, RepairSuggestionsCost, SimilarStemsCost,
};
/// **The readers of a host's own account.** Every job writes the account
/// whatever features are on; reading it is what the `evidence` feature opens,
/// read-only and with no fault seam, and `induced-failure` implies it, beside
/// [`ProductionEntryOps::account`], [`Host::classifications`] and
/// [`Host::recovery_demands`].
#[cfg(feature = "evidence")]
pub use evidence::{EvidenceReading, JobEvidence};
/// **What is running against an entry**, read by the harness that has to know
/// the host stopped working before it measures one at rest. Behind the same
/// feature as the rest of [`Host`]'s harness-reachable readers.
#[cfg(feature = "induced-failure")]
pub use lifecycle::WorkInFlight;
#[cfg(feature = "induced-failure")]
pub use production::loading::{LoadingBoundary, LoadingProbe};
#[cfg(feature = "evidence")]
pub use request_tally::RequestReading;
/// **What the requests a host served cost**, each attributed to its own
/// request: read back under the `evidence` feature through `Host::evidence`.
pub use request_tally::RequestTally;

/// **Which targets of a resolved plan the applier copies another target
/// from**, unread, through the write kernel (`norn_fs::Content::CopyOf`):
/// the files the plan carries byte for byte whose content another target
/// ends holding, under the root's `sensitivity`. Each is read once more than
/// its own transition reads it, by the copy, so the counter lane budgets its
/// reads by this — the applier's own rule — rather than by a rule of its
/// own. Behind the same feature as the rest of the harness-reachable
/// readers.
#[cfg(feature = "induced-failure")]
pub fn copied_sources(
    plan: &norn_wire::ResolvedPlan,
    sensitivity: norn_fs::CaseSensitivity,
) -> Vec<norn_wire::DocumentPath> {
    applier::copied_sources(plan, &norn_fs::PathNormalizer::for_sensitivity(sensitivity))
}
pub use approval::Asked;
#[cfg(any(test, feature = "induced-failure"))]
pub use clock::SetClock;
pub use lifecycle::{
    ApplyEnd, ApplyEnding, ApplyProgress, AuditStanding, BackgroundUnit, Demand, DemandLease,
    EntryOps, EntryReloadFailure, Established, Healing, HoldReading, Host, HostError, JobFailure,
    LaneReading, LifecyclePolicy, LifecyclePolicyError, MaintenanceReading, MaintenanceTurn,
    MintedReader, PendingApply, ProgressReporter, ReadHold, ReadRefusal, ReadSource,
    ReaderUnavailable, Receive, ReceiveWait, ReconcileWork, SchedulerReading, SnapshotSource,
    StanceListener,
};
#[cfg(feature = "evidence")]
pub use lifecycle::{HostEvidence, PerfReading};
#[cfg(any(test, feature = "induced-failure"))]
pub use locale::SetLocale;
/// One vault's registration: the name it is served under, its root, and where
/// its schema is read from.
///
/// [`EntryOps::attach`] is handed one, so an implementation of that trait names
/// the type through this crate rather than reaching for the config crate's
/// spelling of it.
pub use norn_config::registry::Entry as Registration;
pub use production::{
    BACKGROUND_THREADS, BACKGROUND_TURN_BUDGET, CHANGESET_SIZE, DEATH_PRUNE_PERIOD,
    DeathPruneReading, MAX_CHANGESET_SIZE, ProductionEntryOps, ProductionPolicy,
    ProductionPolicyError, READ_SETTLE_BOUND, STORE_PAGE_SIZE, UNNAMED_BUILD, WATCH_POLL_INTERVAL,
    WATCH_SYNCHRONIZATION_DEADLINE, WORKER_SLOTS, stored_path_order,
};
pub use read::Answered;
pub use rebuild::RegenerationResources;
pub use registry::{AliasConflict, RecordRefusal, RegistryRead, RegistryUnwritable, RetireRefusal};
pub use reload::{
    ActiveFingerprints, AuthoredDrift, ConfigFingerprint, EngineConfigReceiver, ReloadError,
    ReloadFile, ReloadJudgment, ReloadOutcome, ReloadRefusal, ReloadStage, VaultInspection,
};
pub use search::{RRF_K, SearchCost, VECTOR_MARGIN_CAP};
pub use semantic::{
    SemanticAnswer, SemanticEngines, SemanticRefusal, SemanticStatus, compose_vector_refusal,
    freshness,
};
pub use status::AttachmentAdvisory;
pub use transition::{LedgerReading, TransitionPark, VersionTransition, prepare_stopped};
pub use verification::VerificationReading;

// Shared harness source; neither the helper nor its testkit dependency ships.
#[cfg(all(test, feature = "induced-failure"))]
#[path = "../tests/support/accepted_roots.rs"]
mod accepted_roots;
