//! The calendar arithmetic Moment's tokens read, over the proleptic Gregorian
//! calendar.

use super::locale::WeekRule;

/// The days from 1970-01-01 to `year-month-day`. `day` may run past the month,
/// as it does for a week rule's first week.
pub(super) fn days_from_civil(year: i32, month: i32, day: i32) -> i64 {
    let (year, month) = (i64::from(year), i64::from(month));
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468 + i64::from(day) - 1
}

/// The weekday of a day counted from 1970-01-01, a Thursday: Sunday is 0.
pub(super) fn weekday(days: i64) -> i32 {
    (days + 4).rem_euclid(7) as i32
}

fn days_in_year(year: i32) -> i32 {
    (days_from_civil(year + 1, 1, 1) - days_from_civil(year, 1, 1)) as i32
}

/// The `day`th day of January of `year`, as Moment's `createUTCDate` reads it:
/// in the years 0 to 99 a day before January 1 lands in December of `year`
/// itself, a year late. Only `ar-kw`'s week rule asks for such a day, and its
/// week numbers in those years are Moment's, fractions and all.
fn january(year: i32, day: i32) -> i64 {
    if (0..100).contains(&year) && day < 1 {
        days_from_civil(year, 12, 31 + day)
    } else {
        days_from_civil(year, 1, day)
    }
}

/// Where the first week of `year` starts, as days before or after January 1.
fn first_week_offset(year: i32, week: WeekRule) -> i32 {
    let first_week_day = 7 + week.dow - week.doy;
    let in_week = (7 + weekday(january(year, first_week_day)) - week.dow) % 7;
    first_week_day - in_week - 1
}

fn weeks_in_year(year: i32, week: WeekRule) -> f64 {
    let days =
        days_in_year(year) - first_week_offset(year, week) + first_week_offset(year + 1, week);
    f64::from(days) / 7.0
}

/// The week-year and the week of the `day_of_year`th day of `year`. The week
/// is a whole number but in the case [`january`] states.
pub(super) fn week_of_year(year: i32, day_of_year: i32, week: WeekRule) -> (i32, f64) {
    let number = (day_of_year - first_week_offset(year, week) - 1).div_euclid(7) + 1;
    let number = f64::from(number);
    if number < 1.0 {
        (year - 1, number + weeks_in_year(year - 1, week))
    } else if number > weeks_in_year(year, week) {
        (year + 1, number - weeks_in_year(year, week))
    } else {
        (year, number)
    }
}
