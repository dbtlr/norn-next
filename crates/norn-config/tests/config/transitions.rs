//! The transition ledger: round trip, absence, refusals, preserved keys and
//! the no-op mutation.

use std::os::unix::fs::{MetadataExt, PermissionsExt};

use norn_config::ConfigError;
use norn_config::transitions::{
    Compatibility, Consent, Direction, HeldLedger, Pending, Reading, Record,
};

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

/// A ledger holding one record per name in `names`, written as another
/// process would: through the locked mutation, so at a new inode.
fn written_elsewhere(scratch: &Scratch, names: &[&str]) {
    transitions::mutate(scratch.dirs(), |ledger| {
        for each in names {
            ledger.insert(name(each), Record::new(root(&format!("/{each}"))));
        }
        Ok(())
    })
    .unwrap();
}

/// **A held reading parses the file once until it changes**: an unchanged
/// file is answered from the reading, and a replacement through the write
/// protocol, or an edit in place that changes the file's size, is read
/// again.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: an edit in place, as a person makes one.
fn a_held_reading_parses_once_until_the_file_changes() {
    let scratch = Scratch::new("ledger-held-read");
    written_elsewhere(&scratch, &["notes"]);
    let mut held = HeldLedger::default();
    let (ledger, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Parsed);
    assert!(ledger.get(&name("notes")).is_some());
    for _ in 0..3 {
        let (_, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
        assert_eq!(
            reading,
            Reading::Held,
            "an unchanged file is not parsed again"
        );
    }

    written_elsewhere(&scratch, &["work"]);
    let (ledger, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Parsed, "a replacement is read again");
    assert!(ledger.get(&name("work")).is_some());

    let text = scratch.text_at(&scratch.transitions_file());
    std::fs::write(scratch.transitions_file(), format!("{text}\n# edited\n")).unwrap();
    let (ledger, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Parsed, "an edit in place is read again");
    assert!(ledger.get(&name("work")).is_some());
}

/// **A held mutation parses nothing and holds what it wrote**: starting from
/// an unchanged held reading it reads no bytes, its write lands as a
/// mutation's does, and the reading it leaves is the file as a fresh read
/// sees it, so the next held read parses nothing and a mutation that then
/// changes nothing writes nothing.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the ledger file a case inspects.
fn a_held_mutation_parses_nothing_and_holds_what_it_wrote() {
    let scratch = Scratch::new("ledger-held-mutate");
    written_elsewhere(&scratch, &["notes"]);
    let mut held = HeldLedger::default();
    transitions::read_held(scratch.dirs(), &mut held).unwrap();
    let mut work = Record::new(root("/work"));
    work.activated = Some("0.2.0".into());
    let ((), mutation) = transitions::mutate_held(scratch.dirs(), &mut held, |ledger| {
        ledger.insert(name("work"), work.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        mutation.reading,
        Reading::Held,
        "the mutation read no bytes"
    );
    assert!(mutation.written);
    let fresh = transitions::read(scratch.dirs()).unwrap();
    assert_eq!(fresh.get(&name("work")), Some(&work), "the write landed");

    let (ledger, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Held, "its own write is not parsed again");
    assert_eq!(
        ledger.records().collect::<Vec<_>>(),
        fresh.records().collect::<Vec<_>>()
    );

    let inode = std::fs::metadata(scratch.transitions_file()).unwrap().ino();
    let ((), mutation) = transitions::mutate_held(scratch.dirs(), &mut held, |ledger| {
        ledger.insert(name("work"), work.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(mutation.reading, Reading::Held);
    assert!(!mutation.written);
    assert_eq!(
        std::fs::metadata(scratch.transitions_file()).unwrap().ino(),
        inode,
        "a mutation that changes nothing writes nothing"
    );
}

/// **A held mutation never loses another writer's change**: a record another
/// process wrote after the reading was taken is read under the lock and kept
/// beside the mutation's own.
#[test]
fn a_held_mutation_keeps_a_change_written_since_its_reading() {
    let scratch = Scratch::new("ledger-held-lost-update");
    written_elsewhere(&scratch, &["notes"]);
    let mut held = HeldLedger::default();
    transitions::read_held(scratch.dirs(), &mut held).unwrap();
    written_elsewhere(&scratch, &["prepared"]);
    let ((), mutation) = transitions::mutate_held(scratch.dirs(), &mut held, |ledger| {
        ledger.insert(name("work"), Record::new(root("/work")));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        mutation.reading,
        Reading::Parsed,
        "the replaced file was read again"
    );
    let ledger = transitions::read(scratch.dirs()).unwrap();
    for each in ["notes", "prepared", "work"] {
        assert!(ledger.get(&name(each)).is_some(), "`{each}` is in the file");
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: change the mode and inspect the ledger.
fn a_held_mutation_refuses_newly_insecure_permissions_before_writing() {
    let scratch = Scratch::new("ledger-held-mutation-mode");
    written_elsewhere(&scratch, &["notes"]);
    let path = scratch.transitions_file();
    let before = std::fs::read(&path).unwrap();
    let mut held = HeldLedger::default();
    transitions::read_held(scratch.dirs(), &mut held).unwrap();

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let refusal = transitions::mutate_held(scratch.dirs(), &mut held, |ledger| {
        ledger.insert(name("work"), Record::new(root("/work")));
        Ok(())
    })
    .unwrap_err();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(refusal, transitions::read(scratch.dirs()).unwrap_err());
    assert_eq!(
        refusal,
        ConfigError::InsecurePermissions {
            path: path.clone(),
            mode: 0o644
        }
    );

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (ledger, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Parsed);
    assert_eq!(
        ledger.get(&name("notes")),
        Some(&Record::new(root("/notes")))
    );
    assert!(ledger.get(&name("work")).is_none());
}

/// **A held reading refuses what a read refuses, and holds nothing it
/// refused**: a newer version, a mode opened to others and a directory
/// opened to others are each refused although the reading was taken before
/// them, and the repaired file is read again.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: loosening modes as a person would.
fn a_held_reading_refuses_what_a_read_refuses() {
    let scratch = Scratch::new("ledger-held-refusals");
    written_elsewhere(&scratch, &["notes"]);
    let mut held = HeldLedger::default();
    transitions::read_held(scratch.dirs(), &mut held).unwrap();

    std::fs::set_permissions(
        scratch.transitions_file(),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        transitions::read_held(scratch.dirs(), &mut held).unwrap_err(),
        ConfigError::InsecurePermissions {
            path: scratch.transitions_file(),
            mode: 0o644
        }
    );
    std::fs::set_permissions(
        scratch.transitions_file(),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let (_, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Parsed);

    let directory = scratch.dirs().config_dir().to_path_buf();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        transitions::read_held(scratch.dirs(), &mut held).unwrap_err(),
        ConfigError::InsecurePermissions { path, .. } if path == directory
    ));
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();

    scratch.place_private(&scratch.transitions_file(), "version = 2\n");
    assert!(matches!(
        transitions::read_held(scratch.dirs(), &mut held).unwrap_err(),
        ConfigError::VersionAhead { .. }
    ));
    assert!(matches!(
        transitions::mutate_held(scratch.dirs(), &mut held, |_| Ok(())).unwrap_err(),
        ConfigError::VersionAhead { .. }
    ));
    assert_eq!(
        scratch.text_at(&scratch.transitions_file()),
        "version = 2\n",
        "a refused file is not written"
    );
    scratch.place_private(&scratch.transitions_file(), "version = 1\n");
    let (ledger, reading) = transitions::read_held(scratch.dirs(), &mut held).unwrap();
    assert_eq!(reading, Reading::Parsed, "the repaired file is read");
    assert_eq!(ledger.records().count(), 0);
}
