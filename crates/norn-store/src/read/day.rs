//! A calendar day as a statement seeks it: the ranges of written values an
//! index holds the day's dates in, and the reading that decides each value.
//!
//! **A day is sought in the values as written.** A date starts with the day it
//! is written on, so its values under one key are a few ranges of
//! `document_fields_raw`, whether or not the schema declares the key a date.
//! The ranges only narrow: text can start with a day and be no date, so each
//! value a range reaches is read by [`WrittenDate::read`], the definition the
//! schema's date type orders values by, called by SQLite.

use norn_db::rusqlite::functions::FunctionFlags;
use norn_db::rusqlite::types::{Value, ValueRef};
use norn_db::rusqlite::{self, Connection};
use norn_wire::{CalendarDay, WrittenDate};

use crate::error::{self, StoreError};
use crate::json::{FrontmatterValue, canonical_json};
use crate::path::prefix_successor;

/// The name a statement asks by whether a written value is a date on a day:
/// `norn_written_on(raw, day)`.
pub(crate) const WRITTEN_ON_FUNCTION: &str = "norn_written_on";

/// Register [`WRITTEN_ON_FUNCTION`] on a read connection. Its answer is a
/// function of its two arguments, so it is registered deterministic; the day
/// is read once per statement and kept as the call's auxiliary data.
pub(super) fn register_function(connection: &Connection) -> Result<(), StoreError> {
    connection
        .create_scalar_function(
            WRITTEN_ON_FUNCTION,
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| {
                let day = context.get_or_create_aux(1, |day: ValueRef<'_>| {
                    day.as_str()
                        .map_err(|problem| rusqlite::Error::UserFunctionError(Box::new(problem)))?
                        .parse::<CalendarDay>()
                        .map_err(|problem| rusqlite::Error::UserFunctionError(Box::new(problem)))
                })?;
                // A presence row, a null and a map hold no text, so no date.
                let ValueRef::Text(raw) = context.get_raw(0) else {
                    return Ok(false);
                };
                Ok(std::str::from_utf8(raw)
                    .ok()
                    .and_then(WrittenDate::read)
                    .is_some_and(|date| date.is_on(*day)))
            },
        )
        .map_err(|problem| error::sql("registering the written-day function", problem))
}

/// The values a filter on `key` holding a date written on `day` binds: the
/// key, the day, and the ranges its source seeks.
pub(super) fn filter_values(key: &str, day: CalendarDay) -> Result<Vec<Value>, StoreError> {
    let listed = FrontmatterValue::Sequence(
        ranges(day)
            .into_iter()
            .map(|(lower, upper)| {
                FrontmatterValue::Sequence(vec![
                    FrontmatterValue::String(lower),
                    FrontmatterValue::String(upper),
                ])
            })
            .collect(),
    );
    Ok(vec![
        Value::Text(key.to_string()),
        Value::Text(day.to_string()),
        Value::Text(canonical_json(&listed)?),
    ])
}

/// The ranges of text every date written on `day` stands in, each from its
/// lower bound to its upper, exclusive, and no two overlapping: one per
/// [opening](CalendarDay::openings), adjacent ones joined.
fn ranges(day: CalendarDay) -> Vec<(String, String)> {
    let mut openings = day.openings();
    openings.sort_unstable();
    let mut ranges: Vec<(String, String)> = Vec::new();
    for opening in openings {
        let upper = prefix_successor(&opening).expect("no opening ends in the last character");
        match ranges.last_mut() {
            Some((_, last)) if *last == opening => *last = upper,
            _ => ranges.push((opening, upper)),
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A day's ranges are few and apart**: its own spelling's, and one for
    /// each run of white space a date may stand behind.
    #[test]
    fn a_days_ranges_are_few_and_do_not_overlap() {
        let ranges = ranges("2026-12-21".parse().expect("a day"));
        assert!(ranges.contains(&("2026-12-21".to_string(), "2026-12-22".to_string())));
        assert!(ranges.contains(&("\t".to_string(), "\u{e}".to_string())));
        assert_eq!(ranges.len(), 11, "{ranges:?}");
        for pair in ranges.windows(2) {
            assert!(pair[0].0 < pair[0].1 && pair[0].1 < pair[1].0, "{pair:?}");
        }
    }
}
