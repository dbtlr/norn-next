//! The audit settings of a registry entry: private defaults, what they stay
//! with and leave with, refused values, and where a history's directory is.

use norn_config::ConfigError;
use norn_config::registry::{AuditDetail, AuditMaxAge, AuditSettings, HistoryId};

use crate::common::{Scratch, entry, name, registry};

const HISTORY: &str = "00112233445566778899aabbccddeeff";

fn history() -> HistoryId {
    HistoryId::new(HISTORY).unwrap()
}

fn chosen() -> AuditSettings {
    AuditSettings::new(
        AuditDetail::Full,
        Some(AuditMaxAge::new(90).unwrap()),
        Some(history()),
    )
}

/// A machine with `notes` registered, holding `settings`.
fn machine(label: &str, settings: AuditSettings) -> Scratch {
    let scratch = Scratch::new(label);
    registry::mutate(scratch.dirs(), |r| {
        r.insert(entry("notes", "/home/person/notes"));
        assert!(r.set_audit(&name("notes"), settings));
        Ok(())
    })
    .unwrap();
    scratch
}

fn settings(scratch: &Scratch) -> Option<AuditSettings> {
    registry::read(scratch.dirs())
        .unwrap()
        .audit(&name("notes"))
}

/// **An entry that says nothing stores metadata, keeps it forever and names
/// no history**, and the defaults are not written down.
#[test]
fn an_entry_defaults_to_metadata_with_no_limit_and_no_history() {
    let scratch = machine("audit-defaults", AuditSettings::default());
    let found = settings(&scratch).unwrap();
    assert_eq!(found.detail, AuditDetail::Metadata);
    assert_eq!((found.max_age_days, found.history), (None, None));
    assert!(!scratch.text_at(&scratch.registry_file()).contains("audit"));
    assert_eq!(
        registry::read(scratch.dirs())
            .unwrap()
            .audit(&name("other")),
        None
    );
}

/// The settings round-trip through three keys of the entry, and none of them
/// is a field of the registration a client addresses the vault by.
#[test]
fn settings_round_trip_beside_the_registration() {
    let scratch = machine("audit-round-trip", chosen());
    let text = scratch.text_at(&scratch.registry_file());
    for line in [
        &format!("audit_history = \"{HISTORY}\""),
        "audit_detail = \"full\"",
        "audit_max_age_days = 90",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    let read = registry::read(scratch.dirs()).unwrap();
    assert_eq!(read.audit(&name("notes")), Some(chosen()));
    assert_eq!(
        read.get(&name("notes")),
        Some(&entry("notes", "/home/person/notes"))
    );
    assert_eq!(
        read.histories().collect::<Vec<_>>(),
        [(&name("notes"), &history())]
    );
    assert_eq!(
        read.unread_keys(&name("notes")),
        Vec::<String>::new(),
        "a key this build reads is reported as ignored"
    );
}

/// **An amended entry keeps its settings and its history; one registered
/// again under the name starts with neither.**
#[test]
fn settings_survive_an_amend_and_leave_with_the_entry() {
    let scratch = machine("audit-lifetime", chosen());
    registry::mutate(scratch.dirs(), |r| {
        r.amend(entry("notes", "/home/person/moved"));
        Ok(())
    })
    .unwrap();
    assert_eq!(settings(&scratch), Some(chosen()));

    registry::mutate(scratch.dirs(), |r| {
        r.remove(&name("notes"));
        Ok(())
    })
    .unwrap();
    assert_eq!(settings(&scratch), None);
    assert!(!scratch.text_at(&scratch.registry_file()).contains("audit"));

    registry::mutate(scratch.dirs(), |r| {
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    assert_eq!(settings(&scratch), Some(AuditSettings::default()));

    // Replacing an entry that still stands starts over too.
    registry::mutate(scratch.dirs(), |r| {
        r.set_audit(&name("notes"), chosen());
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    assert_eq!(settings(&scratch), Some(AuditSettings::default()));
}

/// A change of a setting alone is written, clearing one takes its key out,
/// and a name nothing is registered under takes none.
#[test]
fn a_setting_is_changed_and_cleared_on_its_own() {
    let scratch = machine("audit-change", chosen());
    registry::mutate(scratch.dirs(), |r| {
        assert!(!r.set_audit(&name("other"), chosen()));
        r.set_audit(
            &name("notes"),
            AuditSettings::new(AuditDetail::Metadata, None, Some(history())),
        );
        Ok(())
    })
    .unwrap();
    let text = scratch.text_at(&scratch.registry_file());
    assert!(text.contains(HISTORY));
    assert!(!text.contains("audit_detail") && !text.contains("audit_max_age_days"));
    assert!(!text.contains("other"));
}

/// **A value this build does not know is refused by its key's name**, never
/// read as the default.
#[test]
fn an_unknown_value_of_a_known_key_is_refused_by_name() {
    for (key, value) in [
        ("audit_history", "\"../../escape\""),
        ("audit_history", "\"\""),
        ("audit_history", "7"),
        ("audit_detail", "\"everything\""),
        ("audit_detail", "true"),
        ("audit_max_age_days", "0"),
        ("audit_max_age_days", "36501"),
        ("audit_max_age_days", "-1"),
        ("audit_max_age_days", "1.5"),
        ("audit_max_age_days", "\"90\""),
    ] {
        let scratch = Scratch::new("audit-refused");
        scratch.place(
            &scratch.registry_file(),
            &format!("version = 1\n\n[vaults.notes]\nroot = \"/n\"\n{key} = {value}\n"),
        );
        let refused = registry::read(scratch.dirs()).unwrap_err();
        assert!(
            matches!(refused, ConfigError::Corrupt { .. }),
            "{refused:?}"
        );
        let said = refused.to_string();
        assert!(
            said.contains(key) && said.contains("vault `notes`"),
            "{said}"
        );
    }
}

/// **A history's directory is under the data directory and outside every
/// directory of derived state**, whatever the vault is named.
#[test]
fn a_history_directory_is_apart_from_derived_state() {
    let scratch = Scratch::new("audit-layout");
    let dirs = scratch.dirs();
    let directory = dirs.history_dir(&history());
    assert_eq!(directory, dirs.data_dir().join("audit").join(HISTORY));
    assert!(!directory.starts_with(dirs.vaults_dir()));
    // The one vault name that spells the audit directory's own.
    assert!(!directory.starts_with(dirs.derived_dir(&name("audit"))));
}

/// The histories on disk are the directories named by an ID; anything else
/// is passed over, and no directory at all is no history.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging what stands in the audit directory.
fn the_histories_on_disk_are_the_directories_an_id_names() {
    let scratch = Scratch::new("audit-listing");
    let dirs = scratch.dirs();
    assert_eq!(dirs.history_ids().unwrap(), []);
    let other = HistoryId::new("f".repeat(32)).unwrap();
    for id in [&other, &history()] {
        std::fs::create_dir_all(dirs.history_dir(id)).unwrap();
    }
    std::fs::create_dir(dirs.audit_dir().join("lost+found")).unwrap();
    std::fs::write(dirs.audit_dir().join("e".repeat(32)), "a file").unwrap();
    assert_eq!(dirs.history_ids().unwrap(), [history(), other]);
}

/// A written registry can be confirmed durable, and an absent directory is
/// reported rather than taken for one.
#[test]
fn the_registry_file_is_confirmed_durable() {
    let scratch = machine("audit-confirm", chosen());
    norn_config::registry::confirm_durable(scratch.dirs()).unwrap();
    let empty = Scratch::new("audit-confirm-absent");
    assert!(matches!(
        norn_config::registry::confirm_durable(empty.dirs()),
        Err(ConfigError::MutationUnconfirmed { .. })
    ));
}
