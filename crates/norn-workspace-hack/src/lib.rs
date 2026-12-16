#![forbid(unsafe_code)]
//! Development feature-unification crate for the `norn` workspace. Never ships.
//!
//! This crate carries no code and no workspace dependencies. Its off-by-default
//! `unify` feature declares the third-party target and build/proc-macro
//! features unified across `cargo test --workspace`, and workspace crates
//! enable that feature only from `[dev-dependencies]`. Shipped builds and
//! `--lib` checks leave `unify` off and link nothing from this crate.
