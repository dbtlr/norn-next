//! The token commands: `token add`, `token list` and `token revoke`, the
//! installation-scoped requests that manage the bearer tokens a host accepts,
//! and the label a token is addressed by.
//!
//! **A label crosses; a secret never does.** Every params and report type here
//! names a token by its [`TokenLabel`] and says when it was written down, and
//! none of them has a field a secret could ride in. The host mints a token's
//! bytes and stores them in the channel's token file; a person or a client
//! reads the secret from that file, whose path and format are the documented
//! external contract. So [`TokenAddReport`] names the file, not the bytes, and
//! a report, a log line or a refusal built from these types cannot print a
//! credential however it is rendered.
//!
//! **Native only.** These three verbs are served on the authenticated native
//! wire route and deliberately left out of the MCP tool set, so that
//! credential management is not offered to every MCP client as a tool. That is
//! no access rule: any holder of a stored bearer can send them on the native
//! route. The exception is the MCP surface's to keep; the
//! vocabulary spells the requests the same way it spells every other.
//!
//! The refusals are `token/label-taken` where `token add` names a label the
//! file already holds, `token/unknown-label` where `token revoke` names one it
//! does not, `token/last-token` where a revocation would leave the file with
//! no token at all, and `token/file-unwritable` where the token file could not
//! be read or replaced. Each leaves the file as it stood.
//!
//! ```
//! use norn_wire::TokenLabel;
//!
//! assert_eq!(TokenLabel::PATTERN, "^[a-z0-9][a-z0-9._-]*$");
//! assert!(TokenLabel::new("laptop").is_ok());
//! assert!(TokenLabel::new("ci.runner_2").is_ok());
//! assert!(TokenLabel::new("Laptop").is_err());
//! ```

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

/// The name a token is addressed by: a lowercase ASCII letter or a digit,
/// then lowercase ASCII letters, digits, `.`, `_` and `-`, at most 64 bytes.
///
/// A label keys a table in the token file and is typed by a person at a
/// command line, and the grammar is what both of those carry without
/// ambiguity: no whitespace, no quoting, no case that reads as two labels
/// depending on who compares them. It is looser than a vault name — a label
/// names a machine or a service rather than a directory, so a digit may open
/// one and `_` is allowed inside — and it is bounded, because an unbounded
/// label is a table key nothing can display.
///
/// **Parse, don't validate.** There is no unchecked constructor, and the read
/// path is the constructor: a label that crossed is a label that parsed.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct TokenLabel(String);

impl TokenLabel {
    /// The longest a label may be.
    pub const MAXIMUM_BYTES: usize = 64;

    /// The grammar as a regular expression, which is how a schema advertises
    /// it.
    pub const PATTERN: &'static str = "^[a-z0-9][a-z0-9._-]*$";

    /// `default`: the label a host mints its first token under.
    pub fn default_label() -> Self {
        TokenLabel("default".to_string())
    }

    /// The label `text` spells, or the reason it spells none.
    pub fn new(text: impl AsRef<str>) -> Result<Self, IllegalTokenLabel> {
        let text = text.as_ref();
        let refuse = |problem: &'static str| {
            Err(IllegalTokenLabel {
                label: elided(text),
                problem,
            })
        };

        if text.len() > TokenLabel::MAXIMUM_BYTES {
            return refuse("a label is at most 64 bytes");
        }
        let mut characters = text.chars();
        let Some(first) = characters.next() else {
            return refuse("a label is at least one character");
        };
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return refuse("a label opens with a lowercase ASCII letter or a digit");
        }
        for character in characters {
            let legal = character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '-');
            if !legal {
                return refuse(
                    "a label holds only lowercase ASCII letters, digits, `.`, `_` and `-`",
                );
            }
        }
        Ok(TokenLabel(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TokenLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for TokenLabel {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for TokenLabel {
    /// A label arrives as the string it is written as and is read through the
    /// grammar, so there is no second door a derived read would open.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        TokenLabel::new(text).map_err(D::Error::custom)
    }
}

impl JsonSchema for TokenLabel {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("TokenLabel")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::TokenLabel")
    }

    /// The advertised schema is the grammar the constructor keeps. The
    /// pattern is ECMA-262, as [`VaultName`](crate::VaultName)'s is.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "The name a token is addressed by: a lowercase ASCII letter or a digit, then lowercase ASCII letters, digits, `.`, `_` and `-`, at most 64 bytes.",
            "pattern": TokenLabel::PATTERN,
            "maxLength": TokenLabel::MAXIMUM_BYTES,
        })
    }
}

/// The offered string as a refusal echoes it: at most
/// [`TokenLabel::MAXIMUM_BYTES`] bytes, then `…` where a tail was cut, at a
/// character boundary.
fn elided(text: &str) -> String {
    if text.len() <= TokenLabel::MAXIMUM_BYTES {
        return text.to_string();
    }
    let mut end = TokenLabel::MAXIMUM_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A string that spells no token label: the string offered, bounded, and
/// what the grammar wanted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IllegalTokenLabel {
    label: String,
    problem: &'static str,
}

impl IllegalTokenLabel {
    /// The string that was offered as a label, bounded to
    /// [`TokenLabel::MAXIMUM_BYTES`] bytes with an elision marker.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// What the grammar wanted instead.
    pub const fn problem(&self) -> &'static str {
        self.problem
    }
}

impl fmt::Display for IllegalTokenLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a token label: {}", self.label, self.problem)
    }
}

impl std::error::Error for IllegalTokenLabel {}

/// One stored token as a report names it: its label and when it was written
/// down. There is no secret here to leak.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenEntry {
    /// The label the token is addressed by.
    pub label: TokenLabel,
    /// When the token was written down, in whole seconds since the Unix
    /// epoch: the token file's own `created`.
    pub created: u64,
}

impl TokenEntry {
    /// The token labelled `label`, written down at `created`.
    pub const fn new(label: TokenLabel, created: u64) -> Self {
        TokenEntry { label, created }
    }
}

/// What a `token add` request carries: the label the new token is stored
/// under. The host mints the bytes.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenAddParams {
    /// The label to store the new token under. A label the token file
    /// already holds is refused `token/label-taken`.
    pub label: TokenLabel,
}

impl TokenAddParams {
    /// A request to mint a token under `label`.
    pub const fn new(label: TokenLabel) -> Self {
        TokenAddParams { label }
    }
}

/// What `token add` answers with: the token it stored and where its secret
/// is read from. The secret itself is never in a report.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenAddReport {
    /// The token the host minted and stored.
    pub token: TokenEntry,
    /// The channel's token file, which holds the new token's secret under
    /// `[tokens.<label>]`.
    pub tokens_file: String,
}

impl TokenAddReport {
    /// The report of `token`, stored in `tokens_file`.
    pub fn new(token: TokenEntry, tokens_file: impl Into<String>) -> Self {
        TokenAddReport {
            token,
            tokens_file: tokens_file.into(),
        }
    }
}

/// What a `token list` request carries: nothing.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenListParams {}

impl TokenListParams {
    /// A request for every stored token.
    pub const fn new() -> Self {
        TokenListParams {}
    }
}

/// What `token list` answers with: every stored token, in label order.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenListReport {
    /// The tokens. A producer emits them ascending by label.
    pub tokens: Vec<TokenEntry>,
}

impl TokenListReport {
    /// The listing of `tokens`, ascending by label whatever order they were
    /// walked in.
    pub fn new(tokens: impl IntoIterator<Item = TokenEntry>) -> Self {
        let mut tokens: Vec<TokenEntry> = tokens.into_iter().collect();
        tokens.sort_by(|left, right| left.label.cmp(&right.label));
        TokenListReport { tokens }
    }
}

/// What a `token revoke` request carries: the label of the token to remove.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenRevokeParams {
    /// The label of the token to revoke. A label the token file does not
    /// hold is refused `token/unknown-label`.
    pub label: TokenLabel,
}

impl TokenRevokeParams {
    /// A request to revoke the token labelled `label`.
    pub const fn new(label: TokenLabel) -> Self {
        TokenRevokeParams { label }
    }
}

/// What `token revoke` answers with: the label of the token removed. A
/// request presenting it is refused from the host's next check of the token
/// file, which every request makes.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TokenRevokeReport {
    /// The label of the token that was removed.
    pub label: TokenLabel,
}

impl TokenRevokeReport {
    /// The report of revoking `label`.
    pub const fn new(label: TokenLabel) -> Self {
        TokenRevokeReport { label }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grammar_takes_a_bare_lowercase_word_and_refuses_anything_else() {
        for legal in ["default", "laptop", "2nd", "ci.runner_2-b", &"a".repeat(64)] {
            assert_eq!(TokenLabel::new(legal).unwrap().as_str(), legal);
        }
        for (illegal, problem) in [
            ("", "at least one character"),
            ("Laptop", "opens with"),
            ("-x", "opens with"),
            ("a b", "holds only"),
            ("a/b", "holds only"),
        ] {
            let refused = TokenLabel::new(illegal).unwrap_err();
            assert!(refused.problem().contains(problem), "{illegal}: {refused}");
            assert_eq!(refused.label(), illegal);
        }
        let long = "a".repeat(200);
        let refused = TokenLabel::new(&long).unwrap_err();
        assert_eq!(refused.label(), format!("{}…", "a".repeat(64)));
    }

    #[test]
    fn a_label_is_read_through_the_grammar() {
        assert!(serde_json::from_str::<TokenAddParams>(r#"{"label":"laptop"}"#).is_ok());
        assert!(serde_json::from_str::<TokenAddParams>(r#"{"label":"Laptop"}"#).is_err());
        assert!(serde_json::from_str::<TokenRevokeParams>(r#"{"label":""}"#).is_err());
    }

    #[test]
    fn a_listing_is_in_label_order() {
        let entry = |label: &str| TokenEntry::new(TokenLabel::new(label).unwrap(), 1);
        let listed = TokenListReport::new([entry("service"), entry("default"), entry("laptop")]);
        let labels: Vec<&str> = listed.tokens.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["default", "laptop", "service"]);
    }
}
