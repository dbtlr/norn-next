//! The machine-local state and vault schema contract suite.
//!
//! Every case reaches the crate through its public API, over temporary
//! directories injected at construction (or isolated child processes for
//! `environment`).

mod audit;
mod common;

mod concurrency;
mod creation;
mod defaults;
mod environment;
mod filling;
mod formats;
mod freshness;
mod judgment;
mod layout;
mod link;
mod migration;
mod names;
mod registry;
mod routes;
mod rules;
mod schema;
mod serving;
mod target_type;
mod tokens;
mod tolerance;
mod transitions;
mod vault;
