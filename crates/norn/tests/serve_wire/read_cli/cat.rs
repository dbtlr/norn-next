//! `cat` through the installed CLI and the native route: stdout holds a
//! document's file byte for byte and nothing else, a refused document prints
//! nothing there, and the hash the host reports guards a later write.
use std::os::unix::fs::PermissionsExt;

use norn_wire::CatParams;
use sha2::{Digest, Sha256};

use super::*;

/// The most bytes `cat` returns, as its contract states it.
const CEILING: usize = 8 * 1024 * 1024;

/// Text as costly to carry as text can be: most of it spelled as an escape
/// by JSON, the rest multi-byte, and no final newline. Exactly `len` bytes.
fn costly(len: usize) -> Vec<u8> {
    let unit = "\u{1}\"\\\r\n\u{65e5}\t\u{7f}\u{1f980}\0".as_bytes();
    let mut bytes = unit.repeat(len / unit.len());
    bytes.resize(len, b'.');
    bytes
}

/// Each served document beside the bytes this case wrote for it.
fn sources() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "notes/commented.md",
            b"---\n# why: kept by hand\nstatus:   draft   # trailing\nlist: [ a,b ]\n---\n\n# T\n"
                .to_vec(),
        ),
        (
            "notes/crlf.md",
            b"---\r\nstatus: draft\r\n---\r\n# T\r\n\r\nbody\r\n".to_vec(),
        ),
        ("notes/open.md", b"no final newline".to_vec()),
        (
            "notes/unicode.md",
            "\u{feff}caf\u{e9} cafe\u{301} \u{65e5}\u{672c} \u{1f980} \u{2028} [b]x[/b] {y} \u{7}\0\u{1b}[31m\n"
                .as_bytes()
                .to_vec(),
        ),
        ("notes/empty.md", Vec::new()),
        (
            "notes/long.md",
            format!("# Long\n\n{}", "caf\u{e9} \"quoted\" \\ end\n".repeat(9_000)).into_bytes(),
        ),
        ("templates/exempt.md", b"---\nstatus: [no]\n---\n{{title}}\n".to_vec()),
        ("notes/ceiling.md", costly(CEILING)),
    ]
}

fn served(label: &str) -> (Fixture, Served, u16, String, PathBuf) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = fixture.sandbox.work_dir().join("notes");
    let put = |path: &str, bytes: &[u8]| {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    };
    for (path, bytes) in sources() {
        put(path, &bytes);
    }
    put("notes/over.md", &vec![b'a'; CEILING + 1]);
    put("notes/latin.md", b"caf\xe9\n");
    put("archive/old.md", b"old\n");
    put("one/twin.md", b"one\n");
    put("two/twin.md", b"two\n");
    put("notes/locked.md", b"locked\n");
    put("../outside/secret.md", b"the outside secret\n");
    std::os::unix::fs::symlink("../../outside/secret.md", root.join("notes/link.md")).unwrap();
    put(
        ".norn/schema.yaml",
        b"version: 1\nfields:\n  status: { type: text }\npaths:\n  exclude: [\"archive/**\"]\n  validation_exempt: [\"templates/**\"]\n",
    );
    std::fs::set_permissions(
        root.join("notes/locked.md"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let ready = json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":[],
        "limit":1,"after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer, root)
}

/// The token of `bytes`, computed apart from the host.
fn token(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
}

fn cat_body(target: &str) -> Value {
    json!({"vault":address("notes"),"target":target})
}

/// `norn cat` of `target`, its stdout kept past the largest document's size.
fn cat(fixture: &Fixture, port: u16, target: &str, exit: i32) -> Outcome {
    let output = Run::new(&fixture.sandbox, &fixture.binary)
        .capture_limit(2 * CEILING as u64)
        .args(["--port", &port.to_string(), "cat", "--vault", "notes"])
        .arg(target)
        .wait()
        .unwrap();
    assert_eq!(
        output.status,
        RunStatus::Exited(exit),
        "{target}: {}",
        output.stderr_text()
    );
    output
}

#[test]
fn stdout_is_the_file_byte_for_byte_and_the_report_carries_its_hash() {
    let (fixture, served, port, bearer, root) = served("cli-cat");
    for (path, bytes) in sources() {
        let printed = cat(&fixture, port, path, 0);
        assert!(printed.stdout == bytes, "{path}: stdout is not the file");
        assert!(
            printed.stderr.is_empty(),
            "{path}: {}",
            printed.stderr_text()
        );

        let reply = support::exchange_within(
            port,
            "POST",
            "/v1/wire/cat",
            Some(&bearer),
            &serde_json::to_vec(&cat_body(path)).unwrap(),
            std::time::Duration::from_secs(60),
        );
        assert_eq!(reply.status, 200, "{path}");
        let report = json_of(&reply)["report"].clone();
        assert!(
            report["text"].as_str().unwrap().as_bytes() == bytes,
            "{path}: the report's text is not the file"
        );
        assert_eq!(report["path"], path);
        assert_eq!(report["content_hash"], token(&bytes), "{path}");
        assert_eq!(report.as_object().unwrap().len(), 3, "{path}");
    }

    // The bytes on disk now, whatever the index holds.
    let edited = b"---\nstatus: done # by hand\n---\r\nnewer than the index";
    std::fs::write(root.join("notes/crlf.md"), edited).unwrap();
    assert_eq!(cat(&fixture, port, "crlf", 0).stdout, edited);

    // A reader that stops early ends the run as it ends any other command's.
    let mut child = std::process::Command::new(&fixture.binary)
        .args([
            "--port",
            &port.to_string(),
            "cat",
            "--vault",
            "notes",
            "ceiling",
        ])
        .env_clear()
        .envs(fixture.sandbox.environment())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let ended = child.wait_with_output().unwrap();
    assert_eq!(ended.status.code(), Some(141));
    assert!(
        ended.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&ended.stderr)
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_refused_document_prints_its_reason_and_nothing_on_stdout() {
    let (fixture, served, port, bearer, root) = served("cli-cat-refused");
    let refused = |target: &str, exit: i32, code: &str, kind: Option<&str>, says: &[&str]| {
        let printed = cat(&fixture, port, target, exit);
        assert!(
            printed.stdout.is_empty(),
            "{target}: {}",
            printed.stdout_text()
        );
        for part in says {
            assert!(
                printed.stderr_text().contains(part),
                "{target}: {}",
                printed.stderr_text()
            );
        }
        let reply = call::<CatParams>(port, &bearer, Verb::Cat, &cat_body(target));
        let refusal = json_of(&reply);
        assert_eq!(refusal["code"], code, "{target}: {refusal}");
        if let Some(kind) = kind {
            assert_eq!(refusal["detail"]["reason"]["kind"], kind, "{target}");
        }
        assert_eq!(
            mcp(port, &bearer, "cat", &cat_body(target))["error"],
            refusal,
            "{target}"
        );
    };
    let source = "vault/source-refused";
    refused(
        "twin",
        22,
        "vault/ambiguous-target",
        None,
        &["one/twin", "two/twin"],
    );
    refused("absent", 21, "vault/unknown-target", None, &["absent"]);
    refused(
        "archive/old",
        21,
        source,
        Some("excluded"),
        &["paths.exclude"],
    );
    refused(
        "locked",
        25,
        source,
        Some("permission_denied"),
        &["permission"],
    );
    refused(
        "notes/latin.md",
        25,
        source,
        Some("not_utf8"),
        &["not UTF-8"],
    );
    refused(
        "over",
        23,
        source,
        Some("too_large"),
        &["8388609", "8388608"],
    );
    refused(
        "commented#T",
        2,
        "request/part-not-taken",
        None,
        &["use get"],
    );
    for outside in [
        "notes/link",
        "../outside/secret.md",
        "notes/../../outside/secret.md",
    ] {
        refused(outside, 21, "vault/unknown-target", None, &[]);
    }

    // Deleted after indexing: refused whether or not the index has met it.
    std::fs::remove_file(root.join("notes/open.md")).unwrap();
    let gone = cat(&fixture, port, "open", 21);
    assert!(gone.stdout.is_empty());

    // The command prints a file, never a report.
    let formatted = cli(
        &fixture,
        port,
        &["cat", "--vault", "notes", "commented", "--format", "json"],
        2,
    );
    assert!(formatted.stdout.is_empty(), "{}", formatted.stdout_text());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn the_reported_hash_guards_a_later_write() {
    let (fixture, served, port, bearer, root) = served("cli-cat-guard");
    let reported = || {
        mcp(port, &bearer, "cat", &cat_body("crlf"))["report"]["content_hash"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let guarded = |token: &str, exit: i32| {
        let condition =
            json!({"condition":"content_hash","path":"notes/crlf.md","hash":token}).to_string();
        cli(
            &fixture,
            port,
            &[
                "set",
                "--vault",
                "notes",
                "notes/crlf.md",
                "--set",
                "status=done",
                "--condition",
                &condition,
                "--yes",
                "--format",
                "json",
            ],
            exit,
        )
    };
    let stale = reported();
    guarded(&stale, 0);
    let written = std::fs::read(root.join("notes/crlf.md")).unwrap();
    assert_eq!(
        written,
        b"---\r\nstatus: done\r\n---\r\n# T\r\n\r\nbody\r\n"
    );
    assert_eq!(reported(), token(&written));
    // The hash of the bytes before that write no longer lets one land.
    guarded(&stale, 22);
    assert_eq!(std::fs::read(root.join("notes/crlf.md")).unwrap(), written);
    assert_eq!(served.terminate().0.code(), Some(0));
}
