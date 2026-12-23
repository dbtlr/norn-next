//! **`cat` returns one document's file, never cut.** The bytes come
//! from the disk as the request is answered and the hash is theirs; what the
//! vault does not hold, and what cannot be carried whole as text, is refused
//! with its own reason; and the reads beside it cost what they did.

use crate::attach;

use std::path::Path;

use norn_fs::reads::{ReadTally, ReadWindow};
use norn_host::SOURCE_CEILING;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    AnswerShape, CatParams, CatReport, ErrorDetail, ErrorEnvelope, FindParams, GetParams,
    ReasonCode, RequestPart, ResolutionTarget, SourceRefusal, VaultAddress,
};

const SCHEMA: &str = "version: 1
fields:
  status: { type: text }
paths:
  exclude: [\"archive/**\"]
  validation_exempt: [\"templates/**\"]
";

/// Files a reader that parsed, normalized or cut anything would change.
fn sources() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "notes/commented.md",
            b"---\n# why: kept by hand\nstatus:   draft   # trailing\nlist: [ a,b ]\n---\n\n# T\n"
                .to_vec(),
        ),
        (
            "notes/crlf.md",
            b"---\r\nstatus: draft\r\n---\r\n# T\r\n\r\nmixed\nlast\r\n".to_vec(),
        ),
        ("notes/open.md", b"no final newline".to_vec()),
        (
            "notes/unicode.md",
            "\u{feff}caf\u{e9} cafe\u{301} \u{65e5}\u{672c} \u{1f980} \u{2028}\u{200b}\u{7}\0\u{1b}[31m[b]x[/b]\n"
                .as_bytes()
                .to_vec(),
        ),
        ("notes/empty.md", Vec::new()),
        (
            "notes/long.md",
            format!("# Long\n\n{}", "caf\u{e9} \\ \"quoted\"\n".repeat(9_000)).into_bytes(),
        ),
        (
            "templates/meeting.md",
            b"---\nstatus: [not, text]\ndate: \"{{date}}\"\n---\n[[{{project}}]]\n".to_vec(),
        ),
        ("archive/old.md", b"# Old\n".to_vec()),
        ("notes/latin.md", b"caf\xe9\n".to_vec()),
        ("one/twin.md", b"one\n".to_vec()),
        ("two/twin.md", b"two\n".to_vec()),
        (".norn/schema.yaml", SCHEMA.as_bytes().to_vec()),
        ("picture.png", b"png".to_vec()),
        ("../outside/secret.md", b"secret\n".to_vec()),
    ]
}

fn a_vault(label: &str) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    for (path, bytes) in sources() {
        let at = root.join("vault").join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    for (target, link) in [
        ("../../outside/secret.md", "vault/notes/link.md"),
        ("../outside", "vault/linked"),
    ] {
        std::os::unix::fs::symlink(target, root.join(link)).unwrap();
    }
    let vault = attach::Vault::adopt(&root).unmeasured();
    (sandbox, vault)
}

fn asking(vault: &attach::Vault, target: &str) -> CatParams {
    CatParams::new(
        VaultAddress::name(vault.name().clone()),
        ResolutionTarget::new(target).expect("a target"),
    )
}

fn cat(host: &attach::ServingHost, vault: &attach::Vault, target: &str) -> CatReport {
    let answered = host
        .cat(&asking(vault, target))
        .unwrap_or_else(|refused| panic!("cat {target}: {refused:?}"));
    assert!(answered.answer.is_complete());
    answered.answer.report
}

fn refused(host: &attach::ServingHost, vault: &attach::Vault, target: &str) -> ErrorEnvelope {
    match host.cat(&asking(vault, target)) {
        Err(refused) => refused,
        Ok(answered) => panic!("cat {target} answered {:?}", answered.answer.report),
    }
}

/// The hash of `bytes`, taken over the bytes this case wrote.
fn token(bytes: &[u8]) -> String {
    format!("sha256:{}", norn_fs::ContentHash::of(bytes).to_hex())
}

fn assert_source(report: &CatReport, path: &str, bytes: &[u8]) {
    assert_eq!(report.path.as_str(), path);
    assert_eq!(report.text.as_bytes(), bytes, "{path}");
    assert_eq!(
        serde_json::to_value(&report.content_hash).unwrap(),
        serde_json::json!(token(bytes)),
        "{path}"
    );
}

#[test]
fn a_document_is_returned_byte_for_byte_for_one_file_read() {
    let (_sandbox, vault) = a_vault("host-cat-exact");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    for (path, bytes) in sources().into_iter().take(7) {
        let window = ReadWindow::open();
        let report = cat(&host, &vault, path);
        let read = window.finish();
        assert_source(&report, path, &bytes);
        assert_eq!(read.document_opens, 1, "{path}: {read:?}");
        assert_eq!(read.walk_dirents, 0, "{path} listed a folder: {read:?}");
    }
    // The spellings a get resolves by.
    for target in [
        "commented",
        "/notes/commented.md",
        "NOTES/Commented",
        "commented#",
    ] {
        assert_eq!(
            cat(&host, &vault, target).path.as_str(),
            "notes/commented.md"
        );
    }

    // The reads beside it open no file, before or after one.
    let address = VaultAddress::name(vault.name().clone());
    let window = ReadWindow::open();
    host.get(&GetParams::new(
        address.clone(),
        ResolutionTarget::new("commented").unwrap(),
    ))
    .expect("get answers");
    host.find(&FindParams::new(address)).expect("find answers");
    assert_eq!(window.finish(), ReadTally::default());
}

#[test]
fn what_cannot_be_returned_whole_is_refused_with_its_own_reason() {
    let (_sandbox, vault) = a_vault("host-cat-refusals");
    let root = vault.path().to_path_buf();
    let sized = |name: &str, len: u64| {
        std::fs::write(root.join(name), vec![b'a'; usize::try_from(len).unwrap()]).unwrap();
    };
    sized("notes/exact.md", SOURCE_CEILING);
    sized("notes/over.md", SOURCE_CEILING + 1);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let whole = cat(&host, &vault, "exact");
    assert_eq!(whole.text.len() as u64, SOURCE_CEILING);
    assert_eq!(
        serde_json::to_value(&whole.content_hash).unwrap(),
        serde_json::json!(token(whole.text.as_bytes()))
    );

    let window = ReadWindow::open();
    let over = refused(&host, &vault, "over");
    assert_eq!(
        window.finish().document_opens,
        0,
        "an over-long file was read"
    );
    assert_eq!(
        over.detail(),
        &ErrorDetail::source_refused(
            norn_wire::DocumentPath::new("notes/over.md").unwrap(),
            SourceRefusal::too_large(8_388_609, 8_388_608),
        )
    );
    for part in ["8388609", "8388608"] {
        assert!(over.message().contains(part), "{}", over.message());
    }

    let source = |path: &str, reason| {
        ErrorDetail::source_refused(norn_wire::DocumentPath::new(path).unwrap(), reason)
    };
    for (target, detail) in [
        (
            "notes/latin.md",
            source("notes/latin.md", SourceRefusal::not_utf8(3)),
        ),
        (
            "archive/old",
            source("archive/old.md", SourceRefusal::excluded()),
        ),
        (
            "/archive/old.md",
            source("archive/old.md", SourceRefusal::excluded()),
        ),
    ] {
        assert_eq!(refused(&host, &vault, target).detail(), &detail, "{target}");
    }
    // Nothing the vault does not hold as a document is reachable: a link out
    // of it, a path climbing out of it, a file that is no document, and its
    // own control files.
    for target in [
        "notes/link",
        "linked/secret",
        "secret",
        "../outside/secret.md",
        "notes/../../outside/secret.md",
        "/../outside/secret.md",
        "picture.png",
        ".norn/schema.yaml",
        "no-such-document",
    ] {
        assert_eq!(
            refused(&host, &vault, target).code(),
            &ReasonCode::VaultUnknownTarget,
            "{target}"
        );
    }
    let get = |target: &str| {
        host.get(&GetParams::new(
            VaultAddress::name(vault.name().clone()),
            ResolutionTarget::new(target).unwrap(),
        ))
        .expect_err("a refused get")
    };
    for target in ["twin", "no-such-document"] {
        assert_eq!(refused(&host, &vault, target), get(target), "{target}");
    }
    for target in ["commented#T", "commented#^block"] {
        let anchored = refused(&host, &vault, target);
        assert_eq!(
            anchored.detail(),
            &ErrorDetail::part_not_taken(RequestPart::Anchor, Some(AnswerShape::Source))
        );
        assert!(
            anchored.message().contains("use get"),
            "{}",
            anchored.message()
        );
    }
}

/// The disk is what answers: an edit is returned at once, with its own hash,
/// and a file or a permission taken away is said for what it is.
#[test]
fn the_file_answers_whatever_the_index_still_holds() {
    use std::os::unix::fs::PermissionsExt;
    let (_sandbox, vault) = a_vault("host-cat-disk");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let at = vault.path().join("notes/commented.md");

    let edited = b"---\nstatus: done # by hand\n---\r\nnewer than the index";
    std::fs::write(&at, edited).unwrap();
    assert_source(
        &cat(&host, &vault, "commented"),
        "notes/commented.md",
        edited,
    );

    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        refused(&host, &vault, "commented").detail(),
        &ErrorDetail::source_refused(
            norn_wire::DocumentPath::new("notes/commented.md").unwrap(),
            SourceRefusal::permission_denied(),
        )
    );
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_source(
        &cat(&host, &vault, "commented"),
        "notes/commented.md",
        edited,
    );

    // The index may or may not have met the deletion yet; both answers are
    // refusals, and the one that follows is the unknown target.
    std::fs::remove_file(&at).unwrap();
    wait_until(
        "the index to meet the deletion",
        attach::read_budget(attach::READY_LIMIT),
        || {
            let refusal = refused(&host, &vault, "commented");
            match refusal.detail() {
                ErrorDetail::UnknownTarget { .. } => Observed::Met(()),
                ErrorDetail::SourceRefused { reason, .. } => {
                    assert_eq!(reason, &SourceRefusal::missing());
                    Observed::pending("the index still holds it")
                }
                other => panic!("a deleted document answered {other:?}"),
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}
