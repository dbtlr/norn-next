//! A vault's declared exclusion: the places its schema keeps out of the vault
//! are walked, reached and listed as nothing, by whole segments and under the
//! case behavior the root proved.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use norn_fs::walk::{Reach, SkipReason, WalkFact};
use norn_fs::{CaseSensitivity, DeclaredExclusion, ExclusionSpec, Vault};

use crate::common::Scratch;

/// Names the listed spellings exactly, ASCII case folded where the root folds:
/// the shape of a host's declaration without its grammar.
#[derive(Debug)]
struct Named(&'static [&'static str]);

impl DeclaredExclusion for Named {
    fn names(&self, path: &str, case: CaseSensitivity) -> bool {
        self.0.iter().any(|name| match case {
            CaseSensitivity::Sensitive => *name == path,
            CaseSensitivity::Insensitive => name.eq_ignore_ascii_case(path),
        })
    }
}

fn declared() -> Option<Arc<dyn DeclaredExclusion>> {
    Some(Arc::new(Named(&[
        "archive",
        "notes/secret.md",
        "assets/big.pdf",
    ])))
}

/// Every fact a walk yields, as its path and, for a skip, its reason.
fn facts(vault: &Vault) -> Vec<(String, Option<SkipReason>)> {
    vault
        .walk()
        .map(|fact| match fact.expect("a fact") {
            WalkFact::File(file) => (file.path().as_path().display().to_string(), None),
            WalkFact::Skipped(skip) => (
                skip.path().as_path().display().to_string(),
                Some(skip.reason()),
            ),
            WalkFact::Unreadable(fact) => panic!("unreadable {fact:?}"),
        })
        .collect()
}

fn arrange(scratch: &Scratch) {
    scratch.place("archive/deep/old.md", b"old");
    scratch.place("archive/photo.png", b"png");
    scratch.place("archive-2024/kept.md", b"kept");
    scratch.place("notes/secret.md", b"secret");
    scratch.place("notes/public.md", b"public");
    scratch.place("assets/big.pdf", b"pdf");
    scratch.place("assets/small.pdf", b"pdf");
}

/// The walk states each declared place as one root and reads nothing beneath
/// it; a scoped walk, a reach and a folder listing answer the same nothing; and
/// the same vault declaring nothing reads it all.
#[test]
fn a_declared_place_is_walked_reached_and_listed_as_nothing() {
    let scratch = Scratch::new("declared-walk");
    arrange(&scratch);
    let spec = ExclusionSpec::new(Vec::new(), declared());
    let vault = spec.open(&scratch.vault()).expect("open");
    let declared = Some(SkipReason::Declared);
    assert_eq!(
        facts(&vault),
        [
            ("archive".to_string(), declared),
            ("archive-2024/kept.md".to_string(), None),
            ("assets/big.pdf".to_string(), declared),
            ("assets/small.pdf".to_string(), None),
            ("notes/public.md".to_string(), None),
            ("notes/secret.md".to_string(), declared),
        ]
    );

    // A scoped walk states its own subtree, as it does under a supplied root.
    for (subtree, root) in [("archive", "archive"), ("archive/deep", "archive/deep")] {
        let walk = vault.walk_subtree(Path::new(subtree)).expect("subtree");
        let facts: Vec<_> = walk.map(|fact| fact.expect("a fact")).collect();
        assert!(
            matches!(
                facts.as_slice(),
                [WalkFact::Skipped(skip)]
                    if skip.reason() == SkipReason::Declared
                        && skip.path().as_path() == Path::new(root)
            ),
            "{subtree}: {facts:?}"
        );
    }
    for (path, root) in [
        ("archive/deep/old.md", "archive"),
        ("archive/new.md", "archive"),
        ("notes/secret.md", "notes/secret.md"),
    ] {
        match vault.reach(Path::new(path)).expect("reach") {
            Reach::Refused(skip) => {
                assert_eq!(skip.reason(), SkipReason::Declared, "{path}");
                assert_eq!(skip.path().as_path(), Path::new(root), "{path}");
            }
            other => panic!("{path} stands: {other:?}"),
        }
    }
    assert!(matches!(
        vault.fact(Path::new("notes/secret.md")),
        Ok(WalkFact::Skipped(skip)) if skip.reason() == SkipReason::Declared
    ));
    let mut listed = Vec::new();
    let read = vault
        .visit_folder_names_or_unreadable(Path::new("archive"), |name| {
            listed.push(name.to_owned());
            ControlFlow::Continue(())
        })
        .expect("listing")
        .expect("readable");
    assert!(
        !read && listed.is_empty(),
        "a declared folder lists nothing"
    );

    // The same root with the declaration taken away reads every file.
    let undeclared = vault.declaring(None);
    assert_eq!(
        facts(&undeclared)
            .into_iter()
            .filter(|(_, skip)| skip.is_some())
            .count(),
        0
    );
}

/// A spelling in another ASCII case is excluded exactly where the root folds
/// case, so the walk and a reach agree with the filesystem's own identity.
#[test]
fn a_declared_place_follows_the_roots_case_behavior() {
    let scratch = Scratch::new("declared-case");
    scratch.place("Archive/old.md", b"old");
    scratch.place("kept.md", b"kept");
    let vault = ExclusionSpec::new(vec![PathBuf::from("unused")], declared())
        .open(&scratch.vault())
        .expect("open");
    let folds = vault.case_sensitivity() == CaseSensitivity::Insensitive;
    let skipped: Vec<_> = facts(&vault)
        .into_iter()
        .filter(|(_, skip)| *skip == Some(SkipReason::Declared))
        .map(|(path, _)| path)
        .collect();
    if folds {
        assert_eq!(skipped, ["Archive"]);
    } else {
        assert!(skipped.is_empty(), "{skipped:?}");
    }
    assert!(
        matches!(
            vault.reach(Path::new("archive/old.md")).expect("reach"),
            Reach::Refused(skip) if skip.reason() == SkipReason::Declared
        ),
        "the asked spelling matches the declaration on every root"
    );
    assert_eq!(
        matches!(
            vault.reach(Path::new("Archive/old.md")).expect("reach"),
            Reach::Refused(skip) if skip.reason() == SkipReason::Declared
        ),
        folds
    );
}
