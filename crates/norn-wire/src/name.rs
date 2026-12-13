//! The name a vault is keyed by, everywhere it is keyed by one.
//!
//! One string does three jobs at once: it is the key of a table in the
//! registry file, it is a directory component under the data directory, and it
//! is the authority-ish identifier a `norn://` address would carry. The
//! grammar is the intersection of what all three accept, not the union, which
//! is why it lives here rather than beside any one of them: a request naming a
//! vault crosses this seam, and the name it carries is checked once, here,
//! rather than re-checked at every surface that reads one.
//!
//! **Parse, don't validate, and no bypass.** There is no unchecked
//! constructor and no force flag, and the read path is the constructor: a
//! string outside the grammar has no representation, so no later code —
//! including a reader taking one off the wire — has to ask whether the name it
//! holds was checked. The grammar also makes the dangerous directory
//! components unspellable for free: a name cannot be empty, cannot be `.` or
//! `..`, and cannot contain a separator, because it must open with a lowercase
//! letter and holds no `/`.
//!
//! **The length bound is a filesystem fact, and it is deliberate here.**
//! [`VaultName::MAXIMUM_BYTES`] is `NAME_MAX`, the bound one directory
//! component is held to. It is part of the intersection rather than an
//! intruder in it: a name past it is a registry entry whose derived-state
//! directory cannot be created at all, so a name this crate accepts and a
//! machine refuses would be a name that crosses and then serves nothing.
//!
//! **The character grammar is RFC 3986's scheme production**, `[a-z][a-z0-9+.-]*`
//! — the production `norn-text` recognizes a protocol prefix by, spelled again
//! here. What this crate adds to it is the length bound above; the characters
//! are the same set, and neither definition is derived from the other.
//!
//! Their agreeing is not a coupling. A protocol identifier is read out of a
//! document, and a vault name is minted by a person registering a vault and
//! becomes a directory component and an address authority, so each is held to
//! its own consumers: a reader widened to accept more of what documents
//! contain widens nothing here, because an underscore that a scheme cannot
//! carry is one this grammar refuses whatever a document spells.
//!
//! ```
//! use norn_wire::VaultName;
//!
//! assert_eq!(VaultName::PATTERN, "^[a-z][a-z0-9+.-]*$");
//! assert!(VaultName::new("notes").is_ok());
//! assert!(VaultName::new("norn+notes.2-b").is_ok());
//! assert!(VaultName::new("norn_notes").is_err());
//! ```

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

/// A vault's name: a lowercase letter, then lowercase letters, digits, `+`,
/// `.` and `-`, at most 255 bytes of them.
///
/// On the wire a name is the string itself: `"notes"`. A string outside the
/// grammar is refused rather than read as a name.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct VaultName(String);

impl VaultName {
    /// The longest a name may be: `NAME_MAX`, the bound every filesystem norn
    /// runs on puts on one directory component.
    pub const MAXIMUM_BYTES: usize = 255;

    /// The grammar as a regular expression, which is how a schema advertises
    /// it: RFC 3986's scheme production.
    pub const PATTERN: &'static str = "^[a-z][a-z0-9+.-]*$";

    /// The name `text` spells, or the reason it spells none.
    pub fn new(text: impl AsRef<str>) -> Result<Self, IllegalVaultName> {
        let text = text.as_ref();
        let refuse = |problem: &'static str| {
            Err(IllegalVaultName {
                name: elided(text),
                problem,
            })
        };

        if text.len() > VaultName::MAXIMUM_BYTES {
            return refuse("a name is at most 255 bytes, which is what a directory component is");
        }
        let mut characters = text.chars();
        let Some(first) = characters.next() else {
            return refuse("a name is at least one character");
        };
        if !first.is_ascii_lowercase() {
            return refuse("a name opens with a lowercase ASCII letter");
        }
        for character in characters {
            let legal = character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '+' | '.' | '-');
            if !legal {
                return refuse(
                    "a name holds only lowercase ASCII letters, digits, `+`, `.` and `-`",
                );
            }
        }
        Ok(VaultName(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name to suggest registering under, for `seed` where the names in
    /// `taken` are already in use: the one rule every surface's suggestion is.
    ///
    /// A seed that already spells a name is its own stem. Any other seed — a
    /// directory's name, typically — is normalized: ASCII letters lowercased,
    /// everything before the first letter dropped, every run of characters
    /// outside `[a-z0-9]` written as one `-` (a lone `.` or `+` is kept), a
    /// trailing run dropped, and the result cut to
    /// [`VaultName::MAXIMUM_BYTES`]. A seed with no ASCII letter falls back to
    /// the stem `vault`. So `My Notes` suggests `my-notes`.
    ///
    /// A free stem is the answer. A taken one counts upward from `-2` to the
    /// first free name: `my-notes-2`, then `my-notes-3`. The stem is cut,
    /// and a separator the cut leaves at its end dropped, to keep the suffix
    /// inside the byte bound. **A seed that ends in such a suffix over a
    /// taken base continues that base's count**, so a suggestion refused
    /// because another registration took it first suggests the next number
    /// rather than stacking a second suffix; where the base is free the
    /// digits are part of the name and are kept.
    ///
    /// The answer always parses, is never in `taken`, and is the same for the
    /// same inputs. It is found within `taken.len() + 1` candidates, because
    /// each suffix spells a distinct name.
    pub fn suggested(seed: &str, taken: &BTreeSet<VaultName>) -> VaultName {
        let free = |text: &str| {
            let name = VaultName::new(text).expect("every candidate is built inside the grammar");
            (!taken.contains(&name)).then_some(name)
        };
        let stem = VaultName::new(seed).map_or_else(|_| stem_of(seed), |name| name.0);
        if let Some(name) = free(&stem) {
            return name;
        }
        let base = match counted(&stem) {
            Some(base) if VaultName::new(base).is_ok_and(|base| taken.contains(&base)) => base,
            _ => stem.as_str(),
        };
        (2u64..)
            .find_map(|count| free(&with_count(base, count)))
            .expect("a finite set of taken names leaves a count free")
    }
}

/// The stem every seed with no usable character suggests.
const FALLBACK_STEM: &str = "vault";

/// `seed` normalized into the grammar, or [`FALLBACK_STEM`] where nothing of
/// it survives: see [`VaultName::suggested`].
fn stem_of(seed: &str) -> String {
    let mut stem = String::new();
    let mut run = String::new();
    for character in seed.chars() {
        let character = character.to_ascii_lowercase();
        let word = character.is_ascii_lowercase() || character.is_ascii_digit();
        if stem.is_empty() && !character.is_ascii_lowercase() {
            continue;
        }
        if !word {
            run.push(character);
            continue;
        }
        match run.as_str() {
            "" => {}
            "." | "+" => stem.push_str(&run),
            _ => stem.push('-'),
        }
        run.clear();
        stem.push(character);
        if stem.len() >= VaultName::MAXIMUM_BYTES {
            break;
        }
    }
    if stem.is_empty() {
        return FALLBACK_STEM.to_string();
    }
    stem.truncate(VaultName::MAXIMUM_BYTES);
    trimmed(&stem).to_string()
}

/// `text` without the separators at its end. A stem opens with a letter, so
/// what is left is never empty.
fn trimmed(text: &str) -> &str {
    text.trim_end_matches(['-', '.', '+'])
}

/// The base `stem` counts from where it ends in `-N`, `N` a count this rule
/// mints: at least 2, with no leading zero.
fn counted(stem: &str) -> Option<&str> {
    let (base, count) = stem.rsplit_once('-')?;
    let minted = !base.is_empty()
        && !count.starts_with('0')
        && count.bytes().all(|byte| byte.is_ascii_digit())
        && count.parse::<u64>().is_ok_and(|count| count >= 2);
    minted.then_some(base)
}

/// `base-count`, with `base` cut to keep the whole inside the byte bound.
fn with_count(base: &str, count: u64) -> String {
    let suffix = format!("-{count}");
    let room = VaultName::MAXIMUM_BYTES - suffix.len();
    let base = if base.len() > room {
        trimmed(&base[..room])
    } else {
        base
    };
    format!("{base}{suffix}")
}

impl fmt::Display for VaultName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for VaultName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for VaultName {
    /// A name arrives as the string it is written as and is read through the
    /// grammar, so a name that crossed is a name that parsed. There is no
    /// second door: the derived read path a `#[serde(transparent)]` newtype
    /// would give takes any string at all.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        VaultName::new(text).map_err(D::Error::custom)
    }
}

impl JsonSchema for VaultName {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("VaultName")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::VaultName")
    }

    /// The advertised schema is the grammar the constructor keeps, so a
    /// surface that validates against the schema and a reader that parses the
    /// string refuse the same names.
    ///
    /// This is one of the hand-written schemas the crate doc lists. A derive
    /// lifts the description out of the doc comment over the type; here the
    /// description is maintained beside that doc rather than lifted from it,
    /// so the two are two spellings of one sentence and the schema suite pins
    /// them equal.
    ///
    /// **The pattern is ECMA-262**, the dialect JSON Schema names, and a
    /// validator reading it as another flavor of regular expression admits
    /// names this reader refuses. Python's `re` — what the common `jsonschema`
    /// library matches through, via `re.search` — lets `$` stand before a
    /// trailing newline, so `"notes\n"` passes there and is refused here.
    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A vault's name: a lowercase letter, then lowercase letters, digits, `+`, `.` and `-`, at most 255 bytes of them.",
            "pattern": VaultName::PATTERN,
            "maxLength": VaultName::MAXIMUM_BYTES,
        })
    }
}

/// The marker an echoed name that was cut carries in place of its tail.
const ELISION: &str = "…";

/// The offered string as a refusal echoes it: at most
/// [`VaultName::MAXIMUM_BYTES`] bytes, then [`ELISION`] where a tail was cut.
///
/// The echo identifies the offender; it does not reproduce it. The bound is
/// already stated by the problem the refusal carries, and a string offered as a
/// name is any string at all — a megabyte of one arriving off the wire would
/// otherwise ride whole into the refusal, into its `Display`, and into the
/// serde error built from that. The cut is taken at a character boundary,
/// because what was offered is arbitrary UTF-8 even though every name the
/// grammar accepts is ASCII.
fn elided(text: &str) -> String {
    if text.len() <= VaultName::MAXIMUM_BYTES {
        return text.to_string();
    }
    let mut end = VaultName::MAXIMUM_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ELISION}", &text[..end])
}

/// A string that spells no vault name.
///
/// A name outside the grammar is read as a refusal rather than as a name, the
/// same way the tagged vocabulary refuses a variant it does not know. It
/// carries the string that was offered — bounded, so an enormous one names its
/// offender without riding along whole — and what the grammar wanted, because a
/// person who typed one is the reader of both.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IllegalVaultName {
    name: String,
    problem: &'static str,
}

impl IllegalVaultName {
    /// The string that was offered as a name, bounded: at most
    /// [`VaultName::MAXIMUM_BYTES`] bytes of it, with an elision marker where
    /// a tail was cut. A name inside the bound is echoed whole.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the grammar wanted instead.
    pub const fn problem(&self) -> &'static str {
        self.problem
    }
}

impl fmt::Display for IllegalVaultName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a vault name: {}", self.name, self.problem)
    }
}

impl std::error::Error for IllegalVaultName {}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 3986's scheme production accepts legal names, refuses invalid ones
    /// with their reason, and makes traversal components unspellable.
    #[test]
    fn vault_name_grammar_accepts_refuses_and_blocks_traversal() {
        for text in [
            "a",
            "notes",
            "notes2",
            "norn-vault",
            "a.b",
            "a+b",
            "a-b.c+d",
            "x1234567890",
        ] {
            let name = VaultName::new(text).unwrap_or_else(|e| panic!("`{text}` was refused: {e}"));
            assert_eq!(name.as_str(), text);
            assert_eq!(name.to_string(), text);
        }

        for (text, needle) in [
            ("", "at least one character"),
            ("Notes", "lowercase ASCII letter"),
            ("1notes", "lowercase ASCII letter"),
            ("-notes", "lowercase ASCII letter"),
            (".notes", "lowercase ASCII letter"),
            ("+notes", "lowercase ASCII letter"),
            ("_notes", "lowercase ASCII letter"),
            ("notes_1", "lowercase ASCII letters, digits"),
            ("notesX", "lowercase ASCII letters, digits"),
            ("note s", "lowercase ASCII letters, digits"),
            ("notes/deep", "lowercase ASCII letters, digits"),
            ("notés", "lowercase ASCII letters, digits"),
            ("notes:1", "lowercase ASCII letters, digits"),
        ] {
            let refusal = VaultName::new(text).expect_err(&format!("`{text}` is not a vault name"));
            assert_eq!(refusal.name(), text);
            assert!(
                refusal.problem().contains(needle),
                "`{text}` was refused with `{}`, which does not mention `{needle}`",
                refusal.problem()
            );
        }

        for text in [".", "..", "../..", "/", "a/../b"] {
            assert!(
                VaultName::new(text).is_err(),
                "`{text}` was accepted as a vault name"
            );
        }
    }

    /// A name is bounded at `NAME_MAX`, enormous inputs echo a bounded prefix,
    /// and elision cuts cleanly at a UTF-8 character boundary.
    #[test]
    fn vault_name_length_bound_and_utf8_safe_elision() {
        let longest = format!("a{}", "x".repeat(VaultName::MAXIMUM_BYTES - 1));
        assert_eq!(longest.len(), VaultName::MAXIMUM_BYTES);
        assert_eq!(
            VaultName::new(&longest).expect("the longest name").as_str(),
            longest
        );

        let refusal = VaultName::new(format!("{longest}x")).expect_err("a name past the bound");
        assert!(refusal.problem().contains("255 bytes"), "{refusal}");
        assert_eq!(
            refusal.name(),
            format!("{longest}{ELISION}"),
            "a name one byte past the bound lost more than its tail"
        );

        let enormous = "a".repeat(4 * 1024 * 1024);
        let refusal = VaultName::new(&enormous).expect_err("a name past the bound");
        assert!(refusal.name().ends_with(ELISION), "{}", refusal.name());
        assert_eq!(
            refusal.name().len(),
            VaultName::MAXIMUM_BYTES + ELISION.len()
        );
        assert!(refusal.to_string().len() < 512);

        let offered = "é".repeat(4096);
        let refusal = VaultName::new(&offered).expect_err("a name past the bound");
        let echoed = refusal
            .name()
            .strip_suffix(ELISION)
            .expect("an echo that was cut");
        assert!(echoed.len() <= VaultName::MAXIMUM_BYTES);
        assert!(echoed.chars().all(|character| character == 'é'));
    }

    fn taken(names: &[&str]) -> BTreeSet<VaultName> {
        names
            .iter()
            .map(|name| VaultName::new(name).unwrap())
            .collect()
    }

    fn suggested(seed: &str, names: &[&str]) -> String {
        VaultName::suggested(seed, &taken(names)).to_string()
    }

    /// A directory's name is normalized into the grammar, and a taken name
    /// moves to the first free numeric suffix.
    #[test]
    fn a_suggestion_normalizes_its_seed_and_counts_past_taken_names() {
        for (seed, expected) in [
            ("My Notes", "my-notes"),
            ("notes", "notes"),
            ("Research_Log 2026!!", "research-log-2026"),
            ("  padded  ", "padded"),
            ("2024 Journal", "journal"),
            (".obsidian", "obsidian"),
            ("notes.v2", "notes.v2"),
            ("a+b", "a+b"),
            ("C++ Notes", "c-notes"),
            ("a - . b", "a-b"),
            ("notes.", "notes."),
            ("Notes.", "notes"),
            ("--x--", "x"),
            ("Café Notes", "caf-notes"),
            ("norn+notes.2-b", "norn+notes.2-b"),
        ] {
            assert_eq!(suggested(seed, &[]), expected, "seed `{seed}`");
        }

        assert_eq!(suggested("My Notes", &["my-notes"]), "my-notes-2");
        assert_eq!(
            suggested("My Notes", &["my-notes", "my-notes-2"]),
            "my-notes-3"
        );
        assert_eq!(
            suggested("My Notes", &["my-notes", "my-notes-3"]),
            "my-notes-2",
            "the first free suffix, not one past the highest"
        );
    }

    /// A seed with no usable character falls back to one stem, which counts
    /// past its own collisions like any other.
    #[test]
    fn an_unusable_seed_falls_back_to_one_stem() {
        for seed in ["", "123", "___", "日本語", "-.+", "  "] {
            assert_eq!(suggested(seed, &[]), "vault", "seed `{seed}`");
        }
        assert_eq!(suggested("", &["vault"]), "vault-2");

        let mut names: Vec<String> = vec!["vault".to_string()];
        names.extend((2..=50).map(|n| format!("vault-{n}")));
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(suggested("日本語", &names), "vault-51");
    }

    /// A seed already carrying a numeric suffix continues its family where the
    /// base is taken, so a suggestion refused in a race suggests the next one
    /// rather than stacking a second suffix; otherwise the suffix is the
    /// name's own.
    #[test]
    fn a_suffixed_seed_continues_its_family_only_where_the_base_is_taken() {
        assert_eq!(
            suggested("my-notes-2", &["my-notes", "my-notes-2"]),
            "my-notes-3"
        );
        assert_eq!(
            suggested("journal-2024", &["journal-2024"]),
            "journal-2024-2",
            "a free base means the digits are part of the name"
        );
        assert_eq!(suggested("a-02", &["a", "a-02"]), "a-02-2");
        assert_eq!(suggested("a-1", &["a", "a-1"]), "a-1-2");
        assert_eq!(suggested("a.-2", &["a.", "a.-2"]), "a.-3");
    }

    /// Every suggestion stays inside `NAME_MAX`, its suffix included, and a
    /// cut that would leave a separator before the suffix drops it.
    #[test]
    fn a_suggestion_keeps_its_suffix_inside_the_byte_bound() {
        let long = "a".repeat(300);
        let stem = "a".repeat(VaultName::MAXIMUM_BYTES);
        assert_eq!(suggested(&long, &[]), stem);
        assert_eq!(
            suggested(&long, &[stem.as_str()]),
            format!("{}-2", "a".repeat(253))
        );

        let mut names = vec![stem.clone()];
        names
            .extend((2..=10).map(|n| format!("{}-{n}", "a".repeat(255 - 1 - n.to_string().len()))));
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let tenth = suggested(&long, &names);
        assert_eq!(tenth, format!("{}-11", "a".repeat(252)));
        assert_eq!(tenth.len(), VaultName::MAXIMUM_BYTES);

        let separated = format!("{}-bb", "a".repeat(252));
        assert_eq!(separated.len(), VaultName::MAXIMUM_BYTES);
        assert_eq!(
            suggested(&separated, &[separated.as_str()]),
            format!("{}-2", "a".repeat(252)),
            "a cut ending at a separator drops it before the suffix"
        );
    }

    /// Whatever the seed and the taken names, a suggestion parses as a name,
    /// is free, and is the same answer every time it is asked.
    #[test]
    fn every_suggestion_is_a_free_legal_name_and_deterministic() {
        let seeds = [
            "My Notes",
            "",
            "日本語",
            "notes-2",
            "x",
            &"Z".repeat(1000),
            "a.b+c-d",
        ];
        let mut names: Vec<String> = vec!["vault".into(), "my-notes".into(), "notes".into()];
        names.extend((2..=40).map(|n| format!("notes-{n}")));
        names.extend((2..=40).map(|n| format!("my-notes-{n}")));
        names.push("z".repeat(255));
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let taken = taken(&names);
        for seed in seeds {
            let first = VaultName::suggested(seed, &taken);
            assert_eq!(VaultName::new(first.as_str()).as_ref(), Ok(&first));
            assert!(first.as_str().len() <= VaultName::MAXIMUM_BYTES);
            assert!(!taken.contains(&first), "`{first}` is taken");
            assert_eq!(VaultName::suggested(seed, &taken), first);
        }
    }
}
