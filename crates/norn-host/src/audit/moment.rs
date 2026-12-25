//! Which instants a written day or time bounds a history by.
//!
//! **A day or a time without an offset is the host's local one**, and a day is
//! the whole of it, however long daylight saving makes it. A local time that
//! the clock shows twice, or never, is taken so that the range is the wider
//! one: nothing is left out that the person could have meant.

use jiff::civil::{Date, Time};
use jiff::tz::{AmbiguousOffset, AmbiguousTimestamp, TimeZone};
use jiff::{Timestamp, ToSpan as _};
use norn_wire::{AuditMoment, CalendarDay, MomentRead};

const DAY_MS: i64 = 86_400_000;

/// The first instant `moment` includes, in milliseconds from the Unix epoch.
pub(super) fn first(moment: &AuditMoment, zone: &TimeZone) -> i64 {
    match moment.read() {
        MomentRead::Instant(at) => at,
        MomentRead::Day(day) => whole(day, zone).map_or_else(|| in_utc(day), |(first, _)| first),
        MomentRead::Local(day, into) => local(day, into, zone)
            .map_or_else(|| in_utc(day) + i64::from(into), |(earlier, _)| earlier),
    }
}

/// The last instant `moment` includes, on the same terms.
pub(super) fn last(moment: &AuditMoment, zone: &TimeZone) -> i64 {
    match moment.read() {
        MomentRead::Instant(at) => at,
        MomentRead::Day(day) => {
            whole(day, zone).map_or_else(|| in_utc(day) + DAY_MS - 1, |(_, last)| last)
        }
        MomentRead::Local(day, into) => {
            local(day, into, zone).map_or_else(|| in_utc(day) + i64::from(into), |(_, later)| later)
        }
    }
}

/// The first and the last millisecond of `day` in `zone`, or `None` past what
/// the zone's rules reach. A zone that skipped the day has none of it: the
/// range is then empty, between the days around it.
fn whole(day: CalendarDay, zone: &TimeZone) -> Option<(i64, i64)> {
    let date = date(day)?;
    let begins = zone.to_ambiguous_timestamp(date.to_datetime(Time::MIN));
    let ends = zone.to_ambiguous_timestamp(date.to_datetime(Time::MAX));
    let first = match begins.offset() {
        // The day began where the clock came out of the gap.
        AmbiguousOffset::Gap { .. } => out_of_the_gap(begins, zone)?,
        _ => milliseconds(begins.earlier().ok()?),
    };
    let last = match ends.offset() {
        AmbiguousOffset::Gap { .. } => out_of_the_gap(ends, zone)? - 1,
        _ => milliseconds(ends.later().ok()?),
    };
    Some((first, last))
}

/// The instant the clock was put forward over the time `skipped` names.
fn out_of_the_gap(skipped: AmbiguousTimestamp, zone: &TimeZone) -> Option<i64> {
    let past = skipped.later().ok()?.checked_add(1.second()).ok()?;
    let transition = zone.preceding(past).next()?;
    Some(milliseconds(transition.timestamp()))
}

/// The two instants the clock of `zone` can mean by the time `into` `day`.
fn local(day: CalendarDay, into: u32, zone: &TimeZone) -> Option<(i64, i64)> {
    let part = |size: u32, most: u32| i8::try_from(into / size % most).ok();
    let nanoseconds = i32::try_from(into % 1000 * 1_000_000).ok()?;
    let time = Time::new(
        part(3_600_000, 24)?,
        part(60_000, 60)?,
        part(1000, 60)?,
        nanoseconds,
    )
    .ok()?;
    let meant = zone.to_ambiguous_timestamp(date(day)?.to_datetime(time));
    let earlier = milliseconds(meant.earlier().ok()?);
    let later = milliseconds(meant.later().ok()?);
    Some((earlier.min(later), later.max(earlier)))
}

fn date(day: CalendarDay) -> Option<Date> {
    day.to_string().parse().ok()
}

/// `at` as a history stores a time: the millisecond it falls in, also before
/// the epoch.
fn milliseconds(at: Timestamp) -> i64 {
    let milliseconds = at.as_nanosecond().div_euclid(1_000_000);
    i64::try_from(milliseconds).expect("a timestamp is within the years a date is written in")
}

/// The start of `day` in UTC, for a day no zone's rules reach.
fn in_utc(day: CalendarDay) -> i64 {
    match AuditMoment::new(format!("{day}T00:00Z")).map(|start| start.read()) {
        Ok(MomentRead::Instant(at)) => at,
        _ => unreachable!("a calendar day has a midnight in UTC"),
    }
}

#[cfg(test)]
mod tests {
    use norn_wire::UtcTime;

    use super::*;

    /// The range `moment` alone includes, in UTC.
    fn range(moment: &str, zone: &str) -> [String; 2] {
        let zone = TimeZone::get(zone).unwrap();
        let moment = AuditMoment::new(moment).unwrap();
        [first(&moment, &zone), last(&moment, &zone)]
            .map(|at| UtcTime::from_unix_ms(at).to_string())
    }

    /// **A day is all of that day where the host runs**, 23 or 25 hours long
    /// where daylight saving changes, and also where that is at midnight or
    /// just before it.
    #[test]
    fn a_day_is_the_whole_local_day() {
        for (day, zone, expected) in [
            (
                "2026-12-21",
                "UTC",
                ["2026-12-21T00:00:00.000Z", "2026-12-21T23:59:59.999Z"],
            ),
            (
                "2026-12-21",
                "Asia/Kolkata",
                ["2026-12-20T18:30:00.000Z", "2026-12-21T18:29:59.999Z"],
            ),
            // 23 hours, then 25.
            (
                "2026-03-29",
                "Europe/Berlin",
                ["2026-03-28T23:00:00.000Z", "2026-03-29T21:59:59.999Z"],
            ),
            (
                "2026-10-25",
                "Europe/Berlin",
                ["2026-10-24T22:00:00.000Z", "2026-10-25T22:59:59.999Z"],
            ),
            // The day began at one, and the one before it ended twice.
            (
                "2024-09-08",
                "America/Santiago",
                ["2024-09-08T04:00:00.000Z", "2024-09-09T02:59:59.999Z"],
            ),
            (
                "2024-04-06",
                "America/Santiago",
                ["2024-04-06T03:00:00.000Z", "2024-04-07T03:59:59.999Z"],
            ),
            // Half past eleven became half past midnight.
            (
                "1919-03-31",
                "America/Toronto",
                ["1919-03-31T04:30:00.000Z", "1919-04-01T03:59:59.999Z"],
            ),
            // A day its zone never had.
            (
                "2011-12-30",
                "Pacific/Apia",
                ["2011-12-30T10:00:00.000Z", "2011-12-30T09:59:59.999Z"],
            ),
        ] {
            assert_eq!(range(day, zone), expected, "{day} in {zone}");
        }
        // Each day begins where the one before it ended.
        for (before, after, zone) in [
            ("2026-10-25", "2026-10-26", "Europe/Berlin"),
            ("2024-04-06", "2024-04-07", "America/Santiago"),
            ("1919-03-30", "1919-03-31", "America/Toronto"),
            ("2011-12-29", "2011-12-31", "Pacific/Apia"),
        ] {
            let zone = TimeZone::get(zone).unwrap();
            let moment = |day| AuditMoment::new(day).unwrap();
            assert_eq!(
                last(&moment(before), &zone) + 1,
                first(&moment(after), &zone)
            );
        }
    }

    /// **A time with an offset is taken as written**, one without is local,
    /// and one the clock shows twice or never leaves nothing out.
    #[test]
    fn a_time_is_local_unless_it_says_otherwise() {
        let once = |time: &str, zone: &str| {
            let [first, last] = range(time, zone);
            assert_eq!(first, last, "{time} in {zone}");
            first
        };
        assert_eq!(
            once("2026-12-21T10:30", "Europe/Berlin"),
            "2026-12-21T09:30:00.000Z"
        );
        assert_eq!(
            once("2026-12-21T10:30:05.250Z", "Asia/Tokyo"),
            "2026-12-21T10:30:05.250Z"
        );
        assert_eq!(
            once("2026-12-21T10:30+02:00", "Asia/Tokyo"),
            "2026-12-21T08:30:00.000Z"
        );
        assert_eq!(
            range("2026-10-25T02:30", "Europe/Berlin"),
            ["2026-10-25T00:30:00.000Z", "2026-10-25T01:30:00.000Z"]
        );
        assert_eq!(
            range("2026-03-29T02:30", "Europe/Berlin"),
            ["2026-03-29T00:30:00.000Z", "2026-03-29T01:30:00.000Z"]
        );
        // Past what a zone's rules reach.
        assert_eq!(
            range("9999-12-31", "Asia/Tokyo")[1],
            "9999-12-31T23:59:59.999Z"
        );
        assert!(range("0000-01-01", "UTC")[0].starts_with("0000-01-01T00:00"));
    }
}
