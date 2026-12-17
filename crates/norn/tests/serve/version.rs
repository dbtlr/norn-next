//! `norn --version`: the build's identity, read from the binary alone.
//!
//! The version report is how a release receipt and an operator learn which
//! bytes they hold, so it must answer without a host, a settings file or any
//! machine-local state: a broken installation still says what it is.

use std::io::ErrorKind;
use std::path::Path;

use norn_testkit::process::RunStatus;
use serde_json::Value;

use crate::support::{Fixture, START_WITHIN, bind_unissued};

fn version_json(fixture: &Fixture, args: &[&str]) -> Value {
    let outcome = norn_testkit::process::Run::new(&fixture.sandbox, &fixture.binary)
        .args(args)
        .deadline(START_WITHIN)
        .wait()
        .expect("running norn");
    assert_eq!(
        outcome.status,
        RunStatus::Exited(0),
        "{}{}",
        outcome.stdout_text(),
        outcome.stderr_text()
    );
    serde_json::from_str(&outcome.stdout_text()).expect("one JSON document on stdout")
}

/// Nothing below the sandbox's XDG roots: the report read no settings, made
/// no directory and opened no log.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: list the sandbox's own roots.
fn assert_untouched(fixture: &Fixture) {
    let environment = fixture.sandbox.environment();
    for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
        let root = Path::new(&environment[key]);
        let entries: Vec<_> = match std::fs::read_dir(root) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("reading {}: {error}", root.display()),
        };
        assert!(entries.is_empty(), "{key} gained {entries:?}");
    }
}

#[test]
fn version_reports_the_build_without_a_host_or_settings() {
    let fixture = Fixture::new("version-offline");
    let listener = bind_unissued();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let missing = fixture.sandbox.root().join("no-such-settings.toml");

    let report = version_json(
        &fixture,
        &[
            "--version",
            "--format",
            "json",
            "--port",
            &port,
            "--config",
            missing.to_str().unwrap(),
        ],
    );

    let version = report["version"].as_str().unwrap();
    let commit = report["commit"].as_str().unwrap();
    let dirty = report["dirty"].as_bool().unwrap();
    assert_eq!(report["name"], "norn");
    assert_eq!(version, env!("NORN_BUILD_VERSION"));
    let identity = if commit == "unknown" {
        assert!(!dirty, "an unknown commit carries no dirty mark");
        format!("{version}+unknown")
    } else {
        assert_eq!(commit.len(), 40, "the full commit: {commit}");
        assert!(
            commit
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        format!(
            "{version}+{}{}",
            &commit[..8],
            if dirty { "-dirty" } else { "" }
        )
    };
    assert_eq!(report["identity"], identity.as_str());
    let target = report["target"].as_str().unwrap();
    assert_eq!(target, env!("NORN_BUILD_TARGET"));
    let (channel, directory) = if cfg!(feature = "channel-live") {
        ("live", "norn")
    } else {
        ("dev", "norn-dev")
    };
    assert_eq!(report["channel"], channel);
    assert_eq!(report["app_directory"], directory);
    assert_eq!(
        report["default_port"],
        norn_config::machine::default_endpoint().port()
    );

    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        other => panic!("the version report dialed the port: {other:?}"),
    }
    assert_untouched(&fixture);
}

#[test]
fn the_short_flag_prints_the_same_report_as_the_long_one() {
    let fixture = Fixture::new("version-short");
    let long = version_json(&fixture, &["--version", "--format", "json"]);
    let short = version_json(&fixture, &["-V", "--format", "json"]);
    assert_eq!(long, short);
}

#[test]
fn the_human_report_names_the_version_commit_target_and_channel() {
    let fixture = Fixture::new("version-human");
    let report = version_json(&fixture, &["--version", "--format", "json"]);
    let outcome = norn_testkit::process::Run::new(&fixture.sandbox, &fixture.binary)
        .arg("--version")
        .deadline(START_WITHIN)
        .wait()
        .expect("running norn");
    assert_eq!(outcome.status, RunStatus::Exited(0));
    let text = outcome.stdout_text();
    let first = text.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        format!("norn {}", report["version"].as_str().unwrap())
    );
    for field in ["commit", "target", "channel", "identity"] {
        let value = report[field].as_str().unwrap();
        assert!(
            text.lines()
                .any(|line| line.starts_with(field) && line.contains(value)),
            "no `{field}` row holding {value}:\n{text}"
        );
    }
    assert_untouched(&fixture);
}

#[test]
fn root_help_offers_the_version_flag_offline() {
    let fixture = Fixture::new("version-help");
    let outcome = norn_testkit::process::Run::new(&fixture.sandbox, &fixture.binary)
        .arg("--help")
        .deadline(START_WITHIN)
        .wait()
        .expect("running norn");
    assert_eq!(outcome.status, RunStatus::Exited(0));
    let text = outcome.stdout_text();
    assert!(
        text.lines()
            .any(|line| line.contains("-V") && line.contains("--version")),
        "{text}"
    );
    assert_untouched(&fixture);
}
