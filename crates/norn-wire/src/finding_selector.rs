//! What a request selects findings by: one kind, or a shorthand for several.
//!
//! **A selector is a request's word and never an answer's.** A finding is
//! filed under one [`FindingKind`], and every response, stored row and cursor
//! names that kind. A selector is read only where a caller chooses findings,
//! and every reader of one asks it for the kinds it covers
//! ([`FindingSelector::kinds`]).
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
/// On the wire a selector is a flat string: a finding kind's own code, or the
/// shorthand's.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FindingSelector {
    /// The findings filed under this kind.
    Kind(FindingKind),
    /// `link/missing-anchor`: the findings about a link whose document lacks
    /// the heading or the block the link names.
    MissingAnchor,
}

impl FindingSelector {
    /// The selectors that spell no single kind.
    const SHORTHANDS: [FindingSelector; 1] = [FindingSelector::MissingAnchor];

    /// The selector as the string it is on the wire.
    pub const fn as_str(&self) -> &'static str {
        match self {
            FindingSelector::Kind(kind) => kind.as_str(),
            FindingSelector::MissingAnchor => "link/missing-anchor",
        }
    }

    /// The kinds the selector covers, each once, and never none.
    pub const fn kinds(&self) -> &[FindingKind] {
        match self {
            FindingSelector::Kind(kind) => std::slice::from_ref(kind),
            FindingSelector::MissingAnchor => {
                &[FindingKind::MissingHeading, FindingKind::MissingBlock]
            }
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
        Self::SHORTHANDS
            .into_iter()
            .find(|shorthand| shorthand.as_str() == string)
            .map_or_else(|| FindingKind::try_from(string).map(Self::Kind), Ok)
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
            let accepted: Vec<String> = FindingKind::ALL
                .into_iter()
                .map(FindingSelector::Kind)
                .chain(Self::SHORTHANDS)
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

    /// Every finding kind, by reference, beside each shorthand.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let kind = generator.subschema_for::<FindingKind>();
        json_schema!({
            "description": "What a request selects findings by: a finding kind, or the shorthand `link/missing-anchor`.",
            "anyOf": [
                kind,
                {
                    "type": "string",
                    "const": FindingSelector::MissingAnchor.as_str(),
                    "description": "`link/missing-anchor` — both `link/missing-heading` and `link/missing-block`. It selects findings only: no finding is reported under it.",
                },
            ],
        })
    }
}
