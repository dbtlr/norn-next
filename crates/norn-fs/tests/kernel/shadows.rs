//! Where a staged target's bytes wait, what a leaked shadow can and cannot do,
//! and what staging holds on to between the phases.

use std::ffi::OsStr;

use norn_fs::{Content, Refusal, Transition, is_shadow_name};

use crate::common::{Scratch, bytes_at, exists, hard_link, hash, identity_at, staged};

/// Publication leaves no shadow, discard removes staged shadow without publishing, and residue neither blocks nor is consumed.
#[test]
#[allow(clippy::disallowed_methods)]
fn shadow_lifecycle_cleanup_discard_and_residue_isolation() {
    let scratch = Scratch::new("shadow-lifecycle");
    let residue = scratch
        .shadows()
        .directory()
        .join(format!("norn-shadow-{}-999999999999", std::process::id()));
    std::fs::write(&residue, b"dead writer").unwrap();
    assert!(is_shadow_name(residue.file_name().unwrap()));
    for theirs in [
        ".hidden.md",
        ".note.md.tmp",
        "norn-shadow-notes.md",
        "note.md",
    ] {
        assert!(!is_shadow_name(OsStr::new(theirs)));
    }

    let path = scratch.place("note.md", b"0");
    let discarded = staged(
        scratch
            .stage(
                "note.md",
                Transition::Replace {
                    before: hash(b"0"),
                    content: Content::Held(b"never"),
                },
            )
            .unwrap(),
    );
    scratch.discard(discarded);
    assert_eq!(bytes_at(&path), b"0");

    for round in 0..3 {
        let prev = format!("{round}");
        let next = format!("{}", round + 1);
        let _ = scratch
            .stage_and_publish(
                "note.md",
                Transition::Replace {
                    before: hash(prev.as_bytes()),
                    content: Content::Held(next.as_bytes()),
                },
            )
            .unwrap();
    }
    assert_eq!(bytes_at(&path), b"3");
    assert_eq!(bytes_at(&residue), b"dead writer");
    assert_eq!(scratch.shadow_names().len(), 1);
    assert!(exists(&residue));
}

/// A leaked, hard-link-aliased shadow is never reopened by a later write.
#[test]
fn a_leaked_aliased_shadow_is_never_reopened() {
    let scratch = Scratch::new("shadow-alias");
    let path = scratch.place("note.md", b"live bytes");
    let live = identity_at(&path);

    let stem_derived = scratch.shadows().directory().join(".note.md.tmp");
    let shadow_shaped = scratch.shadows().directory().join("norn-shadow-1-0");
    hard_link(&path, &stem_derived);
    hard_link(&path, &shadow_shaped);

    let _ = scratch
        .stage_and_publish(
            "note.md",
            Transition::Replace {
                before: hash(b"live bytes"),
                content: Content::Held(b"published bytes"),
            },
        )
        .unwrap();

    assert_eq!(bytes_at(&path), b"published bytes");
    assert_ne!(identity_at(&path), live);
    for leak in [&stem_derived, &shadow_shaped] {
        assert_eq!(bytes_at(leak), b"live bytes");
        assert_eq!(identity_at(leak), live);
    }
}

/// An unwritable shadow home refuses staging without modifying the target.
#[test]
fn a_shadow_that_cannot_be_staged_refuses_staging() {
    let scratch = Scratch::new("shadow-blocked");
    let path = scratch.place("note.md", b"old");
    crate::common::set_mode(scratch.shadows().directory(), 0o500);
    crate::common::demand_unwritable(scratch.shadows().directory());

    let refusal = scratch
        .stage(
            "note.md",
            Transition::Replace {
                before: hash(b"old"),
                content: Content::Held(b"new"),
            },
        )
        .unwrap_err();
    assert!(matches!(
        refusal,
        Refusal::Environment {
            operation: "creating",
            kind: std::io::ErrorKind::PermissionDenied,
            ..
        }
    ));
    crate::common::set_mode(scratch.shadows().directory(), 0o755);
    assert_eq!(bytes_at(&path), b"old");
    assert!(scratch.shadow_names().is_empty());
}

/// **The bar on what staging holds.** No descriptor staging opened survives
/// it: not the root, not a folder, not the target, not the shadow.
///
/// Read off this process's descriptor table, keyed on where each descriptor
/// leads, so a descriptor another case in this binary holds is never counted.
/// The forbidden shape is a staged target that carries an open handle into
/// publication: a plan of many targets would hold one per target, and a
/// handle carried across the phases is exactly what lets publication skip
/// asking the filesystem again.
#[cfg(target_os = "linux")]
#[test]
fn no_descriptor_survives_staging() {
    let scratch = Scratch::new("shadow-no-handle");
    scratch.place("folder/note.md", b"old");
    scratch.place("folder/gone.md", b"going");
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the spelling the kernel reports.
    let tree = std::fs::canonicalize(scratch.vault().parent().expect("the vault sits in a tree"))
        .expect("the tree's canonical spelling");
    // The control: a descriptor held under the tree is one the reading sees,
    // so an empty answer below is not an unreadable table.
    {
        #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
        // Harness scaffolding: the control descriptor.
        let _held = std::fs::File::open(scratch.at("folder/note.md")).expect("a held file");
        assert_eq!(
            descriptors_under(&tree).len(),
            1,
            "the reading does not see a held file"
        );
    }

    let staged = [
        staged(
            scratch
                .stage(
                    "folder/note.md",
                    Transition::Replace {
                        before: hash(b"old"),
                        content: norn_fs::Content::Held(b"new"),
                    },
                )
                .expect("a replacement stages"),
        ),
        staged(
            scratch
                .stage(
                    "folder/fresh.md",
                    Transition::Create {
                        content: norn_fs::Content::Held(b"fresh"),
                    },
                )
                .expect("a create stages"),
        ),
        staged(
            scratch
                .stage(
                    "folder/gone.md",
                    Transition::Remove {
                        before: hash(b"going"),
                    },
                )
                .expect("a removal stages"),
        ),
    ];

    let held = descriptors_under(&tree);
    assert!(
        held.is_empty(),
        "staging left descriptors open under the tree: {held:?}"
    );
    for staged in staged {
        scratch.discard(staged);
    }
}

/// Every descriptor this process holds that leads to a name under `tree`.
#[cfg(target_os = "linux")]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: reading this process's descriptor table.
fn descriptors_under(tree: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir("/proc/self/fd")
        .expect("this process's descriptor table")
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|target| target.starts_with(tree))
        .collect()
}
