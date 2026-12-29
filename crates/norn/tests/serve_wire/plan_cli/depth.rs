//! How deep a frontmatter value nests through the shipped CLI: the deepest one
//! is written and its answer read, and one level deeper is refused by every
//! command with nothing written.
use super::super::cli::cli;
use super::yaml::{contents, report};
use super::*;
use std::fs;

const REFUSAL: &str = "nests at most 50 lists and maps";

fn nested(depth: usize) -> String {
    format!("{}1{}", "[".repeat(depth), "]".repeat(depth))
}

fn setting(depth: usize) -> String {
    format!(
        r#"{{"plan":"operations","vault":{{"by":"name","name":"notes"}},"operations":[{{"kind":"set_frontmatter","fields":{{"path":"alpha.md","field":"deep","value":{}}}}}]}}"#,
        nested(depth)
    )
}

fn expecting(depth: usize) -> String {
    format!(
        r#"{{"condition":"expected_value","path":"alpha.md","field":"deep","expect":{{"state":"present","value":{}}}}}"#,
        nested(depth)
    )
}

#[test]
fn the_deepest_value_is_written_and_read_back() {
    let (fixture, served, port, bearer) = host("cli-value-depth", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = contents(&root);
    fs::write(fixture.sandbox.work_dir().join("plan.json"), setting(50)).unwrap();
    let run = |args: &[&str], exit| {
        report(&cli(
            &fixture,
            port,
            &[args, &["--format", "json"]].concat(),
            exit,
        ))
    };

    run(&["apply", "plan.json", "--dry-run"], 0);
    assert_eq!(contents(&root), original);
    // An unmet condition answers with the plan it was given.
    let unmet = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "set",
            "alpha.md",
            "--set-json",
            "x=1",
            "--condition",
            &expecting(50),
            "--yes",
            "--format",
            "json",
        ],
        22,
    );
    plan_error(&unmet, "vault/plan-refused");
    assert_eq!(contents(&root), original);

    let applied = run(&["apply", "plan.json", "--yes"], 0);
    assert_eq!(applied["outcome"], "applied", "{applied}");
    let set = run(
        &[
            "--vault",
            "notes",
            "set",
            "alpha.md",
            "--set-json",
            "x=1",
            "--condition",
            &expecting(50),
            "--yes",
        ],
        0,
    );
    assert_eq!(set["outcome"], "applied", "{set}");
    // Pushed onto a list, the value stands one level deeper in the note.
    let pushed = format!("deep={}", nested(50));
    let push = run(
        &[
            "--vault", "notes", "set", "alpha.md", "--push", &pushed, "--yes",
        ],
        0,
    );
    assert_eq!(push["outcome"], "applied", "{push}");
    // An answer the client could not read back would exit 24.
    for read in [
        &["--vault", "notes", "get", "alpha.md", "beta.md"][..],
        &["--vault", "notes", "find", "--col", "deep"],
    ] {
        cli(&fixture, port, read, 0);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_deeper_value_is_refused_by_every_command_before_anything_is_written() {
    let (fixture, served, port, bearer) = host("cli-value-too-deep", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = contents(&root);
    fs::write(fixture.sandbox.work_dir().join("plan.json"), setting(51)).unwrap();
    let field = format!("deep={}", nested(51));
    let condition = expecting(51);
    let vault = ["--vault", "notes"];
    for command in [
        &["apply", "plan.json"][..],
        &["set", "alpha.md", "--set-json", &field],
        &["set", "alpha.md", "--push", &field],
        &[
            "set",
            "alpha.md",
            "--set-json",
            "x=1",
            "--condition",
            &condition,
        ],
        &["new", "--set-json", &field, "--stdin"],
    ] {
        for approval in ["--dry-run", "--yes"] {
            let refused = cli(
                &fixture,
                port,
                &[&vault[..], command, &[approval]].concat(),
                2,
            );
            let error = refused.stderr_text();
            assert!(error.contains(REFUSAL), "{command:?} {approval}: {error}");
        }
    }
    assert_eq!(contents(&root), original);

    // The host holds a caller of its own to the same limit.
    let body = format!(r#"{{"mode":"apply","plan":{}}}"#, setting(51));
    let reply = exchange(
        port,
        "POST",
        "/v1/wire/apply",
        Some(&bearer),
        body.as_bytes(),
    );
    assert_eq!(reply.code(), "serve/bad-request", "{}", reply.body_text());
    assert!(reply.body_text().contains(REFUSAL), "{}", reply.body_text());
    assert_eq!(contents(&root), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}
