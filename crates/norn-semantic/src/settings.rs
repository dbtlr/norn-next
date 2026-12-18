//! What the engine's config section means. The host dispatches the raw
//! `[engine.semantic]` table and defines no behavior past the handoff; this
//! module is the engine owning its section's meaning, defaults, and
//! validation.
//!
//! A delivered section that parses enables the engine, an
//! absent section disables it, and a section this module refuses puts the
//! engine into a typed refused state of its own — never an error the vault's
//! lane-1 lifecycle sees.

/// The engine's per-vault settings, read from its section.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    /// Whether the engine runs for this vault. Present-and-true by default:
    /// writing the section is the enablement, and `enabled = false` is the
    /// spelling that keeps the section (and whatever else it carries) while
    /// switching the engine off.
    pub enabled: bool,
}

/// A section this engine refuses to run under.
///
/// Unknown keys are ignored, the posture the config envelope holds at every
/// level: a key this build does not read may be a later build's. A key this
/// build does read at the wrong type is refused, because guessing either way
/// silently inverts the author's intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionError {
    pub what: String,
}

impl std::fmt::Display for SectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the engine section is refused: {}", self.what)
    }
}

impl std::error::Error for SectionError {}

impl Settings {
    /// The meaning of one delivered `[engine.semantic]` table.
    pub fn from_section(section: &toml::Table) -> Result<Settings, SectionError> {
        let enabled = match section.get("enabled") {
            None => true,
            Some(toml::Value::Boolean(enabled)) => *enabled,
            Some(other) => {
                return Err(SectionError {
                    what: format!(
                        "`enabled` holds a {}, and this engine reads it as a boolean",
                        other.type_str()
                    ),
                });
            }
        };
        Ok(Settings { enabled })
    }

    /// The keys of a delivered section this engine does not read, ascending:
    /// the keys [`Settings::from_section`] passes over as a later build's, which
    /// an installation check reports as ignored.
    pub fn unread_keys(section: &toml::Table) -> Vec<String> {
        section
            .keys()
            .filter(|key| !READ_KEYS.contains(&key.as_str()))
            .cloned()
            .collect()
    }
}

/// Every key of the section [`Settings::from_section`] reads.
const READ_KEYS: [&str; 1] = ["enabled"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_section_enables_and_unknown_keys_are_a_later_builds() {
        let section: toml::Table = toml::from_str("chunking = \"none\"\n").unwrap();
        assert_eq!(
            Settings::from_section(&section),
            Ok(Settings { enabled: true })
        );
    }

    #[test]
    fn the_unread_keys_are_every_key_but_the_ones_the_section_reader_reads() {
        let section: toml::Table =
            toml::from_str("enabled = true\nchunking = \"none\"\nmodel = \"x\"\n").unwrap();
        assert_eq!(Settings::unread_keys(&section), ["chunking", "model"]);
        let read: toml::Table = toml::from_str("enabled = false\n").unwrap();
        assert!(Settings::unread_keys(&read).is_empty());
    }

    #[test]
    fn enabled_false_keeps_the_section_and_switches_the_engine_off() {
        let section: toml::Table = toml::from_str("enabled = false\n").unwrap();
        assert_eq!(
            Settings::from_section(&section),
            Ok(Settings { enabled: false })
        );
    }

    #[test]
    fn a_mistyped_enabled_is_refused_with_the_type_it_held() {
        let section: toml::Table = toml::from_str("enabled = \"yes\"\n").unwrap();
        let error = Settings::from_section(&section).unwrap_err();
        assert!(error.what.contains("string"), "{error}");
    }
}
