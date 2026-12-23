//! Moment's `format`: the expansion of its localized formats, its tokenizer
//! and each token's text.

use std::borrow::Cow;
use std::fmt::Write as _;

use super::super::template::LocalTimestamp;
use super::calendar::{days_from_civil, week_of_year, weekday};
use super::locale::{Era, Locale, LocaleData, Names, OrdinalKind, WeekRule};

/// The localized formats, in the order a locale's table holds them.
pub(super) const LONG_FORMATS: [&str; 10] = [
    "LTS", "LT", "L", "LL", "LLL", "LLLL", "l", "ll", "lll", "llll",
];

/// What one token writes.
#[derive(Clone, Copy)]
enum Field {
    Month,
    MonthPadded,
    MonthOrdinal,
    MonthShort,
    MonthName,
    Quarter,
    QuarterOrdinal,
    Day,
    DayPadded,
    DayOrdinal,
    DayOfYear,
    DayOfYearPadded,
    DayOfYearOrdinal,
    Weekday,
    WeekdayOrdinal,
    WeekdayMin,
    WeekdayShort,
    WeekdayName,
    LocaleWeekday,
    IsoWeekday,
    WeekdayHourMinute,
    Week,
    WeekPadded,
    WeekOrdinal,
    IsoWeek,
    IsoWeekPadded,
    IsoWeekOrdinal,
    Year,
    YearShort,
    /// `YYYY` and longer: zero-filled to the width, `YYYYYY` with a sign.
    YearFilled(usize),
    EraYear(usize),
    EraYearOrdinal,
    EraAbbr,
    EraName,
    EraNarrow,
    WeekYearShort,
    WeekYear(usize),
    IsoWeekYearShort,
    IsoWeekYear(usize),
    MeridiemUpper,
    MeridiemLower,
    Hour24(usize),
    Hour12(usize),
    Hour1To24(usize),
    HourMinute12,
    HourMinuteSecond12,
    HourMinute24,
    HourMinuteSecond24,
    Minute(usize),
    Second(usize),
    /// `S` to `SSSSSSSSS`: the milliseconds to that many digits.
    Fraction(usize),
    ZoneName,
    Offset(&'static str),
    UnixSeconds,
    UnixMilliseconds,
}

macro_rules! tokens {
    ($($text:literal => $field:expr,)*) => {
        /// Every token the formatter writes a value for.
        pub const TOKENS: &[&str] = &[$($text),*];
        const FIELDS: &[(&str, Field)] = &[$(($text, $field)),*];
    };
}

tokens! {
    "M" => Field::Month, "MM" => Field::MonthPadded, "Mo" => Field::MonthOrdinal,
    "MMM" => Field::MonthShort, "MMMM" => Field::MonthName,
    "Q" => Field::Quarter, "Qo" => Field::QuarterOrdinal,
    "D" => Field::Day, "DD" => Field::DayPadded, "Do" => Field::DayOrdinal,
    "DDD" => Field::DayOfYear, "DDDD" => Field::DayOfYearPadded,
    "DDDo" => Field::DayOfYearOrdinal,
    "d" => Field::Weekday, "do" => Field::WeekdayOrdinal, "dd" => Field::WeekdayMin,
    "ddd" => Field::WeekdayShort, "dddd" => Field::WeekdayName,
    "e" => Field::LocaleWeekday, "E" => Field::IsoWeekday, "eHHmm" => Field::WeekdayHourMinute,
    "w" => Field::Week, "ww" => Field::WeekPadded, "wo" => Field::WeekOrdinal,
    "W" => Field::IsoWeek, "WW" => Field::IsoWeekPadded, "Wo" => Field::IsoWeekOrdinal,
    "Y" => Field::Year, "YY" => Field::YearShort, "YYYY" => Field::YearFilled(4),
    "YYYYY" => Field::YearFilled(5), "YYYYYY" => Field::YearFilled(6),
    "y" => Field::EraYear(1), "yy" => Field::EraYear(2), "yyy" => Field::EraYear(3),
    "yyyy" => Field::EraYear(4), "yo" => Field::EraYearOrdinal,
    "N" => Field::EraAbbr, "NN" => Field::EraAbbr, "NNN" => Field::EraAbbr,
    "NNNN" => Field::EraName, "NNNNN" => Field::EraNarrow,
    "gg" => Field::WeekYearShort, "gggg" => Field::WeekYear(4), "ggggg" => Field::WeekYear(5),
    "GG" => Field::IsoWeekYearShort, "GGGG" => Field::IsoWeekYear(4),
    "GGGGG" => Field::IsoWeekYear(5),
    "A" => Field::MeridiemUpper, "a" => Field::MeridiemLower,
    "H" => Field::Hour24(1), "HH" => Field::Hour24(2),
    "h" => Field::Hour12(1), "hh" => Field::Hour12(2),
    "k" => Field::Hour1To24(1), "kk" => Field::Hour1To24(2),
    "hmm" => Field::HourMinute12, "hmmss" => Field::HourMinuteSecond12,
    "Hmm" => Field::HourMinute24, "Hmmss" => Field::HourMinuteSecond24,
    "m" => Field::Minute(1), "mm" => Field::Minute(2),
    "s" => Field::Second(1), "ss" => Field::Second(2),
    "S" => Field::Fraction(1), "SS" => Field::Fraction(2), "SSS" => Field::Fraction(3),
    "SSSS" => Field::Fraction(4), "SSSSS" => Field::Fraction(5),
    "SSSSSS" => Field::Fraction(6), "SSSSSSS" => Field::Fraction(7),
    "SSSSSSSS" => Field::Fraction(8), "SSSSSSSSS" => Field::Fraction(9),
    "z" => Field::ZoneName, "zz" => Field::ZoneName,
    "Z" => Field::Offset(":"), "ZZ" => Field::Offset(""),
    "X" => Field::UnixSeconds, "x" => Field::UnixMilliseconds,
}

fn field(text: &str) -> Option<Field> {
    FIELDS
        .iter()
        .find(|(token, _)| *token == text)
        .map(|(_, field)| *field)
}

/// What `moment().format(format)` writes in `locale` for a local time at `at`.
pub fn format(format: &str, at: &LocalTimestamp, locale: Locale) -> String {
    let data = locale.0;
    let format = expanded(format, data);
    let reading = Reading::of(at, data);
    let mut text = String::new();
    for piece in pieces(&format) {
        match field(piece) {
            Some(field) => reading.write(field, &format, &mut text),
            None => text.push_str(&literal(piece)),
        }
    }
    // Moment maps digits and commas over the whole result, literals included.
    text.chars()
        .map(|character| match character {
            '0'..='9' => data.digits[character as usize - '0' as usize],
            ',' => data.comma,
            _ => character,
        })
        .collect()
}

/// The text the format's own literals write: what no fill changes.
pub(in super::super) fn own_text(format: &str) -> String {
    pieces(format)
        .filter(|piece| field(piece).is_none())
        .map(literal)
        .collect()
}

/// Whether the format holds `Z`, the offset written with a `:`.
pub(in super::super) fn holds_offset_token(format: &str) -> bool {
    pieces(format).any(|piece| piece == "Z")
}

/// A piece that is no token, as Moment writes it: a bracketed run without its
/// brackets, anything else without its backslashes.
fn literal(piece: &str) -> Cow<'_, str> {
    if piece.find('[').is_some_and(|at| at + 1 < piece.len()) {
        let piece = piece.strip_prefix('[').unwrap_or(piece);
        Cow::Borrowed(piece.strip_suffix(']').unwrap_or(piece))
    } else {
        Cow::Owned(piece.replace('\\', ""))
    }
}

/// Where a format written in a token ends: at its first `|` outside a closed
/// bracketed run, or `None` where it runs to the token's end. An escaped `[`
/// opens no run, and a `[` that never closes is ordinary text.
pub(in super::super) fn format_end(text: &str) -> Option<usize> {
    let mut at = 0;
    while let Some(first) = text[at..].chars().next() {
        let rest = &text[at..];
        if first == '|' {
            return Some(at);
        }
        at += match bracketed(rest) {
            Some(length) => length,
            None if rest.starts_with("\\[") || rest.starts_with("\\\\") => 2,
            None => first.len_utf8(),
        };
    }
    None
}

/// The length of a bracketed run `\[[^\[]*\]` at the start of `text`.
fn bracketed(text: &str) -> Option<usize> {
    let inside = text.strip_prefix('[')?;
    let span = &inside[..inside.find('[').unwrap_or(inside.len())];
    span.rfind(']').map(|end| end + 2)
}

/// Moment's `formattingTokens`: a bracketed run, `\e`, or a token or any one
/// character, either of which a `\` may stand before. A line break matches
/// nothing and is dropped.
pub(super) fn pieces(format: &str) -> impl Iterator<Item = &str> {
    let mut rest = format;
    std::iter::from_fn(move || {
        loop {
            let first = rest.chars().next()?;
            let length = bracketed(rest)
                .or_else(|| rest.starts_with("\\e").then_some(2))
                .or_else(|| {
                    rest.strip_prefix('\\')
                        .and_then(token_length)
                        .map(|length| length + 1)
                })
                .or_else(|| token_length(rest));
            match length {
                Some(length) => {
                    let (piece, after) = rest.split_at(length);
                    rest = after;
                    return Some(piece);
                }
                None => rest = &rest[first.len_utf8()..],
            }
        }
    })
}

/// The length of the token or character at the start of `text`, the longest
/// alternative first, as Moment lists them.
fn token_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let first = text.chars().next()?;
    let run = |most: usize| {
        bytes
            .iter()
            .take(most)
            .take_while(|&&byte| byte == bytes[0])
            .count()
    };
    let second = |wanted: &[u8]| bytes.get(1).is_some_and(|byte| wanted.contains(byte));
    Some(match first {
        'e' if text.starts_with("eHHmm") => 5,
        'H' | 'h' if text[1..].starts_with("mmss") => 5,
        'H' | 'h' if text[1..].starts_with("mm") => 3,
        'M' if second(b"o") => 2,
        'M' => run(4),
        'D' if second(b"o") => 2,
        'D' if text.starts_with("DDDo") => 4,
        'D' => run(4),
        'd' if run(4) > 1 => run(4),
        'd' | 'Q' | 'y' if second(b"o") => 2,
        'y' => run(4),
        'w' if second(b"ow|") => 2,
        'W' if second(b"oW|") => 2,
        'N' => run(5),
        'Y' if run(6) >= 4 => run(6),
        'Y' if run(2) == 2 => 2,
        // `gg(ggg?)?`: two, four or five.
        'g' | 'G' if run(5) >= 4 => run(5),
        'g' | 'G' if run(2) == 2 => 2,
        'h' | 'H' | 'k' | 'm' | 's' | 'z' | 'Z' => run(2),
        'S' => run(9),
        '\n' | '\r' | '\u{2028}' | '\u{2029}' => return None,
        _ => first.len_utf8(),
    })
}

/// Moment's `expandFormat`: each localized format replaced by the locale's,
/// up to six passes.
fn expanded<'a>(format: &'a str, data: &LocaleData) -> Cow<'a, str> {
    let mut format = Cow::Borrowed(format);
    for _ in 0..6 {
        let next = expanded_once(&format, data);
        if next == format {
            break;
        }
        format = Cow::Owned(next);
    }
    format
}

/// The length of a localized format token at the start of `text`.
fn long_length(text: &str) -> Option<usize> {
    if text.starts_with("LTS") {
        return Some(3);
    }
    if text.starts_with("LT") {
        return Some(2);
    }
    let first = text
        .bytes()
        .next()
        .filter(|byte| matches!(byte, b'L' | b'l'))?;
    Some(
        text.bytes()
            .take(4)
            .take_while(|&byte| byte == first)
            .count(),
    )
}

fn expanded_once(format: &str, data: &LocaleData) -> String {
    let mut out = String::with_capacity(format.len());
    let mut rest = format;
    while let Some(first) = rest.chars().next() {
        let (length, replacement) = if let Some(length) = bracketed(rest) {
            (length, None)
        } else if let Some(length) = rest.strip_prefix('\\').and_then(long_length) {
            (length + 1, None)
        } else if let Some(length) = long_length(rest) {
            let token = &rest[..length];
            let at = LONG_FORMATS.iter().position(|long| *long == token);
            (length, at.map(|at| data.long_formats[at]))
        } else {
            (first.len_utf8(), None)
        };
        let (taken, after) = rest.split_at(length);
        out.push_str(replacement.unwrap_or(taken));
        rest = after;
    }
    out
}

/// One reading with the calendar figures its tokens ask for.
struct Reading<'a> {
    at: &'a LocalTimestamp,
    data: &'a LocaleData,
    year: i32,
    month: i32,
    day: i32,
    days: i64,
    day_of_year: i32,
    weekday: i32,
}

/// ISO 8601's week: it starts on Monday, and the first holds January 4.
const ISO_WEEK: WeekRule = WeekRule { dow: 1, doy: 4 };

impl<'a> Reading<'a> {
    fn of(at: &'a LocalTimestamp, data: &'a LocaleData) -> Self {
        let (year, month, day) = at.parts();
        let days = days_from_civil(year, month, day);
        Reading {
            at,
            data,
            year,
            month,
            day,
            days,
            day_of_year: (days - days_from_civil(year, 1, 1)) as i32 + 1,
            weekday: weekday(days),
        }
    }

    /// The era the day falls in.
    fn era(&self) -> Option<&'static Era> {
        let day = self.days;
        self.data.eras.iter().find(|era| {
            let (since, until) = (i64::from(era.since), i64::from(era.until));
            (since..=until).contains(&day) || (until..=since).contains(&day)
        })
    }

    fn era_year(&self) -> i32 {
        self.era().map_or(self.year, |era| {
            let direction = if era.since <= era.until { 1 } else { -1 };
            (self.year - era.since_year) * direction + era.offset
        })
    }

    fn week(&self) -> (i32, f64) {
        week_of_year(self.year, self.day_of_year, self.data.week)
    }

    fn iso_week(&self) -> (i32, f64) {
        week_of_year(self.year, self.day_of_year, ISO_WEEK)
    }

    fn name<const N: usize>(names: &Names<N>, index: i32, format: &str) -> &'static str {
        names.forms[names.rule.of(format)][index as usize]
    }

    fn write(&self, field: Field, format: &str, out: &mut String) {
        let data = self.data;
        let (hour, minute, second, millisecond) = self.at.clock_parts();
        let (hour, minute, second) = (i32::from(hour), i32::from(minute), i32::from(second));
        let hour_12 = if hour % 12 == 0 { 12 } else { hour % 12 };
        let ordinal =
            |kind: OrdinalKind, number: i32| data.ordinals[kind as usize].of(number.unsigned_abs());
        let locale_weekday = (self.weekday + 7 - data.week.dow) % 7;
        let meridiem = || {
            let at = (hour * 60 + minute) as u16;
            let found = data.meridiem.partition_point(|(start, ..)| *start <= at);
            data.meridiem[found.saturating_sub(1)]
        };
        let epoch_milliseconds = || {
            let seconds = self.days * 86_400 + i64::from(hour * 3600 + minute * 60 + second)
                - i64::from(self.at.offset_minutes()) * 60;
            seconds * 1000 + i64::from(millisecond)
        };
        let mut push = |text: &str| out.push_str(text);
        match field {
            Field::Month => push(&self.month.to_string()),
            Field::MonthPadded => push(&filled(self.month, 2)),
            Field::MonthOrdinal => push(&ordinal(OrdinalKind::Month, self.month)),
            Field::MonthShort => push(Self::name(data.months_short, self.month - 1, format)),
            Field::MonthName => push(Self::name(data.months, self.month - 1, format)),
            Field::Quarter => push(&((self.month + 2) / 3).to_string()),
            Field::QuarterOrdinal => push(&ordinal(OrdinalKind::Quarter, (self.month + 2) / 3)),
            Field::Day => push(&self.day.to_string()),
            Field::DayPadded => push(&filled(self.day, 2)),
            Field::DayOrdinal => push(&ordinal(OrdinalKind::Day, self.day)),
            Field::DayOfYear => push(&self.day_of_year.to_string()),
            Field::DayOfYearPadded => push(&filled(self.day_of_year, 3)),
            Field::DayOfYearOrdinal => push(&ordinal(OrdinalKind::DayOfYear, self.day_of_year)),
            Field::Weekday => push(&self.weekday.to_string()),
            Field::WeekdayOrdinal => push(&ordinal(OrdinalKind::Weekday, self.weekday)),
            Field::WeekdayMin => push(data.weekdays_min[self.weekday as usize]),
            Field::WeekdayShort => push(data.weekdays_short[self.weekday as usize]),
            Field::WeekdayName => push(Self::name(data.weekdays, self.weekday, format)),
            Field::LocaleWeekday => push(&locale_weekday.to_string()),
            Field::IsoWeekday => {
                push(&if self.weekday == 0 { 7 } else { self.weekday }.to_string());
            }
            Field::WeekdayHourMinute => push(&format!(
                "{locale_weekday}{}{}",
                filled(hour, 2),
                filled(minute, 2)
            )),
            Field::Week => push(&self.week().1.to_string()),
            Field::WeekPadded => push(&filled_week(self.week().1)),
            // A week that is no whole number is written as it is: the one
            // locale with such a week writes ordinals as the bare number.
            Field::WeekOrdinal => match self.week().1 {
                week if week.fract() == 0.0 => push(&ordinal(OrdinalKind::Week, week as i32)),
                week => push(&week.to_string()),
            },
            Field::IsoWeek => push(&self.iso_week().1.to_string()),
            Field::IsoWeekPadded => push(&filled_week(self.iso_week().1)),
            Field::IsoWeekOrdinal => push(&ordinal(OrdinalKind::IsoWeek, self.iso_week().1 as i32)),
            Field::Year => push(&filled(self.year, 4)),
            Field::YearShort => push(&filled(self.year % 100, 2)),
            Field::YearFilled(width) => {
                if width == 6 && self.year >= 0 {
                    push("+");
                }
                push(&filled(self.year, width));
            }
            Field::EraYear(width) => push(&filled(self.era_year(), width)),
            Field::EraYearOrdinal => push(&ordinal(OrdinalKind::EraYear, self.era_year())),
            Field::EraAbbr => push(self.era().map_or("", |era| era.abbr)),
            Field::EraName => push(self.era().map_or("", |era| era.name)),
            Field::EraNarrow => push(self.era().map_or("", |era| era.narrow)),
            Field::WeekYearShort => push(&filled(self.week().0 % 100, 2)),
            Field::WeekYear(width) => push(&filled(self.week().0, width)),
            Field::IsoWeekYearShort => push(&filled(self.iso_week().0 % 100, 2)),
            Field::IsoWeekYear(width) => push(&filled(self.iso_week().0, width)),
            Field::MeridiemUpper => push(meridiem().1),
            Field::MeridiemLower => push(meridiem().2),
            Field::Hour24(width) => push(&filled(hour, width)),
            Field::Hour12(width) => push(&filled(hour_12, width)),
            Field::Hour1To24(width) => push(&filled(if hour == 0 { 24 } else { hour }, width)),
            Field::HourMinute12 => push(&format!("{hour_12}{}", filled(minute, 2))),
            Field::HourMinuteSecond12 => push(&format!(
                "{hour_12}{}{}",
                filled(minute, 2),
                filled(second, 2)
            )),
            Field::HourMinute24 => push(&format!("{hour}{}", filled(minute, 2))),
            Field::HourMinuteSecond24 => {
                push(&format!("{hour}{}{}", filled(minute, 2), filled(second, 2)))
            }
            Field::Minute(width) => push(&filled(minute, width)),
            Field::Second(width) => push(&filled(second, width)),
            Field::Fraction(width) => {
                // Nothing is read past milliseconds: longer pads with zeros.
                let digits = format!("{millisecond:03}");
                let _ = write!(out, "{:0<width$}", &digits[..width.min(3)]);
            }
            // A local time has no zone name without Moment's timezone add-on.
            Field::ZoneName => {}
            Field::Offset(separator) => {
                let offset = self.at.offset_minutes();
                let sign = if offset < 0 { '-' } else { '+' };
                let offset = offset.unsigned_abs();
                let _ = write!(out, "{sign}{:02}{separator}{:02}", offset / 60, offset % 60);
            }
            Field::UnixSeconds => push(&epoch_milliseconds().div_euclid(1000).to_string()),
            Field::UnixMilliseconds => push(&epoch_milliseconds().to_string()),
        }
    }
}

/// A week number filled to two digits.
fn filled_week(week: f64) -> String {
    format!("{week:0>2}")
}

/// Moment's `zeroFill`: the number's digits filled with zeros to `width`,
/// behind a `-` where it is negative.
fn filled(number: i32, width: usize) -> String {
    let sign = if number < 0 { "-" } else { "" };
    format!("{sign}{:0width$}", number.unsigned_abs())
}
