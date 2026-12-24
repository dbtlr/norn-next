//! Typed frontmatter values, and the one comparison rule every reader uses.
//!
//! A frontmatter value is written as text. What ordering that text has is the
//! vault schema's answer: a field declared a date orders chronologically, a
//! field declared a number orders numerically, and a field nothing declares
//! orders as the text it is. This module is where that answer is applied, so
//! that a sort, a range predicate and a comparison operator cannot come to hold
//! three rules.
//!
//! # The typed value is a projection, and it carries a sort key
//!
//! [`TypedValue`] is totally ordered: equality, [`Ord`] and
//! [`TypedValue::sort_key`] are one relation, so `a == b` exactly where `cmp`
//! answers `Equal` and exactly where the two keys are the same bytes. A
//! `BTreeMap`, a `binary_search` and a `sort_by_key` over this type therefore
//! agree with an equality predicate over the same field. [`TypedValue::cmp`]
//! is what equality is defined from, which is what keeps the three from
//! drifting apart as variants are added.
//!
//! [`TypedValue::sort_key`] is a text encoding whose bytewise order is that
//! same order. **It is what the field pillar's typed column stores** beside a
//! value's raw text, for every value whose key the pinned schema declares with
//! a type that does not order as text, so a typed order is an order over
//! stored text rather than a per-row re-parse. The store compares those keys
//! as bytes and never reads a [`TypedValue`]; the suite holds the key and the
//! comparison equal over a mixed sample, which is what makes the two one
//! order.
//!
//! # The mixed-offset signal
//!
//! A date is written three ways: a calendar day (`2026-03-04`), an instant with
//! an offset (`2026-03-04T09:00:00Z`, `...+02:00`), and a wall-clock reading
//! with no offset at all (`2026-03-04T09:00:00`). The first and third name a
//! time that depends on where the reader is standing; the second names one
//! instant. Comparing an instant against a wall-clock reading is therefore a
//! comparison whose answer depends on a zone nobody stated.
//!
//! The comparison still answers — refusing would make a field unsortable
//! because one document in the vault wrote its dates the other way — and it
//! **signals**, through [`Comparison::signal`]. The rule is exact: the signal
//! is raised when one side carries an offset and the other does not, and never
//! when both do or neither does. Two different fixed offsets are two instants
//! and compare without ambiguity.

use std::cmp::Ordering;
use std::fmt;

use norn_text::{LinkFamily, parse_wikilinks_in_text};
use norn_wire::WrittenDate;

/// The declared type of a frontmatter field.
///
/// Plain rather than extensible: a reader that dispatches on the declared type
/// of a field has to have an answer for every type the schema can declare, and
/// a new member should break that match rather than fall into a default arm
/// that compares the new type as text.
///
/// There are six: text, number, boolean, date, tags and link.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FieldType {
    /// Any string. This is what an undeclared field is read as too, which is
    /// why text is the floor rather than a refusal.
    Text,
    /// A number, ordered numerically.
    Number,
    /// `true` or `false`.
    Boolean,
    /// A calendar day or an instant, ordered chronologically.
    Date,
    /// A set of tag names. The facet decides which names are declared; the type
    /// decides that the field's elements are tags rather than free text.
    Tags,
    /// A wikilink, `[[target]]` and its anchored and aliased forms, written as
    /// a string. Ordered as the text it is written as and compared by
    /// [`link_key`]: the link with its alias dropped.
    Link,
}

impl FieldType {
    /// Every type the vocabulary holds, in declaration order.
    pub const ALL: [FieldType; 6] = [
        FieldType::Text,
        FieldType::Number,
        FieldType::Boolean,
        FieldType::Date,
        FieldType::Tags,
        FieldType::Link,
    ];

    /// The type as the schema spells it.
    pub const fn as_str(self) -> &'static str {
        match self {
            FieldType::Text => "text",
            FieldType::Number => "number",
            FieldType::Boolean => "boolean",
            FieldType::Date => "date",
            FieldType::Tags => "tags",
            FieldType::Link => "link",
        }
    }

    /// Whether this type orders its values as the text they are written as.
    ///
    /// Text does by definition, and so does a tag set, whose elements are read
    /// as text, and so does a link, ordered as written although compared by
    /// its key. A type that orders as text needs no typed sort key: its order
    /// is the raw order, so a declaration of one changes no stored order.
    pub const fn orders_as_text(self) -> bool {
        match self {
            FieldType::Text | FieldType::Tags | FieldType::Link => true,
            FieldType::Number | FieldType::Boolean | FieldType::Date => false,
        }
    }

    /// The type a schema's spelling names, or nothing.
    pub fn named(spelling: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == spelling)
    }

    /// Reads `raw` as this type, or says it is not one.
    ///
    /// The only total arm is [`FieldType::Text`]: every string is text. A
    /// document whose field does not read as its declared type is a fact about
    /// that document, which is why the refusal is a value a caller decides
    /// about rather than an error that stops a derivation.
    pub fn read(self, raw: &str) -> Result<TypedValue, NotThisType> {
        match self {
            FieldType::Text | FieldType::Tags => Ok(TypedValue::Text(raw.to_string())),
            FieldType::Link => link_key(raw)
                .map(TypedValue::Link)
                .ok_or(NotThisType { declared: self }),
            FieldType::Number => raw
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                // **`-0` and `0` are one number.** They are two spellings a
                // vault author writes for the same quantity, and the bit
                // patterns behind them are distinct under the total order
                // below — so the reading normalizes here and the order never
                // has to decide between them.
                .map(|number| if number == 0.0 { 0.0 } else { number })
                .map(TypedValue::Number)
                .ok_or(NotThisType { declared: self }),
            FieldType::Boolean => match raw.trim() {
                "true" => Ok(TypedValue::Boolean(true)),
                "false" => Ok(TypedValue::Boolean(false)),
                _ => Err(NotThisType { declared: self }),
            },
            FieldType::Date => WrittenDate::read(raw)
                .map(DateValue::of)
                .map(TypedValue::Date)
                .ok_or(NotThisType { declared: self }),
        }
    }
}

impl fmt::Display for FieldType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A raw value that does not read as the type its field declares.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotThisType {
    /// The type the field declares, which the value is not.
    pub declared: FieldType,
}

impl fmt::Display for NotThisType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "the value is not {}", self.declared)
    }
}

impl std::error::Error for NotThisType {}

/// Whether a date named an instant, and which one.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Offset {
    /// A calendar day or a wall-clock reading. It names an instant only once a
    /// reader supplies a zone, and no reader here does.
    Unstated,
    /// An explicit offset from UTC, in minutes. `Z` is zero.
    Stated(i32),
}

/// A date or instant, held as the UTC second it names when its offset is
/// applied, and as the offset that was applied.
///
/// A calendar day is the second its midnight would be at offset zero, so a
/// day sorts before every reading inside it and after every reading before it.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DateValue {
    seconds: i64,
    offset: Offset,
}

impl DateValue {
    /// The value a date as written names. [`WrittenDate::read`] is the one
    /// definition of a date, which the day filter reads values by too.
    fn of(written: WrittenDate) -> Self {
        DateValue {
            seconds: written.seconds(),
            offset: written
                .offset_minutes()
                .map_or(Offset::Unstated, Offset::Stated),
        }
    }

    /// The UTC second this value names, reading an unstated offset as zero.
    pub fn seconds(self) -> i64 {
        self.seconds
    }

    /// Whether the written form stated an offset.
    pub fn offset(self) -> Offset {
        self.offset
    }
}

/// One frontmatter value, read under its field's declared type.
///
/// The order is total and is the order every typed read uses. Across variants
/// it is the declaration order below, which matters only for a field whose
/// declaration moved under rows derived before the move: within one declared
/// type every value is one variant.
#[derive(Clone, Debug)]
pub enum TypedValue {
    Text(String),
    Number(f64),
    Boolean(bool),
    Date(DateValue),
    /// A link, as its [`link_key`]: the alias is gone and nothing else is.
    Link(String),
}

/// **Equality is [`Ord`], not a second opinion about it.** Rust requires
/// `a == b` exactly where `cmp` answers `Equal`, and a derived `PartialEq`
/// would not hold that over [`TypedValue::Number`]: IEEE equality calls `-0.0`
/// and `0.0` equal while the total order below separates them. A `BTreeMap`, a
/// `binary_search` or a `sort_by_key` over a type whose two relations disagree
/// is entitled to misbehave, so there is one relation and this is it.
impl PartialEq for TypedValue {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for TypedValue {}

impl Ord for TypedValue {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (TypedValue::Text(left), TypedValue::Text(right)) => left.cmp(right),
            // `total_cmp` rather than `partial_cmp`: the order has to be total
            // for a sort to be a seek, and for equality to be defined from it.
            // The parse refuses the non-finite values that make `partial_cmp`
            // partial and normalizes the negative zero the two orders disagree
            // about, so over every value a reading produces the two answer
            // alike.
            (TypedValue::Number(left), TypedValue::Number(right)) => left.total_cmp(right),
            (TypedValue::Boolean(left), TypedValue::Boolean(right)) => left.cmp(right),
            (TypedValue::Date(left), TypedValue::Date(right)) => left.seconds.cmp(&right.seconds),
            (TypedValue::Link(left), TypedValue::Link(right)) => left.cmp(right),
            (left, right) => left.rank().cmp(&right.rank()),
        }
    }
}

impl PartialOrd for TypedValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl TypedValue {
    /// The variant's position in the cross-variant order.
    const fn rank(&self) -> u8 {
        match self {
            TypedValue::Text(_) => 0,
            TypedValue::Number(_) => 1,
            TypedValue::Boolean(_) => 2,
            TypedValue::Date(_) => 3,
            TypedValue::Link(_) => 4,
        }
    }

    /// Compares two values under the one rule, reporting what the comparison
    /// had to assume.
    pub fn compare(&self, other: &Self) -> Comparison {
        let signal = match (self, other) {
            (TypedValue::Date(left), TypedValue::Date(right))
                if matches!(left.offset, Offset::Stated(_))
                    != matches!(right.offset, Offset::Stated(_)) =>
            {
                Some(ComparisonSignal::MixedOffset)
            }
            _ => None,
        };
        Comparison {
            ordering: self.cmp(other),
            signal,
        }
    }

    /// A text encoding whose bytewise order is [`Ord`]'s order.
    ///
    /// The leading character is the variant's rank, so the cross-variant order
    /// holds in the encoding too. Numbers and dates are encoded as the 64 bits
    /// that order them, which for a float means flipping the sign bit on a
    /// positive value and every bit on a negative one — the standard order-
    /// preserving map — and for a signed integer means biasing it above zero.
    pub fn sort_key(&self) -> String {
        match self {
            TypedValue::Text(text) => format!("0{text}"),
            TypedValue::Number(number) => format!("1{:016x}", orderable_float(*number)),
            TypedValue::Boolean(flag) => format!("2{}", u8::from(*flag)),
            TypedValue::Date(date) => format!("3{:016x}", orderable_integer(date.seconds)),
            TypedValue::Link(key) => format!("4{key}"),
        }
    }
}

/// One comparison's answer and what it had to assume to reach it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Comparison {
    /// The order the two values stand in.
    pub ordering: Ordering,
    /// What the comparison assumed, where it assumed anything.
    pub signal: Option<ComparisonSignal>,
}

/// What a comparison had to assume.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComparisonSignal {
    /// One side stated an offset from UTC and the other did not, so the
    /// unstated side was read at offset zero.
    MixedOffset,
}

impl fmt::Display for ComparisonSignal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ComparisonSignal::MixedOffset => formatter.write_str(
                "one date states an offset from UTC and the other does not, \
                 so the one that does not was read at offset zero",
            ),
        }
    }
}

/// The key a link is compared by, or nothing where `raw` is no link.
///
/// **A string reads as a link when, with no trimming, it is exactly one
/// wikilink and nothing else**: [`norn_text`] finds one link in it, of the
/// wikilink family and not an embed, and that link's token is the whole
/// string. `[[t]]`, `[[t#Heading]]`, `[[t#^block]]` and `[[t|alias]]` read;
/// `t`, `see [[t]]`, `[[a]] [[b]]`, `![[t]]`, `[t](t.md)` and a padded
/// `" [[t]]"` do not. This is the spelling an editor's link property takes,
/// held stricter where the looseness would harm nothing: only syntax is read,
/// so a link to a note that does not exist still reads as a link, and whether
/// it resolves is link health's finding, never a type mismatch.
///
/// **The key is the link as written with its alias dropped**, re-rendered
/// from the parsed link: `[[`, the target with its protocol if it has one,
/// the anchor or block reference after `#` or `#^`, `]]`. Case, anchor and
/// target are kept exactly: `[[Alpha]]` and `[[alpha]]` are two keys, as are
/// `[[alpha]]` and `[[alpha#Plan]]`, `[[alpha]]` and `[[alpha.md]]`, and
/// `[[alpha]]` and `[[projects/alpha]]`. That last is a declared limit, not
/// an oversight: the judge reads one document, so two spellings of one
/// target are told apart because only a vault could say they are one. The
/// padding the parser trims inside the brackets is no part of the key, and
/// neither is an empty anchor or block reference: `[[a#]]` and `[[a]]` are one
/// key. A link naming neither a target nor an anchor, `[[ ]]` or `[[|x]]`, is
/// no link, so a key always reads as a link with the same key.
pub fn link_key(raw: &str) -> Option<String> {
    let [link] = parse_wikilinks_in_text(raw).try_into().ok()?;
    if link.family != LinkFamily::Wikilink || link.embed || link.raw != raw {
        return None;
    }
    // An empty fragment is no fragment, as link resolution reads it.
    let fragment = match (
        link.anchor.as_deref().filter(|anchor| !anchor.is_empty()),
        link.block_ref.as_deref().filter(|block| !block.is_empty()),
    ) {
        (Some(anchor), _) => format!("#{anchor}"),
        (None, Some(block)) => format!("#^{block}"),
        (None, None) => String::new(),
    };
    // A link naming neither a note nor a place in one names nothing, and its
    // key would be `[[]]`, which is itself no link.
    if link.target.is_empty() && fragment.is_empty() {
        return None;
    }
    let protocol = link
        .protocol
        .as_deref()
        .map_or_else(String::new, |scheme| format!("{scheme}://"));
    Some(format!("[[{protocol}{}{fragment}]]", link.target))
}

/// The key a link **a caller names** is compared by, or nothing where `value`
/// names none.
///
/// A filter value on a field declared `link` may be written bare or
/// bracketed: `beta` names what `[[beta]]` names, with [`link_key`]'s rules
/// for both, so `beta#Plan` is `[[beta#Plan]]` and `beta|x` is `[[beta]]`.
/// A bare value holds no bracket, which no note's name does in Obsidian, so a
/// half-written link such as `[[beta` or `beta]]` names nothing rather than
/// a note with a bracket in its name.
///
/// This reads requests only. A stored value is a link where [`link_key`]
/// reads it, and a bare string in a document is no link.
pub fn requested_link_key(value: &str) -> Option<String> {
    if value.contains(['[', ']']) {
        return link_key(value);
    }
    link_key(&format!("[[{value}]]"))
}

/// The address a link **a caller names** is written to, its protocol and its
/// heading or block included, or nothing where `value` names none.
///
/// **A value that is one whole wikilink names what stands inside its
/// brackets**, without its alias. **Any other value is the address itself**, to
/// the byte, so an address a finding shows names that finding's link: a
/// Markdown link's may hold a `|`, a bracket or an outer space, and reading one
/// as a wikilink's text would name another link or none. A blank value, and
/// one holding a link's own syntax without being one whole wikilink, such as
/// `[[beta` or `[beta](beta.md)`, names none.
///
/// A shown address that itself holds that syntax cannot be named: one that is a
/// whole wikilink, as `[x]([[beta]])` shows, reads as the link that wikilink
/// names, and any other names none.
pub fn requested_link_address(value: &str) -> Option<String> {
    if let Some(key) = link_key(value) {
        let address = key.strip_prefix("[[")?.strip_suffix("]]")?;
        return Some(address.to_string());
    }
    let holds_syntax = ["[[", "]]", "]("].iter().any(|mark| value.contains(mark));
    (!holds_syntax && !value.trim().is_empty()).then(|| value.to_string())
}

/// What a link's key starts with where the text inside its brackets starts with
/// `text`, or nothing where no link's could ([`requested_link_text`]).
pub fn requested_link_start(text: &str) -> Option<String> {
    requested_link_text(text).map(|text| format!("[[{text}"))
}

/// What a link's key ends with where the text inside its brackets ends with
/// `text`, or nothing where no link's could ([`requested_link_text`]).
pub fn requested_link_end(text: &str) -> Option<String> {
    requested_link_text(text).map(|text| format!("{text}]]"))
}

/// What a link's key holds where the text inside its brackets holds `text`, or
/// nothing where no link's could.
///
/// That text is the link's target and its fragment, as [`link_key`] writes
/// them: a key drops display text, and an equality compares the fragment, so
/// a text an equality matches whole matches here too. A caller's text holding
/// a bracket or a `|` is refused rather than read as part of a link, as
/// [`requested_link_key`] refuses a half-written one: a `|` starts display
/// text, and a bracket is nearly always a link's own. A target can hold one,
/// as `[[a[b]]` links to `a[b`, and is then matched only by the text around
/// it. A key's own brackets therefore never stand inside a match.
pub fn requested_link_text(text: &str) -> Option<String> {
    (!text.is_empty() && !text.contains(['[', ']', '|'])).then(|| text.to_string())
}

/// Whether `raw` holds a wikilink anywhere in it, an embed included: the
/// text layer parses one link or more out of it ([`link_key`] reads a string
/// that is exactly one).
pub fn holds_wikilink(raw: &str) -> bool {
    !parse_wikilinks_in_text(raw).is_empty()
}

/// The bit pattern whose unsigned order is `number`'s numeric order.
fn orderable_float(number: f64) -> u64 {
    let bits = number.to_bits();
    if number.is_sign_negative() {
        !bits
    } else {
        bits ^ (1 << 63)
    }
}

/// The bit pattern whose unsigned order is `value`'s signed order.
fn orderable_integer(value: i64) -> u64 {
    (value as u64) ^ (1 << 63)
}
