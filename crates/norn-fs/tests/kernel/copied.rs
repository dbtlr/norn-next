//! A create or a replace whose content is a streamed copy of another file
//! below the same root: the source is reached as a target is, copied into the
//! shadow a chunk at a time, and held to the hash the transition names.
//!
//! A replace's copy is a create's copy at a name that stands: every case
//! below a create's has its replace twin, the target held to its before-state
//! as any replace's is and the source to the hash as a create's is.

use std::path::Path;

use norn_fs::reads::{FileRead, ReadAct, ReadWindow, record_files};
use norn_fs::{AfterState, Content, Refusal, Staging, Transition};

use crate::common::{Scratch, bytes_at, exists, hash, mode_at, set_mode, staged, symlink, wrote};

/// The copy's chunk, which the bodies here are longer than.
const CHUNK: usize = 64 * 1024;

/// A body that crosses two of the copy's chunk boundaries.
fn long_body() -> Vec<u8> {
    (0..CHUNK * 2 + 7)
        .map(|i| b"abcdefghij\n"[i % 11])
        .collect()
}

/// A create of a copy of `source`, which must hash to `bytes`' hash.
fn copy_of<'a>(source: &'a str, bytes: &[u8]) -> Transition<'a> {
    Transition::Create {
        content: Content::CopyOf {
            source: Path::new(source),
            hash: hash(bytes),
        },
    }
}

/// A replace of a file standing at `before` with a copy of `source`, which
/// must hash to `bytes`' hash.
fn replace_copy_of<'a>(before: &[u8], source: &'a str, bytes: &[u8]) -> Transition<'a> {
    Transition::Replace {
        before: hash(before),
        content: Content::CopyOf {
            source: Path::new(source),
            hash: hash(bytes),
        },
    }
}

/// What a replaced target holds before its copy lands.
const OLD: &[u8] = b"what the target held before";

/// Judge `transition` at `relative` as staging would.
fn judge(scratch: &Scratch, relative: &str, transition: Transition<'_>) -> Result<(), Refusal> {
    norn_fs::judge(
        &scratch.vault(),
        scratch.root(),
        Path::new(relative),
        transition,
    )
}

/// **Copied create and replace publish their source's bytes, preserve target mode on replace, and leave the source.**
#[test]
fn copied_create_and_replace_publish_source_bytes_and_leave_source() {
    let scratch = Scratch::new("copy-publishes");
    let body = long_body();
    let source = scratch.place("notes/source.md", &body);

    let created = scratch
        .stage_and_publish("moved/dest.md", copy_of("notes/source.md", &body))
        .expect("a copy onto nothing");
    let AfterState::Present(state) = created.after else {
        panic!("a create published absence");
    };
    assert_eq!(
        (state.content_hash, state.len),
        (hash(&body), body.len() as u64)
    );
    assert_eq!(bytes_at(&scratch.at("moved/dest.md")), body);

    let target = scratch.place("moved/replace.md", OLD);
    set_mode(&target, 0o640);
    let replaced = scratch
        .stage_and_publish(
            "moved/replace.md",
            replace_copy_of(OLD, "notes/source.md", &body),
        )
        .expect("a copy over the before-state");
    let AfterState::Present(rstate) = replaced.after else {
        panic!("a replace published absence");
    };
    assert_eq!(
        (rstate.content_hash, rstate.len),
        (hash(&body), body.len() as u64)
    );
    assert_eq!(bytes_at(&target), body);
    assert_eq!(mode_at(&target) & 0o777, 0o640);
    assert_eq!(bytes_at(&source), body);
    assert!(scratch.shadow_names().is_empty());
}

/// **Copied create and replace are judged like held bytes, and after-state landing reads no source.**
#[test]
fn copied_transitions_match_held_judgment_and_skip_source_when_landed() {
    let scratch = Scratch::new("copy-judged");
    let body = long_body();
    scratch.place("source.md", &body);
    scratch.place("taken.md", b"somebody else's");
    scratch.place("landed.md", &body);
    scratch.place("existing.md", OLD);

    let held_create = Transition::Create {
        content: Content::Held(&body),
    };
    let copied_create = copy_of("source.md", &body);
    for t in [held_create, copied_create] {
        assert_eq!(judge(&scratch, "dest.md", t), Ok(()));
        let s = staged(scratch.stage("dest.md", t).unwrap());
        scratch.discard(s);
    }
    assert_eq!(
        judge(&scratch, "taken.md", held_create),
        judge(&scratch, "taken.md", copied_create)
    );
    assert!(matches!(
        judge(&scratch, "taken.md", copied_create),
        Err(Refusal::DestinationExists { .. })
    ));

    let held_replace = Transition::Replace {
        before: hash(OLD),
        content: Content::Held(&body),
    };
    let copied_replace = replace_copy_of(OLD, "source.md", &body);
    for t in [held_replace, copied_replace] {
        assert_eq!(judge(&scratch, "existing.md", t), Ok(()));
        let s = staged(scratch.stage("existing.md", t).unwrap());
        scratch.discard(s);
    }
    assert_eq!(
        judge(&scratch, "taken.md", held_replace),
        judge(&scratch, "taken.md", copied_replace)
    );

    // Landed target and judge never open the copy's source.
    let _recording = record_files();
    let window = ReadWindow::open();
    assert!(matches!(
        scratch
            .stage("landed.md", copy_of("gone.md", &body))
            .unwrap(),
        Staging::Landed(_)
    ));
    assert!(matches!(
        scratch
            .stage("landed.md", replace_copy_of(OLD, "gone.md", &body))
            .unwrap(),
        Staging::Landed(_)
    ));
    assert_eq!(
        judge(&scratch, "dest.md", copy_of("gone.md", &body)),
        Ok(())
    );
    assert_eq!(
        judge(
            &scratch,
            "existing.md",
            replace_copy_of(OLD, "gone.md", &body)
        ),
        Ok(())
    );
    let (_tally, files) = window.finish_with_files();
    assert!(
        files.iter().all(|f| f.path != scratch.at("gone.md")),
        "{files:?}"
    );
    assert!(scratch.shadow_names().is_empty());
}

/// **A source not at its declared hash, missing, or non-regular refuses both create and replace.**
#[test]
fn copied_source_drift_absence_or_non_regular_refuses_and_leaves_nothing() {
    let scratch = Scratch::new("copy-drifted");
    let body = long_body();
    let edited = [body.as_slice(), b"an edit"].concat();
    let source = scratch.place("source.md", &edited);
    let target = scratch.place("target.md", OLD);
    scratch.place("file", b"a file where a folder would be");
    scratch.directory("folder.md");

    let refusal = scratch
        .stage("dest.md", copy_of("source.md", &body))
        .unwrap_err();
    assert!(matches!(
        refusal,
        Refusal::Drifted { path, expected, observed: Some(obs) }
            if path == source && expected == hash(&body) && obs.content_hash == hash(&edited)
    ));
    let rep_refusal = scratch
        .stage("target.md", replace_copy_of(OLD, "source.md", &body))
        .unwrap_err();
    assert!(matches!(
        rep_refusal,
        Refusal::Drifted {
            observed: Some(_),
            ..
        }
    ));

    for absent in ["absent.md", "missing/source.md", "file/source.md"] {
        assert_eq!(
            scratch.stage("dest.md", copy_of(absent, &body)).map(drop),
            Err(Refusal::Drifted {
                path: scratch.at(absent),
                expected: hash(&body),
                observed: None,
            })
        );
        assert_eq!(
            scratch
                .stage("target.md", replace_copy_of(OLD, absent, &body))
                .map(drop),
            Err(Refusal::Drifted {
                path: scratch.at(absent),
                expected: hash(&body),
                observed: None,
            })
        );
    }
    for (dest, t) in [
        ("dest.md", copy_of("folder.md", &body)),
        ("target.md", replace_copy_of(OLD, "folder.md", &body)),
    ] {
        assert_eq!(
            scratch.stage(dest, t).map(drop),
            Err(Refusal::NotRegularFile {
                path: scratch.at("folder.md"),
            })
        );
    }
    assert!(!exists(&scratch.at("dest.md")));
    assert_eq!(bytes_at(&target), OLD);
    assert!(scratch.shadow_names().is_empty());
}

/// **Containment: a copy never reads a source outside the root (symlink, linked ancestor, escape, absolute).**
#[test]
fn copied_create_and_replace_never_read_a_source_outside_the_root() {
    let scratch = Scratch::new("copy-contained");
    let body = long_body();
    let target = scratch.place("target.md", OLD);
    let outside = scratch.vault().with_extension("outside");
    #[allow(clippy::disallowed_methods)]
    std::fs::create_dir_all(&outside).unwrap();
    #[allow(clippy::disallowed_methods)]
    std::fs::write(outside.join("secret.md"), &body).unwrap();
    symlink(&outside.join("secret.md"), &scratch.at("escape.md"));
    symlink(&outside, &scratch.at("linked"));
    let parent = format!(
        "../{}/secret.md",
        outside.file_name().unwrap().to_string_lossy()
    );
    let absolute = outside.join("secret.md").to_string_lossy().into_owned();

    let _recording = record_files();
    let window = ReadWindow::open();
    for is_replace in [false, true] {
        let dest = if is_replace { "target.md" } else { "dest.md" };
        let make = |src: &'static str| {
            if is_replace {
                replace_copy_of(OLD, src, &body)
            } else {
                copy_of(src, &body)
            }
        };
        assert_eq!(
            scratch.stage(dest, make("escape.md")).map(drop),
            Err(Refusal::SymlinkDestination {
                path: scratch.at("escape.md"),
            })
        );
        assert_eq!(
            scratch.stage(dest, make("linked/secret.md")).map(drop),
            Err(Refusal::LinkedAncestor {
                path: scratch.at("linked/secret.md"),
                ancestor: scratch.at("linked"),
            })
        );
        for uncontained in [parent.as_str(), absolute.as_str()] {
            let t = if is_replace {
                replace_copy_of(OLD, uncontained, &body)
            } else {
                copy_of(uncontained, &body)
            };
            assert!(matches!(
                scratch.stage(dest, t).unwrap_err(),
                Refusal::InvalidRequest { .. }
            ));
        }
    }
    let (tally, files) = window.finish_with_files();
    assert_eq!(tally.document_opens, 0);
    assert!(
        files.iter().all(|f| f.path == target),
        "a source was read: {files:?}"
    );
    assert!(!exists(&scratch.at("dest.md")));
    assert_eq!(bytes_at(&target), OLD);
    assert!(scratch.shadow_names().is_empty());
}

/// **Read accounting: a copied create reads its source once, and a copied replace reads target + source once.**
#[test]
fn copied_create_and_replace_count_reads_and_name_files() {
    let scratch = Scratch::new("copy-reads");
    let body = long_body();
    let source = scratch.place("source.md", &body);
    let target = scratch.place("target.md", OLD);
    let _recording = record_files();

    let w1 = ReadWindow::open();
    let s1 = staged(
        scratch
            .stage("dest.md", copy_of("source.md", &body))
            .unwrap(),
    );
    let (t1, f1) = w1.finish_with_files();
    assert_eq!(
        (t1.document_opens, t1.target_reads, t1.shadow_reads),
        (0, 1, 0)
    );
    assert_eq!(
        f1,
        vec![FileRead {
            act: ReadAct::Target,
            path: source.clone()
        }]
    );
    let _ = wrote(scratch.publish(s1).unwrap());

    let w2 = ReadWindow::open();
    let s2 = staged(
        scratch
            .stage("target.md", replace_copy_of(OLD, "source.md", &body))
            .unwrap(),
    );
    let (t2, f2) = w2.finish_with_files();
    assert_eq!(
        (t2.document_opens, t2.target_reads, t2.shadow_reads),
        (0, 2, 0)
    );
    assert_eq!(
        f2,
        vec![
            FileRead {
                act: ReadAct::Target,
                path: target.clone()
            },
            FileRead {
                act: ReadAct::Target,
                path: source
            },
        ]
    );
    let w3 = ReadWindow::open();
    let _ = wrote(scratch.publish(s2).unwrap());
    let t3 = w3.finish();
    assert_eq!(
        (t3.document_opens, t3.target_reads, t3.shadow_reads),
        (0, 1, 1)
    );
    assert_eq!(bytes_at(&target), body);
}

/// **Preview parity: `judge` refuses invalid source shapes like staging (without reading the source), while leaving source drift to its own transition.**
#[test]
fn judge_matches_staging_on_source_shape_and_leaves_source_state_unread() {
    let scratch = Scratch::new("copy-judged-shape");
    let body = long_body();
    let target = scratch.place("target.md", OLD);
    let outside = scratch.vault().with_extension("outside");
    #[allow(clippy::disallowed_methods)]
    std::fs::create_dir_all(&outside).unwrap();
    #[allow(clippy::disallowed_methods)]
    std::fs::write(outside.join("secret.md"), &body).unwrap();
    symlink(&outside.join("secret.md"), &scratch.at("escape.md"));
    symlink(&outside, &scratch.at("linked"));
    scratch.directory("folder.md");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(scratch.at("pipe.md"))
            .status()
            .unwrap()
            .success()
    );
    scratch.place("landed.md", &body);
    let parent = format!(
        "../{}/secret.md",
        outside.file_name().unwrap().to_string_lossy()
    );
    let absolute = outside.join("secret.md").to_string_lossy().into_owned();

    let shapes = [
        parent.as_str(),
        absolute.as_str(),
        "",
        ".",
        "escape.md",
        "linked/secret.md",
        "folder.md",
        "pipe.md",
    ];
    let _recording = record_files();
    for source in shapes {
        let w = ReadWindow::open();
        let jc = judge(&scratch, "dest.md", copy_of(source, &body));
        let jr = judge(&scratch, "target.md", replace_copy_of(OLD, source, &body));
        let (tally, files) = w.finish_with_files();
        assert_eq!((tally.document_opens, tally.shadow_reads), (0, 0));
        assert!(
            files.iter().all(|f| f.path == target),
            "read source for {source:?}: {files:?}"
        );
        assert_eq!(
            jc,
            scratch.stage("dest.md", copy_of(source, &body)).map(drop),
            "{source:?}"
        );
        assert_eq!(
            jr,
            scratch
                .stage("target.md", replace_copy_of(OLD, source, &body))
                .map(drop),
            "{source:?}"
        );
        assert!(jc.is_err() && jr.is_err());

        // Landed target skips source validation altogether.
        assert_eq!(judge(&scratch, "landed.md", copy_of(source, &body)), Ok(()));
        assert_eq!(
            judge(&scratch, "landed.md", replace_copy_of(OLD, source, &body)),
            Ok(())
        );
    }

    // Source content drift / absence is left to the source's own transition during judge.
    let edited = [body.as_slice(), b"an edit"].concat();
    scratch.place("drifted.md", &edited);
    for source in ["drifted.md", "absent.md", "missing/source.md"] {
        assert_eq!(judge(&scratch, "dest.md", copy_of(source, &body)), Ok(()));
        assert_eq!(
            judge(&scratch, "target.md", replace_copy_of(OLD, source, &body)),
            Ok(())
        );
        assert!(matches!(
            scratch.stage("dest.md", copy_of(source, &body)),
            Err(Refusal::Drifted { .. })
        ));
    }
    assert!(scratch.shadow_names().is_empty());
}
