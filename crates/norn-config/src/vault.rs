//! The generic per-vault config envelope.

use std::collections::BTreeMap;
use std::fmt;

use toml::{Table, Value};

/// Parsed config sections keyed by engine name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VaultConfig {
    engines: BTreeMap<String, EngineConfig>,
}

impl VaultConfig {
    /// Parses an optional config file image.
    pub fn parse(bytes: Option<&[u8]>) -> Result<Self, VaultConfigError> {
        Self::parse_reporting_ignored(bytes).map(|(config, _)| config)
    }

    /// Parses an optional config file image as [`VaultConfig::parse`] does,
    /// and names the top-level keys it passes over, ascending: every key but
    /// `engine`, which a later build may give a meaning this one does not
    /// read. The installation check reports them as ignored.
    pub fn parse_reporting_ignored(
        bytes: Option<&[u8]>,
    ) -> Result<(Self, Vec<String>), VaultConfigError> {
        let Some(bytes) = bytes else {
            return Ok((Self::default(), Vec::new()));
        };
        let text = std::str::from_utf8(bytes).map_err(|error| VaultConfigError::InvalidUtf8 {
            message: error.to_string(),
        })?;
        let mut document: Table =
            text.parse()
                .map_err(|error: toml::de::Error| VaultConfigError::InvalidToml {
                    message: error.to_string(),
                })?;
        let engine = document.remove("engine");
        let ignored: Vec<String> = document.keys().cloned().collect();
        let Some(engine) = engine else {
            return Ok((Self::default(), ignored));
        };
        let Value::Table(engine) = engine else {
            return Err(VaultConfigError::InvalidEngineTable {
                found: engine.type_str(),
            });
        };
        let engines = engine
            .into_iter()
            .map(|(name, value)| match value {
                Value::Table(section) => Ok((name, EngineConfig(section))),
                other => Err(VaultConfigError::InvalidEngineSection {
                    name,
                    found: other.type_str(),
                }),
            })
            .collect::<Result<_, _>>()?;
        Ok((VaultConfig { engines }, ignored))
    }

    /// The names of the engine sections the file supplies, ascending.
    pub fn engine_names(&self) -> impl Iterator<Item = &str> {
        self.engines.keys().map(String::as_str)
    }

    /// The section for `name`, if the file supplies one.
    pub fn engine(&self, name: &str) -> Option<&EngineConfig> {
        self.engines.get(name)
    }
}

/// One engine-owned config section.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineConfig(Table);

impl EngineConfig {
    /// The parsed engine-owned table.
    pub fn table(&self) -> &Table {
        &self.0
    }
}

/// Why config bytes are not a valid generic envelope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VaultConfigError {
    /// The file is not text.
    InvalidUtf8 { message: String },
    /// The text is not TOML.
    InvalidToml { message: String },
    /// The known top-level `engine` key does not hold a table.
    InvalidEngineTable { found: &'static str },
    /// One named engine does not hold a table.
    InvalidEngineSection { name: String, found: &'static str },
}

impl fmt::Display for VaultConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultConfigError::InvalidUtf8 { message } => {
                write!(f, "the vault config is not UTF-8: {message}")
            }
            VaultConfigError::InvalidToml { message } => {
                write!(f, "the vault config is not TOML: {message}")
            }
            VaultConfigError::InvalidEngineTable { found } => {
                write!(f, "`engine` is {found}, and it must be a table")
            }
            VaultConfigError::InvalidEngineSection { name, found } => {
                write!(f, "`engine.{name}` is {found}, and it must be a table")
            }
        }
    }
}

impl std::error::Error for VaultConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parse names every top-level key but `engine` as passed over, and
    /// keeps the sections it reads exactly as [`VaultConfig::parse`] does.
    #[test]
    fn the_parse_names_the_top_level_keys_it_passes_over() {
        let bytes = b"theme = \"dark\"\n[engine.semantic]\nenabled = true\n[later]\nkey = 1\n";
        let (config, ignored) = VaultConfig::parse_reporting_ignored(Some(bytes)).unwrap();
        assert_eq!(ignored, ["later", "theme"]);
        assert_eq!(config, VaultConfig::parse(Some(bytes)).unwrap());
        assert_eq!(config.engine_names().collect::<Vec<_>>(), ["semantic"]);
        let (absent, none) = VaultConfig::parse_reporting_ignored(None).unwrap();
        assert_eq!(absent, VaultConfig::default());
        assert!(none.is_empty());
    }
}
