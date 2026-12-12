//! What staging asks of a target before anything is published, and what it
//! does when the answer is no.
//!
//! Every refusal here ends with the target byte-identical to what it held when
//! the call began and with no shadow left behind: a staging refusal is found
//! before publication, so it writes nothing.

use norn_fs::{Content, Refusal, Staging, Transition};

use crate::common::{Scratch, bytes_at, exists, hash, identity_at, staged};

/// Stale before-state or replacement onto absence refuses as drift without staging a shadow.
#[test]
fn stale_before_state_and_replacement_onto_absence_refuse_as_drift() {
    let scratch = Scratch::new("precondition-drift");
    let path = scratch.place("note.md", b"what somebody else wrote");
    let stale = hash(b"what the caller read");

    for transition in [
        Transition::Replace {
            before: stale,
            content: norn_fs::Content::Held(b"ours"),
        },
        Transition::Remove { before: stale },
    ] {
        let refusal = scratch.stage("note.md", transition).unwrap_err();
        assert!(matches!(
            refusal,
            Refusal::Drifted { expected, observed: Some(obs), .. }
                if expected == stale && obs.content_hash == hash(b"what somebody else wrote")
        ));
    }
    for relative in ["gone.md", "absent-folder/gone.md"] {
        let refusal = scratch
            .stage(
                relative,
                Transition::Replace {
                    before: stale,
                    content: norn_fs::Content::Held(b"ours"),
                },
            )
            .unwrap_err();
        assert!(matches!(refusal, Refusal::Drifted { observed: None, .. }));
        assert!(!exists(&scratch.at(relative)));
    }
    assert_eq!(bytes_at(&path), b"what somebody else wrote");
    assert!(scratch.shadow_names().is_empty());
}

/// Targets already at their after-state (present bytes or absent removal) stage as landed with no shadow.
#[test]
fn targets_already_at_after_state_stage_as_landed_with_no_shadow() {
    let scratch = Scratch::new("already-landed");
    for relative in ["gone.md", "absent-folder/gone.md"] {
        let staging = scratch
            .stage(
                relative,
                Transition::Remove {
                    before: hash(b"old"),
                },
            )
            .unwrap();
        assert!(
            matches!(staging, Staging::Landed(ref l) if l.path() == std::path::Path::new(relative))
        );
    }

    let path = scratch.place("note.md", b"the after-state");
    let before = identity_at(&path);
    for transition in [
        Transition::Create {
            content: Content::Held(b"the after-state"),
        },
        Transition::Replace {
            before: hash(b"the before-state"),
            content: Content::Held(b"the after-state"),
        },
        Transition::Replace {
            before: hash(b"the after-state"),
            content: Content::Held(b"the after-state"),
        },
    ] {
        assert!(matches!(
            scratch.stage("note.md", transition).unwrap(),
            Staging::Landed(_)
        ));
    }
    assert_eq!(identity_at(&path), before);
    assert!(scratch.shadow_names().is_empty());
}

/// A create onto nothing stages a shadow without publishing; a taken name (file, empty file, folder) refuses.
#[test]
fn create_stages_shadow_on_absence_and_refuses_every_taken_name() {
    let scratch = Scratch::new("create-staging");
    let staged_create = staged(
        scratch
            .stage(
                "fresh.md",
                Transition::Create {
                    content: Content::Held(b"fresh bytes"),
                },
            )
            .unwrap(),
    );
    assert_eq!(staged_create.path(), std::path::Path::new("fresh.md"));
    assert!(!exists(&scratch.at("fresh.md")));
    assert_eq!(bytes_at(&scratch.only_shadow()), b"fresh bytes");
    scratch.discard(staged_create);

    let document = scratch.place("note.md", b"bytes");
    let empty = scratch.place("empty.md", b"");
    let directory = scratch.directory("folder.md");
    for (relative, taken) in [
        ("note.md", &document),
        ("empty.md", &empty),
        ("folder.md", &directory),
    ] {
        assert_eq!(
            scratch
                .stage(
                    relative,
                    Transition::Create {
                        content: Content::Held(b"ours")
                    }
                )
                .unwrap_err(),
            Refusal::DestinationExists {
                path: taken.to_path_buf()
            }
        );
    }
    assert!(scratch.shadow_names().is_empty());
}

/// A target that is a symbolic link is refused on every transition, whether
/// the link resolves or dangles.
///
/// The two are opposite mistakes and neither is a document write: reading
/// through a resolving link would take bytes from one place and publish at
/// another, and a rename onto a dangling one would replace the link itself. So
/// the refusal keys on being a link and asks nothing about the target.
#[test]
fn a_symlinked_target_is_refused_whether_or_not_it_resolves() {
    let scratch = Scratch::new("symlink");
    let real = scratch.place("real.md", b"the target's bytes");
    crate::common::symlink(&real, &scratch.at("resolving.md"));
    crate::common::symlink(&scratch.at("nothing.md"), &scratch.at("dangling.md"));

    for link in ["resolving.md", "dangling.md"] {
        for transition in [
            Transition::Create {
                content: Content::Held(b"ours"),
            },
            Transition::Replace {
                before: hash(b"the target's bytes"),
                content: norn_fs::Content::Held(b"ours"),
            },
            Transition::Remove {
                before: hash(b"the target's bytes"),
            },
        ] {
            let refusal = scratch
                .stage(link, transition)
                .expect_err("a symlinked target");
            assert_eq!(
                refusal,
                Refusal::SymlinkDestination {
                    path: scratch.at(link)
                },
                "{link} was refused as something other than a link"
            );
        }
    }
    assert_eq!(bytes_at(&real), b"the target's bytes");
    assert!(!exists(&scratch.at("nothing.md")));
    assert!(scratch.shadow_names().is_empty());
}

/// An unreadable target is an environmental refusal, never drift and never
/// absence.
///
/// The distinction is the whole point: absence would let a create proceed and
/// drift would send a caller re-planning against a document it cannot see. A
/// permission that was revoked is the machine's problem and says so.
#[test]
fn an_unreadable_target_is_an_environmental_refusal() {
    let scratch = Scratch::new("unreadable");
    let path = scratch.place("note.md", b"bytes nobody can read");
    crate::common::set_mode(&path, 0o000);
    crate::common::demand_unreadable(&path);

    let refusal = scratch
        .stage(
            "note.md",
            Transition::Replace {
                before: hash(b"bytes nobody can read"),
                content: norn_fs::Content::Held(b"ours"),
            },
        )
        .expect_err("an unreadable target");

    assert!(
        matches!(
            &refusal,
            Refusal::Environment {
                kind: std::io::ErrorKind::PermissionDenied,
                ..
            }
        ),
        "{refusal}"
    );
    crate::common::set_mode(&path, 0o644);
    assert_eq!(bytes_at(&path), b"bytes nobody can read");
    assert!(scratch.shadow_names().is_empty());
}

/// **The bar on a name that is not a regular file.** A pipe at a document's
/// name is refused, and refused without waiting: opening a FIFO for reading
/// holds the caller until somebody writes to the pipe.
#[test]
fn a_pipe_at_a_target_refuses_without_waiting() {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let scratch = Scratch::new("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(scratch.at("note.md"))
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo failed");
        let refusal = scratch
            .stage(
                "note.md",
                Transition::Replace {
                    before: hash(b"old"),
                    content: norn_fs::Content::Held(b"new"),
                },
            )
            .expect_err("a pipe is not a document to replace");
        let _ = sender.send(refusal);
    });

    let refusal = receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("staging never returned: a pipe at the target held it inside open");
    assert!(
        matches!(&refusal, Refusal::NotRegularFile { .. }),
        "{refusal}"
    );
}
