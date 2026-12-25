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
