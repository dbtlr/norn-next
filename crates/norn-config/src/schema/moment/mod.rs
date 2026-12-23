//! Moment.js 2.31.0's formatting of one clock reading in one locale.
//!
//! `{{date:FORMAT}}` and `{{time:FORMAT}}` write what `moment().format(FORMAT)`
//! writes for a local time, so a format a vault already uses in another tool
//! means the same text here. The module is pure: a format, a reading and a
//! [`Locale`] give text. It reads no clock, zone or environment.
//!
//! The locale data (`data.rs`) is generated from the Moment package by
//! `scripts/moment/generate.mjs` and checked in. It is `'static`, so a plan
//! that formats nothing pays for none of it.

mod calendar;
mod format;
mod forms;
mod locale;
#[rustfmt::skip]
mod data;

#[cfg(test)]
mod known_answers;

pub use format::{TOKENS, format};
pub(super) use format::{format_end, holds_offset_token, own_text};
pub use locale::Locale;
