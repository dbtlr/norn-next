//! The folders a create makes on its way to its name, and the empty folders a
//! removal leaves behind.

use std::path::{Path, PathBuf};

use norn_fs::{Content, Refusal, Transition, remove_empty_folders};

use crate::common::{Scratch, bytes_at, exists, names_in, staged, symlink};

/// Staging makes no folder; publishing makes only missing folders and reports them shallowest first.
#[test]
fn staging_makes_no_folders_and_publishing_reports_only_created_folders() {
    let scratch = Scratch::new("folders-made");
    let preview = staged(
        scratch
            .stage(
                "x/y/fresh.md",
                Transition::Create {
                    content: Content::Held(b"fresh"),
                },
            )
            .unwrap(),
    );
    assert!(!exists(&scratch.at("x")), "staging made a folder");
    scratch.discard(preview);

    scratch.directory("a");
    let published = scratch
        .stage_and_publish(
            "a/b/c/fresh.md",
            Transition::Create {
                content: Content::Held(b"fresh"),
            },
        )
        .unwrap();
    assert_eq!(bytes_at(&scratch.at("a/b/c/fresh.md")), b"fresh");
    assert_eq!(
        published.made_folders,
        vec![PathBuf::from("a/b"), PathBuf::from("a/b/c")]
    );
    assert!(published.durability.is_synced());

    let existing = scratch
        .stage_and_publish(
            "a/in-existing.md",
            Transition::Create {
                content: Content::Held(b"ok"),
            },
        )
        .unwrap();
    assert!(existing.made_folders.is_empty());
    assert!(scratch.shadow_names().is_empty());
}

/// A missing folder replaced by a file or link between stage and publish refuses and leaves nothing.
#[test]
fn missing_folder_becoming_file_or_link_between_phases_refuses() {
    let scratch = Scratch::new("folders-obstruction");
    let s_file = staged(
        scratch
            .stage(
                "a/b/fresh.md",
                Transition::Create {
                    content: Content::Held(b"fresh"),
                },
            )
            .unwrap(),
    );
    scratch.directory("a");
    scratch.place("a/b", b"file");
    assert_eq!(
        scratch.publish(s_file).unwrap_err(),
        Refusal::FolderIsFile {
            path: scratch.at("a/b/fresh.md"),
            folder: scratch.at("a/b"),
        }
    );
    assert_eq!(names_in(&scratch.at("a")), vec!["b".to_string()]);

    let s_link = staged(
        scratch
            .stage(
                "l/b/fresh.md",
                Transition::Create {
                    content: Content::Held(b"fresh"),
                },
            )
            .unwrap(),
    );
    let outside = scratch.vault().with_extension("outside");
    #[allow(clippy::disallowed_methods)]
    std::fs::create_dir_all(&outside).unwrap();
    symlink(&outside, &scratch.at("l"));
    assert!(matches!(
        scratch.publish(s_link).unwrap_err(),
        Refusal::LinkedAncestor { ancestor, .. } if ancestor == scratch.at("l")
    ));
    assert!(names_in(&outside).is_empty());
    assert!(scratch.shadow_names().is_empty());
}

/// Emptying upward removes empty folders deepest-first, stops at non-empty or root, and handles already-gone leaves.
#[test]
#[allow(clippy::disallowed_methods)]
fn empty_folders_are_removed_upward_stopping_at_non_empty_or_root() {
    let scratch = Scratch::new("folders-empty");
    scratch.directory("a/b/c");
    scratch.place("a/keep.md", b"keep");
    let removed =
        remove_empty_folders(&scratch.vault(), scratch.root(), Path::new("a/b/c")).unwrap();
    assert_eq!(
        removed.removed,
        vec![PathBuf::from("a/b/c"), PathBuf::from("a/b")]
    );
    assert!(removed.durability.is_synced());
    assert!(!exists(&scratch.at("a/b")));

    // Starting from an already-gone leaf empties what stands above it without removing the root.
    scratch.directory("only");
    let from_gone = remove_empty_folders(
        &scratch.vault(),
        scratch.root(),
        Path::new("only/gone/leaf"),
    )
    .unwrap();
    assert_eq!(from_gone.removed, vec![PathBuf::from("only")]);
    assert!(exists(&scratch.vault()));
}

/// Emptying upward refuses symlinks and paths leaving the root.
#[test]
#[allow(clippy::disallowed_methods)]
fn emptying_upward_refuses_symlinks_and_uncontained_paths() {
    let scratch = Scratch::new("folders-empty-refusals");
    let outside = scratch.vault().with_extension("outside");
    #[allow(clippy::disallowed_methods)]
    std::fs::create_dir_all(outside.join("empty")).unwrap();
    symlink(&outside, &scratch.at("linked"));
    assert!(matches!(
        remove_empty_folders(&scratch.vault(), scratch.root(), Path::new("linked/empty")).unwrap_err(),
        Refusal::LinkedAncestor { ancestor, .. } if ancestor == scratch.at("linked")
    ));
    assert!(exists(&outside.join("empty")));

    scratch.directory("a");
    for relative in ["../a", "a/../a", "/a"] {
        assert!(matches!(
            remove_empty_folders(&scratch.vault(), scratch.root(), Path::new(relative))
                .unwrap_err(),
            Refusal::InvalidRequest { .. }
        ));
    }
    assert!(exists(&scratch.at("a")));
}
