//! The value an author writes into a frontmatter field.
//!
//! **A written value is typed, where a read value is text.** A read answers
//! with [`FieldValue`](crate::FieldValue): the text each leaf is written as,
//! because what that text means is the vault schema's to decide behind the
//! store. A write goes the other way: the author says exactly what the field
//! is to hold — null, a boolean, an integer, a finite number, a string, a list
//! or an ordered map — and the planner writes exactly that, converted one to
//! one into the text layer's value, never coerced by the schema. A value that
//! does not fit the schema is refused by the introduced-violation check, not
//! rewritten. Coercing a string a person typed into a typed value is a
//! surface's, against the field types `describe` reports.
//!
//! **A written value is the plain JSON value of its shape.** `null`, `true`,
//! `3`, `2.5`, `"done"`, `["a","b"]`, `{"k":1}`: there is no tag, because a
//! value's shape is already its kind, and an author writing a field writes it
//! the way the field reads in a document. In JSON a number with no fraction
//! or exponent must fit a signed 64-bit integer, including `-0` as zero.
//! A fraction or exponent always makes a float. Every format refuses `NaN`
//! and infinity. A map keeps the order its keys are written in and refuses
//! a key written twice.
//!
//! **A value a write carries nests at most [`DEEPEST_VALUE`] lists and maps.**
//! A read spends two levels of JSON on each level of a value, and an answer
//! holds a plan inside more of its own, so a deeper value could be written and
//! then not shown. The limit is on what a request sends, never on
//! [`AuthoredValue`] itself: an answer also shows values that a schema's
//! template holds, which nest as deep as their author wrote them.

use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

/// A finite floating-point number. In JSON a fraction or an exponent
/// distinguishes it from an integer.
///
/// On the wire a float is the number itself: `2.5`.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct FiniteFloat(f64);

impl FiniteFloat {
    /// `number` as a finite float, or the reason it is none.
    pub fn new(number: f64) -> Result<Self, NonFiniteFloat> {
        if number.is_finite() {
            Ok(FiniteFloat(number))
        } else {
            Err(NonFiniteFloat)
        }
    }

    /// The float as the number it is, which is finite by construction.
    pub const fn get(self) -> f64 {
        self.0
    }

    /// **The one spelling of a float as text**: plain decimal digits, no
    /// exponent whatever the magnitude, the shortest that reads back to the
    /// same double, and a fraction always kept — `1.0`, never `1`, which
    /// would read as an integer.
    ///
    /// The store's canonical projection and its field rows' raw text write a
    /// float by it, and a schema's rule reads a float's text by it, so a value
    /// compared in either place says the same digits.
    pub fn canonical_text(self) -> String {
        let mut written = self.0.to_string();
        if !written.contains('.') {
            written.push_str(".0");
        }
        written
    }
}

// A finite float's equality is reflexive — the one value that breaks `f64`'s,
// `NaN`, cannot be built — so equality is an equivalence here.
impl Eq for FiniteFloat {}

impl fmt::Display for FiniteFloat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

impl Serialize for FiniteFloat {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_f64(self.0)
    }
}

impl<'de> Deserialize<'de> for FiniteFloat {
    /// A float arrives as a number and is read through the constructor, so
    /// `NaN` and an infinity are refused.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let number = f64::deserialize(deserializer)?;
        FiniteFloat::new(number).map_err(de::Error::custom)
    }
}

impl JsonSchema for FiniteFloat {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("FiniteFloat")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::FiniteFloat")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "number",
            "description": "A finite floating-point number written with a fraction or exponent.",
        })
    }
}

/// A number that is `NaN` or an infinity, which no written value holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NonFiniteFloat;

impl fmt::Display for NonFiniteFloat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a written float is finite: never NaN and never an infinity")
    }
}

impl std::error::Error for NonFiniteFloat {}

/// The entries of a written map, in the order they are written, each key
/// once.
///
/// On the wire a map is the JSON object itself: `{"owner":"drew","rank":2}`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ValueMap(Vec<(String, AuthoredValue)>);

impl ValueMap {
    /// The map holding `entries` in the order given, or the key written
    /// twice.
    pub fn new(
        entries: impl IntoIterator<Item = (String, AuthoredValue)>,
    ) -> Result<Self, DuplicateKey> {
        let mut map = ValueMap(Vec::new());
        for (key, value) in entries {
            map.insert(key, value)?;
        }
        Ok(map)
    }

    /// The map `value` is, refusing any other value.
    fn held_by<E: de::Error>(value: AuthoredValue) -> Result<Self, E> {
        match value {
            AuthoredValue::Map(map) => Ok(map),
            _ => Err(E::custom("a written map is an object")),
        }
    }

    /// Append `value` under `key`, refusing a key the map already holds.
    fn insert(&mut self, key: String, value: AuthoredValue) -> Result<(), DuplicateKey> {
        if self.0.iter().any(|(held, _)| *held == key) {
            return Err(DuplicateKey(key));
        }
        self.0.push((key, value));
        Ok(())
    }

    /// The entries, in the order they are written.
    pub fn entries(&self) -> &[(String, AuthoredValue)] {
        &self.0
    }

    /// The entries, in the order they are written, taken out of the map.
    pub fn into_entries(self) -> Vec<(String, AuthoredValue)> {
        self.0
    }

    /// Whether the map holds no entry.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The variables a creation by rule names, each a string under its name, in
/// the order they are written, each name once.
///
/// On the wire it is the JSON object itself: `{"project":"norn","year":"2026"}`.
/// A variable's value is text, because a rule substitutes it into a path and a
/// template; a value that is not a string is refused at the read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Variables(Vec<(String, String)>);

impl Variables {
    /// The variables `entries` names, in the order given, or the name
    /// written twice.
    pub fn new(entries: impl IntoIterator<Item = (String, String)>) -> Result<Self, DuplicateKey> {
        let mut variables = Variables(Vec::new());
        for (name, value) in entries {
            variables.insert(name, value)?;
        }
        Ok(variables)
    }

    /// Append `value` under `name`, refusing a name the variables already
    /// hold.
    fn insert(&mut self, name: String, value: String) -> Result<(), DuplicateKey> {
        if self.0.iter().any(|(held, _)| *held == name) {
            return Err(DuplicateKey(name));
        }
        self.0.push((name, value));
        Ok(())
    }

    /// The variables, in the order they are written.
    pub fn entries(&self) -> &[(String, String)] {
        &self.0
    }

    /// Whether no variable is named.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A key a written map holds twice, which it refuses rather than keeping
/// either value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DuplicateKey(pub String);

impl fmt::Display for DuplicateKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a written map holds each key once, and `{}` is written twice",
            self.0
        )
    }
}

impl std::error::Error for DuplicateKey {}

/// What an author writes into a frontmatter field: exactly the value the
/// field is to hold.
///
/// On the wire a value is the plain JSON value of its shape: `null`, `true`,
/// `3`, `2.5`, `"done"`, `["a","b"]`, `{"owner":"drew"}`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthoredValue {
    /// Null.
    Null,
    /// A boolean.
    Bool(bool),
    /// An integer, written with no fraction and no exponent.
    Integer(i64),
    /// A finite number written with a fraction or exponent.
    Float(FiniteFloat),
    /// A string.
    String(String),
    /// A list of values, in order.
    List(Vec<AuthoredValue>),
    /// A map of values by string key, in the order they are written.
    Map(ValueMap),
}

impl AuthoredValue {
    /// The value `json` spells for a write to send, or why it is refused: it
    /// spells none, or it nests deeper than a write can carry ([`TooDeep`]).
    pub fn written(json: &str) -> serde_json::Result<Self> {
        let mut deserializer = serde_json::Deserializer::from_str(json);
        let WrittenValue(value) = WrittenValue::read(&mut deserializer)?;
        deserializer.end()?;
        Ok(value)
    }

    /// Refuse a value that nests deeper than a write can carry, so that no
    /// plan is made that could not be sent back.
    pub fn writable(&self) -> Result<(), TooDeep> {
        self.fits(DEEPEST_VALUE).then_some(()).ok_or(TooDeep)
    }

    /// Whether the value nests at most `levels` lists and maps.
    fn fits(&self, levels: usize) -> bool {
        let inside = |value: &AuthoredValue| levels > 0 && value.fits(levels - 1);
        match self {
            AuthoredValue::List(items) => levels > 0 && items.iter().all(inside),
            AuthoredValue::Map(map) => {
                levels > 0 && map.entries().iter().all(|(_, value)| inside(value))
            }
            _ => true,
        }
    }

    /// The string `text`.
    pub fn string(text: impl Into<String>) -> Self {
        AuthoredValue::String(text.into())
    }

    /// The finite float `number`, or the reason it is none.
    pub fn float(number: f64) -> Result<Self, NonFiniteFloat> {
        FiniteFloat::new(number).map(AuthoredValue::Float)
    }

    /// A scalar's text as a field value's raw text reads, or nothing for a
    /// null, a list or a map: a boolean as `true` or `false`, an integer in
    /// decimal, a float by [`FiniteFloat::canonical_text`] and a string as
    /// itself. It is the text the store's field rows hold for the same
    /// scalar.
    pub fn scalar_text(&self) -> Option<String> {
        match self {
            AuthoredValue::Bool(flag) => Some(flag.to_string()),
            AuthoredValue::Integer(number) => Some(number.to_string()),
            AuthoredValue::Float(number) => Some(number.canonical_text()),
            AuthoredValue::String(text) => Some(text.clone()),
            AuthoredValue::Null | AuthoredValue::List(_) | AuthoredValue::Map(_) => None,
        }
    }

    /// The list of `items`.
    pub fn list(items: impl IntoIterator<Item = AuthoredValue>) -> Self {
        AuthoredValue::List(items.into_iter().collect())
    }

    /// The map of `entries` in the order given, or the key written twice.
    pub fn map(
        entries: impl IntoIterator<Item = (String, AuthoredValue)>,
    ) -> Result<Self, DuplicateKey> {
        ValueMap::new(entries).map(AuthoredValue::Map)
    }
}

impl Serialize for AuthoredValue {
    /// A value is written as the plain value of its shape.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            AuthoredValue::Null => serializer.serialize_unit(),
            AuthoredValue::Bool(value) => serializer.serialize_bool(*value),
            AuthoredValue::Integer(value) => serializer.serialize_i64(*value),
            AuthoredValue::Float(value) => serializer.serialize_f64(value.get()),
            AuthoredValue::String(value) => serializer.serialize_str(value),
            AuthoredValue::List(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(item)?;
                }
                sequence.end()
            }
            AuthoredValue::Map(map) => map.serialize(serializer),
        }
    }
}

impl Serialize for ValueMap {
    /// A map is written as an object, its keys in the order they are held.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl Serialize for Variables {
    /// The variables are written as an object, their names in the order they
    /// are held.
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

/// Reads variables from an object of strings.
struct VariablesVisitor;

impl<'de> Visitor<'de> for VariablesVisitor {
    type Value = Variables;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object of strings by variable name")
    }

    /// Each name is read as a string and held in the order written; a name
    /// written twice is refused.
    fn visit_map<A>(self, mut entries: A) -> Result<Variables, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut variables = Variables::default();
        while let Some((name, value)) = entries.next_entry::<String, String>()? {
            variables.insert(name, value).map_err(de::Error::custom)?;
        }
        Ok(variables)
    }
}

impl<'de> Deserialize<'de> for Variables {
    /// Variables are read as an object whose every value is a string, a name
    /// written twice refused.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(VariablesVisitor)
    }
}

const INTEGER_RANGE: &str =
    "expected a signed 64-bit integer. To preserve every digit, quote identifiers.";

/// The most lists and maps a frontmatter value sent in a write holds one
/// inside another. Every read answers for a note holding such a value, and for
/// one it was pushed onto a list of.
pub(crate) const DEEPEST_VALUE: usize = 50;

/// A value nested deeper than a write can carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TooDeep;

impl fmt::Display for TooDeep {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a frontmatter value nests at most {DEEPEST_VALUE} lists and maps"
        )
    }
}

impl std::error::Error for TooDeep {}

/// The JSON reader promotes `-0` and some overflowing integers to floats.
/// Check the scalar tokens of this one authored value before that can happen,
/// and that its lists and objects nest at most `deepest` deep before a reader
/// recurses into them.
/// RawValue has checked the structure and reads each string (including escapes)
/// whole. Keep the original object order and repeated keys for the typed reader.
fn check_tokens(raw: Box<RawValue>, deepest: usize) -> serde_json::Result<String> {
    let mut json = String::from(Box::<str>::from(raw));
    let mut offset = 0;
    let mut depth = 0;
    while let Some(start) = json[offset..]
        .find(|c: char| matches!(c, '"' | '-' | '[' | '{' | ']' | '}') || c.is_ascii_digit())
    {
        offset += start;
        match json.as_bytes()[offset] {
            b'[' | b'{' => {
                depth += 1;
                if depth > deepest {
                    return Err(de::Error::custom(TooDeep));
                }
                offset += 1;
                continue;
            }
            b']' | b'}' => {
                depth -= 1;
                offset += 1;
                continue;
            }
            _ => {}
        }
        let token =
            <&RawValue>::deserialize(&mut serde_json::Deserializer::from_str(&json[offset..]))?
                .get();
        let end = offset + token.len();
        if token == "-0" {
            // Keep the offsets of the remaining tokens.
            json.replace_range(offset..offset + 1, " ");
        } else if !token.starts_with('"')
            && !token.contains(['.', 'e', 'E'])
            && token.parse::<i64>().is_err()
        {
            return Err(de::Error::custom(INTEGER_RANGE));
        }
        offset = end;
    }
    Ok(json)
}

/// Serde buffers internally tagged enums before it reads their fields. Read
/// the JSON spelling ahead of that buffer too. Only use this for shapes whose
/// only numbers are authored values.
pub(crate) trait AuthoredInput: Sized {
    /// The most lists and objects the JSON of this shape nests: the shape's
    /// own down to the value it carries, and [`DEEPEST_VALUE`].
    const DEEPEST: usize;

    fn read_typed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error>;

    fn read_tagged<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Serde's value deserializers forward newtype requests straight to
        // visit_map or visit_seq. Keep those apart from RawValue's own map.
        deserializer.deserialize_newtype_struct("AuthoredInput", Tagged(PhantomData))
    }

    fn read<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // RawValue's Deserialize rejects other formats. Use its newtype
        // name to request the original token while accepting ordinary
        // newtypes for YAML and typed Serde buffers. The name is private
        // to serde_json. The raw -0 and overflow tests guard this hook.
        deserializer
            .deserialize_newtype_struct("$serde_json::private::RawValue", RawOrTyped(PhantomData))
    }
}

struct Tagged<T>(PhantomData<T>);

impl<'de, T: AuthoredInput> Visitor<'de> for Tagged<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a tagged change or condition")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        T::read(deserializer)
    }

    fn visit_map<A: MapAccess<'de>>(self, entries: A) -> Result<T, A::Error> {
        T::read_typed(MapAccessDeserializer::new(entries))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, items: A) -> Result<T, A::Error> {
        T::read_typed(SeqAccessDeserializer::new(items))
    }
}

struct RawOrTyped<T>(PhantomData<T>);

impl<'de, T: AuthoredInput> Visitor<'de> for RawOrTyped<T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an authored value")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        T::read_typed(deserializer)
    }

    fn visit_map<A: MapAccess<'de>>(self, entries: A) -> Result<T, A::Error> {
        let raw = Box::<RawValue>::deserialize(MapAccessDeserializer::new(entries))?;
        let json = check_tokens(raw, T::DEEPEST).map_err(de::Error::custom)?;
        T::read_typed(&mut serde_json::Deserializer::from_str(&json)).map_err(de::Error::custom)
    }
}

struct AuthoredValueVisitor;

// The root has already checked the spelling of every number. Reuse the
// deserializer for all children so its nesting limit still holds.
impl<'de> DeserializeSeed<'de> for AuthoredValueVisitor {
    type Value = AuthoredValue;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for AuthoredValueVisitor {
    type Value = AuthoredValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .write_str("null, a boolean, an integer, a finite number, a string, a list or a map")
    }

    fn visit_unit<E: de::Error>(self) -> Result<AuthoredValue, E> {
        Ok(AuthoredValue::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<AuthoredValue, E> {
        Ok(AuthoredValue::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<AuthoredValue, D::Error>
    where
        D: Deserializer<'de>,
    {
        self.deserialize(deserializer)
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        AuthoredValue::read(deserializer)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<AuthoredValue, E> {
        Ok(AuthoredValue::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<AuthoredValue, E> {
        Ok(AuthoredValue::Integer(value))
    }

    /// A `u64` past the signed 64-bit range is refused rather than read as a
    /// float that no longer holds it exactly.
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<AuthoredValue, E> {
        i64::try_from(value)
            .map(AuthoredValue::Integer)
            .map_err(|_| E::custom(INTEGER_RANGE))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<AuthoredValue, E> {
        FiniteFloat::new(value)
            .map(AuthoredValue::Float)
            .map_err(E::custom)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<AuthoredValue, E> {
        Ok(AuthoredValue::string(value))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<AuthoredValue, E> {
        Ok(AuthoredValue::String(value))
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<AuthoredValue, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element_seed(Self)? {
            items.push(item);
        }
        Ok(AuthoredValue::List(items))
    }

    /// Each key is read as a string and held in the order written; a key
    /// written twice is refused.
    fn visit_map<A>(self, mut entries: A) -> Result<AuthoredValue, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut map = ValueMap::default();
        while let Some(key) = entries.next_key::<String>()? {
            let value = entries.next_value_seed(Self)?;
            map.insert(key, value).map_err(de::Error::custom)?;
        }
        Ok(AuthoredValue::Map(map))
    }
}

impl<'de> Deserialize<'de> for AuthoredValue {
    /// Read JSON integers from their original spelling. Other formats
    /// supply typed values. All formats reject non-finite floats and
    /// duplicate map keys.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // A Serde value deserializer can pass a scalar or collection
        // directly. Only a format reader needs to look for raw JSON.
        deserializer.deserialize_newtype_struct("AuthoredValue", AuthoredValueVisitor)
    }
}

impl AuthoredInput for AuthoredValue {
    /// A value an answer shows is limited by the JSON reader alone.
    const DEEPEST: usize = usize::MAX;

    fn read_typed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        AuthoredValueVisitor.deserialize(deserializer)
    }
}

/// A value as a write carries it.
struct WrittenValue(AuthoredValue);

impl AuthoredInput for WrittenValue {
    const DEEPEST: usize = DEEPEST_VALUE;

    fn read_typed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        AuthoredValue::read_typed(deserializer).map(WrittenValue)
    }
}

/// The fields a creation carries, each holding a value of its own.
struct WrittenFields(ValueMap);

impl AuthoredInput for WrittenFields {
    const DEEPEST: usize = 1 + DEEPEST_VALUE;

    fn read_typed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        AuthoredValue::read_typed(deserializer)
            .and_then(ValueMap::held_by)
            .map(WrittenFields)
    }
}

/// A request's key holding a value, where it was written.
pub(crate) fn written_value<'de, D>(deserializer: D) -> Result<Option<AuthoredValue>, D::Error>
where
    D: Deserializer<'de>,
{
    WrittenValue::read(deserializer).map(|WrittenValue(value)| Some(value))
}

/// A request's key holding a creation's fields, where it was written.
pub(crate) fn written_fields<'de, D>(deserializer: D) -> Result<Option<ValueMap>, D::Error>
where
    D: Deserializer<'de>,
{
    WrittenFields::read(deserializer).map(|WrittenFields(fields)| Some(fields))
}

impl<'de> Deserialize<'de> for ValueMap {
    /// A map is read as a written value that must be a map.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        AuthoredValue::deserialize(deserializer).and_then(ValueMap::held_by)
    }
}

impl JsonSchema for AuthoredValue {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("AuthoredValue")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::AuthoredValue")
    }

    /// Any plain JSON value, whose list items and map entries are values of
    /// this same type. JSON Schema cannot distinguish the spellings `1`
    /// and `1e0`, so the description gives the numeric grammar.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let value = generator.subschema_for::<AuthoredValue>();
        json_schema!({
            "description": "A frontmatter value. A number without a fraction or exponent must fit a signed 64-bit integer. Bare -0 means integer zero. A fraction or exponent makes a finite float. Quote identifiers to preserve every digit. A map keeps the order of its keys and holds each key once. A value sent in a write nests at most 50 lists and maps.",
            "type": ["null", "boolean", "integer", "number", "string", "array", "object"],
            "items": value,
            "additionalProperties": value,
        })
    }
}

impl JsonSchema for ValueMap {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ValueMap")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::ValueMap")
    }

    /// An object whose entries are written values.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let value = generator.subschema_for::<AuthoredValue>();
        json_schema!({
            "description": "A map of written values by string key, in the order they are written, each key once.",
            "type": "object",
            "additionalProperties": value,
        })
    }
}

impl JsonSchema for Variables {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Variables")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::Variables")
    }

    /// An object whose entries are strings.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "The variables a creation by rule names: a string under each variable's name, in the order they are written, each name once.",
            "type": "object",
            "additionalProperties": { "type": "string" },
        })
    }
}
