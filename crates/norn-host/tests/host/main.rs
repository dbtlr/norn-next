//! Consolidated integration test binary for `norn-host`.
//!
//! Groups the standalone host verb, read, apply, repair, search, init,
//! migrate, link-field, derivation, coverage, equivalence, fd-budget,
//! serving-policy, churn, early-read, Obsidian-parity, provisional-registration,
//! repair-crash, and write-error suites into one test binary while keeping
//! CI/nightly lane-targeted binaries, and the suites that need a process of
//! their own (`profiling`, `repair_census`), separate.
#![cfg(unix)]
#![allow(clippy::disallowed_methods)]

#[path = "../attach/mod.rs"]
mod attach;
#[path = "../baselines/mod.rs"]
mod baselines;

mod applies;
mod approvals;
#[cfg(feature = "induced-failure")]
mod audit;
#[cfg(feature = "induced-failure")]
mod audit_archive;
#[cfg(feature = "induced-failure")]
mod audit_recovery;
mod cat;
mod churn;
mod coverage;
mod derivation;
#[cfg(feature = "induced-failure")]
mod early_reads;
mod equivalence;
mod exclusion;
mod exemption;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod fd_budget;
mod folders;
mod init;
mod link_fields;
#[cfg(feature = "induced-failure")]
mod locales;
#[cfg(feature = "induced-failure")]
mod match_set;
mod migrate;
mod obsidian_parity;
#[cfg(feature = "induced-failure")]
mod on_day;
#[cfg(feature = "induced-failure")]
mod provisional_registration;
mod reads;
mod repair;
mod repair_advisories;
#[cfg(feature = "induced-failure")]
mod repair_crash;
#[cfg(feature = "induced-failure")]
mod repeats;
mod search;
mod serving_policy;
mod target_type;
mod verbs;
#[cfg(feature = "induced-failure")]
mod write_errors;
