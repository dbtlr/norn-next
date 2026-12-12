//! A case-only rename on a root that folds case: the respell.
//!
//! The cases about what a respell does are stated over a root that folds, and
//! they run only where the scratch root is detected to fold — which a default
//! APFS volume does and a Linux temporary directory does not. They are gated on
//! the detected behavior rather than on the platform, so a folding volume
//! anywhere runs them and a case-sensitive one skips them — except on macOS,
//! where a case-sensitive scratch root fails them, so a green macOS run means
//! they asserted. The cases about what a respell refuses run everywhere.

use std::path::Path;

use norn_fs::{
    AfterState, CaseSensitivity, Content, PathNormalizer, Refusal, Staging, Transition,
    confirm_landed,
};
use norn_testkit::churn::{Folding, runs_where_the_volume_folds};

use crate::common::{Scratch, bytes_at, found, hash, identity_at, names_in, staged, wrote};

/// The case behavior the scratch vault's root proves.
fn root_case(scratch: &Scratch) -> CaseSensitivity {
    PathNormalizer::detect(&scratch.vault())
        .expect("the scratch root's case behavior")
        .case_sensitivity()
}

/// Whether the scratch root folds, saying so where a case is skipped for it —
/// and failing the case on macOS, where the scratch root is expected to fold.
#[track_caller]
fn folds(scratch: &Scratch, case: &str) -> bool {
    runs_where_the_volume_folds(
        match root_case(scratch) {
            CaseSensitivity::Insensitive => Folding::Folded,
            CaseSensitivity::Sensitive => Folding::Distinct,
        },
        case,
    )
}

/// A respell of `note.md` to `Note.md`.
fn respell(before: &[u8], content: Option<&'static [u8]>) -> Transition<'static> {
    Transition::Respell {
        to: Path::new("Note.md"),
        before: hash(before),
        content,
    }
}

/// A respell changes only the ASCII case of the final name: another folder,
/// another name, the same spelling, or a case change outside ASCII is refused
/// before anything is read.
#[test]
fn a_respell_that_changes_more_than_ascii_case_is_refused() {
    let scratch = Scratch::new("respell-names");
    scratch.place("a/note.md", b"old");
    for (from, to) in [
        ("a/note.md", "b/Note.md"),
        ("a/note.md", "a/Nope.md"),
        ("a/note.md", "a/note.md"),
        ("a/note.md", "A/note.md"),
        ("a/\u{e9}.md", "a/\u{c9}.md"),
    ] {
        let refusal = scratch
            .stage(
                from,
                Transition::Respell {
                    to: Path::new(to),
                    before: hash(b"old"),
                    content: None,
                },
            )
            .expect_err("a respell that is not a case-only rename");
        assert!(
            matches!(&refusal, Refusal::InvalidRequest { .. }),
            "{from} -> {to}: {refusal}"
        );
    }
    assert!(scratch.shadow_names().is_empty());
}

/// **The bar on a root that does not fold.** A respell on a root that tells
/// the two spellings apart is refused, and nothing is staged.
///
/// There the two spellings are two names, so a rename from one to the other
/// is a move and is planned as one. The forbidden shape is a plain rename:
/// where the new spelling already names another document, it replaces it.
#[test]
fn a_respell_on_a_root_that_does_not_fold_is_refused() {
    let scratch = Scratch::new("respell-sensitive");
    if root_case(&scratch) != CaseSensitivity::Sensitive {
        eprintln!("a_respell_on_a_root_that_does_not_fold_is_refused: skipped, the root folds");
        return;
    }
    scratch.place("note.md", b"old");

    for content in [None, Some(&b"new"[..])] {
        let refusal = scratch
            .stage("note.md", respell(b"old", content))
            .expect_err("a respell on a root that does not fold");
        assert_eq!(
            refusal,
            Refusal::NotCaseFolding {
                path: scratch.at("note.md")
            }
        );
    }

    // And where both spellings are names of their own.
    scratch.place("Note.md", b"another document");
    let refusal = scratch
        .stage("note.md", respell(b"old", None))
        .expect_err("a respell onto another document");
    assert!(
        matches!(refusal, Refusal::NotCaseFolding { .. }),
        "{refusal}"
    );
    assert_eq!(bytes_at(&scratch.at("Note.md")), b"another document");
    assert!(scratch.shadow_names().is_empty());
}

/// Respell without new content renames in place; with new content publishes then renames.
#[test]
fn respell_renames_in_place_and_with_new_content() {
    let scratch = Scratch::new("respell-basic");
    if !folds(&scratch, "respell_renames_in_place_and_with_new_content") {
        return;
    }
    let path = scratch.place("note.md", b"old");
    let before = identity_at(&path);
    let s1 = staged(scratch.stage("note.md", respell(b"old", None)).unwrap());
    assert!(scratch.shadow_names().is_empty());
    let p1 = wrote(scratch.publish(s1).unwrap());
    assert_eq!(names_in(&scratch.vault()), vec!["Note.md".to_string()]);
    assert_eq!(identity_at(&scratch.at("Note.md")), before);
    assert!(p1.durability.is_synced());

    let s2 = staged(
        scratch
            .stage(
                "Note.md",
                Transition::Respell {
                    to: Path::new("note.md"),
                    before: hash(b"old"),
                    content: Some(b"new"),
                },
            )
            .unwrap(),
    );
    assert_eq!(scratch.shadow_names().len(), 1);
    let _ = wrote(scratch.publish(s2).unwrap());
    assert_eq!(names_in(&scratch.vault()), vec!["note.md".to_string()]);
    assert_eq!(bytes_at(&scratch.at("note.md")), b"new");
    assert!(scratch.shadow_names().is_empty());
}

/// **The bar on a respell a crash interrupted halfway.** The old spelling at
/// the new content stages with no shadow, and publication finishes the rename.
#[test]
fn a_respell_found_halfway_finishes_the_rename() {
    let scratch = Scratch::new("respell-halfway");
    if !folds(&scratch, "a_respell_found_halfway_finishes_the_rename") {
        return;
    }
    scratch.place("note.md", b"new");

    let staged = staged(
        scratch
            .stage("note.md", respell(b"old", Some(b"new")))
            .expect("a halfway respell stages"),
    );
    assert!(
        scratch.shadow_names().is_empty(),
        "a halfway respell staged a shadow"
    );
    let _ = wrote(scratch.publish(staged).expect("the rename finishes"));

    assert_eq!(names_in(&scratch.vault()), vec!["Note.md".to_string()]);
    assert_eq!(bytes_at(&scratch.at("Note.md")), b"new");
}

/// Respell recovery: landed respell confirms, foreign-finished respell is found, and reverted respell drifts.
#[test]
#[allow(clippy::disallowed_methods)]
fn respell_landing_confirmation_foreign_completion_and_reversion() {
    let scratch = Scratch::new("respell-landed");
    if !folds(
        &scratch,
        "respell_landing_confirmation_foreign_completion_and_reversion",
    ) {
        return;
    }
    scratch.place("Note.md", b"new");
    let Staging::Landed(landed) = scratch
        .stage("note.md", respell(b"old", Some(b"new")))
        .unwrap()
    else {
        panic!("expected landed");
    };
    let confirmed = confirm_landed(&scratch.vault(), &landed).unwrap();
    assert!(matches!(confirmed.after, AfterState::Present(_)) && confirmed.durability.is_synced());

    // Reverting to old spelling makes confirmation drift.
    std::fs::rename(scratch.at("Note.md"), scratch.at("note.md")).unwrap();
    assert!(matches!(
        confirm_landed(&scratch.vault(), &landed).unwrap_err(),
        Refusal::Drifted { .. }
    ));

    // Another writer finishing a staged respell is found landed.
    let s = staged(scratch.stage("note.md", respell(b"new", None)).unwrap());
    std::fs::rename(scratch.at("note.md"), scratch.at("Note.md")).unwrap();
    let _ = found(scratch.publish(s).unwrap());
    assert_eq!(names_in(&scratch.vault()), vec!["Note.md".to_string()]);
}

/// **On a root that folds, a name is the spelling its folder lists.** A
/// create whose content stands under another spelling is not landed — the
/// name is taken, and not by this create — and a replace or a remove of a
/// spelling the folder no longer lists is drift.
#[test]
fn a_target_under_another_spelling_is_not_this_target() {
    let scratch = Scratch::new("respell-other-spelling");
    if !folds(
        &scratch,
        "a_target_under_another_spelling_is_not_this_target",
    ) {
        return;
    }
    scratch.place("Note.md", b"old");

    let create = scratch
        .stage(
            "note.md",
            Transition::Create {
                content: Content::Held(b"old"),
            },
        )
        .expect_err("a create whose content stands under another spelling");
    assert!(
        matches!(create, Refusal::DestinationExists { .. }),
        "{create}"
    );
    for transition in [
        Transition::Replace {
            before: hash(b"old"),
            content: norn_fs::Content::Held(b"new"),
        },
        Transition::Remove {
            before: hash(b"old"),
        },
    ] {
        let refusal = scratch
            .stage("note.md", transition)
            .expect_err("a target the folder lists under another spelling");
        assert!(matches!(refusal, Refusal::Drifted { .. }), "{refusal}");
    }
    assert_eq!(names_in(&scratch.vault()), vec!["Note.md".to_string()]);
    assert!(scratch.shadow_names().is_empty());
}
