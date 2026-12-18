//! The transition ledger: round trip, absence, refusals, preserved keys and
//! the no-op mutation.

use std::os::unix::fs::{MetadataExt, PermissionsExt};

use norn_config::ConfigError;
use norn_config::transitions::{Compatibility, Consent, Direction, Pending, Record};

use crate::common::{Scratch, name, root, transitions};

fn read_error(scratch: &Scratch, text: &str) -> ConfigError {
    scratch.place_private(&scratch.transitions_file(), text);
    transitions::read(scratch.dirs()).unwrap_err()
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
#[test]
fn an_absent_ledger_reads_empty_and_is_not_created_by_a_read() {
    let scratch = Scratch::new("ledger-absent");
    let ledger = transitions::read(scratch.dirs()).unwrap();
    assert_eq!(ledger.records().count(), 0);
    assert!(!scratch.transitions_file().exists());
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
fn a_record_round_trips_with_its_pending_transition_and_consent() {
    let scratch = Scratch::new("ledger-round-trip");
    let mut full = Record::new(root("/home/person/notes"));
    full.root_identity = Some("64769:42".into());
    full.activated = Some("0.9.0+abc".into());
    full.pending = Some(Pending {
        previous: Some("0.9.0+abc".into()),
        target: "0.10.0+def".into(),
        direction: Direction::Upgrade,
        class: Compatibility::EmbeddingsDiscarded,
        offline: true,
        consent: Some(Consent {
            target: "0.10.0+def".into(),
            root_identity: "64769:42".into(),
            discard: "embeddings for another model".into(),
        }),
    });
    let bare = Record::new(root("/home/person/work"));
    transitions::mutate(scratch.dirs(), |ledger| {
        ledger.insert(name("notes"), full.clone());
        ledger.insert(name("work"), bare.clone());
        Ok(())
    })
    .unwrap();

    let mode = std::fs::metadata(scratch.transitions_file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let ledger = transitions::read(scratch.dirs()).unwrap();
    assert_eq!(ledger.get(&name("notes")), Some(&full));
    assert_eq!(ledger.get(&name("work")), Some(&bare));
}

#[test]
fn every_direction_and_class_round_trips() {
    let scratch = Scratch::new("ledger-spellings");
    let classes = [
        Compatibility::Compatible,
        Compatibility::LosslessWork,
        Compatibility::EmbeddingsDiscarded,
        Compatibility::Offline,
        Compatibility::Blocked,
    ];
    let directions = [
        Direction::Upgrade,
        Direction::Downgrade,
        Direction::SameVersion,
        Direction::Unknown,
    ];
    for class in classes {
        for direction in directions {
            let mut record = Record::new(root("/home/person/notes"));
            record.pending = Some(Pending {
                previous: None,
                target: "t".into(),
                direction,
                class,
                offline: false,
                consent: None,
            });
            transitions::mutate(scratch.dirs(), |ledger| {
                ledger.insert(name("notes"), record.clone());
                Ok(())
            })
            .unwrap();
            let read = transitions::read(scratch.dirs()).unwrap();
            assert_eq!(read.get(&name("notes")), Some(&record));
        }
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
fn a_mode_open_to_others_is_refused_with_the_path() {
    let scratch = Scratch::new("ledger-mode");
    scratch.place_private(&scratch.transitions_file(), "version = 1\n");
    std::fs::set_permissions(
        scratch.transitions_file(),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        transitions::read(scratch.dirs()).unwrap_err(),
        ConfigError::InsecurePermissions {
            path: scratch.transitions_file(),
            mode: 0o644
        }
    );
}

#[test]
fn a_version_ahead_or_unreadable_version_is_refused() {
    let scratch = Scratch::new("ledger-version");
    assert_eq!(
        read_error(&scratch, "version = 2\n"),
        ConfigError::VersionAhead {
            path: scratch.transitions_file(),
            found: 2,
            supported: 1
        }
    );
    for text in ["", "[vaults]\n", "version = \"1\"\n"] {
        assert!(
            matches!(read_error(&scratch, text), ConfigError::Corrupt { path, .. } if path == scratch.transitions_file()),
            "{text:?}"
        );
    }
}

#[test]
fn bytes_that_do_not_parse_are_refused() {
    let scratch = Scratch::new("ledger-garbage");
    let error = read_error(&scratch, "\u{0}\u{1} not toml [[[");
    assert!(
        matches!(&error, ConfigError::Corrupt { path, .. } if *path == scratch.transitions_file()),
        "{error}"
    );
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
fn an_unread_key_under_pending_or_its_consent_is_refused() {
    let scratch = Scratch::new("ledger-unread-pending");
    let pending = "version = 1\n[vaults.notes]\nroot = \"/n\"\n[vaults.notes.pending]\n\
                   target = \"t\"\ndirection = \"upgrade\"\nclass = \"compatible\"\n";
    for extra in [
        "later = 1\n",
        "[vaults.notes.pending.consent]\ntarget = \"t\"\nroot_identity = \"i\"\ndiscard = \"d\"\nscope = \"all\"\n",
    ] {
        let error = read_error(&scratch, &format!("{pending}{extra}"));
        let ConfigError::Corrupt { path, reason } = &error else {
            panic!("{error:?}");
        };
        assert_eq!(*path, scratch.transitions_file());
        assert!(reason.contains("does not read"), "{reason}");
        // A mutation refuses on the same terms, and leaves the file as it was.
        let before = std::fs::read(scratch.transitions_file()).unwrap();
        assert_eq!(
            transitions::mutate(scratch.dirs(), |_| Ok(())).unwrap_err(),
            error
        );
        assert_eq!(std::fs::read(scratch.transitions_file()).unwrap(), before);
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
fn keys_this_build_does_not_model_survive_a_rewrite_outside_pending() {
    let scratch = Scratch::new("ledger-preserve");
    scratch.place_private(
        &scratch.transitions_file(),
        "version = 1\nnote = \"top\"\n[vaults.notes]\nroot = \"/n\"\nlater = \"kept\"\n",
    );
    transitions::mutate(scratch.dirs(), |ledger| {
        ledger.get_mut(&name("notes")).unwrap().activated = Some("0.9.0".into());
        Ok(())
    })
    .unwrap();
    let text = std::fs::read_to_string(scratch.transitions_file()).unwrap();
    assert!(text.contains("note = \"top\""), "{text}");
    assert!(text.contains("later = \"kept\""), "{text}");
    assert!(text.contains("activated = \"0.9.0\""), "{text}");
    assert!(transitions::read(scratch.dirs()).is_ok());
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
fn a_mutation_that_changes_nothing_leaves_bytes_and_inode_alone() {
    let scratch = Scratch::new("ledger-noop");
    transitions::mutate(scratch.dirs(), |ledger| {
        ledger.insert(name("notes"), Record::new(root("/n")));
        Ok(())
    })
    .unwrap();
    let before = std::fs::metadata(scratch.transitions_file()).unwrap();
    let bytes = std::fs::read(scratch.transitions_file()).unwrap();
    transitions::mutate(scratch.dirs(), |_| Ok(())).unwrap();
    transitions::mutate(scratch.dirs(), |ledger| {
        ledger.insert(name("notes"), Record::new(root("/n")));
        Ok(())
    })
    .unwrap();
    let after = std::fs::metadata(scratch.transitions_file()).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(std::fs::read(scratch.transitions_file()).unwrap(), bytes);
    assert!(
        std::fs::read_dir(scratch.dirs().config_dir())
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp")),
    );
}
