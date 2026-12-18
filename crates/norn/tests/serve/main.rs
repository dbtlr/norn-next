//! Consolidated integration test binary for `norn serve` and the `norn`
//! launcher, run as real processes.
//!
//! Groups the serve lifecycle, token, hello, drain, kill, launcher,
//! regression-identity, version and soak-canary suites into one test binary. The counter,
//! memory, soak, wire and MCP suites stay separate: each is a dedicated CI or
//! scheduled lane with its own feature set and filters.

#[path = "../support/mod.rs"]
mod support;

mod cli_launch;
mod lifecycle;
mod regression_identity;
mod serve_drain;
mod serve_hello;
mod serve_kill;
mod serve_tokens;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod service;
mod soak_canary;
mod version;
