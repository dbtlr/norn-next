//! The client's `[client.aliases]` table, read as written.
//!
//! Each entry is a TOML array of strings, one string per argument. This
//! module reads that shape alone; what an entry means (its first element, its
//! `$1`–`$9` placeholders, chains) is the CLI's, in `norn-client`. A malformed
//! entry fails only a lookup of that name. A malformed table fails every
//! lookup. Built-in commands skip alias lookup.

use std::collections::BTreeMap;
use std::path::Path;

use super::{SettingsError, SettingsSource, parse_table, settings_text};
use crate::ConfigDirs;

/// The aliases one settings file defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientAliases {
    table: Result<BTreeMap<String, Result<Vec<String>, String>>, String>,
}

/// What a settings file defines under one alias name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AliasEntry<'a> {
    /// No alias has this name.
    Absent,
    /// The definition's arguments, in order.
    Defined(&'a [String]),
    /// The entry, or the table holding it, has the wrong shape; the message
    /// names the key and the shape to write.
    Malformed(&'a str),
}

impl ClientAliases {
    /// Read the aliases from the channel settings file. An absent
    /// channel default defines none; an unreadable file or TOML that does not
    /// parse is the same refusal the serving settings give.
    pub fn read(dirs: &ConfigDirs) -> Result<Self, SettingsError> {
        let (path, text) = settings_text(dirs, SettingsSource::ChannelDefault)?;
        Self::parse(&text, &path)
    }

    fn parse(text: &str, path: &Path) -> Result<Self, SettingsError> {
        let table = parse_table(text, path)?;
        Ok(Self {
            table: aliases(&table),
        })
    }

    /// The entry named `name`.
    pub fn entry(&self, name: &str) -> AliasEntry<'_> {
        match &self.table {
            Err(problem) => AliasEntry::Malformed(problem),
            Ok(entries) => match entries.get(name) {
                None => AliasEntry::Absent,
                Some(Ok(words)) => AliasEntry::Defined(words),
                Some(Err(problem)) => AliasEntry::Malformed(problem),
            },
        }
    }
}

fn aliases(table: &toml::Table) -> Result<BTreeMap<String, Result<Vec<String>, String>>, String> {
    let Some(client) = table.get("client") else {
        return Ok(BTreeMap::new());
    };
    let client = client
        .as_table()
        .ok_or("Make client a table holding [client.aliases].")?;
    let Some(aliases) = client.get("aliases") else {
        return Ok(BTreeMap::new());
    };
    let aliases = aliases
        .as_table()
        .ok_or("Make client.aliases a table of NAME = [\"command\", \"argument\", ...].")?;
    Ok(aliases
        .iter()
        .map(|(name, value)| (name.clone(), definition(name, value)))
        .collect())
}

fn definition(name: &str, value: &toml::Value) -> Result<Vec<String>, String> {
    value
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| {
            format!(
                "Write client.aliases.{name} as an array of strings, one per argument, such as [\"find\", \"--eq\", \"type:task\"]."
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> ClientAliases {
        ClientAliases::parse(text, Path::new("config.toml")).unwrap()
    }

    #[test]
    fn arrays_of_strings_are_definitions_one_element_per_argument() {
        let aliases = parse(
            "[client.aliases]\ntasks = [\"find\", \"--eq\", \"project:$1 notes\"]\nempty = []\n",
        );
        assert_eq!(
            aliases.entry("tasks"),
            AliasEntry::Defined(&[
                "find".to_owned(),
                "--eq".to_owned(),
                "project:$1 notes".to_owned()
            ])
        );
        assert_eq!(aliases.entry("empty"), AliasEntry::Defined(&[]));
        assert_eq!(aliases.entry("other"), AliasEntry::Absent);
    }

    #[test]
    fn a_file_without_aliases_defines_none() {
        for text in ["", "[endpoint]\nport = 4100\n", "[client]\n"] {
            assert_eq!(parse(text).entry("tasks"), AliasEntry::Absent, "{text}");
        }
    }

    #[test]
    fn a_malformed_entry_fails_alone_and_names_its_shape() {
        let aliases = parse(
            "[client.aliases]\nstring = \"find --eq type:task\"\nmixed = [\"find\", 1]\ngood = [\"count\"]\n",
        );
        for name in ["string", "mixed"] {
            let AliasEntry::Malformed(problem) = aliases.entry(name) else {
                panic!("{name}: {:?}", aliases.entry(name));
            };
            assert!(
                problem.contains(&format!("client.aliases.{name} "))
                    && problem.contains("array of strings"),
                "{problem}"
            );
        }
        assert_eq!(
            aliases.entry("good"),
            AliasEntry::Defined(&["count".to_owned()])
        );
    }

    #[test]
    fn a_malformed_table_is_kept_for_any_alias_name() {
        for (text, key) in [
            ("client = 1\n", "client"),
            ("[client]\naliases = [\"find\"]\n", "client.aliases"),
        ] {
            let aliases = parse(text);
            let AliasEntry::Malformed(problem) = aliases.entry("tasks") else {
                panic!("{text}");
            };
            assert!(
                problem.contains(&format!("Make {key} a table")),
                "{problem}"
            );
        }
    }

    #[test]
    fn unparseable_toml_is_the_settings_refusal_with_its_line() {
        let error =
            ClientAliases::parse("[client.aliases]\ntasks = [\n", Path::new("c.toml")).unwrap_err();
        assert_eq!(error.path, Path::new("c.toml"));
        assert!(error.fix.contains("TOML syntax"), "{error}");
    }
}
