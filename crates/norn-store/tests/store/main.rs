//! The store's black-box contract suite.
//!
//! Every case here reaches the store through its public API and never opens a
//! connection, which is the same rule every other crate in the workspace is held
//! to. Where a case has to arrange state the store would never write — a
//! desynchronized full-text index, a dropped index, a value outside a closed
//! vocabulary, a database that reports itself busy — it does so through
//! `norn_store::induced_failure`, which is the store's own fenced seam for
//! exactly that and the only way to reach the rungs and refusals from outside.
//!
//! The suites are modules of one binary rather than one binary each, so the
//! shared fixtures in [`common`] are used in full and nothing needs a
//! `dead_code` allow to hide what no case reaches.

mod broken;
mod common;

mod construction;
mod content_hash;
mod count;
mod counters;
mod death_prune;
mod describe;
mod drive;
mod environment;
mod equivalence;
mod exempt;
mod facts;
mod feed;
mod fields;
mod find;
mod find_advisory;
mod find_link_key;
mod find_rows;
mod finding_selector;
mod get;
mod health;
mod held_frontmatter;
mod held_links;
mod increments;
mod judgment;
mod lifecycle;
mod links;
mod moved;
mod named;
mod on_day;
mod partial_match;
mod paths;
mod pillars;
mod projection;
mod readers;
mod redecision;
mod repair_advisory;
mod resolution;
mod resolve;
mod search;
mod stems;
mod tag_tree;
mod target_type;
mod unread_frontmatter;
mod validate;
mod verification;
