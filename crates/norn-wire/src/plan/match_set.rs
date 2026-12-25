//! The match set a plan requires: which vault documents some field values or
//! one filename stem match, exactly.
//!
//! **A match set is a fact about the vault, not about one file.** A content
//! hash says a known file is unchanged; it says nothing of a second document
//! that came to match beside it. A match set names every path expected to
//! match, so a claimant that appears, vanishes or moves refuses the plan
//! though every file the plan names is as it was. An empty set says nothing
//! matches yet.
//!
//! **An author's stem can be one a creation of the same plan will take.** A
//! creation by rule names no path until planning fills one, so its author
//! cannot write the stem down. [`AuthorMatch::CreatedStem`] names the
//! creation instead, and planning records the stem it came to as a
//! [`PlanMatch::Stem`], so a resolved plan names every stem it depends on.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::plan::operation::OperationId;

/// One field a match set selects by: the document holds `value` for `key`,
/// compared as the `eq` filter of a read compares it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldEquals {
    /// The frontmatter key.
    pub key: String,
    /// The value it holds, as text.
    pub value: String,
}

impl FieldEquals {
    /// The document holds `value` for `key`.
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        FieldEquals {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// What an author's match set selects documents by.
///
/// On the wire it is an object tagged `by`:
/// `{"by":"fields","eq":[{"key":"id","value":"T-41"}]}`,
/// `{"by":"stem","stem":"T-41"}`,
/// `{"by":"created_stem","operation":"new-task"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuthorMatch {
    /// The documents holding every one of these field values.
    Fields {
        /// The values, all of which a document must hold: at least one.
        #[serde(deserialize_with = "at_least_one_field")]
        #[schemars(length(min = 1))]
        eq: Vec<FieldEquals>,
    },
    /// The documents whose filename without `.md` is this stem, in any
    /// folder and any letter case, as a link naming it reads it.
    Stem {
        /// The stem: one name, with no folder.
        #[serde(deserialize_with = "one_name")]
        #[schemars(length(min = 1))]
        stem: String,
    },
    /// The documents whose stem is the one a create operation of this plan
    /// takes once its path is resolved.
    CreatedStem {
        /// The create operation's `id`. Absent names the operation carrying
        /// the condition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<OperationId>,
    },
}

impl AuthorMatch {
    /// The documents holding every one of `eq`.
    pub const fn fields(eq: Vec<FieldEquals>) -> Self {
        AuthorMatch::Fields { eq }
    }

    /// The documents whose filename stem is `stem`.
    pub fn stem(stem: impl Into<String>) -> Self {
        AuthorMatch::Stem { stem: stem.into() }
    }

    /// The documents whose stem is the one `operation` creates, or, where it
    /// is absent, the one the operation carrying the condition creates.
    pub const fn created_stem(operation: Option<OperationId>) -> Self {
        AuthorMatch::CreatedStem { operation }
    }
}

/// What a resolved plan's match set selects documents by: an author's
/// selection, a created stem replaced by the stem it came to.
///
/// On the wire it is an object tagged `by`, as an author's is, and a
/// `created_stem` is no value of it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanMatch {
    /// The documents holding every one of these field values.
    Fields {
        /// The values, all of which a document must hold: at least one.
        #[serde(deserialize_with = "at_least_one_field")]
        #[schemars(length(min = 1))]
        eq: Vec<FieldEquals>,
    },
    /// The documents whose filename without `.md` is this stem.
    Stem {
        /// The stem: one name, with no folder.
        #[serde(deserialize_with = "one_name")]
        #[schemars(length(min = 1))]
        stem: String,
    },
}

impl PlanMatch {
    /// The documents holding every one of `eq`.
    pub const fn fields(eq: Vec<FieldEquals>) -> Self {
        PlanMatch::Fields { eq }
    }

    /// The documents whose filename stem is `stem`.
    pub fn stem(stem: impl Into<String>) -> Self {
        PlanMatch::Stem { stem: stem.into() }
    }
}

impl From<PlanMatch> for AuthorMatch {
    fn from(matching: PlanMatch) -> Self {
        match matching {
            PlanMatch::Fields { eq } => AuthorMatch::Fields { eq },
            PlanMatch::Stem { stem } => AuthorMatch::Stem { stem },
        }
    }
}

fn at_least_one_field<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<FieldEquals>, D::Error> {
    let eq = Vec::<FieldEquals>::deserialize(deserializer)?;
    if eq.is_empty() {
        return Err(D::Error::custom(
            "a match set names at least one field value, since none would match every document",
        ));
    }
    Ok(eq)
}

/// A stem as it arrives: one name a document can have.
fn one_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let stem = String::deserialize(deserializer)?;
    let problem = if stem.is_empty() {
        "it is empty"
    } else if stem.contains('/') {
        "it holds a `/`, and a stem is a filename with no folder"
    } else if stem == "." || stem == ".." {
        "it names no file"
    } else if stem.chars().any(char::is_control) {
        "it holds a control character"
    } else {
        return Ok(stem);
    };
    Err(D::Error::custom(format_args!(
        "the stem `{stem}` is refused: {problem}"
    )))
}
