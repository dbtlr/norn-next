//! Operations an author wrote in YAML.
//!
//! **A YAML plan is read as the JSON it spells.** The YAML is turned into JSON
//! text, and the plan is read from that text by the same reader a JSON plan
//! is, so both formats take one grammar and refuse the same things: a number
//! where text belongs, `null` where a value is required, and an integer that
//! would lose a digit. A plan reader reading YAML directly would instead take
//! `content: 123` and `new_str:` with nothing after it as text.
//!
//! **Input that is already a JSON plan is read as JSON**, whatever its file is
//! called. YAML has no surrogate pair and breaks lines where JSON does not, so
//! reading the same bytes as YAML would refuse or change some of them.
//!
//! **What could be read as something its author did not write is refused**
//! before any value is read ([`refuse_separators`], [`refuse_marks`]): a raw
//! U+0085, U+2028 or U+2029, and every anchor, alias and tag. So is what JSON
//! cannot spell: a key that is not text, a key written twice, `.nan`, an
//! infinity and a second document. A `<<` key is refused too, since other
//! readers merge it. Lists and mappings nest at most [`DEEPEST`] deep.
//!
//! **A resolved plan is not read here.** It is sent back as the JSON a preview
//! answered with, so no field of it is spelled a second way.

use std::collections::HashSet;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::plan::document::{AuthoredPlan, PlanDocument};
use crate::plan::operation::Operation;

/// The most lists and mappings a YAML plan holds one inside another, its own
/// four down to an operation's fields included. No frontmatter comes near it,
/// and it keeps a YAML plan well inside what the host's answer, which wraps
/// the plan in more, can be read back at.
const DEEPEST: usize = 100;

/// Why YAML input was not read as authored operations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum YamlPlanRefusal {
    /// The input is a resolved plan.
    Resolved,
    /// The input is not one YAML document that spells a plan, for this reason.
    Unreadable(String),
}

impl fmt::Display for YamlPlanRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            YamlPlanRefusal::Resolved => formatter.write_str(
                "A resolved plan is not read as YAML. Apply the original JSON preview: save its \
                 report.plan unchanged in a .json file. If this input already is that JSON, pass \
                 --input-format json.",
            ),
            YamlPlanRefusal::Unreadable(reason) => {
                write!(formatter, "Expected one YAML plan document. {reason}")
            }
        }
    }
}

impl std::error::Error for YamlPlanRefusal {}

/// The authored plan `bytes` spell: as JSON where they are a JSON plan, and as
/// one YAML document otherwise.
pub fn read_yaml_plan(bytes: &[u8]) -> Result<AuthoredPlan, YamlPlanRefusal> {
    let unreadable = |reason: String| YamlPlanRefusal::Unreadable(reason);
    // libyaml counts a byte-order mark as a column, which would indent the
    // first line.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match serde_json::from_slice::<PlanDocument>(bytes) {
        Ok(PlanDocument::Operations(plan)) => return Ok(plan),
        Ok(PlanDocument::Resolved(_)) => return Err(YamlPlanRefusal::Resolved),
        Err(_) => {}
    }
    refuse_separators(bytes).map_err(unreadable)?;
    refuse_marks(bytes).map_err(unreadable)?;
    let mut document = Read {
        input: bytes,
        depth: 0,
    }
    .deserialize(serde_yaml::Deserializer::from_slice(bytes))
    .map_err(|e| unreadable(e.to_string()))?;
    let Node::Map(entries) = &document else {
        return Err(unreadable(match document {
            Node::Empty => "The input holds no document.".to_string(),
            _ => "A plan is a mapping of `plan`, `vault` and `operations`.".to_string(),
        }));
    };
    if matches!(entry(entries, "plan"), Some(Node::Text(name)) if name == "resolved") {
        return Err(YamlPlanRefusal::Resolved);
    }
    if document.holds_a_vast_float() {
        Respell(&mut document)
            .deserialize(serde_yaml::Deserializer::from_slice(bytes))
            .map_err(|e| unreadable(e.to_string()))?;
    }
    match serde_json::from_str::<PlanDocument>(&document.json()) {
        Ok(PlanDocument::Operations(plan)) => Ok(plan),
        Ok(PlanDocument::Resolved(_)) => Err(YamlPlanRefusal::Resolved),
        Err(error) => Err(unreadable(located(&document, &error))),
    }
}

/// Refuse a raw U+0085, U+2028 or U+2029, in a comment too. `serde_yaml` ends
/// a line at each, as YAML 1.1 did: the text beside one would lose spaces, and
/// what follows one in a comment would become part of the plan.
fn refuse_separators(bytes: &[u8]) -> Result<(), String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("The input is not UTF-8: {e}."))?;
    let Some(at) = text.find(['\u{85}', '\u{2028}', '\u{2029}']) else {
        return Ok(());
    };
    let line = text[..at].matches('\n').count() + 1;
    let code = text[at..].chars().next().map_or(0, u32::from);
    Err(format!(
        "The input holds a raw U+{code:04X} on line {line}, which YAML can read as a line break. \
         Remove it, or write it as `\\u{code:04x}` inside double quotes."
    ))
}

/// Refuse every anchor, alias and tag, standard tags and unused anchors
/// included. `serde_yaml` follows an alias to the wrong value once an anchor's
/// name is reused, and drops the tags it does not know, and its caller sees
/// neither.
///
/// `&`, `*` and `!` mean something only where a value starts, and are ordinary
/// text anywhere else. So a copy with `*` in place of the other two loads
/// alike, except that each mark in it is an alias, of an anchor that no copy
/// has.
fn refuse_marks(bytes: &[u8]) -> Result<(), String> {
    let skim = |bytes: &[u8]| IgnoredAny::deserialize(serde_yaml::Deserializer::from_slice(bytes));
    let marked: Vec<u8> = bytes
        .iter()
        .map(|byte| {
            if matches!(byte, b'&' | b'!') {
                b'*'
            } else {
                *byte
            }
        })
        .collect();
    let Err(mark) = skim(&marked) else {
        return Ok(());
    };
    // Input that does not load as it stands has that said of it instead.
    skim(bytes).map_err(|e| e.to_string())?;
    let line = mark.location().map_or(1, |location| location.line());
    Err(format!(
        "Line {line} holds an anchor (`&name`), an alias (`*name`) or a tag (`!name`), which a \
         plan cannot hold. Write the value out, and quote text that starts with `&`, `*` or `!`."
    ))
}

/// What the JSON reader said of `document`, naming the operation at fault
/// where one operation fails on its own. Its line and column are positions in
/// the JSON the document was turned into, which no author sees, so they are
/// left out.
fn located(document: &Node, error: &serde_json::Error) -> String {
    let said = |error: &serde_json::Error| {
        let text = error.to_string();
        match text.rfind(" at line ") {
            Some(end) => text[..end].to_string(),
            None => text,
        }
    };
    if let Node::Map(entries) = document
        && let Some(Node::List(operations)) = entry(entries, "operations")
    {
        for (position, operation) in operations.iter().enumerate() {
            if let Err(error) = serde_json::from_str::<Operation>(&operation.json()) {
                return format!("operations[{position}]: {}", said(&error));
            }
        }
    }
    said(error)
}

fn entry<'a>(entries: &'a [(String, Node)], name: &str) -> Option<&'a Node> {
    entries
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value))
}

/// One YAML value, holding only what JSON can spell.
enum Node {
    /// No document at all.
    Empty,
    Null,
    Bool(bool),
    /// The decimal digits, however many there are.
    Integer(String),
    Float(f64),
    Text(String),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
}

/// The magnitude from which `serde_yaml` reads a plain integer as a float:
/// it is past 128 bits.
const VAST: f64 = i128::MAX as f64;

impl Node {
    fn holds_a_vast_float(&self) -> bool {
        match self {
            Node::Float(number) => number.abs() >= VAST,
            Node::List(items) => items.iter().any(Node::holds_a_vast_float),
            Node::Map(entries) => entries.iter().any(|(_, value)| value.holds_a_vast_float()),
            _ => false,
        }
    }

    fn json(&self) -> String {
        let mut json = String::new();
        self.write(&mut json);
        json
    }

    fn write(&self, json: &mut String) {
        match self {
            Node::Empty | Node::Null => json.push_str("null"),
            Node::Bool(flag) => json.push_str(if *flag { "true" } else { "false" }),
            Node::Integer(digits) => json.push_str(digits),
            // A finite float is written with a fraction or an exponent.
            Node::Float(number) => json.push_str(&serde_json::Value::from(*number).to_string()),
            Node::Text(text) => write_text(text, json),
            Node::List(items) => {
                json.push('[');
                for (position, item) in items.iter().enumerate() {
                    if position > 0 {
                        json.push(',');
                    }
                    item.write(json);
                }
                json.push(']');
            }
            Node::Map(entries) => {
                json.push('{');
                for (position, (key, value)) in entries.iter().enumerate() {
                    if position > 0 {
                        json.push(',');
                    }
                    write_text(key, json);
                    json.push(':');
                    value.write(json);
                }
                json.push('}');
            }
        }
    }
}

fn write_text(text: &str, json: &mut String) {
    json.push_str(&serde_json::Value::from(text).to_string());
}

/// Reads one value.
struct Read<'de> {
    input: &'de [u8],
    /// The lists and mappings holding this value.
    depth: usize,
}

impl<'de> Read<'de> {
    /// The reader of a value inside this one.
    fn inner(&self) -> Read<'de> {
        Read {
            input: self.input,
            depth: self.depth,
        }
    }

    /// Count the values one list or mapping holds as inside it.
    fn enter<E: de::Error>(&mut self) -> Result<(), E> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err(E::custom(format_args!(
                "lists and mappings nest more than {DEEPEST} deep"
            )));
        }
        Ok(())
    }

    /// Whether `text`, borrowed from the input, is written without quotes.
    fn is_plain(&self, text: &str) -> bool {
        let start = (text.as_ptr() as usize).checked_sub(self.input.as_ptr() as usize);
        let before = start.and_then(|start| start.checked_sub(1));
        !matches!(
            before.and_then(|before| self.input.get(before)),
            Some(b'"' | b'\'')
        )
    }
}

/// Whether `text` spells a number no double holds, which `serde_yaml` hands
/// over as text.
fn overflows(text: &str) -> bool {
    text.bytes().any(|byte| byte.is_ascii_digit())
        && text.parse::<f64>().is_ok_and(f64::is_infinite)
}

impl<'de> DeserializeSeed<'de> for Read<'de> {
    type Value = Node;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Read<'de> {
    type Value = Node;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a value JSON can spell")
    }

    fn visit_none<E: de::Error>(self) -> Result<Node, E> {
        Ok(Node::Empty)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }

    fn visit_bool<E: de::Error>(self, flag: bool) -> Result<Node, E> {
        Ok(Node::Bool(flag))
    }

    fn visit_i64<E: de::Error>(self, number: i64) -> Result<Node, E> {
        Ok(Node::Integer(number.to_string()))
    }

    fn visit_u64<E: de::Error>(self, number: u64) -> Result<Node, E> {
        Ok(Node::Integer(number.to_string()))
    }

    fn visit_i128<E: de::Error>(self, number: i128) -> Result<Node, E> {
        Ok(Node::Integer(number.to_string()))
    }

    fn visit_u128<E: de::Error>(self, number: u128) -> Result<Node, E> {
        Ok(Node::Integer(number.to_string()))
    }

    fn visit_f64<E: de::Error>(self, number: f64) -> Result<Node, E> {
        if !number.is_finite() {
            return Err(E::custom("a number is finite: never .nan and never .inf"));
        }
        Ok(Node::Float(number))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Node, E> {
        Ok(Node::Text(text.to_string()))
    }

    fn visit_borrowed_str<E: de::Error>(self, text: &'de str) -> Result<Node, E> {
        if overflows(text) && self.is_plain(text) {
            return Err(E::custom(format_args!(
                "`{text}` is past every number: quote it to keep it as text"
            )));
        }
        self.visit_str(text)
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut sequence: A) -> Result<Node, A::Error> {
        self.enter()?;
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element_seed(self.inner())? {
            items.push(item);
        }
        Ok(Node::List(items))
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Node, A::Error> {
        self.enter()?;
        let mut entries = Vec::new();
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key_seed(Key)? {
            if key == "<<" {
                return Err(de::Error::custom(
                    "a `<<` merge key is not read: write the keys out",
                ));
            }
            if !keys.insert(key.clone()) {
                return Err(de::Error::custom(format_args!(
                    "the key `{key}` is written twice"
                )));
            }
            let value = map.next_value_seed(self.inner())?;
            entries.push((key, value));
        }
        Ok(Node::Map(entries))
    }
}

/// Reads a mapping's key, which is text.
struct Key;

impl<'de> DeserializeSeed<'de> for Key {
    type Value = String;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl Visitor<'_> for Key {
    type Value = String;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a key that is text (quote it)")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<String, E> {
        Ok(text.to_string())
    }
}

/// Reads the document again for the spelling of each float past 128 bits: one
/// written as an integer keeps its digits, so the plan reader refuses it as it
/// refuses the same digits in JSON instead of taking a rounded float.
struct Respell<'a>(&'a mut Node);

impl<'de> DeserializeSeed<'de> for Respell<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        if !self.0.holds_a_vast_float() {
            return IgnoredAny::deserialize(deserializer).map(|_| ());
        }
        match self.0 {
            Node::List(_) => deserializer.deserialize_seq(self),
            Node::Map(_) => deserializer.deserialize_map(self),
            _ => deserializer.deserialize_str(self),
        }
    }
}

impl<'de> Visitor<'de> for Respell<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the document read a moment ago")
    }

    fn visit_str<E: de::Error>(self, written: &str) -> Result<(), E> {
        let digits = written.strip_prefix('+').unwrap_or(written);
        let unsigned = digits.strip_prefix('-').unwrap_or(digits);
        if !unsigned.is_empty() && unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
            *self.0 = Node::Integer(digits.to_string());
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<(), A::Error> {
        if let Node::List(items) = self.0 {
            for item in items {
                sequence.next_element_seed(Respell(item))?;
            }
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        if let Node::Map(entries) = self.0 {
            for (_, value) in entries {
                map.next_key::<IgnoredAny>()?;
                map.next_value_seed(Respell(value))?;
            }
        }
        Ok(())
    }
}
