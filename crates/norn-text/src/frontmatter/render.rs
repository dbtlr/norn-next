//! Emitting frontmatter bytes, and proving they read back.
//!
//! # Verified or refused
//!
//! Correctness here is decided by the YAML standard, not by a list of
//! hazardous shapes somebody maintains. Every scalar this module emits is
//! re-parsed **in the lexical context it will actually live in** and compared
//! against the value it came from; a rendering that does not reproduce its
//! value exactly is not returned. A string that the YAML 1.2 core schema reads
//! as a number is never written plain, even where this crate's reader keeps it
//! as text, because other tools read the file by the schema. Quoting escalates
//! plain → single → double until one round-trips, and if none does the
//! emission refuses with [`RenderError::NotRoundTrippable`] rather than
//! handing back an unproven render for somebody else to write to disk.
//!
//! Context is load-bearing because the same bytes mean different things in
//! different places. In a block value (`k: <here>`) a comma is an ordinary
//! character; in a flow item (`k: [<here>]`) it splits the item in two, and a
//! bracket makes the whole document unparseable, which takes every field in
//! the block with it. In key position (`<here>: x`) a leading `#` turns the
//! line into a comment, an embedded `: ` splits it into nested mappings, and
//! `123`, `true` and `null` stop being strings.
//!
//! A collection is built from those proven scalars and keys in block style,
//! and is then proven whole: its entry, or its list item, is re-read and
//! compared against the value it came from, so an indentation or nesting
//! mistake refuses the same way a quoting one does.
//!
//! # Minimal by default, and never a downgrade
//!
//! An emission starts at the least-quoted style its origin permits, which is
//! never plain for a string the core schema reads as a number, and climbs only
//! as far as the round-trip demands, so any other plain value stays plain. An
//! explicit quote style is a floor: a single-quoted value is never rewritten
//! plain, and a double-quoted one is never rewritten single.

use std::fmt;

use crate::frontmatter::extract::FRONTMATTER_MAX_BYTES;
use crate::frontmatter::fields::{ValueStyle, reparse_admitted};
use crate::line_ending::LineEnding;
use crate::value::{Mapping, Value};

/// The YAML lexical context a value is emitted into, and proven in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarContext {
    /// A mapping value: `key: <value>`.
    Block,
    /// An item of a block list: `- <value>`.
    Item,
    /// An item of a flow collection: `key: [<scalar>]`.
    Flow,
    /// A mapping key: `<scalar>: value`.
    Key,
}

impl fmt::Display for ScalarContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ScalarContext::Block => "block value",
            ScalarContext::Item => "block-list item",
            ScalarContext::Flow => "flow item",
            ScalarContext::Key => "mapping key",
        })
    }
}

/// Why frontmatter bytes could not be emitted.
#[derive(Debug, Clone, PartialEq)]
pub enum RenderError {
    /// This text cannot be written so that it reads back unchanged in this
    /// context. The refusal that replaces writing an unproven render.
    ///
    /// For a scalar, `text` is the scalar, and no quoting style reads back as
    /// it. For a collection, `text` is the block layout it was written in,
    /// which is the only one this crate writes, and which read back as some
    /// other value.
    NotRoundTrippable {
        text: String,
        context: ScalarContext,
    },
    /// A whole document's frontmatter block would be `bytes` long, past the
    /// `bound` the reader admits, so the document would read as having none.
    PastBound { bytes: usize, bound: usize },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::NotRoundTrippable { text, context } => write!(
                f,
                "{text:?} cannot be written to read back unchanged as a {context}"
            ),
            RenderError::PastBound { bytes, bound } => write!(
                f,
                "the frontmatter block would be {bytes} bytes and the bound is {bound}"
            ),
        }
    }
}

impl std::error::Error for RenderError {}

/// Quoting ranks, ordered by strictness. Escalation only climbs.
const RANK_PLAIN: u8 = 0;
const RANK_SINGLE: u8 = 1;
const RANK_DOUBLE: u8 = 2;

/// The quoting a scalar already carries, and so the floor its replacement is
/// emitted at.
///
/// Only the three scalar spellings exist here, and that is the point: a value
/// written as a block scalar or a collection has no value span, so there is no
/// in-place replacement to render and no way to ask for one. What the field
/// layer cannot name, this layer cannot be handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScalarStyle {
    Plain,
    SingleQuoted,
    DoubleQuoted,
}

impl ScalarStyle {
    /// The scalar spelling `style` carries, or `None` when the style names no
    /// replaceable span.
    pub(crate) fn of(style: ValueStyle) -> Option<Self> {
        match style {
            // A stubbed key has no quoting yet, so its replacement starts at
            // the least-quoted rank like a plain value does.
            ValueStyle::Plain | ValueStyle::EmptyValue => Some(ScalarStyle::Plain),
            ValueStyle::SingleQuoted => Some(ScalarStyle::SingleQuoted),
            ValueStyle::DoubleQuoted => Some(ScalarStyle::DoubleQuoted),
            _ => None,
        }
    }

    fn rank(self) -> u8 {
        match self {
            ScalarStyle::Plain => RANK_PLAIN,
            ScalarStyle::SingleQuoted => RANK_SINGLE,
            ScalarStyle::DoubleQuoted => RANK_DOUBLE,
        }
    }
}

/// A scalar the model holds, borrowed: what a value span or a flow item is
/// written from.
///
/// A collection has no scalar view, so the renderers that write into a span
/// or a flow item cannot be handed one: a collection replaces a field's whole
/// entry ([`render_entry`]) or is a block-list item ([`render_block_item`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scalar<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(&'a str),
}

impl<'a> Scalar<'a> {
    /// The scalar `value` is, or `None` for a collection.
    pub(crate) fn of(value: &'a Value) -> Option<Self> {
        match view(value) {
            View::Scalar(scalar) => Some(scalar),
            View::Sequence(_) | View::Map(_) => None,
        }
    }

    /// The scalars `items` are, or `None` where any of them is a collection.
    pub(crate) fn all(items: &'a [Value]) -> Option<Vec<Self>> {
        items.iter().map(Scalar::of).collect()
    }

    fn to_value(self) -> Value {
        match self {
            Scalar::Null => Value::Null,
            Scalar::Bool(value) => Value::Bool(value),
            Scalar::Int(number) => Value::Int(number),
            Scalar::Float(number) => Value::Float(number),
            Scalar::String(text) => Value::String(text.to_string()),
        }
    }

    /// The scalar spelled at quoting `rank`. A non-string scalar has one
    /// spelling, whatever the rank.
    fn spelled_at(self, rank: u8) -> String {
        match self {
            Scalar::Null => "~".to_string(),
            Scalar::Bool(true) => "true".to_string(),
            Scalar::Bool(false) => "false".to_string(),
            Scalar::Int(number) => number.to_string(),
            Scalar::Float(number) => render_float(number),
            Scalar::String(text) => render_at_rank(text, rank),
        }
    }
}

/// What a value is to a writer: a scalar it spells, or a collection it lays
/// out.
enum View<'a> {
    Scalar(Scalar<'a>),
    Sequence(&'a [Value]),
    Map(&'a Mapping),
}

fn view(value: &Value) -> View<'_> {
    match value {
        Value::Null => View::Scalar(Scalar::Null),
        Value::Bool(value) => View::Scalar(Scalar::Bool(*value)),
        Value::Int(number) => View::Scalar(Scalar::Int(*number)),
        Value::Float(number) => View::Scalar(Scalar::Float(*number)),
        Value::String(text) => View::Scalar(Scalar::String(text)),
        Value::Sequence(items) => View::Sequence(items),
        Value::Map(map) => View::Map(map),
    }
}

/// The bytes that replace a scalar's own bytes, in `context`, with `scalar`,
/// keeping the author's quoting where the new value permits it and upgrading
/// where it does not.
pub(crate) fn render_scalar_in_span(
    scalar: Scalar<'_>,
    original: ScalarStyle,
    context: ScalarContext,
) -> Result<String, RenderError> {
    render_scalar(scalar, original.rank(), context)
}

/// A sequence written inline: `[one, two]`. Each item is verified as a flow
/// item, where a comma splits and a bracket breaks the document.
///
/// Only a flat sequence is written inline: a sequence holding a collection is
/// written in block style ([`render_entry`]) whatever style it replaces.
pub(crate) fn render_flow_sequence(items: &[Scalar<'_>]) -> Result<String, RenderError> {
    Ok(format!("[{}]", render_flow_items(items)?))
}

/// The items of a sequence written inline, `one, two`, without its brackets.
pub(crate) fn render_flow_items(items: &[Scalar<'_>]) -> Result<String, RenderError> {
    let mut out = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&render_scalar(*item, RANK_PLAIN, ScalarContext::Flow)?);
    }
    Ok(out)
}

/// Whether `value` is a sequence or a map.
pub(crate) fn is_collection(value: &Value) -> bool {
    matches!(value, Value::Sequence(_) | Value::Map(_))
}

/// Whether `value` is nested: a map, or a sequence holding a collection.
pub(crate) fn is_nested(value: &Value) -> bool {
    match value {
        Value::Map(_) => true,
        Value::Sequence(items) => items.iter().any(is_collection),
        _ => false,
    }
}

/// A whole `field: <value>` entry, its terminator included, for any value
/// the model holds.
///
/// A scalar is written on the key line at the least quoting that reads back,
/// here and to a tool reading by the core schema.
/// A collection is written in block style, its entries or items two spaces
/// deeper than the key, and each level of nesting two spaces deeper again; an
/// empty one is written `field: []` or `field: {}`, because a bare `field:`
/// line reads back as null, not as the empty collection it was written as.
///
/// A collection's entry is proven whole: it is re-read and refused with
/// [`RenderError::NotRoundTrippable`] unless it reads back as exactly
/// `field` holding `value`.
pub(crate) fn render_entry(
    field: &str,
    value: &Value,
    line_ending: LineEnding,
) -> Result<String, RenderError> {
    let mut out = render_key(field)?;
    out.push(':');
    let value_start = out.len();
    write_value(value, Slot::Key, "", line_ending.as_str(), &mut out)?;
    // A backstop: every scalar and key inside the collection is already
    // proven in its own context, and no input is known to lay out a
    // collection that reads back as another value. It stays because it is
    // `render_document`'s only proof of the whole value: an edit re-reads
    // the document it produces, but nothing re-reads a rendered one.
    if is_collection(value) {
        let read = match reparse_admitted(&out) {
            Some(Value::Map(map)) if map.len() == 1 => map.get(field).cloned(),
            _ => None,
        };
        prove(
            read.as_ref() == Some(value),
            &out[value_start..],
            ScalarContext::Block,
        )?;
    }
    Ok(out)
}

/// One block-list item — `{indent}- item{terminator}` — written as
/// [`render_entry`] writes a value: a scalar at the least quoting that function
/// allows, a collection in block style. A collection's first entry or
/// item shares the `-` line (`- k: v`, `- - a`) and the rest of it sits two
/// spaces past `indent`, so the item is one block whatever it holds.
///
/// The item is proven as an entry is: re-read alone, it is a list holding
/// exactly `item`.
pub(crate) fn render_block_item(
    item: &Value,
    indent: &str,
    terminator: &str,
) -> Result<String, RenderError> {
    let mut out = format!("{indent}-");
    let item_start = out.len();
    write_value(item, Slot::Item, indent, terminator, &mut out)?;
    // A backstop, as in `render_entry`: no input is known to reach it.
    if is_collection(item) {
        let read = match reparse_admitted(&out) {
            Some(Value::Sequence(items)) if items.len() == 1 => items.into_iter().next(),
            _ => None,
        };
        prove(
            read.as_ref() == Some(item),
            &out[item_start..],
            ScalarContext::Item,
        )?;
    }
    Ok(out)
}

/// Where [`write_value`] writes a value: after a mapping key's `:`, or after
/// a block item's `-`.
#[derive(Clone, Copy)]
enum Slot {
    Key,
    Item,
}

/// Write what follows the `:` or the `-` that opens `value`, at `indent` —
/// the indent of the line holding that indicator — its terminator included.
fn write_value(
    value: &Value,
    slot: Slot,
    indent: &str,
    terminator: &str,
    out: &mut String,
) -> Result<(), RenderError> {
    let child = format!("{indent}  ");
    let mut body = String::new();
    // Whether `body` is block lines at `child`, each terminated, rather than
    // one inline value.
    let block = match view(value) {
        View::Sequence([]) => {
            body.push_str("[]");
            false
        }
        View::Map(map) if map.is_empty() => {
            body.push_str("{}");
            false
        }
        View::Sequence(items) => {
            for item in items {
                body.push_str(&child);
                body.push('-');
                write_value(item, Slot::Item, &child, terminator, &mut body)?;
            }
            true
        }
        View::Map(map) => {
            for (key, entry) in map.iter() {
                body.push_str(&child);
                body.push_str(&render_key(key)?);
                body.push(':');
                write_value(entry, Slot::Key, &child, terminator, &mut body)?;
            }
            true
        }
        View::Scalar(scalar) => {
            let context = match slot {
                Slot::Key => ScalarContext::Block,
                Slot::Item => ScalarContext::Item,
            };
            body.push_str(&render_scalar(scalar, RANK_PLAIN, context)?);
            false
        }
    };
    match (slot, block) {
        // Under a key, a block collection starts on the next line.
        (Slot::Key, true) => {
            out.push_str(terminator);
            out.push_str(&body);
        }
        // After a `-`, its first line is the item's own line.
        (Slot::Item, true) => {
            out.push(' ');
            out.push_str(&body[child.len()..]);
        }
        (_, false) => {
            out.push(' ');
            out.push_str(&body);
            out.push_str(terminator);
        }
    }
    Ok(())
}

/// A collection `rendered` as a `context`, refused unless it `reads_back`.
fn prove(reads_back: bool, rendered: &str, context: ScalarContext) -> Result<(), RenderError> {
    if reads_back {
        Ok(())
    } else {
        Err(RenderError::NotRoundTrippable {
            text: rendered.to_string(),
            context,
        })
    }
}

/// A field name in key position, quoted only where the round-trip requires it
/// or the core schema reads the name as a number.
///
/// A plain identifier renders as itself. `#foo` would otherwise become a
/// comment and `a: b` invalid YAML, so both escalate; `123` and `true` escalate
/// because they would stop being strings.
pub(crate) fn render_key(field: &str) -> Result<String, RenderError> {
    render_scalar(Scalar::String(field), RANK_PLAIN, ScalarContext::Key)
}

/// `field` as a key replacing the one in `written`, the bytes before the
/// colon, whose quoting is a floor. Before white space a name ending in `:`
/// needs a quote, or it would end at its own colon.
pub(crate) fn render_key_over(field: &str, written: &str) -> Result<String, RenderError> {
    let floor = match written.as_bytes().first() {
        Some(b'\'') => RANK_SINGLE,
        Some(b'"') => RANK_DOUBLE,
        _ if field.ends_with(':') && written.ends_with([' ', '\t']) => RANK_SINGLE,
        _ => RANK_PLAIN,
    };
    render_scalar(Scalar::String(field), floor, ScalarContext::Key)
}

/// Whether the YAML 1.2 core schema resolves the plain scalar `text` to an
/// integer or a float. The reader behind [`reparse_in_context`] keeps some of
/// these as text (`007`, `+0000`, `1e999`), so the round trip alone would leave
/// them plain for another tool to read as numbers.
fn is_core_number(text: &str) -> bool {
    let digits =
        |text: &str, radix: u32| !text.is_empty() && text.chars().all(|c| c.is_digit(radix));
    if let Some(octal) = text.strip_prefix("0o") {
        return digits(octal, 8);
    }
    if let Some(hex) = text.strip_prefix("0x") {
        return digits(hex, 16);
    }
    if matches!(text, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let mantissa_is_number = match mantissa.split_once('.') {
        Some(("", fraction)) => digits(fraction, 10),
        Some((whole, fraction)) => {
            digits(whole, 10) && (fraction.is_empty() || digits(fraction, 10))
        }
        None => digits(mantissa, 10),
    };
    mantissa_is_number
        && exponent.is_none_or(|exponent| {
            digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent), 10)
        })
}

/// Emit `scalar` at the least-quoted rank at or above `start` that reads back
/// as exactly that scalar in `context`, or refuse. A string that
/// [`is_core_number`] starts above plain. A non-string scalar has one
/// spelling, and it is still verified: a float that rendered as `1` would read
/// back as an integer.
fn render_scalar(
    scalar: Scalar<'_>,
    start: u8,
    context: ScalarContext,
) -> Result<String, RenderError> {
    let value = scalar.to_value();
    let ranks = match scalar {
        Scalar::String(text) if is_core_number(text) => start.max(RANK_SINGLE)..=RANK_DOUBLE,
        Scalar::String(_) => start..=RANK_DOUBLE,
        _ => RANK_PLAIN..=RANK_PLAIN,
    };
    for rank in ranks {
        let rendered = scalar.spelled_at(rank);
        if reparse_in_context(&rendered, context).as_ref() == Some(&value) {
            return Ok(rendered);
        }
    }
    Err(RenderError::NotRoundTrippable {
        text: scalar.spelled_at(RANK_PLAIN),
        context,
    })
}

/// A float spelled so it reads back as a float: `1` would read back as an
/// integer, and YAML spells the non-finite values `.nan`, `.inf` and `-.inf`.
fn render_float(number: f64) -> String {
    if number.is_nan() {
        return ".nan".to_string();
    }
    if number.is_infinite() {
        return if number.is_sign_positive() {
            ".inf".to_string()
        } else {
            "-.inf".to_string()
        };
    }
    format!("{number:?}")
}

fn render_at_rank(text: &str, rank: u8) -> String {
    match rank {
        RANK_PLAIN => text.to_string(),
        RANK_SINGLE => format!("'{}'", text.replace('\'', "''")),
        _ => format!("\"{}\"", escape_double_quoted(text)),
    }
}

/// Read `rendered` back as the value it would be in `context`.
fn reparse_in_context(rendered: &str, context: ScalarContext) -> Option<Value> {
    match context {
        ScalarContext::Block => match reparse_admitted(&format!("k: {rendered}"))? {
            Value::Map(map) if map.len() == 1 => map.get("k").cloned(),
            _ => None,
        },
        ScalarContext::Item => match reparse_admitted(&format!("- {rendered}"))? {
            Value::Sequence(items) if items.len() == 1 => items.into_iter().next(),
            _ => None,
        },
        // A flow item reads back only if it is the sole element: a value that
        // would split on `,` or `]` fails here and escalates to a quote.
        ScalarContext::Flow => match reparse_admitted(&format!("k: [{rendered}]"))? {
            Value::Map(map) if map.len() == 1 => match map.get("k") {
                Some(Value::Sequence(items)) if items.len() == 1 => Some(items[0].clone()),
                _ => None,
            },
            _ => None,
        },
        // A key reads back only if the mapping has exactly the one entry, its
        // value is the sentinel, and its key is a string.
        ScalarContext::Key => match reparse_admitted(&format!("{rendered}: x\n"))? {
            Value::Map(map) if map.len() == 1 => match map.iter().next() {
                Some((key, Value::String(sentinel))) if sentinel == "x" => {
                    Some(Value::String(key.to_string()))
                }
                _ => None,
            },
            _ => None,
        },
    }
}

/// Escape a string for a double-quoted scalar. Double-quoted is the terminal
/// rank, so this has to produce bytes that read back exactly for every input —
/// control characters in particular, which YAML forbids literally inside
/// quotes, and the separators NEL, LS and PS, which fold to a space if left
/// bare.
fn escape_double_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\0' => out.push_str("\\0"),
            '\u{07}' => out.push_str("\\a"),
            '\u{08}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{0b}' => out.push_str("\\v"),
            '\u{0c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '\u{1b}' => out.push_str("\\e"),
            '\u{85}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            // Every remaining control character is at most 0xFF, so two hex
            // digits always suffice.
            ch if ch.is_control() => out.push_str(&format!("\\x{:02X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

/// Write a whole document from scratch: a frontmatter block holding `fields`
/// in the order they are given, then `body`.
///
/// Every line of the block uses `line_ending`, its closing delimiter's line
/// included. The body is written exactly as given — its breaks kept, and a
/// last line it leaves unterminated left so — because a body is the caller's
/// bytes, not the renderer's. Fields are emitted exactly as offered — a
/// null field emits `key: ~`, because whether an unset field belongs in a
/// document is a question about the vault, not about its syntax. A collection
/// emits block style, nested ones two spaces deeper per level, and an empty
/// one emits `key: []` or `key: {}`. Each collection is re-read before it is
/// returned, and one that does not read back refuses with
/// [`RenderError::NotRoundTrippable`]. A block longer than the reader admits
/// ([`FRONTMATTER_MAX_BYTES`]) refuses with [`RenderError::PastBound`], so a
/// document is never written with frontmatter that would read as absent.
pub fn render_document(
    fields: &Mapping,
    body: &str,
    line_ending: LineEnding,
) -> Result<String, RenderError> {
    let terminator = line_ending.as_str();
    let mut block = String::new();
    for (field, value) in fields.iter() {
        block.push_str(&render_entry(field, value, line_ending)?);
    }
    if block.len() > FRONTMATTER_MAX_BYTES {
        return Err(RenderError::PastBound {
            bytes: block.len(),
            bound: FRONTMATTER_MAX_BYTES,
        });
    }
    let mut out = format!("---{terminator}{block}");
    out.push_str("---");
    out.push_str(terminator);
    out.push_str(body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::Scalar;
    use crate::value::{Mapping, Value};

    /// **Only a scalar has a scalar view**, so a collection cannot reach the
    /// renderers that write a value span or a flow item.
    #[test]
    fn a_collection_has_no_scalar_view() {
        assert_eq!(Scalar::of(&Value::Int(1)), Some(Scalar::Int(1)));
        assert_eq!(Scalar::of(&"a".into()), Some(Scalar::String("a")));
        assert_eq!(Scalar::of(&Value::Sequence(Vec::new())), None);
        assert_eq!(Scalar::of(&Value::Map(Mapping::new())), None);
    }
}
