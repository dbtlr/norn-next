//! What a written date is, and the calendar day a request asks for.
//!
//! **There is one definition of a date, and it is [`WrittenDate::read`].** The
//! vault schema's date type orders values by it, and the day filter tests
//! values by it, so a value is a date to both or to neither. It stands here
//! because both sides of that pair reach this crate and neither reaches the
//! other, as the path glob's one grammar does.
//!
//! **A written date's day is the day as written.** An offset names the instant
//! a reading stands at, which is what an order compares; it never moves the
//! day. `2026-12-21T00:30:00+02:00` is written on December 21, and the same
//! instant written `2026-12-20T22:30:00Z` on December 20.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

/// How many bytes of a written date its day takes, whichever digits it is
/// spelled in.
const DAY_BYTES: usize = 10;

/// The seconds a day holds. Every day here is this long: a leap second is no
/// time a written date can name.
const DAY_SECONDS: i64 = 86_400;

/// One day of the proleptic Gregorian calendar, in the years 0 to 9999.
///
/// On the wire a day is the string `"2026-12-21"`, and no other spelling of it
/// reads.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CalendarDay {
    year: u16,
    month: u8,
    day: u8,
}

/// A text that is not a day a request can ask for.
///
/// The message says what to write instead: a request's day is typed by a
/// person or an agent, and either corrects it from this sentence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IllegalDay {
    given: String,
}

impl fmt::Display for IllegalDay {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} is not a calendar day: write a real date as YYYY-MM-DD, such as 2026-12-21, or \
             the word today",
            self.given
        )
    }
}

impl std::error::Error for IllegalDay {}

impl CalendarDay {
    /// The day `year-month-day`, or nothing where the calendar has none or the
    /// year is past the four digits a day is written in.
    pub fn new(year: i64, month: i64, day: i64) -> Option<Self> {
        if !is_calendar_day(year, month, day) {
            return None;
        }
        Some(CalendarDay {
            year: u16::try_from(year).ok().filter(|year| *year <= 9999)?,
            month: u8::try_from(month).ok()?,
            day: u8::try_from(day).ok()?,
        })
    }

    /// The number of days from 1970-01-01 to this day.
    fn days(self) -> i64 {
        days_from_civil(self.year.into(), self.month.into(), self.day.into())
    }

    /// Every text a written date on this day may start with: what an index
    /// over written values seeks the day by. A value starting with none of
    /// them is no date on this day; a value starting with one may still be no
    /// date, which [`WrittenDate::read`] decides.
    ///
    /// The first is the day's own spelling, `2026-12-21`. The others are the
    /// ones the reading also takes: white space before the date, and the day's
    /// ten characters with their digits padded another way, as `2026-3-004`
    /// is.
    pub fn openings(self) -> Vec<String> {
        let own = self.to_string();
        let mut others = Vec::new();
        let (year, month, day) = (
            self.year.to_string(),
            self.month.to_string(),
            self.day.to_string(),
        );
        // Two separators, then the digits: whatever the three numbers leave of
        // the ten characters is zeros, before any of them, and a sign before
        // the year where one is written.
        for sign in ["", "+"] {
            let written = sign.len() + year.len() + month.len() + day.len() + 2;
            let Some(zeros) = DAY_BYTES.checked_sub(written) else {
                continue;
            };
            for before_year in 0..=zeros {
                for before_month in 0..=(zeros - before_year) {
                    let before_day = zeros - before_year - before_month;
                    others.push(format!(
                        "{sign}{}{year}-{}{month}-{}{day}",
                        "0".repeat(before_year),
                        "0".repeat(before_month),
                        "0".repeat(before_day),
                    ));
                }
            }
        }
        others.extend(
            ('\0'..=LAST_WHITE_SPACE)
                .filter(|character| character.is_whitespace())
                .map(String::from),
        );
        others.retain(|opening| *opening != own);
        others.insert(0, own);
        others
    }
}

/// The greatest character [`char::is_whitespace`] holds, which is what a
/// written date's surrounding space is trimmed by.
const LAST_WHITE_SPACE: char = '\u{3000}';

impl fmt::Display for CalendarDay {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:04}-{:02}-{:02}",
            self.year, self.month, self.day
        )
    }
}

impl FromStr for CalendarDay {
    type Err = IllegalDay;

    /// Exactly `YYYY-MM-DD`, naming a day the calendar has.
    fn from_str(text: &str) -> Result<Self, IllegalDay> {
        read_day(text)
            .and_then(|(year, month, day)| CalendarDay::new(year, month, day))
            // A request's day has one spelling, narrower than a document's.
            .filter(|day| day.to_string() == text)
            .ok_or_else(|| IllegalDay {
                given: text.to_string(),
            })
    }
}

impl Serialize for CalendarDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CalendarDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(D::Error::custom)
    }
}

/// The day a request filters by: a calendar day, or the day it is where the
/// host runs.
///
/// On the wire it is one string: `"2026-12-21"` or `"today"`. A client sends
/// `today` as written, and the host reads its own clock for it once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnDay {
    /// The host's local calendar day when it answers the request, or, on a
    /// continuation, the day the first page was answered on.
    Today,
    /// This calendar day.
    Day(CalendarDay),
}

/// How a request writes [`OnDay::Today`].
const TODAY: &str = "today";

impl From<CalendarDay> for OnDay {
    fn from(day: CalendarDay) -> Self {
        OnDay::Day(day)
    }
}

impl fmt::Display for OnDay {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OnDay::Today => formatter.write_str(TODAY),
            OnDay::Day(day) => day.fmt(formatter),
        }
    }
}

impl FromStr for OnDay {
    type Err = IllegalDay;

    fn from_str(text: &str) -> Result<Self, IllegalDay> {
        if text == TODAY {
            Ok(OnDay::Today)
        } else {
            text.parse().map(OnDay::Day)
        }
    }
}

impl Serialize for OnDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for OnDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(D::Error::custom)
    }
}

impl JsonSchema for OnDay {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("OnDay")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::OnDay")
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^(today|[0-9]{4}-[0-9]{2}-[0-9]{2})$",
        })
    }
}

/// A date as a document writes it: a calendar day, a wall-clock reading, or a
/// reading with its offset from UTC.
///
/// It is written `YYYY-MM-DD`, or that day then `T`, `t` or one space, then
/// `hh:mm[:ss[.fff]]`, then nothing, `Z`, `z`, or an offset `±hh`, `±hhmm` or
/// `±hh:mm`. White space around it is no part of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WrittenDate {
    /// The days from 1970-01-01 to the day as written.
    days: i64,
    /// The seconds into that day.
    second: i64,
    /// The offset stated, in minutes east of UTC.
    offset_minutes: Option<i32>,
}

impl WrittenDate {
    /// Reads `raw` as a date, or nothing where it is not one: text that only
    /// starts with a day, a day the calendar does not have, a time no day has.
    pub fn read(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let (day, rest) = raw.split_at_checked(DAY_BYTES)?;
        let (year, month, day) = read_day(day)?;
        let days = days_from_civil(year, month, day);
        if rest.is_empty() {
            return Some(WrittenDate {
                days,
                second: 0,
                offset_minutes: None,
            });
        }
        let rest = rest.strip_prefix(['T', 't', ' '])?;
        let (clock, zone) = split_zone(rest);
        Some(WrittenDate {
            days,
            second: clock_seconds(clock)?,
            offset_minutes: read_offset(zone)?,
        })
    }

    /// Whether this date's day, as written, is `day`. The offset is not
    /// applied.
    pub fn is_on(self, day: CalendarDay) -> bool {
        self.days == day.days()
    }

    /// The UTC second this date names, reading an unstated offset as zero.
    pub fn seconds(self) -> i64 {
        self.days * DAY_SECONDS + self.second - i64::from(self.offset_minutes.unwrap_or(0)) * 60
    }

    /// The offset from UTC the date states, in minutes, where it states one.
    /// `Z` is zero.
    pub fn offset_minutes(self) -> Option<i32> {
        self.offset_minutes
    }
}

/// Splits a time from the zone suffix written after it.
fn split_zone(rest: &str) -> (&str, &str) {
    match rest
        .char_indices()
        .find(|(index, ch)| matches!(ch, 'Z' | 'z') || (matches!(ch, '+' | '-') && *index > 0))
    {
        Some((index, _)) => rest.split_at(index),
        None => (rest, ""),
    }
}

/// The year, month and day `text` writes, `-` between them.
///
/// **A day the calendar does not have is refused rather than rolled.** The
/// day arithmetic happily carries `2026-02-30` into `2026-03-02`, which would
/// make a value that is not a date silently become a different date that is
/// one; the reading's contract is that a value which is not a date is a
/// refusal the caller decides about.
fn read_day(text: &str) -> Option<(i64, i64, i64)> {
    let mut parts = text.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month = digits(parts.next()?)?;
    let day = digits(parts.next()?)?;
    (parts.next().is_none() && is_calendar_day(year, month, day)).then_some((year, month, day))
}

/// Whether the proleptic Gregorian calendar has the day.
fn is_calendar_day(year: i64, month: i64, day: i64) -> bool {
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

/// The number of days from 1970-01-01 to a day the calendar has.
///
/// Howard Hinnant's `days_from_civil`, which is exact for every proleptic
/// Gregorian date and needs no table.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, month and day `days` after 1970-01-01: Howard Hinnant's
/// `civil_from_days`, the inverse of [`days_from_civil`].
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12 + 1;
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// How many days the month has. `month` is already known to be 1..=12.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Whether February has twenty-nine days in `year`.
fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The seconds into the day that `clock` names, reading `hh:mm[:ss[.fff]]`.
/// The fraction is digits, and dropped: prose after a full stop is no part of
/// a time.
///
/// **A leap second is refused.** `23:59:60` names a second no day in this
/// arithmetic has — every day here is exactly 86,400 seconds — so admitting it
/// would read one written time as the midnight after it, which is the same
/// aliasing a non-existent calendar day would be.
fn clock_seconds(clock: &str) -> Option<i64> {
    let clock = match clock.split_once('.') {
        Some((clock, fraction)) => digits(fraction).map(|_| clock)?,
        None => clock,
    };
    let mut parts = clock.split(':');
    let hours = digits(parts.next()?)?;
    let minutes = digits(parts.next()?)?;
    let seconds = match parts.next() {
        Some(field) => digits(field)?,
        None => 0,
    };
    if parts.next().is_some() || hours > 23 || minutes > 59 || seconds > 59 {
        return None;
    }
    Some(hours * 3_600 + minutes * 60 + seconds)
}

/// The offset a zone suffix states, in minutes, `None` within where it states
/// none; nothing where the suffix is no zone.
fn read_offset(zone: &str) -> Option<Option<i32>> {
    if zone.is_empty() {
        return Some(None);
    }
    if matches!(zone, "Z" | "z") {
        return Some(Some(0));
    }
    let (sign, rest) = zone.split_at_checked(1)?;
    let sign = match sign {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let (hours, minutes) = match rest.split_once(':') {
        Some((hours, minutes)) => (hours, minutes),
        None if rest.len() == 4 => rest.split_at_checked(2)?,
        None => (rest, "00"),
    };
    let hours = i32::try_from(digits(hours)?).ok()?;
    let minutes = i32::try_from(digits(minutes)?).ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(Some(sign * (hours * 60 + minutes)))
}

/// A field of ASCII digits, read as a number. A field that is not all digits is
/// not a field of this grammar — `+1` and ` 1` are refusals rather than ones.
fn digits(field: &str) -> Option<i64> {
    if field.is_empty() || !field.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    field.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> CalendarDay {
        text.parse().expect("a calendar day")
    }

    /// **A request's day is a real date in its one spelling, or `today`**,
    /// and a refusal says what to write.
    #[test]
    fn a_requests_day_has_one_spelling_and_a_refusal_says_what_to_write() {
        for text in [
            "2026-12-21",
            "2028-02-29",
            "2000-02-29",
            "0000-01-01",
            "9999-12-31",
        ] {
            assert_eq!(day(text).to_string(), text);
            assert_eq!(text.parse(), Ok(OnDay::Day(day(text))));
        }
        assert_eq!("today".parse(), Ok(OnDay::Today));
        for text in [
            "",
            "Today",
            " today",
            "tomorrow",
            "2026-02-30",
            "2026-02-29",
            "1900-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-1-1",
            "2026-3-004",
            "+2026-3-04",
            "2026-12-21 ",
            "2026-12-21T00:00:00",
            "2026/12/21",
            "20261221",
            "10000-01-01",
        ] {
            let refused = text.parse::<OnDay>().expect_err(text).to_string();
            assert!(refused.contains(&format!("{text:?}")), "{refused}");
            assert!(refused.contains("YYYY-MM-DD"), "{refused}");
            assert!(refused.contains("today"), "{refused}");
        }
    }

    /// **A date is on the day it is written on, whatever its offset.**
    #[test]
    fn a_written_date_is_on_the_day_it_writes() {
        let on = |raw: &str, text: &str| WrittenDate::read(raw).expect(raw).is_on(day(text));
        for raw in [
            "2026-12-21",
            "2026-12-21T00:00:00",
            "2026-12-21 23:59:59",
            "2026-12-21t12:00z",
            "2026-12-21T00:30:00+02:00",
            "2026-12-21T23:30:00-0800",
            "2026-12-21T09:00:00.250+05",
            "  2026-12-21\u{a0}",
        ] {
            assert!(on(raw, "2026-12-21"), "{raw}");
            assert!(!on(raw, "2026-12-20"), "{raw}");
            assert!(!on(raw, "2026-12-22"), "{raw}");
        }
        assert!(on("2026-12-20T22:30:00Z", "2026-12-20"));
        assert_eq!(
            WrittenDate::read("2026-12-20T22:30:00Z").map(WrittenDate::seconds),
            WrittenDate::read("2026-12-21T00:30:00+02:00").map(WrittenDate::seconds),
        );
        for raw in [
            "2026-02-30",
            "2026-12-21 maybe",
            "2026-12-215",
            "2026-12-21T24:00:00",
            "2026-12-21 10:00. Called the bank",
            "2026-12-21 10:00:00.",
            "2026-12-21 10:00:00.5 maybe",
            "2026-12-21T",
            "2026-12-21-",
            "2026-12",
            "",
        ] {
            assert_eq!(WrittenDate::read(raw), None, "{raw}");
        }
    }

    /// **A day's openings are exactly the texts its dates start with**: every
    /// ten characters of digits, sign and separators the reading takes as the
    /// day, held against a listing made without them, and every character the
    /// reading trims.
    #[test]
    fn a_days_openings_are_every_text_its_dates_start_with() {
        for text in [
            "2026-12-21",
            "2026-03-04",
            "2026-10-04",
            "0026-01-01",
            "0000-01-01",
        ] {
            let asked = day(text);
            let openings = asked.openings();
            assert_eq!(openings[0], text);
            let mut distinct = openings.clone();
            distinct.sort();
            distinct.dedup();
            assert_eq!(distinct.len(), openings.len(), "{openings:?}");

            // Every way ten bytes hold two separators, digits beside them.
            let mut read = Vec::new();
            for first in 1..8 {
                for second in (first + 2)..9 {
                    for sign in ["", "+"] {
                        let widths = (first - sign.len(), second - first - 1, 9 - second);
                        let written = format!(
                            "{sign}{:0y$}-{:0m$}-{:0d$}",
                            asked.year,
                            asked.month,
                            asked.day,
                            y = widths.0,
                            m = widths.1,
                            d = widths.2,
                        );
                        if written.len() == DAY_BYTES
                            && WrittenDate::read(&written).is_some_and(|date| date.is_on(asked))
                        {
                            read.push(written);
                        }
                    }
                }
            }
            read.sort();
            read.dedup();
            let mut spelled: Vec<String> = openings
                .iter()
                .filter(|opening| opening.len() == DAY_BYTES)
                .cloned()
                .collect();
            spelled.sort();
            assert_eq!(spelled, read, "{text}");
        }
        let trimmed: Vec<String> = ('\0'..=char::MAX)
            .filter(|character| character.is_whitespace())
            .map(String::from)
            .collect();
        assert!(day("2026-12-21").openings().ends_with(&trimmed));
    }
}
