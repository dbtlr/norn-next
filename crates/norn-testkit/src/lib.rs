//! Assertion helpers and harness scaffolding for the workspace's test
//! suites. Never ships.
//!
//! Helpers live here once; the suites that use them live with the subjects
//! they exercise.
//!
//! Two of these modules are enforcement rather than assistance.
//! [`architecture`] holds the dependency allowlist and the gate that compares
//! the workspace to it; [`invariants`] holds the mapping from each boundary
//! invariant to what carries it — an allowlist edge, a lint rule, or a
//! judgment made in review. That mapping is the authoritative one, and it is
//! code so that it is checked rather than read.
//!
//! [`generated`] hands a suite the documents a fixture profile generates,
//! without holding a temporary tree. [`obsidian_probe`] installs the recorded
//! Obsidian link probe with exact code points. [`equivalence`] compares two
//! derived stores' projections. [`churn`] drives seeded filesystem workloads.
//! [`attestation`] reads induced-failure arm records across process death.
//! [`invalidation`] checks watcher invalidation-root reachability.
//! [`memory_plan`] is the planning workload both memory lanes run.
//!
//! Measurement helpers live in [`counters`], [`cpu`], [`heap`], [`image`],
//! [`explain`], [`work`], [`scale`], [`process`], [`readings`], and
//! [`build_subject`].
//! [`scratch`] owns collision-free temporary directories; [`ports`] issues TCP
//! ports below the default ephemeral ranges; [`isolation`] holds cross-process
//! leases; [`wait`] bounds in-process polling; [`workflows`]
//! extracts Linux gate steps for `scripts/gate.sh`; [`feature_unification`]
//! checks that `-p <crate>` test runs and CI shards stay aligned with
//! `cargo test --workspace` while shipped builds keep dev/fault features off.

pub mod architecture;
pub mod attestation;
pub mod build_subject;
pub mod churn;
pub mod counters;
#[cfg(unix)]
pub mod cpu;
pub mod equivalence;
pub mod explain;
pub mod feature_unification;
pub mod generated;
pub mod heap;
pub mod image;
pub mod invalidation;
pub mod invariants;
pub mod isolation;
pub mod memory_plan;
pub mod obsidian_probe;
mod poll;
pub mod ports;
#[cfg(unix)]
pub mod process;
pub mod readings;
pub mod scale;
pub mod scratch;
pub mod service_manager;
pub mod volume;
pub mod wait;
pub mod work;
pub mod workflows;
