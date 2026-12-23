//! A locale, the record types [`super::data`] is written in, and how a name
//! finds one.

use std::fmt;

use super::data::LOCALES;

/// One locale's words and rules, as Moment holds them.
pub(super) struct LocaleData {
    pub(super) name: &'static str,
    pub(super) months: &'static Names<12>,
    pub(super) months_short: &'static Names<12>,
    pub(super) weekdays: &'static Names<7>,
    pub(super) weekdays_short: &'static [&'static str; 7],
    pub(super) weekdays_min: &'static [&'static str; 7],
    pub(super) week: WeekRule,
    /// In [`super::format::LONG_FORMATS`]' order.
    pub(super) long_formats: &'static [&'static str; 10],
    /// In [`OrdinalKind`]'s order.
    pub(super) ordinals: [&'static Ordinal; 8],
    /// Runs over the minutes of a day: the first minute, the word for `A`
    /// and the word for `a`.
    pub(super) meridiem: &'static [(u16, &'static str, &'static str)],
    pub(super) digits: &'static [char; 10],
    pub(super) comma: char,
    pub(super) eras: &'static [Era],
}

/// A month's or a weekday's words, one list per form, and the rule that picks
/// the form. The first form is the one a format that matches no rule takes.
pub(super) struct Names<const N: usize> {
    pub(super) rule: super::forms::WordForm,
    pub(super) forms: &'static [[&'static str; N]],
}

/// Which day starts a week, and which day of January the first week of a year
/// must hold, as Moment's `dow` and `doy`.
#[derive(Clone, Copy)]
pub(super) struct WeekRule {
    pub(super) dow: i32,
    pub(super) doy: i32,
}

/// The numbers Moment writes ordinals for, in the order
/// [`LocaleData::ordinals`] holds them.
#[derive(Clone, Copy)]
pub(super) enum OrdinalKind {
    Month,
    Quarter,
    Day,
    DayOfYear,
    Weekday,
    Week,
    IsoWeek,
    EraYear,
}

/// The ordinals of one kind: runs of numbers that share an affix, then, from
/// `end`, the last `period` numbers below it repeating.
pub(super) struct Ordinal {
    /// Each run's first number and its affix, in number order.
    pub(super) runs: &'static [(u32, &'static Affix)],
    pub(super) end: u32,
    pub(super) period: u32,
}

/// What stands around a number's digits, or, where `numbered` is false, the
/// whole ordinal in `before`.
pub(super) struct Affix {
    pub(super) before: &'static str,
    pub(super) after: &'static str,
    pub(super) numbered: bool,
}

impl Ordinal {
    pub(super) fn of(&self, number: u32) -> String {
        let at = if number < self.end || self.period == 0 {
            number
        } else {
            self.end - self.period + (number - self.end) % self.period
        };
        let runs = self.runs;
        let found = runs.partition_point(|(start, _)| *start <= at);
        let affix = runs[found.saturating_sub(1)].1;
        if affix.numbered {
            format!("{}{number}{}", affix.before, affix.after)
        } else {
            affix.before.to_string()
        }
    }
}

/// One era: the days it covers, counted from 1970-01-01, and its names. An era
/// that counts backward has `until` below `since`.
pub(super) struct Era {
    pub(super) since: i32,
    pub(super) until: i32,
    pub(super) since_year: i32,
    pub(super) offset: i32,
    pub(super) name: &'static str,
    pub(super) narrow: &'static str,
    pub(super) abbr: &'static str,
}

/// The locales an unknown name's refusal names where none is close to it.
const COMMON: [&str; 8] = ["en", "en-gb", "de", "fr", "es", "pt-br", "ja", "zh-cn"];

/// One of Moment's locales.
#[derive(Clone, Copy)]
pub struct Locale(pub(super) &'static LocaleData);

impl Locale {
    /// English, Moment's default.
    pub fn english() -> Locale {
        Locale::found("en").expect("the data holds `en`")
    }

    /// Every locale, by name.
    pub fn all() -> impl Iterator<Item = Locale> {
        LOCALES.iter().map(Locale)
    }

    /// The locale's name: `en-gb`.
    pub fn name(self) -> &'static str {
        self.0.name
    }

    /// The locale a configured `name` spells, in any letter case; `en-US` is
    /// `en`. There is no fallback: another name is no locale.
    pub fn named(name: &str) -> Option<Locale> {
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "en-us" => Some(Locale::english()),
            _ => Locale::found(&name),
        }
    }

    fn found(name: &str) -> Option<Locale> {
        LOCALES
            .binary_search_by(|data| data.name.cmp(name))
            .ok()
            .map(|at| Locale(&LOCALES[at]))
    }

    /// The locale a host's locale name (`de_DE.UTF-8`, `zh-Hans-CN`) stands
    /// for, resolved as Moment resolves a name: the full tag, then shorter
    /// ones, then `en`. `C`, `POSIX` and an empty name are `en`.
    pub fn of_host(name: &str) -> Locale {
        let (name, modifier) = name.split_once('@').unwrap_or((name, ""));
        let name = name.split('.').next().unwrap_or("");
        let name = name.to_ascii_lowercase().replace('_', "-");
        let modifier = modifier.to_ascii_lowercase();
        let mut parts: Vec<&str> = name.split('-').collect();
        let tagged = |tag: &str| parts.iter().skip(1).any(|part| *part == tag);
        match parts[0] {
            "no" => parts[0] = "nb",
            "sr" if modifier == "latin" || modifier == "latn" || tagged("latn") => {
                return Locale::found("sr").unwrap_or_else(Locale::english);
            }
            "sr" if modifier == "cyrl" || tagged("cyrl") => {
                return Locale::found("sr-cyrl").unwrap_or_else(Locale::english);
            }
            "zh" => {
                let traditional = if tagged("hk") {
                    "zh-hk"
                } else if tagged("mo") {
                    "zh-mo"
                } else {
                    "zh-tw"
                };
                let alias = if tagged("hans") {
                    Some("zh-cn")
                } else if tagged("hant") {
                    Some(traditional)
                } else if tagged("sg") {
                    Some("zh-cn")
                } else {
                    None
                };
                if let Some(locale) = alias.and_then(Locale::found) {
                    return locale;
                }
            }
            _ => {}
        }
        while !parts.is_empty() {
            if let Some(locale) = Locale::found(&parts.join("-")) {
                return locale;
            }
            parts.pop();
        }
        Locale::english()
    }

    /// A few names to suggest in place of `wrong`: those sharing its language
    /// or spelled nearly as it is, else common ones.
    pub(in super::super) fn close_to(wrong: &str) -> Vec<&'static str> {
        let wrong = wrong.to_ascii_lowercase().replace('_', "-");
        let language = wrong.split('-').next().unwrap_or("");
        let close: Vec<&'static str> = LOCALES
            .iter()
            .map(|data| data.name)
            .filter(|name| {
                name.split('-').next() == Some(language)
                    // Every two letters are one edit from many names.
                    || (wrong.len() > 3 && within_one_edit(name, &wrong))
            })
            .take(6)
            .collect();
        if close.is_empty() {
            COMMON.to_vec()
        } else {
            close
        }
    }
}

/// Whether one insertion, deletion or substitution at most turns `a` into `b`.
fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if long.len() - short.len() > 1 {
        return false;
    }
    let same = short.iter().zip(&long).take_while(|(x, y)| x == y).count();
    let skip = usize::from(short.len() == long.len());
    short.get(same + skip..).unwrap_or(&[]) == long.get(same + 1..).unwrap_or(&[])
}

impl PartialEq for Locale {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name()
    }
}

impl Eq for Locale {}

impl fmt::Debug for Locale {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Locale({})", self.name())
    }
}
