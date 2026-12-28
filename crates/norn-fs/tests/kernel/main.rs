//! The vault filesystem seam's contract suite.
//!
//! Every case reaches the crate through its public API, over a temporary vault
//! and a temporary shadow home. Nothing here reads an environment variable and
//! nothing here writes outside the tree it made.
//!
//! The suites are modules of one binary rather than one binary each, so the
//! scaffolding in [`common`] is used in full and nothing needs a `dead_code`
//! allow to hide what no case reaches. The maintainer lock has a binary of its
//! own — `tests/maintainer.rs` — because its cases spawn processes, and a case
//! that spawns nothing should not wait on one that does.
//!
//! Some claims are checked from inside the crate rather than here, and all for
//! the same reason: they need a stage of the protocol to fail, or a foreign
//! writer to land in a window one call wide inside publication. Those are
//! `src/write.rs`'s own unit tests, which reach the injection seams this file
//! cannot — the identity confirmation, the exclusive publication, every
//! cleanup arm, a folder sync that fails, and the shadow name that is already
//! taken. What lands *between* the two phases needs no seam: a case here acts
//! between its calls to `stage` and `publish`.

mod common;

mod anchoring;
mod copied;
mod declared;
mod folders;
mod maintainer;
#[cfg(unix)]
mod observations;
mod polling;
mod preconditions;
mod publication;
mod received;
mod respell;
mod shadows;
mod unreadable;
#[cfg(target_os = "linux")]
mod watch_table;
mod watcher;
