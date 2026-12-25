//! The template grammar creation rules and schema rules are written in.
//!
//! A template is text with tokens in it, and a token is one of these values
//! written between `{{` and `}}`:
//!
//! - `{{seq}}` — the document's sequence number, a plain integer.
//! - `{{var.NAME}}` — a variable the rule declares, supplied when a document
//!   is made.
//! - `{{title}}` — the name of the file the document is written to, without
//!   its folders and its final extension: `notes/v1.2.md` is `v1.2`. It is
//!   not `{{var.title}}`, a variable like any other.
//! - `{{now}}` — the instant of making, in RFC 3339 to the second with the
//!   local offset: `2026-10-01T19:00:00+02:00`.
//! - `{{date}}` — the local calendar day of that instant: `2026-10-01`.
//! - `{{time}}` — the local hour and minute of that instant: `19:00`.
//! - `{{date:FORMAT}}`, `{{time:FORMAT}}` — that instant as Moment.js writes
//!   it under `FORMAT` in one locale ([`super::moment`]). The two names mean
//!   the same: either takes date and time elements. The format runs from the
//!   first `:` to the first `|` outside a closed `[...]`, or to the token's
//!   end; every space in it is text but those before a filter's `|`. `}}`
//!   ends a token wherever it stands, brackets included.
//! - `{{path.NAME}}` — the path segment a schema rule's `match.path` capture
//!   `<NAME>` took in the path of the document being filled.
//! - `{{frontmatter.NAME}}` — the scalar the note a repair route moves holds
//!   under the frontmatter field `NAME`, in the one text form a field value
//!   has ([`AuthoredValue::scalar_text`]). `NAME` is a whole top-level field
//!   name, spaces and dots inside it included.
//! - `{{stem}}` — the current name of the file a repair route moves, without
//!   its folders and its final extension.
//!
//! Any token may carry filters, each after a `|` and applied left to right:
//! `{{var.title | strip_date_prefix | titlecase}}`. Spaces directly around a
//! `|` mean nothing; spaces just inside the braces are refused. The filters:
//!
//! - `slug` — the text as a file-name slug: lowercased words joined by `-`.
//! - `titlecase` — `-` and `_` read as spaces, each word's first character
//!   uppercased, the rest of the word kept, words joined by one space.
//! - `sentencecase` — `unsep`, all of it lowercased, then the first
//!   character uppercased.
//! - `lower`, `upper` — Unicode's full case mapping of the whole text.
//! - `unsep` — each `-` and `_` as one space, nothing collapsed or trimmed.
//! - `strip_date_prefix` — one leading `dddd-dd-dd-` of ASCII digits removed,
//!   whether or not it is a day the calendar has.
//!
//! **The grammar is closed and refused at read.** A token or a filter this
//! grammar does not name, a variable whose name is not an identifier, an empty
//! format, a format on `{{now}}`, and a `{{` with no `}}` after it are
//! refusals when the schema is read, so a template that reads is one every
//! fill understands. There is no escape for a literal `{{`. Any non-empty text
//! is a format, as in Moment, so a template means one text for one set of
//! values and one locale.
//!
//! **Parsing is all this module does at schema read.** Where a token may stand
//! — `{{seq}}` only in a target's file name, `{{title}}` only in a creation
//! rule's body and frontmatter defaults, a variable only where the rule
//! declares it, a path capture only in a schema rule's default or route and
//! only where its own `match.path` captures it, a field or the stem of the
//! moved note only in a route — is the creation rule's or the
//! schema rule's to judge, because it depends on which part of which rule the
//! template is.
//!
//! # Filling
//!
//! [`Template::fill`] turns a template into text from a [`TemplateValues`]:
//! the variables a caller supplied, one [`LocalTimestamp`], the sequence
//! number where one is allocated, the document's title where its path is
//! known, the path captures where a schema rule's match bound them, and the
//! locale where a format needs one. **The
//! title is read from the finished path**, so a caller fills the target first
//! and hands the path back ([`TemplateValues::titled_by`]); the stem is that
//! path's text, with no case or Unicode change. **A fill reads no clock.** The caller reads
//! the clock once and hands the reading over, so every template one plan
//! fills states the same instant, and the same values fill the same text on
//! every machine. A fill here never refuses for what a value holds; what a
//! target's path refuses is [`Target::fill`](super::Target::fill)'s.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_wire::{AuthoredValue, CalendarDay, Captures, DocumentPath, ValueMap, leaf_stem};

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use norn_wire::PathProblem;

use super::moment::{self, Locale};
use super::typed::holds_wikilink;

/// A template's text, read into the literal runs and tokens it is made of.
///
/// The source is kept as written, because it is what `describe` reports and
/// what an author recognizes; the parts are what a fill walks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Template {
    source: String,
    parts: Vec<Part>,
}

/// One run of a template: text taken as written, or a token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Part {
    Literal(String),
    Token(Token),
}

/// One token: the value it stands for, and the filters applied to it in turn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Token {
    pub(crate) slot: Slot,
    pub(crate) filters: Vec<Filter>,
}

/// One change a token's `|` makes to its value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Filter {
    Slug,
    Titlecase,
    Sentencecase,
    Lower,
    Upper,
    Unsep,
    StripDatePrefix,
}

impl Filter {
    /// Every filter, in the order a refusal lists them.
    const ALL: [Filter; 7] = [
        Filter::Slug,
        Filter::Titlecase,
        Filter::Sentencecase,
        Filter::Lower,
        Filter::Upper,
        Filter::Unsep,
        Filter::StripDatePrefix,
    ];

    /// The name the filter is written by.
    const fn name(self) -> &'static str {
        match self {
            Filter::Slug => "slug",
            Filter::Titlecase => "titlecase",
            Filter::Sentencecase => "sentencecase",
            Filter::Lower => "lower",
            Filter::Upper => "upper",
            Filter::Unsep => "unsep",
            Filter::StripDatePrefix => "strip_date_prefix",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Filter::ALL.into_iter().find(|filter| filter.name() == name)
    }

    fn apply(self, text: &str) -> String {
        match self {
            Filter::Slug => slug(text),
            Filter::Titlecase => titlecase(text),
            Filter::Sentencecase => sentencecase(text),
            Filter::Lower => text.to_lowercase(),
            Filter::Upper => text.to_uppercase(),
            Filter::Unsep => unsep(text),
            Filter::StripDatePrefix => strip_date_prefix(text).to_string(),
        }
    }
}

/// The value a token stands for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Slot {
    Seq,
    Var(String),
    Title,
    Now,
    Date,
    Time,
    /// `{{date:FORMAT}}` or `{{time:FORMAT}}`.
    Clock {
        name: ClockName,
        format: String,
    },
    Path(String),
    /// `{{frontmatter.NAME}}`.
    Field(String),
    Stem,
}

/// The name a formatted clock token is written by. Both format alike.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ClockName {
    Date,
    Time,
}

impl ClockName {
    const fn as_str(self) -> &'static str {
        match self {
            ClockName::Date => "date",
            ClockName::Time => "time",
        }
    }
}

impl Template {
    /// Reads `source` into the template it spells, or the reason it spells
    /// none.
    pub fn parse(source: &str) -> Result<Self, TemplateError> {
        let mut parts = Vec::new();
        let mut rest = source;
        let mut offset = 0;
        while let Some(open) = rest.find("{{") {
            if open > 0 {
                parts.push(Part::Literal(rest[..open].to_string()));
            }
            let inner = open + 2;
            let Some(close) = rest[inner..].find("}}") else {
                return Err(TemplateError::Unclosed { at: offset + open });
            };
            parts.push(Part::Token(Token::read(&rest[inner..inner + close])?));
            let consumed = inner + close + 2;
            offset += consumed;
            rest = &rest[consumed..];
        }
        if !rest.is_empty() {
            parts.push(Part::Literal(rest.to_string()));
        }
        Ok(Template {
            source: source.to_string(),
            parts,
        })
    }

    /// The template as it is written.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Every variable a token of this template names, in the order written,
    /// once for each token naming it.
    pub fn variables(&self) -> impl Iterator<Item = &str> {
        self.tokens().filter_map(|token| match &token.slot {
            Slot::Var(name) => Some(name.as_str()),
            _ => None,
        })
    }

    /// Every path capture a token of this template reads, in the order
    /// written, once for each token reading it.
    pub fn path_captures(&self) -> impl Iterator<Item = &str> {
        self.tokens().filter_map(|token| match &token.slot {
            Slot::Path(name) => Some(name.as_str()),
            _ => None,
        })
    }

    /// Every field of the moved note a token of this template reads, in the
    /// order written, once for each token reading it.
    pub fn note_fields(&self) -> impl Iterator<Item = &str> {
        self.tokens().filter_map(|token| match &token.slot {
            Slot::Field(name) => Some(name.as_str()),
            _ => None,
        })
    }

    /// Whether the template holds a token: one that does not is its own text
    /// under every fill.
    pub fn is_templated(&self) -> bool {
        self.tokens().next().is_some()
    }

    /// Whether a token of the template reads the clock: `{{now}}`,
    /// `{{date}}` or `{{time}}`, formatted or not.
    pub fn reads_clock(&self) -> bool {
        self.tokens().any(|token| {
            matches!(
                token.slot,
                Slot::Now | Slot::Date | Slot::Time | Slot::Clock { .. }
            )
        })
    }

    /// Whether a token of the template has a format, which is written in a
    /// locale: its words, its week rule, or the digits it maps.
    pub fn needs_locale(&self) -> bool {
        self.tokens()
            .any(|token| matches!(token.slot, Slot::Clock { .. }))
    }

    /// How many `{{seq}}` tokens the template holds.
    pub fn seq_count(&self) -> usize {
        self.tokens()
            .filter(|token| token.slot == Slot::Seq)
            .count()
    }

    /// The text this template fills to under `values`.
    ///
    /// Every value is taken as it is, after its filters: a body or a
    /// frontmatter string holds whatever it is supplied. A variable `values`
    /// does not supply, `{{seq}}` where it carries no sequence number, and
    /// `{{title}}` where it carries no title, are refused.
    pub fn fill(&self, values: &TemplateValues) -> Result<String, FillError> {
        self.parts.iter().try_fold(String::new(), |mut text, part| {
            match part {
                Part::Literal(literal) => text.push_str(literal),
                Part::Token(token) => text.push_str(&token.fill(values)?),
            }
            Ok(text)
        })
    }

    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub(crate) fn tokens(&self) -> impl Iterator<Item = &Token> {
        self.parts.iter().filter_map(|part| match part {
            Part::Token(token) => Some(token),
            Part::Literal(_) => None,
        })
    }
}

impl Token {
    /// Whether the token reads the note a repair route moves: its fields or
    /// its file name.
    pub(crate) fn reads_moved_note(&self) -> bool {
        matches!(self.slot, Slot::Field(_) | Slot::Stem)
    }

    /// The token's kind alone, which holds no text an author chose: `date` for
    /// `date:YYYY//MM|slug`.
    pub(crate) fn kind(&self) -> &'static str {
        match &self.slot {
            Slot::Seq => "seq",
            Slot::Var(_) => "var",
            Slot::Title => "title",
            Slot::Now => "now",
            Slot::Date => "date",
            Slot::Time => "time",
            Slot::Clock { name, .. } => name.as_str(),
            Slot::Path(_) => "path",
            Slot::Field(_) => "frontmatter",
            Slot::Stem => "stem",
        }
    }

    /// Whether the text this token fills holds a `:` from the clock: a time of
    /// day that no filter slugs away.
    pub(crate) fn writes_colon(&self) -> bool {
        matches!(self.slot, Slot::Now | Slot::Time) && !self.filters.contains(&Filter::Slug)
    }

    /// What the format's own text writes that no path can hold, where no
    /// `slug` takes it out: the `Z` token, whose offset holds `:`, or a
    /// literal `/`, `\` or `:`. A localized format is the locale's to write,
    /// so it is judged when it fills.
    pub(crate) fn format_unfit_for_path(&self) -> Option<char> {
        let Slot::Clock { format, .. } = &self.slot else {
            return None;
        };
        if self.filters.contains(&Filter::Slug) {
            return None;
        }
        if moment::holds_offset_token(format) {
            return Some('Z');
        }
        let own = moment::own_text(format);
        ['/', '\\', ':']
            .into_iter()
            .find(|character| own.contains(*character))
    }

    /// The value this token fills to under `values`, after its filters.
    pub(crate) fn fill(&self, values: &TemplateValues) -> Result<String, FillError> {
        let value = match &self.slot {
            Slot::Seq => values.seq.ok_or(FillError::NoSeq)?.to_string(),
            Slot::Var(name) => values
                .variables
                .get(name)
                .cloned()
                .ok_or_else(|| FillError::MissingVariable { name: name.clone() })?,
            Slot::Title => values.title.clone().ok_or(FillError::NoTitle)?,
            Slot::Now => values.clock()?.rfc3339(),
            Slot::Date => values.clock()?.date(),
            Slot::Time => values.clock()?.time(),
            Slot::Clock { format, .. } => moment::format(
                format,
                values.clock()?,
                values.locale.ok_or(FillError::NoLocale)?,
            ),
            Slot::Path(name) => values
                .captures
                .get(name)
                .map(str::to_string)
                .ok_or_else(|| FillError::MissingCapture { name: name.clone() })?,
            Slot::Field(name) => {
                values
                    .field(name)
                    .map_err(|problem| FillError::UnusableField {
                        name: name.clone(),
                        problem,
                    })?
            }
            Slot::Stem => values.stem.clone().ok_or(FillError::NoStem)?,
        };
        Ok(self
            .filters
            .iter()
            .fold(value, |value, filter| filter.apply(&value)))
    }

    /// Reads the text between a token's braces.
    fn read(inner: &str) -> Result<Self, TemplateError> {
        if inner.starts_with("now:") {
            return Err(TemplateError::NowFormat {
                token: inner.to_string(),
            });
        }
        let formatted = [ClockName::Date, ClockName::Time]
            .into_iter()
            .find_map(|name| Some((name, inner.strip_prefix(name.as_str())?.strip_prefix(':')?)));
        if let Some((name, rest)) = formatted {
            let (mut format, chain) = match moment::format_end(rest) {
                Some(bar) => (&rest[..bar], Some(&rest[bar + 1..])),
                None => (rest, None),
            };
            if chain.is_some() {
                format = format.trim_end_matches(' ');
            }
            if format.is_empty() {
                return Err(TemplateError::EmptyFormat {
                    token: inner.to_string(),
                });
            }
            let slot = Slot::Clock {
                name,
                format: format.to_string(),
            };
            let filters = match chain {
                Some(chain) => Token::read_filters(inner, chain)?,
                None => Vec::new(),
            };
            return Ok(Token { slot, filters });
        }
        let (mut name, chain) = match inner.split_once('|') {
            Some((name, chain)) => (name, Some(chain)),
            None => (inner, None),
        };
        let filters = match chain {
            Some(chain) => {
                name = name.trim_end_matches(' ');
                Token::read_filters(inner, chain)?
            }
            None => Vec::new(),
        };
        let slot = match name {
            "seq" => Slot::Seq,
            "title" => Slot::Title,
            "now" => Slot::Now,
            "date" => Slot::Date,
            "time" => Slot::Time,
            "stem" => Slot::Stem,
            _ if name.starts_with(FIELD_PREFIX) => {
                let field = &name[FIELD_PREFIX.len()..];
                if !is_field_name(field) {
                    return Err(TemplateError::FieldName {
                        name: field.to_string(),
                    });
                }
                Slot::Field(field.to_string())
            }
            _ => match (name.strip_prefix("var."), name.strip_prefix("path.")) {
                (Some(variable), _) if is_identifier(variable) => Slot::Var(variable.to_string()),
                (Some(variable), _) => {
                    return Err(TemplateError::VariableName {
                        name: variable.to_string(),
                    });
                }
                (None, Some(capture)) if is_identifier(capture) => Slot::Path(capture.to_string()),
                (None, Some(capture)) => {
                    return Err(TemplateError::CaptureName {
                        name: capture.to_string(),
                    });
                }
                (None, None) => {
                    return Err(TemplateError::UnknownToken {
                        token: inner.to_string(),
                    });
                }
            },
        };
        Ok(Token { slot, filters })
    }

    /// The filters of `chain`, the text after the first `|` of the token
    /// `inner`.
    fn read_filters(inner: &str, chain: &str) -> Result<Vec<Filter>, TemplateError> {
        let mut filters = Vec::new();
        let mut segments = chain.split('|').peekable();
        while let Some(segment) = segments.next() {
            let mut written = segment.trim_start_matches(' ');
            // Only a space beside a `|` is ignored, so the last filter keeps
            // one before the closing braces and is refused for it.
            if segments.peek().is_some() {
                written = written.trim_end_matches(' ');
            }
            let filter = Filter::named(written).ok_or_else(|| TemplateError::UnknownFilter {
                token: inner.to_string(),
                filter: written.to_string(),
            })?;
            filters.push(filter);
        }
        Ok(filters)
    }
}

/// The token between its braces, its format and whole filter chain with it and
/// no spaces around a `|`: `var.title|strip_date_prefix|titlecase`,
/// `date:MMMM YYYY|lower`.
impl fmt::Display for Token {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.slot {
            Slot::Seq => formatter.write_str("seq")?,
            Slot::Var(name) => write!(formatter, "var.{name}")?,
            Slot::Title => formatter.write_str("title")?,
            Slot::Now => formatter.write_str("now")?,
            Slot::Date => formatter.write_str("date")?,
            Slot::Time => formatter.write_str("time")?,
            Slot::Clock { name, format } => write!(formatter, "{}:{format}", name.as_str())?,
            Slot::Path(name) => write!(formatter, "path.{name}")?,
            Slot::Field(name) => write!(formatter, "{FIELD_PREFIX}{name}")?,
            Slot::Stem => formatter.write_str("stem")?,
        }
        for filter in &self.filters {
            write!(formatter, "|{}", filter.name())?;
        }
        Ok(())
    }
}

/// `text` with `-` and `_` read as spaces, its words split on Unicode
/// whitespace, each word's first character uppercased and the rest of it kept
/// as written, joined by one space.
fn titlecase(text: &str) -> String {
    let words: Vec<String> = unsep(text).split_whitespace().map(capitalized).collect();
    words.join(" ")
}

/// [`unsep`], the whole of it lowercased, then its first character
/// uppercased. Lowercasing first is what reads a letter in its context: `ΟΣ`
/// ends in a final sigma, and `İ` keeps the dot it lowercases to.
fn sentencecase(text: &str) -> String {
    capitalized(&unsep(text).to_lowercase())
}

/// `text` with its first character uppercased by the full mapping, and the
/// rest as it is.
fn capitalized(text: &str) -> String {
    let mut characters = text.chars();
    let Some(first) = characters.next() else {
        return String::new();
    };
    first.to_uppercase().chain(characters).collect()
}

/// `text` with each `-` and `_` one space: no run collapsed, no end trimmed.
fn unsep(text: &str) -> String {
    text.replace(['-', '_'], " ")
}

/// `text` without one leading `dddd-dd-dd-` of ASCII digits. The digits are a
/// shape, not a date: no calendar is asked.
fn strip_date_prefix(text: &str) -> &str {
    const SHAPE: &[u8] = b"dddd-dd-dd-";
    let dated = text.len() >= SHAPE.len()
        && text.bytes().zip(SHAPE).all(|(byte, &shape)| match shape {
            b'd' => byte.is_ascii_digit(),
            _ => byte == shape,
        });
    if dated { &text[SHAPE.len()..] } else { text }
}

/// `text` as a slug: normalized, lowercased, its words kept, and every run of
/// anything else between them one `-`, with none leading or trailing.
///
/// The text is put in Unicode's canonical composition (NFC) first, so text
/// that is canonically equal slugs the same: `cafe` with a combining acute
/// and `café` are one slug. A word is letters, digits and combining marks, all
/// Unicode's, so `Straße` keeps its `ß`, `日本語` its characters, `हिन्दी` its
/// vowel sign and virama, and the dot `İ` lowercases to stays on its `i`. A
/// mark continues the word it follows, and one that follows no word is part
/// of the run between words. The zero-width joiner and non-joiner shape the
/// letters around them and separate nothing, so they are dropped before the
/// text is composed. Text holding no letter and no digit slugs to nothing.
fn slug(text: &str) -> String {
    let mut slug = String::with_capacity(text.len());
    let mut separated = false;
    let joined = text
        .chars()
        .filter(|&character| !matches!(character, '\u{200c}' | '\u{200d}'));
    for character in joined.nfc().flat_map(char::to_lowercase) {
        let in_word = character.is_alphabetic()
            || character.is_numeric()
            || (is_combining_mark(character) && !separated && !slug.is_empty());
        if in_word {
            if separated && !slug.is_empty() {
                slug.push('-');
            }
            separated = false;
            slug.push(character);
        } else {
            separated = true;
        }
    }
    slug
}

/// Whether `name` is a name a variable or a creation rule may have: an ASCII
/// letter or `_`, then ASCII letters, digits, `_` and `-`.
///
/// Conservative on purpose. A name crosses a command line (`new --as task`,
/// `--var project=norn`) and sits inside `{{var.NAME}}`, and a name with
/// spaces, dots, braces or `|` in it would collide with one of those
/// spellings; widening the grammar later breaks no schema that reads today.
pub(crate) fn is_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|rest| rest.is_ascii_alphanumeric() || rest == '_' || rest == '-')
}

/// What a token reading a field of the moved note starts with.
const FIELD_PREFIX: &str = "frontmatter.";

/// Whether a template can name the frontmatter field `name`: any text but an
/// empty one, one a space starts or ends, or one holding a brace. One holding
/// `|` cannot be named either: the bar starts a filter, so no such name reaches
/// this check. A field's name is its author's, so it is read as the note spells
/// it — `Due Date`, `größe` — and never as a path into a nested value.
fn is_field_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && !name.contains(['{', '}'])
}

/// One clock reading in the local zone: the calendar day, the time to the
/// millisecond, and the offset from UTC that zone stood at.
///
/// It is a reading, not a clock. The host reads the clock once for a request
/// and builds one of these; every template a plan fills, and every `today` the
/// request's filters say, reads the same one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalTimestamp {
    day: CalendarDay,
    year: u16,
    month: u8,
    day_of_month: u8,
    hour: u8,
    minute: u8,
    second: u8,
    millisecond: u16,
    offset_minutes: i16,
}

impl LocalTimestamp {
    /// The reading of `year-month-day hour:minute:second` at
    /// `offset_minutes` east of UTC, or the refusal of one no calendar and
    /// clock have: a year outside `0..=9999`, which `{{date}}` cannot write
    /// in four digits; a day the month does not have; a time outside the day
    /// or a leap second; or an offset a day or more from UTC.
    pub fn new(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        offset_minutes: i16,
    ) -> Result<Self, NotALocalTimestamp> {
        let day_of_month = day;
        let day = CalendarDay::new(year.into(), month.into(), day.into());
        let in_clock = hour < 24 && minute < 60 && second < 60;
        let in_offset = offset_minutes.unsigned_abs() < 24 * 60;
        let Some(day) = day.filter(|_| in_clock && in_offset) else {
            return Err(NotALocalTimestamp);
        };
        Ok(LocalTimestamp {
            day,
            year: u16::try_from(year).map_err(|_| NotALocalTimestamp)?,
            month,
            day_of_month,
            hour,
            minute,
            second,
            millisecond: 0,
            offset_minutes,
        })
    }

    /// The same reading, `millisecond` into its second; a reading is made at
    /// none. A millisecond past 999 is refused.
    pub fn with_millisecond(self, millisecond: u16) -> Result<Self, NotALocalTimestamp> {
        if millisecond > 999 {
            return Err(NotALocalTimestamp);
        }
        Ok(LocalTimestamp {
            millisecond,
            ..self
        })
    }

    /// The year, month and day of the month.
    pub(super) fn parts(self) -> (i32, i32, i32) {
        (
            self.year.into(),
            self.month.into(),
            self.day_of_month.into(),
        )
    }

    /// The hour, minute, second and millisecond.
    pub(super) fn clock_parts(self) -> (u8, u8, u8, u16) {
        (self.hour, self.minute, self.second, self.millisecond)
    }

    /// The offset in minutes east of UTC.
    pub(super) fn offset_minutes(self) -> i16 {
        self.offset_minutes
    }

    /// The calendar day in the local zone.
    pub const fn day(self) -> CalendarDay {
        self.day
    }

    /// `{{date}}`: `YYYY-MM-DD`.
    fn date(self) -> String {
        self.day.to_string()
    }

    /// `{{time}}`: `HH:MM`.
    fn time(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// `{{now}}`: RFC 3339 to the second with the local offset, which is
    /// written `+00:00` at UTC rather than `Z`, so every reading states its
    /// offset one way.
    fn rfc3339(self) -> String {
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let offset = self.offset_minutes.unsigned_abs();
        format!(
            "{}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
            self.date(),
            self.hour,
            self.minute,
            self.second,
            offset / 60,
            offset % 60
        )
    }
}

/// A reading no calendar and clock have.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotALocalTimestamp;

impl fmt::Display for NotALocalTimestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "a local timestamp is a day the calendar has in years 0 to 9999, a time inside that day, and an offset less than a day from UTC",
        )
    }
}

impl std::error::Error for NotALocalTimestamp {}

/// What a template is filled from: the variables a caller supplied, one
/// clock reading, the sequence number where one is allocated, the title of a
/// document whose path is known, the path captures where a schema rule's
/// match bound them, the locale a format is written in, and the stem and
/// fields of the note a repair route moves.
#[derive(Clone, Debug)]
pub struct TemplateValues {
    variables: BTreeMap<String, String>,
    at: Option<LocalTimestamp>,
    seq: Option<u64>,
    title: Option<String>,
    captures: Captures,
    locale: Option<Locale>,
    stem: Option<String>,
    fields: Option<ValueMap>,
    link_fields: BTreeSet<String>,
}

impl TemplateValues {
    /// `variables` by name, read at `at`, with no sequence number and no
    /// title.
    pub fn new(variables: BTreeMap<String, String>, at: LocalTimestamp) -> Self {
        TemplateValues::reading(variables, Some(at))
    }

    /// `variables` by name, read at `at` — `None` for values a template
    /// reading no clock token is filled from — with no sequence number and no
    /// title.
    pub fn reading(variables: BTreeMap<String, String>, at: Option<LocalTimestamp>) -> Self {
        TemplateValues {
            variables,
            at,
            seq: None,
            title: None,
            captures: Captures::default(),
            locale: None,
            stem: None,
            fields: None,
            link_fields: BTreeSet::new(),
        }
    }

    /// The same values, with formats written in `locale`: the plan's one
    /// effective locale.
    #[must_use]
    pub fn with_locale(mut self, locale: Locale) -> Self {
        self.locale = Some(locale);
        self
    }

    /// The clock reading, or why a clock token cannot fill.
    fn clock(&self) -> Result<&LocalTimestamp, FillError> {
        self.at.as_ref().ok_or(FillError::NoClock)
    }

    /// The same values, with `captures` the path segments a rule's match
    /// bound.
    #[must_use]
    pub fn with_captures(mut self, captures: Captures) -> Self {
        self.captures = captures;
        self
    }

    /// The same values, numbered `seq`.
    #[must_use]
    pub fn with_seq(mut self, seq: u64) -> Self {
        self.seq = Some(seq);
        self
    }

    /// The same values, titled by the file name of `path`, the finished path
    /// of the document being filled: what `{{title}}` stands for.
    #[must_use]
    pub fn titled_by(mut self, path: &DocumentPath) -> Self {
        self.title = Some(leaf_stem(file_name(path.as_str())).to_string());
        self
    }

    /// The same values, read from the note a repair route moves: `path` where
    /// it stands, whose file name `{{stem}}` stands for, and `fields` what its
    /// frontmatter holds, `None` where it does not read; `link_fields` are
    /// the fields the schema declares `link`.
    #[must_use]
    pub(super) fn moving(
        mut self,
        path: &str,
        fields: Option<ValueMap>,
        link_fields: &BTreeSet<String>,
    ) -> Self {
        self.link_fields.clone_from(link_fields);
        self.stem = Some(leaf_stem(file_name(path)).to_string());
        self.fields = fields;
        self
    }

    /// The one text the moved note holds under `name`, or why it holds none.
    /// A link is refused: the vault's own moves respell one, and the document
    /// it names is not its text. So is a bare value of a field declared
    /// `link`, which a repair writes as the link it names.
    fn field(&self, name: &str) -> Result<String, FieldProblem> {
        let fields = self.fields.as_ref().ok_or(FieldProblem::Unread)?;
        let (_, value) = fields
            .entries()
            .iter()
            .find(|(held, _)| held == name)
            .ok_or(FieldProblem::Missing)?;
        match value {
            AuthoredValue::Null => Err(FieldProblem::Null),
            AuthoredValue::List(_) => Err(FieldProblem::List),
            AuthoredValue::Map(_) => Err(FieldProblem::Map),
            AuthoredValue::String(text) if holds_wikilink(text) => Err(FieldProblem::Link),
            _ if self.link_fields.contains(name) => Err(FieldProblem::DeclaredLink),
            scalar => Ok(scalar.scalar_text().expect("a scalar has a text form")),
        }
    }

    pub(crate) fn seq(&self) -> Option<u64> {
        self.seq
    }
}

/// The last segment of `path`.
pub(super) fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Why a template does not fill.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FillError {
    /// A token names a variable no value is supplied for. A schema read
    /// already holds every variable a rule names to one it declares, so this
    /// is a caller that did not supply a declared one.
    MissingVariable {
        /// The variable, as the rule declares it.
        name: String,
    },
    /// `{{seq}}` is filled with no sequence number supplied.
    NoSeq,
    /// `{{title}}` is filled with no document path to take it from. A schema
    /// read holds `{{title}}` to the templates filled after a document's path
    /// is, so this is a caller that did not supply it.
    NoTitle,
    /// `{{now}}`, `{{date}}` or `{{time}}` is filled with no clock reading
    /// supplied. A clock reading is supplied wherever a template reading
    /// the clock is filled, so this is a caller that did not supply one.
    NoClock,
    /// A formatted clock token is filled with no locale supplied. A locale is
    /// supplied wherever a template with a format is filled, so this is a
    /// caller that did not supply one.
    NoLocale,
    /// A token reads a path capture no value is supplied for. A schema read
    /// already holds every capture a rule's template reads to one its own
    /// `match.path` binds, so this is a caller that did not supply the
    /// binding.
    MissingCapture {
        /// The capture, as the token names it.
        name: String,
    },
    /// `{{stem}}` is filled with no note to take it from. A schema read holds
    /// it to a route, which is always filled for one.
    NoStem,
    /// The moved note holds no one plain value under a field a token reads.
    UnusableField {
        /// The field.
        name: String,
        /// Why its value is not usable.
        problem: FieldProblem,
    },
    /// A value would break the target's path.
    UnsafeValue {
        /// The token between its braces, with its filters:
        /// `var.title|slug`.
        token: String,
        /// The value it filled to, after its filters.
        value: String,
        /// How it would break the path.
        problem: UnsafeValue,
    },
    /// The whole path a target fills to is no document path: a value joined
    /// the literal text beside it into something no single value is, such as
    /// a `..` segment.
    NotADocumentPath {
        /// The path the target fills to, with `{{seq}}` as written where the
        /// target is numbered.
        path: String,
        /// What the document-path grammar refuses in it.
        problem: PathProblem,
    },
    /// A route fills to a path with a file or folder name longer than
    /// 255 bytes, the most the file systems a vault is kept on take.
    NameTooLong {
        /// The name.
        name: String,
    },
    /// A route gives a note a new file name that a wikilink may not reach.
    UnlinkableName {
        /// The name, without its extension.
        name: String,
        /// The field of the note whose value is at fault, where one is.
        field: Option<String>,
    },
}

impl FillError {
    /// The field of the moved note whose value is at fault, where one is.
    pub fn field(&self) -> Option<&str> {
        match self {
            FillError::UnusableField { name, .. } => Some(name),
            FillError::UnlinkableName { field, .. } => field.as_deref(),
            FillError::UnsafeValue { token, .. } => {
                let written = token.strip_prefix(FIELD_PREFIX)?;
                Some(written.split_once('|').map_or(written, |(name, _)| name))
            }
            _ => None,
        }
    }
}

/// Why a frontmatter field of a note gives a template no value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FieldProblem {
    /// The note's frontmatter does not read, so what it holds is unknown.
    Unread,
    /// The note does not hold the field.
    Missing,
    /// The field holds null.
    Null,
    /// The field holds a list.
    List,
    /// The field holds a map.
    Map,
    /// The field's text holds a wikilink.
    Link,
    /// The field is declared `link`, so whatever it holds is, or is to be, a
    /// link.
    DeclaredLink,
}

/// How a value would break a target's path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnsafeValue {
    /// It holds `/` or `\`, so it would name a folder the target does not.
    Separator,
    /// It holds `:`, which is not portable in a file name.
    Colon,
    /// It is `.` or `..`, so it would name the folder it stands in or climb
    /// out of it.
    DotSegment,
    /// It is empty, so it would leave a segment or a file name with nothing
    /// where it stands.
    Empty,
    /// It holds a line break or another control character, which no path
    /// holds.
    ControlCharacter,
}

impl fmt::Display for FillError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FillError::MissingVariable { name } => {
                write!(formatter, "no value is supplied for the variable `{name}`")
            }
            FillError::NoSeq => formatter.write_str("`{{seq}}` is filled with no sequence number"),
            FillError::NoTitle => {
                formatter.write_str("`{{title}}` is filled with no document path")
            }
            FillError::NoClock => {
                formatter.write_str("a clock token is filled with no clock reading")
            }
            FillError::NoLocale => {
                formatter.write_str("a formatted clock token is filled with no locale")
            }
            FillError::MissingCapture { name } => {
                write!(
                    formatter,
                    "no value is supplied for the path capture `{name}`"
                )
            }
            FillError::NoStem => formatter.write_str("`{{stem}}` is filled with no note"),
            FillError::UnusableField { name, problem } => match problem {
                FieldProblem::Unread => write!(
                    formatter,
                    "it reads the field `{name}`, and the note's frontmatter cannot be read"
                ),
                FieldProblem::Missing => write!(
                    formatter,
                    "it reads the field `{name}`, which the note does not hold"
                ),
                problem => {
                    let why = match problem {
                        FieldProblem::List => "is a list",
                        FieldProblem::Map => "is a map",
                        FieldProblem::Link => "holds a wikilink",
                        FieldProblem::DeclaredLink => "is declared `link`",
                        _ => "is empty",
                    };
                    write!(
                        formatter,
                        "it reads the field `{name}`, which {why}, and a route takes one plain value"
                    )
                }
            },
            FillError::UnsafeValue {
                token,
                value,
                problem,
            } => {
                let why = match problem {
                    UnsafeValue::Separator => "holds `/` or `\\`, which would name another folder",
                    UnsafeValue::Colon => "holds `:`, which is not portable in a file name",
                    UnsafeValue::DotSegment => {
                        "is a `.` or `..` segment, which would leave the folder it stands in"
                    }
                    UnsafeValue::Empty => "is empty, which would leave nothing where it stands",
                    UnsafeValue::ControlCharacter => {
                        "holds a line break or another control character, which no path holds"
                    }
                };
                let (value, cut) = shown(value);
                write!(
                    formatter,
                    "`{{{{{token}}}}}` fills the target with `{value}{cut}`, which {why}"
                )
            }
            FillError::NameTooLong { name } => {
                let (name, cut) = shown(name);
                write!(
                    formatter,
                    "it fills to the name `{name}{cut}`, which is longer than the {LONGEST_NAME} bytes a file or folder name may have"
                )
            }
            FillError::UnlinkableName { name, field } => {
                let (name, cut) = shown(name);
                if let Some(field) = field {
                    write!(formatter, "it reads the field `{field}`, and ")?;
                }
                write!(
                    formatter,
                    "it fills to the file name `{name}{cut}`, which a wikilink may not reach: a new name holds no `#`, `|`, `^`, `[`, `]` or `%%`, and no space at either end"
                )
            }
            FillError::NotADocumentPath { path, problem } => {
                write!(
                    formatter,
                    "the target fills to {path:?}, which is no document path: {problem}"
                )
            }
        }
    }
}

impl std::error::Error for FillError {}

/// The most bytes a file or folder name may have on the file systems a vault
/// is kept on.
pub(super) const LONGEST_NAME: usize = 255;

/// `value` as a refusal shows it: whole, or its start and an ellipsis.
fn shown(value: &str) -> (&str, &str) {
    const SHOWN: usize = 80;
    match value.char_indices().nth(SHOWN) {
        Some((cut, _)) => (&value[..cut], "…"),
        None => (value, ""),
    }
}

/// Why text is not a template.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TemplateError {
    /// A `{{` with no `}}` after it. There is no escape for a literal `{{`.
    Unclosed {
        /// The byte offset of the `{{`.
        at: usize,
    },
    /// A token this grammar does not name.
    UnknownToken {
        /// The text between the braces.
        token: String,
    },
    /// A filter the grammar does not name, or an empty one.
    UnknownFilter {
        /// The text between the braces.
        token: String,
        /// The filter, as written after its `|`, without the spaces around
        /// the bar; empty where none is written.
        filter: String,
    },
    /// `{{date:}}` or `{{time:}}`, a format with nothing in it.
    EmptyFormat {
        /// The text between the braces.
        token: String,
    },
    /// `{{now:...}}`, which takes no format.
    NowFormat {
        /// The text between the braces.
        token: String,
    },
    /// `{{var.NAME}}` with a name that is not an identifier.
    VariableName {
        /// The name, as written.
        name: String,
    },
    /// `{{path.NAME}}` with a name that is not an identifier.
    CaptureName {
        /// The name, as written.
        name: String,
    },
    /// `{{frontmatter.NAME}}` with a name no field is read by.
    FieldName {
        /// The name, as written.
        name: String,
    },
}

impl fmt::Display for TemplateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TemplateError::Unclosed { at } => write!(
                formatter,
                "opens a token at byte {at} that no `}}}}` closes, and a template has no literal `{{{{`"
            ),
            TemplateError::UnknownToken { token } => write!(
                formatter,
                "holds `{{{{{token}}}}}`, and a token is `{{{{seq}}}}`, `{{{{var.NAME}}}}`, `{{{{title}}}}`, `{{{{now}}}}`, `{{{{date}}}}`, `{{{{time}}}}`, `{{{{path.NAME}}}}`, `{{{{frontmatter.NAME}}}}` or `{{{{stem}}}}`"
            ),
            TemplateError::UnknownFilter { token, filter } => {
                write!(formatter, "holds `{{{{{token}}}}}`, ")?;
                match filter.as_str() {
                    "" => formatter.write_str("which has an empty filter")?,
                    "slugify" => formatter
                        .write_str("and the slug filter is spelled `slug`, not `slugify`")?,
                    _ => write!(formatter, "whose filter `{filter}` is not one")?,
                }
                let filters: Vec<String> = Filter::ALL
                    .iter()
                    .map(|filter| format!("`{}`", filter.name()))
                    .collect();
                write!(formatter, "; the filters are {}", filters.join(", "))
            }
            TemplateError::EmptyFormat { token } => write!(
                formatter,
                "holds `{{{{{token}}}}}`, whose format is empty; write one, such as `{{{{date:YYYY-MM}}}}`, or leave the `:` out"
            ),
            TemplateError::NowFormat { token } => write!(
                formatter,
                "holds `{{{{{token}}}}}`, and `{{{{now}}}}` takes no format; `{{{{date:FORMAT}}}}` writes the same instant under one"
            ),
            TemplateError::VariableName { name } => write!(
                formatter,
                "names the variable `{name}`, and a variable's name is an ASCII letter or `_` followed by letters, digits, `_` or `-`"
            ),
            TemplateError::CaptureName { name } => write!(
                formatter,
                "reads the path capture `{name}`, and a capture's name is an ASCII letter or `_` followed by letters, digits, `_` or `-`"
            ),
            TemplateError::FieldName { name } => write!(
                formatter,
                "reads the frontmatter field `{name}`, and `{{{{frontmatter.NAME}}}}` takes the field's name as a note writes it, with no brace in it and no space around it"
            ),
        }
    }
}

impl std::error::Error for TemplateError {}
