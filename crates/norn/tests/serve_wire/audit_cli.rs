//! The audit settings and the check of an audit history, through the
//! installed CLI against a disposable host.
use norn_testkit::process::{Run, RunStatus};

use super::cli::cli;
use super::*;

fn set(fixture: &Fixture, port: u16, flags: &[&str], exit: i32) -> norn_testkit::process::Outcome {
    let mut args = vec!["vault", "set", "--vault", "notes"];
    args.extend(flags);
    cli(fixture, port, &args, exit)
}

fn json_of_run(out: &norn_testkit::process::Outcome) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", out.stdout_text()))
}

/// **`vault set` changes the audit settings on their own**, shows what is in
/// force, and `vault status` shows the same. A command that would be two
/// changes, or names no setting there is, changes nothing.
#[test]
fn audit_settings_are_set_shown_and_refused_whole() {
    let (fixture, served, port, bearer) = host("cli-audit-settings", "");
    let root = a_vault(&fixture, "notes");
    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let status = || {
        let out = cli(
            &fixture,
            port,
            &["vault", "status", "--vault", "notes", "--format", "json"],
            0,
        );
        json_of_run(&out)["status"].clone()
    };
    let defaults = json!({"detail": "metadata", "max_age_days": null, "history": null});
    assert_eq!(status()["audit"], defaults);

    let registration = status()["registration"].clone();
    let out = set(
        &fixture,
        port,
        &[
            "--audit-detail",
            "full",
            "--audit-max-age",
            "30",
            "--format",
            "json",
        ],
        0,
    );
    let chosen = json!({"detail": "full", "max_age_days": 30, "history": null});
    assert_eq!(
        json_of_run(&out),
        json!({"registration": registration, "audit": chosen})
    );
    assert_eq!(status()["audit"], chosen);
    let human = cli(&fixture, port, &["vault", "status", "--vault", "notes"], 0).stdout_text();
    assert!(
        human.contains("Audit detail: full") && human.contains("kept: for 30 days"),
        "{human}"
    );

    let other = other.to_str().unwrap();
    for flags in [
        &["--audit-detail", "metadata", "--watch", "poll"][..],
        &["--audit-max-age", "off", "--root", other],
        &["--audit-detail", "metadata", "--default-schema"],
        &["--audit-detail", "metadata", "--schema", "s.yaml"],
        &["--audit-detail", "everything"],
        &["--audit-max-age", "0"],
        &["--audit-max-age", "36501"],
        &["--audit-max-age", "1.5"],
        &["--audit-max-age", "never"],
    ] {
        let out = set(&fixture, port, flags, 2);
        assert!(out.stdout.is_empty(), "{flags:?}: {}", out.stdout_text());
    }
    let refused = set(
        &fixture,
        port,
        &["--audit-detail", "metadata", "--watch", "poll"],
        2,
    )
    .stderr_text();
    assert!(refused.contains("Nothing was changed"), "{refused}");
    assert_eq!(status()["audit"], chosen);
    assert_eq!(status()["registration"], registration);

    // The tool agents have for a registration takes no audit setting.
    let kept = json!({"change": "keep"});
    let answer = read_cli::mcp(
        port,
        &bearer,
        "vault_set",
        &json!({"name": "notes", "root": kept, "schema_source": kept, "poll_backend": kept,
            "detail": {"change": "set", "value": "metadata"}, "max_age_days": {"change": "clear"}}),
    );
    assert!(answer.get("audit").is_none(), "{answer}");
    assert_eq!(status()["audit"], chosen);

    let human = set(
        &fixture,
        port,
        &["--audit-detail", "metadata", "--audit-max-age", "off"],
        0,
    )
    .stdout_text();
    assert!(
        human.contains("Audit detail: metadata") && human.contains("kept: forever"),
        "{human}"
    );
    assert_eq!(status()["audit"], defaults);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **`serve --check` blocks over a history the registration names and Norn
/// cannot find**, naming where it belongs, and creates nothing there. A
/// directory no registration names is reported and blocks nothing.
#[test]
fn serve_check_reports_a_lost_history_and_an_unreadable_archive() {
    let fixture = Fixture::new("cli-audit-check");
    let root = a_vault(&fixture, "notes");
    super::install_cli::registered(&fixture, &[("notes", &root)]);
    let dirs = fixture.dirs();
    let check = |exit: i32| {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["serve", "--check"])
            .wait()
            .unwrap();
        assert_eq!(out.status, RunStatus::Exited(exit), "{}", out.stdout_text());
        out.stdout_text()
    };
    let archive = dirs.audit_dir().join("a".repeat(32));
    std::fs::create_dir_all(&archive).unwrap();
    let human = check(0);
    assert!(
        human.contains("warning (audit archive)") && human.contains(archive.to_str().unwrap()),
        "{human}"
    );

    let lost = "b".repeat(32);
    let registry = dirs.config_dir().join("registry.toml");
    let text = std::fs::read_to_string(&registry).unwrap();
    std::fs::write(&registry, format!("{text}audit_history = \"{lost}\"\n")).unwrap();
    let human = check(9);
    let place = dirs.audit_dir().join(&lost);
    assert!(
        human.contains("refused (audit history)") && human.contains(place.to_str().unwrap()),
        "{human}"
    );
    assert!(!place.exists(), "the check made a history");
}

/// **A command that writes names its record, over the CLI and over MCP**, and
/// one its history cannot record says so, changes nothing and is shown by
/// `vault status` and `doctor`. No text of a note reaches the history or the
/// host's log.
#[test]
fn a_write_names_its_record_and_a_refusing_history_is_shown() {
    use std::os::unix::fs::PermissionsExt;
    const PRIVATE: &str = "zanzibar-value";
    let (fixture, served, port, bearer) = host("cli-audit-record", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(root.join("a.md"), "---\nstatus: open\n---\nbody\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let set_field = |value: &str, more: &[&str], exit| {
        let field = format!("status={value}");
        let mut args = vec!["set", "a.md", "--set", &field, "--vault", "notes", "--yes"];
        args.extend(more);
        cli(&fixture, port, &args, exit)
    };
    let id_in = |record: &Value| -> String {
        assert!(record.get("unsaved").is_none(), "{record}");
        let id = record["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no record in {record}"));
        assert_eq!(id.len(), 32, "{record}");
        id.to_owned()
    };

    let human = set_field(PRIVATE, &[], 0).stdout_text();
    assert!(human.contains("Audit record "), "{human}");
    let json = json_of_run(&set_field("done", &["--format", "json"], 0));
    let first = id_in(&json["report"]["record"]);
    let status = || {
        let args = ["vault", "status", "--vault", "notes", "--format", "json"];
        json_of_run(&cli(&fixture, port, &args, 0))["status"].clone()
    };
    let history = status()["audit"]["history"].as_str().unwrap().to_owned();
    let edit = |old: &str| {
        json!({"vault": {"by": "name", "name": "notes"}, "path": "a.md",
            "edits": [{"edit": "str_replace", "old_str": old, "new_str": PRIVATE}]})
    };
    let answer = read_cli::mcp(port, &bearer, "edit", &edit("body"));
    assert!(answer.get("error").is_none(), "{answer}");
    let second = id_in(&answer["report"]["record"]);
    assert_ne!(first, second);
    // A refusal is a record too.
    let mut stale = edit(PRIVATE);
    stale["conditions"] = json!([{"condition": "content_hash", "path": "a.md",
        "hash": format!("sha256:{}", "0".repeat(64))}]);
    let refused = read_cli::mcp(port, &bearer, "edit", &stale);
    assert!(refused.get("error").is_some(), "{refused}");

    let directory = fixture.dirs().audit_dir().join(&history);
    let chmod = |mode| {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let before = std::fs::read(root.join("a.md")).unwrap();
    chmod(0o755);
    let refused = set_field("late", &["--force"], 25);
    assert!(refused.stdout.is_empty());
    let words = refused.stderr_text();
    assert!(
        words.contains("nothing was changed") && words.contains("mode 0700"),
        "{words}"
    );
    let refused = read_cli::mcp(port, &bearer, "edit", &edit("zan"));
    assert_eq!(refused["error"]["code"], "host/audit-unavailable");
    assert_eq!(refused["error"]["detail"]["cause"], "not_permitted");
    assert_eq!(refused["class"], "operator");
    assert_eq!(std::fs::read(root.join("a.md")).unwrap(), before);
    assert_eq!(status()["audit_trouble"]["cause"], "not_permitted");
    for args in [&["vault", "status", "--vault", "notes"][..], &["doctor"]] {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["--port", &port.to_string()])
            .args(args)
            .wait()
            .unwrap();
        let shown = out.stdout_text();
        assert!(
            shown.contains("cannot record a change") && shown.contains("mode 0700"),
            "{args:?}: {shown}"
        );
    }
    // Reading goes on.
    cli(&fixture, port, &["get", "a.md", "--vault", "notes"], 0);
    chmod(0o700);
    set_field("late", &[], 0);
    assert!(status().get("audit_trouble").is_none());

    let (code, log) = served.terminate();
    assert_eq!(code.code(), Some(0));
    assert!(!format!("{log:?}").contains(PRIVATE), "{log:?}");
    for file in std::fs::read_dir(&directory).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        let held = String::from_utf8_lossy(&bytes);
        assert!(!held.contains(PRIVATE), "the history holds a field's value");
        assert!(held.contains("a.md") && held.contains("status"));
    }
}
