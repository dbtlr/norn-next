//! The host's locale, which a creation's formats are written in under a schema
//! naming no `locale`.
//!
//! `norn-config` formats in a [`Locale`] it is handed and reads no
//! environment, so the host's is read here, at most once per plan and only
//! for a plan that fills a format ([`crate::clock::OneReading`]).

use norn_config::schema::Locale;

/// The variables that name a locale for dates, the first that is set and not
/// empty deciding, as C libraries read them.
const VARIABLES: [&str; 3] = ["LC_ALL", "LC_TIME", "LANG"];

/// The host's locale: what its environment names, else on macOS the system's
/// language and region, else `en`.
pub(crate) fn host_locale() -> Locale {
    resolved(|variable| std::env::var(variable).ok(), system)
}

/// The locale `environment` names, else the one `system` does, else `en`.
fn resolved(
    environment: impl Fn(&str) -> Option<String>,
    system: impl FnOnce() -> Option<String>,
) -> Locale {
    VARIABLES
        .iter()
        .find_map(|variable| environment(variable).filter(|name| !name.is_empty()))
        .or_else(system)
        .map_or_else(Locale::english, |name| Locale::of_host(&name))
}

/// The system's language and region setting. A service launchd starts has no
/// locale variable set, so this is what names its user's language.
#[cfg(target_os = "macos")]
fn system() -> Option<String> {
    sys_locale::get_locale()
}

/// No other platform keeps a locale outside the environment.
#[cfg(not(target_os = "macos"))]
fn system() -> Option<String> {
    None
}

/// A host locale a case sets, in place of the machine's, counting how often it
/// is read.
#[cfg(any(test, feature = "induced-failure"))]
#[derive(Clone)]
pub struct SetLocale(std::sync::Arc<std::sync::Mutex<(String, u64)>>);

#[cfg(any(test, feature = "induced-failure"))]
impl SetLocale {
    /// A host whose locale is named `name`, as a variable would name it.
    pub fn named(name: &str) -> Self {
        SetLocale(std::sync::Arc::new(std::sync::Mutex::new((
            name.to_string(),
            0,
        ))))
    }

    /// Change the host's locale to the one named `name`.
    pub fn set(&self, name: &str) {
        self.held().0 = name.to_string();
    }

    /// How often the locale has been read.
    pub fn reads(&self) -> u64 {
        self.held().1
    }

    pub(crate) fn read(&self) -> Locale {
        let mut held = self.held();
        held.1 += 1;
        Locale::of_host(&held.0)
    }

    fn held(&self) -> std::sync::MutexGuard<'_, (String, u64)> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(set: &[(&str, &str)], system: Option<&str>) -> &'static str {
        resolved(
            |variable| {
                set.iter()
                    .find(|(name, _)| *name == variable)
                    .map(|(_, value)| value.to_string())
            },
            || system.map(str::to_string),
        )
        .name()
    }

    /// **The first of `LC_ALL`, `LC_TIME` and `LANG` that is set and not empty
    /// decides**, and the system's setting is asked only where none is.
    #[test]
    fn the_first_locale_variable_set_decides_and_the_system_answers_for_none() {
        let all = [("LC_ALL", "de_DE"), ("LC_TIME", "fr_FR"), ("LANG", "es_ES")];
        assert_eq!(named(&all, Some("it-IT")), "de");
        assert_eq!(named(&all[1..], Some("it-IT")), "fr");
        assert_eq!(named(&all[2..], Some("it-IT")), "es");
        assert_eq!(named(&[("LC_ALL", ""), ("LANG", "es_ES")], None), "es");
        assert_eq!(named(&[("LANG", "C")], Some("it-IT")), "en");
        assert_eq!(named(&[], Some("it-IT")), "it");
        assert_eq!(named(&[], None), "en");
    }

    /// **macOS answers with its own setting**, the name a service launchd
    /// starts with no locale variable is given.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_names_its_language_and_region() {
        let name = system().expect("macOS names a preferred language");
        assert!(
            name.starts_with(|first: char| first.is_ascii_alphabetic()),
            "{name:?}"
        );
    }
}
