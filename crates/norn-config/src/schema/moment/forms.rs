//! Which form of a month or weekday name a format takes: Moment's patterns
//! over the expanded format, each written out as a predicate.

/// The rule that picks a form. Each is one pattern of Moment's locales, which
/// the generator maps by its source text.
#[derive(Clone, Copy)]
pub(super) enum WordForm {
    /// The locale has one form.
    One,
    /// `D[oD]?(\[[^\[\]]*\]|\s)+MMMM?`, Moment's default.
    MonthsInFormat,
    /// `D[oD]?(\s)+MMMM`: `ca`, `oc-lnc`.
    DayThenMonth,
    /// `DD?[o.]?(\[[^\[\]]*\]|\s)+MMMM`: `cs`.
    Czech,
    /// `MMMM(\s)+D[oD]?`: `gom`.
    MonthThenDay,
    /// The default, or `MMMM?(\[[^\[\]]*\]|\s)+D[oD]?`: `lt`.
    Lithuanian,
    /// `dddd HH:mm`: `lt` weekdays.
    LithuanianWeekday,
    /// `D[oD]?(\[[^\[\]]*\]|\s|,)+MMMM?`: `ps`.
    Pashto,
    /// A `D` before the first `MMMM`: `el`.
    Greek,
    /// `D\.? MMMM`: `pl`.
    Polish,
    /// `-MMM-`: `es`, `fy`, `nl` and their kin.
    Hyphenated,
    /// `\[ ?[Ууў] ?(?:мінулую|наступную)? ?\] ?dddd`: `be`.
    Belarusian,
    /// `\[ ?[Вв] ?(?:прошлую|следующую|эту)? ?] ?dddd`: `ru`.
    Russian,
    /// `(წინა|შემდეგ)`: `ka`.
    Georgian,
    /// Accusative after `[в]` or `[у]`, genitive after another bracket: `uk`.
    Ukrainian,
}

impl WordForm {
    /// The index of the form `format`, expanded, takes.
    pub(super) fn of(self, format: &str) -> usize {
        let chosen = match self {
            WordForm::One => false,
            WordForm::MonthsInFormat => months_in_format(format),
            WordForm::DayThenMonth => after_day(format, &[""], Gap::Space, "MMMM"),
            WordForm::Czech => after_day(format, &["", "D"], Gap::Bracketed, "MMMM"),
            WordForm::MonthThenDay => month_then_day(format, "MMMM", Gap::Space),
            WordForm::Lithuanian => {
                months_in_format(format) || month_then_day(format, "MMM", Gap::Bracketed)
            }
            WordForm::LithuanianWeekday => format.contains("dddd HH:mm"),
            WordForm::Pashto => after_day(format, &[""], Gap::Comma, "MMM"),
            WordForm::Greek => format
                .find("MMMM")
                .is_some_and(|month| format[..month].contains('D')),
            WordForm::Polish => format.contains("D MMMM") || format.contains("D. MMMM"),
            WordForm::Hyphenated => format.contains("-MMM-"),
            WordForm::Belarusian => {
                bracketed_weekday(format, &['У', 'у', 'ў'], &["мінулую", "наступную"])
            }
            WordForm::Russian => {
                bracketed_weekday(format, &['В', 'в'], &["прошлую", "следующую", "эту"])
            }
            WordForm::Georgian => format.contains("წინა") || format.contains("შემდეგ"),
            WordForm::Ukrainian => {
                let accusative = ['В', 'в', 'У', 'у'].iter().any(|letter| {
                    format.contains(&format!("[{letter}]dddd"))
                        || format.contains(&format!("[{letter}] dddd"))
                });
                // Every part of Moment's genitive pattern before the `]` is
                // optional, so a closing bracket before the weekday is all it
                // asks for.
                return if accusative {
                    1
                } else if format.contains("]dddd") || format.contains("] dddd") {
                    2
                } else {
                    0
                };
            }
        };
        usize::from(chosen)
    }
}

/// What may stand between a day and a month.
#[derive(Clone, Copy)]
enum Gap {
    /// White space.
    Space,
    /// White space and bracketed text.
    Bracketed,
    /// White space, bracketed text and commas.
    Comma,
}

fn is_space(character: char) -> bool {
    character.is_whitespace() || character == '\u{feff}'
}

/// The text after one or more gaps at the start of `text`, or `None` where
/// none stands there.
fn gaps(text: &str, gap: Gap) -> Option<&str> {
    let mut rest = text;
    loop {
        let mut characters = rest.chars();
        let next = match characters.next() {
            Some(character) if is_space(character) => Some(characters.as_str()),
            Some(',') if matches!(gap, Gap::Comma) => Some(characters.as_str()),
            Some('[') if !matches!(gap, Gap::Space) => {
                let inside = characters.as_str();
                inside
                    .find(['[', ']'])
                    .filter(|&end| inside[end..].starts_with(']'))
                    .map(|end| &inside[end + 1..])
            }
            _ => None,
        };
        match next {
            Some(next) => rest = next,
            None => break,
        }
    }
    (rest.len() < text.len()).then_some(rest)
}

/// Whether some `D`, then one of `more`, an optional `o` or `D` (or `.` for
/// Czech), a gap and `month` stand in `format`.
fn after_day(format: &str, more: &[&str], gap: Gap, month: &str) -> bool {
    let suffixes: &[&str] = if more.len() > 1 {
        &["", "o", "."]
    } else {
        &["", "o", "D"]
    };
    format.match_indices('D').any(|(at, _)| {
        let after = &format[at + 1..];
        more.iter().any(|more| {
            let Some(after) = after.strip_prefix(more) else {
                return false;
            };
            suffixes.iter().any(|suffix| {
                after
                    .strip_prefix(suffix)
                    .and_then(|after| gaps(after, gap))
                    .is_some_and(|after| after.starts_with(month))
            })
        })
    })
}

fn months_in_format(format: &str) -> bool {
    after_day(format, &[""], Gap::Bracketed, "MMM")
}

/// Whether `month`, or for `MMM` also `MMMM`, then a gap and a `D` stand in
/// `format`.
fn month_then_day(format: &str, month: &str, gap: Gap) -> bool {
    format.match_indices(month).any(|(at, _)| {
        let after = &format[at + month.len()..];
        let longer = after.strip_prefix('M').filter(|_| month.len() == 3);
        [Some(after), longer]
            .into_iter()
            .flatten()
            .any(|after| gaps(after, gap).is_some_and(|after| after.starts_with('D')))
    })
}

/// Whether `format` holds `[`, an optional space, one of `letters`, an
/// optional space, one of `words` or nothing, an optional space, `]`, an
/// optional space and `dddd`.
fn bracketed_weekday(format: &str, letters: &[char], words: &[&str]) -> bool {
    fn spaced(text: &str) -> &str {
        text.strip_prefix(' ').unwrap_or(text)
    }
    format.match_indices('[').any(|(at, _)| {
        let rest = spaced(&format[at + 1..]);
        let Some(rest) = rest.strip_prefix(letters) else {
            return false;
        };
        let rest = spaced(rest);
        let rest = words
            .iter()
            .find_map(|word| rest.strip_prefix(word))
            .unwrap_or(rest);
        spaced(rest)
            .strip_prefix(']')
            .is_some_and(|rest| spaced(rest).starts_with("dddd"))
    })
}
