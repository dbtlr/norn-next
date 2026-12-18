//! The registry file: absent read-only behavior, projection/round-trip,
//! ordering, mutation rollback, unknown-key scoping, and malformed refusals.

use norn_config::ConfigError;
use norn_config::registry::{Entry, PollBackend, Registration, SchemaSource};

use crate::common::{Scratch, entry, name, registry, root};

#[test]
fn absent_read_only_defaults_order_replace_remove_and_same_root() {
    let scratch = Scratch::new("registry-lifecycle");
    let dirs = scratch.dirs();
    assert_eq!(registry::read(dirs).unwrap().entries().count(), 0);
    assert_eq!(
        scratch.names_in(&scratch.config_base()),
        Vec::<String>::new()
    );

    // Default optional fields are omitted from disk.
    registry::mutate(dirs, |r| {
        r.insert(entry("work", "/home/person/work"));
        r.insert(entry("archive", "/home/person/archive"));
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    let text = scratch.text_at(&scratch.registry_file());
    assert!(
        text.contains("root = \"/home/person/notes\"")
            && !text.contains("schema_source")
            && !text.contains("poll_backend")
    );
    let read = registry::read(dirs).unwrap();
    assert_eq!(
        read.entries().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["archive", "notes", "work"]
    );
    let notes = read.get(&name("notes")).unwrap();
    assert_eq!((&notes.schema_source, notes.poll_backend), (&None, None));

    // Replace, remove, and duplicate-root entries.
    let displaced =
        registry::mutate(dirs, |r| Ok(r.insert(entry("notes", "/home/person/moved")))).unwrap();
    assert_eq!(displaced.unwrap().root, root("/home/person/notes"));
    assert_eq!(
        registry::read(dirs)
            .unwrap()
            .get(&name("notes"))
            .unwrap()
            .root,
        root("/home/person/moved")
    );
    assert!(
        registry::mutate(dirs, |r| Ok(r.remove(&name("notes"))))
            .unwrap()
            .is_some()
    );
    assert!(
        registry::mutate(dirs, |r| Ok(r.remove(&name("notes"))))
            .unwrap()
            .is_none()
    );

    registry::mutate(dirs, |r| {
        r.insert(entry("first", "/home/person/shared"));
        r.insert(entry("second", "/home/person/shared"));
        Ok(())
    })
    .unwrap();
    assert!(
        registry::read(dirs).unwrap().get(&name("first")).is_some()
            && registry::read(dirs).unwrap().get(&name("second")).is_some()
    );
}

#[test]
fn registration_projection_and_full_round_trip_combinations() {
    // Direct projection off hand-written TOML bytes.
    let proj = Scratch::new("projection");
    proj.place(
        &proj.registry_file(),
        "version = 1\n\n[vaults.notes]\nroot = \"/home/person/notes\"\n\
         schema_source = \"/home/person/schemas/notes.yaml\"\npoll_backend = \"poll\"\n",
    );
    let mut expected: Registration = entry("notes", "/home/person/notes");
    expected.schema_source = Some(SchemaSource::new("/home/person/schemas/notes.yaml").unwrap());
    expected.poll_backend = Some(PollBackend::Poll);
    assert_eq!(
        registry::read(proj.dirs()).unwrap().get(&name("notes")),
        Some(&expected)
    );

    // All 4 optional-field combinations round-trip whole-value.
    for (with_source, with_backend) in [(false, false), (false, true), (true, false), (true, true)]
    {
        let scratch = Scratch::new("registration-round-trip");
        let mut written: Registration = entry("notes", "/home/person/notes");
        if with_source {
            written.schema_source =
                Some(SchemaSource::new("/home/person/schemas/notes.yaml").unwrap());
        }
        if with_backend {
            written.poll_backend = Some(PollBackend::Poll);
        }
        registry::mutate(scratch.dirs(), |r| {
            r.insert(written.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            registry::read(scratch.dirs()).unwrap().get(&name("notes")),
            Some(&written)
        );
    }
}

#[test]
fn refused_mutation_writes_nothing() {
    let scratch = Scratch::new("refused");
    let dirs = scratch.dirs();
    registry::mutate(dirs, |r| {
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    let before = scratch.text_at(&scratch.registry_file());

    let error = registry::mutate(dirs, |r| {
        r.insert(entry("work", "/home/person/work"));
        Err::<(), _>(ConfigError::DuplicateLabel {
            label: "the caller changed its mind".to_string(),
        })
    })
    .unwrap_err();
    assert!(matches!(error, ConfigError::DuplicateLabel { .. }));
    assert_eq!(scratch.text_at(&scratch.registry_file()), before);
    assert_eq!(registry::read(dirs).unwrap().entries().count(), 1);
}

#[test]
fn unknown_fields_on_amend_vs_reregister_displace_and_rename() {
    // Amend preserves unmodeled keys and clears omitted modeled fields.
    let amend = Scratch::new("amendment");
    amend.place(
        &amend.registry_file(),
        "version = 1\n\n[vaults.notes]\nroot = \"/home/person/notes\"\npoll_backend = \"poll\"\nfuture_field = \"kept\"\n",
    );
    registry::mutate(amend.dirs(), |r| {
        r.amend(entry("notes", "/home/person/moved"));
        Ok(())
    })
    .unwrap();
    let text = amend.text_at(&amend.registry_file());
    assert!(
        text.contains("future_field = \"kept\"")
            && text.contains("/home/person/moved")
            && !text.contains("poll_backend")
    );
    assert_eq!(
        registry::read(amend.dirs()).unwrap().get(&name("notes")),
        Some(&entry("notes", "/home/person/moved"))
    );

    // Remove+insert, bare insert displacement, and rename all drop old unknown keys.
    for (label_name, op) in [("reregister", 0u8), ("displace", 1u8), ("rename", 2u8)] {
        let scratch = Scratch::new(label_name);
        scratch.place(
            &scratch.registry_file(),
            "version = 1\n\n[vaults.notes]\nroot = \"/home/person/notes\"\nfuture_field = \"stale\"\n",
        );
        registry::mutate(scratch.dirs(), |r| {
            match op {
                0 => {
                    r.remove(&name("notes"));
                    r.insert(entry("notes", "/home/person/fresh"));
                }
                1 => {
                    r.insert(entry("notes", "/home/person/fresh"));
                }
                _ => {
                    let moved = r.remove(&name("notes")).unwrap();
                    r.insert(Entry::new(name("archive"), moved.root));
                }
            }
            Ok(())
        })
        .unwrap();
        let text = scratch.text_at(&scratch.registry_file());
        assert!(!text.contains("future_field"), "{label_name}: {text}");
        if op == 2 {
            assert!(text.contains("[vaults.archive]"), "{text}");
        } else {
            assert!(text.contains("/home/person/fresh"), "{text}");
        }
    }
}

#[test]
fn malformed_illegal_name_and_relative_paths_refused_on_read() {
    let illegal = Scratch::new("illegal-in-file");
    illegal.place(
        &illegal.registry_file(),
        "version = 1\n\n[vaults.Notes_1]\nroot = \"/home/person/notes\"\n",
    );
    assert!(matches!(
        registry::read(illegal.dirs()).unwrap_err(),
        ConfigError::IllegalName { .. }
    ));

    for (body, subject) in [
        (
            "version = 1\n\n[vaults.notes]\nroot = \"notes\"\n",
            "vault root",
        ),
        (
            "version = 1\n\n[vaults.notes]\nroot = \"/home/person/notes\"\nschema_source = \"schemas/notes.yaml\"\n",
            "schema source",
        ),
    ] {
        let scratch = Scratch::new("relative-in-file");
        scratch.place(&scratch.registry_file(), body);
        let ConfigError::IllegalPath {
            subject: refused, ..
        } = registry::read(scratch.dirs()).unwrap_err()
        else {
            panic!("`{body}` not refused as IllegalPath");
        };
        assert_eq!(refused, subject);
    }

    for (body, needle) in [
        ("version = 1\n\n[vaults.notes]\n", "`root` is required"),
        (
            "version = 1\n\n[vaults.notes]\nroot = 4\n",
            "`root` is integer",
        ),
        (
            "version = 1\n\n[vaults.notes]\nroot = \"/x\"\npoll_backend = \"kqueue\"\n",
            "names no backend",
        ),
        ("version = 1\nvaults = 3\n", "`vaults` is integer"),
        (
            "version = 1\n\nvaults = { notes = 3 }\n",
            "an entry is a table",
        ),
    ] {
        let scratch = Scratch::new("malformed");
        scratch.place(&scratch.registry_file(), body);
        let ConfigError::Corrupt { reason, .. } = registry::read(scratch.dirs()).unwrap_err()
        else {
            panic!("`{body}` not refused as Corrupt");
        };
        assert!(reason.contains(needle), "`{body}` -> `{reason}`");
    }
}

const HAND_EDITED_REGISTRY: &str = "version = 1\n\n# my comment about ccc\n[vaults.zzz]\nroot = \"/vaults/zzz\"\nfuture_key = \"kept?\"\n\n[vaults.aaa]\nroot = \"/vaults/aaa\"\n";

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the bytes and inode of a hand-edited file.
fn a_mutation_with_no_logical_change_leaves_a_hand_edited_file_untouched() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("registry-hand-edited-noop");
    scratch.place(&scratch.registry_file(), HAND_EDITED_REGISTRY);
    let inode = std::fs::metadata(scratch.registry_file()).unwrap().ino();

    // Nothing changed, and a refusal the caller reports through its own
    // channel rather than as an error: both end with the registry as read.
    registry::mutate(scratch.dirs(), |_| Ok(())).unwrap();
    registry::mutate(scratch.dirs(), |r| {
        let _ = r.get(&name("zzz"));
        r.remove(&name("absent"));
        Ok(())
    })
    .unwrap();

    assert_eq!(
        scratch.text_at(&scratch.registry_file()),
        HAND_EDITED_REGISTRY
    );
    assert_eq!(
        std::fs::metadata(scratch.registry_file()).unwrap().ino(),
        inode
    );
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the bytes and inode of a hand-edited file.
fn a_real_change_to_a_hand_edited_file_still_writes() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("registry-hand-edited-change");
    scratch.place(&scratch.registry_file(), HAND_EDITED_REGISTRY);
    let inode = std::fs::metadata(scratch.registry_file()).unwrap().ino();
    registry::mutate(scratch.dirs(), |r| {
        r.insert(entry("mmm", "/vaults/mmm"));
        Ok(())
    })
    .unwrap();
    assert_ne!(
        std::fs::metadata(scratch.registry_file()).unwrap().ino(),
        inode
    );
    let read = registry::read(scratch.dirs()).unwrap();
    assert_eq!(read.entries().count(), 3);
    assert!(
        scratch
            .text_at(&scratch.registry_file())
            .contains("future_key")
    );
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: asking whether the file was created.
fn an_absent_file_is_still_created_by_a_mutation_that_changes_nothing() {
    let scratch = Scratch::new("registry-noop-creates");
    registry::mutate(scratch.dirs(), |_| Ok(())).unwrap();
    assert!(std::fs::exists(scratch.registry_file()).unwrap());
}
