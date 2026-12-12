//! Consolidated integration test binary for `norn-host`.
//!
//! Groups the standalone host verb, read, apply, repair, search, init,
//! migrate, link-field, derivation, coverage, equivalence, fd-budget, and
//! serving-policy suites into one test binary while keeping CI/nightly
//! lane-targeted binaries separate.
#![cfg(unix)]
#![allow(clippy::disallowed_methods)]

#[path = "../attach/mod.rs"]
mod attach;
#[path = "../baselines/mod.rs"]
mod baselines;

mod applies;
mod coverage;
mod derivation;
mod equivalence;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod fd_budget;
mod init;
mod link_fields;
mod migrate;
mod reads;
mod repair;
mod repair_advisories;
mod search;
mod serving_policy;
mod verbs;
