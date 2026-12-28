//! The one clock reading a request's `today` and a plan's templates are read
//! from.
//!
//! A creation rule's `{{now}}`, `{{date}}` and `{{time}}` are local: they
//! state the day and the time where the host runs, and the offset that zone
//! stood at. A filter's `today` is the same local day ([`crate::today`]).
//! `norn-config` fills a template from a [`LocalTimestamp`] it is
//! handed and reads no clock, so the clock is read here, once per request that
//! needs it, and the reading is what every template and every `today` of that
//! request reads.

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use norn_config::schema::{LocalTimestamp, Locale, NotALocalTimestamp};

/// Now, in the system's time zone, or the refusal of a system clock set
/// outside the years 0 to 9999, which `{{date}}` cannot write.
///
/// Two zones read as UTC. A system zone jiff cannot resolve, jiff itself
/// reads as UTC: `TZ=EST5EDT` is one where the zone database holds no
/// `EST5EDT`, which glibc reads as Eastern time and jiff cannot read at all. A
/// zone whose offset is a day or more from UTC, which POSIX allows and
/// RFC 3339 cannot write, reads as UTC here.
///
/// **Read once per request**, and only by one that needs it: a read or a
/// repair whose filters ask for `today` on their first page
/// ([`crate::today`]), and a plan whose `where` targets ask for it or whose
/// creations or repairs fill from it. The planner's expansion of each creation (`crate::planner::rule`) reads
/// it the first time a creation by rule whose templates read a clock token, or
/// a rule default reading one that is proposed for a field or compared with a
/// filled value, asks,
/// and a repair (`crate::planner::repair`) the first time a rule default or a
/// route it fills reads a clock token; every template, default and route of
/// the plan fills from that one reading ([`OneReading`]).
///
/// **The one seam the host reads the clock through, and counted**: each call
/// is one reading, tallied on the account the reading thread works for
/// ([`crate::evidence::count_clock_read`]), so a bar can hold a request to one.
pub(crate) fn local_now() -> Result<LocalTimestamp, NotALocalTimestamp> {
    crate::evidence::count_clock_read();
    local_timestamp(Timestamp::now(), &TimeZone::system())
}

/// A clock a case sets, in place of the machine's: what it reads is counted as
/// a reading of the machine's is.
#[cfg(any(test, feature = "induced-failure"))]
#[derive(Clone)]
pub struct SetClock(std::sync::Arc<std::sync::Mutex<LocalTimestamp>>);

#[cfg(any(test, feature = "induced-failure"))]
impl SetClock {
    /// A clock standing at `now`.
    pub fn at(now: LocalTimestamp) -> Self {
        SetClock(std::sync::Arc::new(std::sync::Mutex::new(now)))
    }

    /// Move the clock to `now`.
    pub fn set(&self, now: LocalTimestamp) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = now;
    }

    pub(crate) fn read(&self) -> LocalTimestamp {
        crate::evidence::count_clock_read();
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The refusal in words of a plan that needs a local time from a clock that
/// gives none: `named` is what could not be filled, as the refusal names it.
/// The one wording a creation, a repair and a read asking for `today` refuse an
/// unreadable clock in.
pub(crate) fn cannot_fill(named: &str) -> String {
    format!(
        "the host's clock cannot be read as a local time {named} can fill: {NotALocalTimestamp}"
    )
}

/// A request's one clock reading: taken from `clock` the first time something
/// asks, and answered from then on, so every part of one request that reads the
/// clock — a filter's `today`, a repair's rule defaults and the creations a
/// plan expands — reads the same instant, and a request nothing of which asks
/// takes none.
///
/// **The host's locale is read the same way** ([`crate::locale`]): the first
/// time a format of a schema naming no `locale` is filled, and never for a
/// plan with none, so one plan writes every format in one locale.
pub(crate) struct OneReading<'c> {
    clock: &'c dyn Fn() -> Result<LocalTimestamp, NotALocalTimestamp>,
    read: std::cell::Cell<Option<Result<LocalTimestamp, NotALocalTimestamp>>>,
    locale: &'c dyn Fn() -> Locale,
    read_locale: std::cell::Cell<Option<Locale>>,
}

impl<'c> OneReading<'c> {
    /// A reading not yet taken from `clock`, and a locale not yet taken from
    /// `locale`.
    pub(crate) fn new(
        clock: &'c dyn Fn() -> Result<LocalTimestamp, NotALocalTimestamp>,
        locale: &'c dyn Fn() -> Locale,
    ) -> Self {
        OneReading {
            clock,
            read: std::cell::Cell::new(None),
            locale,
            read_locale: std::cell::Cell::new(None),
        }
    }

    /// A reading from `clock` for a case whose plan writes no format: reading
    /// the locale fails it.
    #[cfg(test)]
    pub(crate) fn of(clock: &'c dyn Fn() -> Result<LocalTimestamp, NotALocalTimestamp>) -> Self {
        OneReading::new(clock, &|| {
            panic!("a plan writing no format read the locale")
        })
    }

    /// The host's locale, read now where it is not yet.
    pub(crate) fn locale(&self) -> Locale {
        if let Some(read) = self.read_locale.get() {
            return read;
        }
        let read = (self.locale)();
        self.read_locale.set(Some(read));
        read
    }

    /// The reading this request took, or `None` where nothing asked or the clock
    /// gave none.
    pub(crate) fn taken(&self) -> Option<LocalTimestamp> {
        self.read.get()?.ok()
    }

    /// The reading, taken now where none is yet.
    pub(crate) fn get(&self) -> Result<LocalTimestamp, NotALocalTimestamp> {
        if let Some(read) = self.read.get() {
            return read;
        }
        let read = (self.clock)();
        self.read.set(Some(read));
        read
    }
}

/// `instant` as the local reading `zone` gives it, or as UTC gives it where
/// no reading holds what `zone` gives: an offset of a day or more.
fn local_timestamp(
    instant: Timestamp,
    zone: &TimeZone,
) -> Result<LocalTimestamp, NotALocalTimestamp> {
    reading(instant, zone).or_else(|_| reading(instant, &TimeZone::UTC))
}

/// `instant` as the local reading `zone` gives it.
///
/// An offset is read to the minute, the precision `{{now}}` writes it in, and
/// the time is read at that same offset, so the reading always names
/// `instant`. Every offset a zone holds today is a whole number of minutes; an
/// offset with seconds in it (a historical one, or a POSIX zone written so) is
/// truncated toward zero, and the time moves with it.
fn reading(instant: Timestamp, zone: &TimeZone) -> Result<LocalTimestamp, NotALocalTimestamp> {
    let stated = instant.to_zoned_datetime(zone.clone()).offset().seconds() / 60;
    let offset_minutes = i16::try_from(stated).map_err(|_| NotALocalTimestamp)?;
    let at_minutes = Offset::from_seconds(stated * 60).map_err(|_| NotALocalTimestamp)?;
    let local = instant.to_zoned_datetime(TimeZone::fixed(at_minutes));
    let part = |value: i8| u8::try_from(value).map_err(|_| NotALocalTimestamp);
    let millisecond = u16::try_from(local.millisecond()).map_err(|_| NotALocalTimestamp)?;
    LocalTimestamp::new(
        local.year().into(),
        part(local.month())?,
        part(local.day())?,
        part(local.hour())?,
        part(local.minute())?,
        part(local.second())?,
        offset_minutes,
    )?
    .with_millisecond(millisecond)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_config::schema::{Template, TemplateValues};

    use super::*;

    /// `instant` read in `zone`, as `{{now}}` fills it.
    fn now_in(instant: &str, zone: &TimeZone) -> String {
        let instant: Timestamp = instant.parse().expect("an instant");
        Template::parse("{{now}}")
            .expect("a template")
            .fill(&TemplateValues::new(
                BTreeMap::new(),
                local_timestamp(instant, zone).expect("an instant in the years 0 to 9999"),
            ))
            .expect("the template fills")
    }

    /// **One instant reads as its zone's day, time and offset**: DST shifts,
    /// negative and UTC offsets, non-hour minute offsets, sub-minute offsets
    /// truncated to minutes alongside the reading's time, and offsets of a day
    /// or more falling back to UTC.
    #[test]
    fn local_timestamp_formats_zone_offsets_subminute_truncation_and_day_fallback() {
        let berlin = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("a POSIX zone");
        let brasilia = TimeZone::fixed(jiff::tz::offset(-3));
        let india = TimeZone::posix("IST-5:30").expect("a POSIX zone");
        let subminute_east = TimeZone::posix("XXX-5:30:45").expect("a POSIX zone");
        let subminute_west = TimeZone::posix("XXX23:59:59").expect("a POSIX zone");
        let day_east = TimeZone::posix("<+24>-24").expect("a POSIX zone");
        let day_west = TimeZone::posix("<-2430>24:30").expect("a POSIX zone");

        let cases = [
            (
                "berlin summer",
                "2026-10-01T17:00:00Z",
                &berlin,
                "2026-10-01T19:00:00+02:00",
            ),
            (
                "berlin winter",
                "2026-12-31T23:30:45Z",
                &berlin,
                "2027-01-01T00:30:45+01:00",
            ),
            (
                "brasilia",
                "2026-10-01T02:15:09Z",
                &brasilia,
                "2026-09-30T23:15:09-03:00",
            ),
            (
                "utc",
                "2026-10-01T17:00:00Z",
                &TimeZone::UTC,
                "2026-10-01T17:00:00+00:00",
            ),
            (
                "india half-hour",
                "2026-10-01T17:00:00Z",
                &india,
                "2026-10-01T22:30:00+05:30",
            ),
            (
                "subminute east",
                "2026-10-01T17:00:00Z",
                &subminute_east,
                "2026-10-01T22:30:00+05:30",
            ),
            (
                "subminute west",
                "2026-10-01T17:00:00Z",
                &subminute_west,
                "2026-09-30T17:01:00-23:59",
            ),
            (
                "day east fallback",
                "2026-10-01T17:00:00Z",
                &day_east,
                "2026-10-01T17:00:00+00:00",
            ),
            (
                "day west fallback",
                "2026-10-01T17:00:00Z",
                &day_west,
                "2026-10-01T17:00:00+00:00",
            ),
        ];
        for (label, instant, zone, expected) in cases {
            assert_eq!(now_in(instant, zone), expected, "{label}");
        }
    }

    /// **A plan's reading is taken once, the first time it is asked for, and
    /// never where nothing asks.**
    #[test]
    fn a_plans_reading_is_taken_once_and_only_when_asked_for() {
        let reads = std::cell::Cell::new(0);
        let at = LocalTimestamp::new(2026, 10, 1, 9, 30, 15, 120).expect("a reading");
        let clock = || {
            reads.set(reads.get() + 1);
            Ok(at)
        };

        let _ = OneReading::of(&clock);
        assert_eq!(reads.get(), 0);

        let reading = OneReading::of(&clock);
        assert_eq!(reading.get(), Ok(at));
        assert_eq!(reading.get(), Ok(at));
        assert_eq!(reads.get(), 1);
    }

    /// **The system clock reads as the instant it is**: read in the system's
    /// zone, it fills `{{now}}` with that instant, so the offset it states
    /// has the sign that turns the local time back into it.
    #[test]
    fn the_system_clock_reads_as_a_local_timestamp() {
        let before = Timestamp::now();
        let reading = local_now().expect("the system clock reads in the years 0 to 9999");
        let now = Template::parse("{{now}}")
            .expect("a template")
            .fill(&TemplateValues::new(BTreeMap::new(), reading))
            .expect("the template fills");
        let read_back: Timestamp = now.parse().expect("`{{now}}` is RFC 3339");
        let drift = read_back.duration_since(before).abs();
        assert!(
            drift <= jiff::SignedDuration::from_secs(5),
            "`{now}` is {drift:?} from the instant it was read at"
        );
    }
}
