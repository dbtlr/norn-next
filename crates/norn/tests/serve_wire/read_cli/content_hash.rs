//! The `content_hash` column through the CLI and MCP: the SHA-256 of a file's
//! exact bytes, as the plan `content_hash` condition takes it.
use std::os::unix::fs::PermissionsExt;

use sha2::{Digest, Sha256};

use super::*;

/// Documents whose exact bytes a normalizing reader would hash differently,
/// one with a frontmatter field named `content_hash`, one past the body
/// ceiling and one the host cannot read.
fn hashed_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    let files = [
        (
            "crlf.md",
            "---\r\nstatus: draft\r\n---\r\n# Title\r\n\r\nbody\r\n".to_owned(),
        ),
        (
            "nofinal.md",
            "---\nstatus: draft\n---\nno final newline".to_owned(),
        ),
        ("long.md", format!("# Long\n\n{}\n", "word ".repeat(14_000))),
        (
            "named.md",
            "---\ncontent_hash: mine\nstatus: draft\n---\n# Named\n".to_owned(),
        ),
        ("locked.md", "secret\n".to_owned()),
    ];
    for (path, text) in files {
        std::fs::write(root.join(path), text).unwrap();
    }
    std::fs::set_permissions(
        root.join("locked.md"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    root
}

/// The token of the file's exact bytes, computed apart from the host.
fn token_of(root: &Path, path: &str) -> String {
    let digest = Sha256::digest(std::fs::read(root.join(path)).unwrap());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

fn known(token: &str) -> Value {
    json!({"state":"known","value":token})
}

fn served(label: &str) -> (Fixture, Served, u16, String, PathBuf) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = hashed_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let ready = find_params(json!([]), None);
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer, root)
}

fn find_params(columns: Value, limit: Option<u32>) -> Value {
    json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":columns,
        "limit":limit,"after":null})
}

fn get_params(target: &str, columns: Value) -> Value {
    json!({"vault":address("notes"),"target":target,"columns":columns,"collection":null,
        "limit":null,"after":null})
}

fn read(fixture: &Fixture, port: u16, args: &[&str]) -> Value {
    let mut argv = vec!["--vault", "notes", "--format", "json"];
    argv.extend_from_slice(args);
    json_out(&cli(fixture, port, &argv, 0))
}

#[test]
fn find_get_and_mcp_answer_one_token_for_the_files_exact_bytes() {
    let (fixture, served, port, bearer, root) = served("cli-content-hash");
    let hash_only = json!([{"col":"content_hash"}]);

    // Every page of a drain carries each row's own token.
    let mut params = find_params(hash_only.clone(), Some(2));
    let mut seen = Vec::new();
    loop {
        let page = mcp(port, &bearer, "find", &params)["report"]["page"].clone();
        for row in page["rows"].as_array().unwrap() {
            let path = row["path"].as_str().unwrap().to_owned();
            if path == "locked.md" {
                assert_eq!(
                    row["content_hash"],
                    json!({"state":"unknown","reason":"unreadable"})
                );
            } else {
                assert_eq!(
                    row["content_hash"],
                    known(&token_of(&root, &path)),
                    "{path}"
                );
            }
            assert!(
                row.get("body").is_none() && row.get("fields").is_none(),
                "{row}"
            );
            seen.push(path);
        }
        if page["next"].is_null() {
            break;
        }
        params["after"] = page["next"].clone();
    }
    assert_eq!(
        seen,
        ["crlf.md", "locked.md", "long.md", "named.md", "nofinal.md"]
    );

    let found = read(&fixture, port, &["find", "--col", "content_hash"]);
    let native = json_of(&call::<FindParams>(
        port,
        &bearer,
        Verb::Find,
        &find_params(hash_only.clone(), None),
    ));
    assert_eq!(found, native);
    for path in ["crlf.md", "nofinal.md", "long.md"] {
        let token = token_of(&root, path);
        let row = found["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["path"] == path)
            .unwrap();
        assert_eq!(row["content_hash"], known(&token), "find {path}");
        let got = read(&fixture, port, &["get", path, "--col", "content_hash"]);
        assert_eq!(
            got["report"]["document"],
            json!({"path":path,"content_hash":known(&token)}),
            "get {path}"
        );
        assert_eq!(
            mcp(port, &bearer, "get", &get_params(path, hash_only.clone())),
            got,
            "MCP get {path}"
        );
        let text = cli(
            &fixture,
            port,
            &["--vault", "notes", "get", path, "--col", "content_hash"],
            0,
        )
        .stdout_text();
        assert!(text.contains(&token), "{text}");
    }
    let table = cli(
        &fixture,
        port,
        &["--vault", "notes", "find", "--col", "content_hash"],
        0,
    )
    .stdout_text();
    assert!(table.contains(&token_of(&root, "crlf.md")), "{table}");
    assert!(table.contains("(unknown: unreadable)"), "{table}");

    // Search rows are hydrated from ranked keys and carry the same token.
    let ranked = read(
        &fixture,
        port,
        &["search", "newline", "--col", "content_hash"],
    );
    let hits = ranked["report"]["page"]["rows"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{ranked}");
    assert_eq!(
        hits[0]["document"]["content_hash"],
        known(&token_of(&root, "nofinal.md"))
    );

    // A body cut at the row ceiling leaves the token the whole file's.
    let long = read(
        &fixture,
        port,
        &["get", "long", "--col", "content_hash", "--col", "body"],
    );
    let document = &long["report"]["document"];
    let body = &document["body"]["value"];
    assert!(body["text"].as_str().unwrap().len() < body["byte_length"].as_u64().unwrap() as usize);
    assert_eq!(document["content_hash"], known(&token_of(&root, "long.md")));

    let locked = read(&fixture, port, &["get", "locked", "--col", "content_hash"]);
    assert_eq!(
        locked["report"]["document"]["content_hash"],
        json!({"state":"unknown","reason":"unreadable"})
    );

    // Only a request naming the column carries it, and the field of the same
    // name stays reachable.
    for args in [&["get", "named"][..], &["find"]] {
        let plain = read(&fixture, port, args);
        let rows = match plain["report"]["page"]["rows"].as_array() {
            Some(rows) => rows.clone(),
            None => vec![plain["report"]["document"].clone()],
        };
        assert!(rows.iter().all(|row| row.get("content_hash").is_none()));
    }
    let field = read(
        &fixture,
        port,
        &["get", "named", "--col", "field:content_hash"],
    );
    assert_eq!(
        field["report"]["document"],
        json!({"path":"named.md","fields":{"state":"known",
            "value":{"content_hash":{"kind":"scalar","raw":"mine"}}}})
    );
    let every = read(&fixture, port, &["get", "named", "--all-cols"]);
    assert_eq!(
        every["report"]["document"]["content_hash"],
        known(&token_of(&root, "named.md"))
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_read_token_guards_a_later_write() {
    let (fixture, served, port, bearer, root) = served("cli-content-hash-guard");
    let token_read = |path: &str| {
        mcp(
            port,
            &bearer,
            "get",
            &get_params(path, json!([{"col":"content_hash"}])),
        )["report"]["document"]["content_hash"]["value"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let guarded = |path: &str, token: &str, approval: &str, exit: i32| {
        let condition = json!({"condition":"content_hash","path":path,"hash":token}).to_string();
        cli(
            &fixture,
            port,
            &[
                "set",
                "--vault",
                "notes",
                path,
                "--set",
                "status=done",
                "--condition",
                &condition,
                approval,
                "--format",
                "json",
            ],
            exit,
        )
    };

    let token = token_read("crlf.md");
    let original = std::fs::read(root.join("crlf.md")).unwrap();
    let preview = json_out(&guarded("crlf.md", &token, "--dry-run", 0));
    assert_eq!(preview["report"]["outcome"], "previewed", "{preview}");
    assert_eq!(std::fs::read(root.join("crlf.md")).unwrap(), original);
    guarded("crlf.md", &token, "--yes", 0);
    assert!(
        std::fs::read_to_string(root.join("crlf.md"))
            .unwrap()
            .contains("status: done")
    );

    // The body changes after a read that did not project it.
    let token = token_read("nofinal.md");
    let edited = "---\nstatus: draft\n---\nsomeone else's sentence";
    std::fs::write(root.join("nofinal.md"), edited).unwrap();
    for approval in ["--dry-run", "--yes"] {
        let refused = guarded("nofinal.md", &token, approval, 22);
        assert!(
            format!("{}{}", refused.stdout_text(), refused.stderr_text())
                .contains("vault/plan-refused")
        );
        assert_eq!(
            std::fs::read_to_string(root.join("nofinal.md")).unwrap(),
            edited
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}
