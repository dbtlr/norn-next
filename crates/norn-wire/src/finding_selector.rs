//! What a request selects findings by: one kind, a shorthand for several, or a
//! family.
//!
//! **A selector is a request's word and never an answer's.** A finding is
//! filed under one [`FindingKind`], and every response, stored row and cursor
//! names that kind. A selector is read only where a caller chooses findings,
//! and every reader of one asks it for the kinds it covers
//! ([`FindingSelector::kinds`]).
//!
//! **A family is every kind under one prefix**, spelled as the prefix and a
//! wildcard, such as `link/*`. It is read off the registry rather than listed,
//! so a kind added later joins its family, and a request naming the family
//! selects it. Only a complete family name is a selector: no other pattern is
//! read.
//!
//! **A selection is a set of kinds.** Selectors that overlap cover a shared
//! kind once, so a reader takes the union of their kinds and no finding is
//! selected twice. A string that spells no selector is refused, and never
//! widens what the rest of the request selects.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::finding::{FindingKind, UnknownFindingKind};

/// The kinds a caller selects findings by, as one word.
///
/// On the wire a selector is a flat string: a finding kind's own code, the
/// shorthand's or a family's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FindingSelector {
    /// The findings filed under this kind.
    Kind(FindingKind),
    /// `link/missing-anchor`: the findings about a link whose document lacks
    /// the heading or the block the link names.
    MissingAnchor,
    /// The findings filed under any kind of this family.
    Family(FindingFamily),
}

/// The kinds that share the prefix before their slash.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FindingFamily {
    /// `directory/*`
    Directory,
    /// `document/*`
    Document,
    /// `field/*`
    Field,
    /// `link/*`
    Link,
}

/// How many registry kinds start with `prefix`.
const fn count_under(prefix: &str) -> usize {
    let (mut at, mut count) = (0, 0);
    while at < FindingKind::ALL.len() {
        if starts_with(FindingKind::ALL[at].as_str(), prefix) {
            count += 1;
        }
        at += 1;
    }
    count
}

/// The registry kinds that start with `prefix`, where `N` is how many do.
const fn under<const N: usize>(prefix: &str) -> [FindingKind; N] {
    let mut members = [FindingKind::ALL[0]; N];
    let (mut at, mut filled) = (0, 0);
    while at < FindingKind::ALL.len() {
        if starts_with(FindingKind::ALL[at].as_str(), prefix) {
            members[filled] = FindingKind::ALL[at];
            filled += 1;
        }
        at += 1;
    }
    members
}

/// [`str::starts_with`], which no `const` context can call.
const fn starts_with(string: &str, prefix: &str) -> bool {
    let (string, prefix) = (string.as_bytes(), prefix.as_bytes());
    if prefix.len() > string.len() {
        return false;
    }
    let mut at = 0;
    while at < prefix.len() {
        if string[at] != prefix[at] {
            return false;
        }
        at += 1;
    }
    true
}

const DIRECTORY: [FindingKind; count_under("directory/")] = under("directory/");
const DOCUMENT: [FindingKind; count_under("document/")] = under("document/");
const FIELD: [FindingKind; count_under("field/")] = under("field/");
const LINK: [FindingKind; count_under("link/")] = under("link/");

impl FindingFamily {
    /// Every family, in the order of their words.
    pub const ALL: [FindingFamily; 4] = [
        FindingFamily::Directory,
        FindingFamily::Document,
        FindingFamily::Field,
        FindingFamily::Link,
    ];

    /// The family's word on the wire.
    pub const fn as_str(&self) -> &'static str {
        match self {
            FindingFamily::Directory => "directory/*",
            FindingFamily::Document => "document/*",
            FindingFamily::Field => "field/*",
            FindingFamily::Link => "link/*",
        }
    }

    /// Every registry kind in the family.
    pub const fn kinds(&self) -> &'static [FindingKind] {
        match self {
            FindingFamily::Directory => &DIRECTORY,
            FindingFamily::Document => &DOCUMENT,
            FindingFamily::Field => &FIELD,
            FindingFamily::Link => &LINK,
        }
    }
}

impl FindingSelector {
    /// The selectors that name several kinds one by one, which no family does.
    const SHORTHANDS: [FindingSelector; 1] = [FindingSelector::MissingAnchor];

    /// Every selector there is: each kind, the shorthand, then each family.
    pub fn all() -> impl Iterator<Item = FindingSelector> {
        FindingKind::ALL
            .into_iter()
            .map(FindingSelector::Kind)
            .chain(Self::SHORTHANDS)
            .chain(FindingFamily::ALL.into_iter().map(FindingSelector::Family))
    }

    /// The selector as the string it is on the wire.
    pub const fn as_str(&self) -> &'static str {
        match self {
            FindingSelector::Kind(kind) => kind.as_str(),
            FindingSelector::MissingAnchor => "link/missing-anchor",
            FindingSelector::Family(family) => family.as_str(),
        }
    }

    /// The kinds the selector covers, each once, and never none.
    pub const fn kinds(&self) -> &[FindingKind] {
        match self {
            FindingSelector::Kind(kind) => std::slice::from_ref(kind),
            FindingSelector::MissingAnchor => {
                &[FindingKind::MissingHeading, FindingKind::MissingBlock]
            }
            FindingSelector::Family(family) => family.kinds(),
        }
    }
}

impl From<FindingKind> for FindingSelector {
    fn from(kind: FindingKind) -> Self {
        FindingSelector::Kind(kind)
    }
}

impl fmt::Display for FindingSelector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl TryFrom<&str> for FindingSelector {
    type Error = UnknownFindingKind;

    fn try_from(string: &str) -> Result<Self, Self::Error> {
        Self::all()
            .find(|selector| selector.as_str() == string)
            .ok_or(UnknownFindingKind)
    }
}

impl Serialize for FindingSelector {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FindingSelector {
    /// An unknown string is refused with every string a selector is spelled as.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let string = String::deserialize(deserializer)?;
        FindingSelector::try_from(string.as_str()).map_err(|_| {
            let accepted: Vec<String> = FindingSelector::all()
                .map(|selector| format!("`{selector}`"))
                .collect();
            D::Error::custom(format!(
                "unknown finding kind `{string}`, expected one of {}",
                accepted.join(", ")
            ))
        })
    }
}

impl JsonSchema for FindingSelector {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("FindingSelector")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::FindingSelector")
    }

    /// Every finding kind, by reference, beside the shorthand and the families.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let kind = generator.subschema_for::<FindingKind>();
        json_schema!({
            "description": "What a request selects findings by: a finding kind, the shorthand `link/missing-anchor`, or a family.",
            "anyOf": [
                kind,
                {
                    "type": "string",
                    "const": FindingSelector::MissingAnchor.as_str(),
                    "description": "`link/missing-anchor` — both `link/missing-heading` and `link/missing-block`. It selects findings only: no finding is reported under it.",
                },
                {
                    "type": "string",
                    "enum": FindingFamily::ALL.map(|family| family.as_str()),
                    "description": "Every kind under the prefix, kinds added in later versions included. Selects findings only.",
                },
            ],
        })
    }
}
