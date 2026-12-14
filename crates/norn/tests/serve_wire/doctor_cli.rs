//! `doctor` through the installed CLI against a disposable host: the
//! installation half beside the host's own registry report, in every format,
//! with no vault taken and nothing changed.
use super::cli::cli;
use super::*;

fn doctor_registry(port: u16, bearer: &str) -> Value {
    json_of(&call::<DoctorRegistryParams>(
        port,
        bearer,
        Verb::DoctorRegistry,
        &json!({}),
    ))
}

#[test]
fn doctor_reports_the_installation_beside_the_hosts_registry_report() {
    let (fixture, served, port, bearer) = host("cli-doctor", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let registry_file = fixture.dirs().config_dir().join("registry.toml");
    let registry_bytes = std::fs::read(&registry_file).unwrap();
    let token_bytes = std::fs::read(fixture.tokens_file()).unwrap();
    let native = doctor_registry(port, &bearer);

    let out = cli(&fixture, port, &["doctor", "--format", "json"], 0);
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let installation = &report["installation"];
    assert_eq!(installation["config_directory"]["state"], "present");
    assert_eq!(
        installation["config_directory"]["path"],
        fixture.dirs().config_dir().to_str().unwrap()
    );
    assert_eq!(installation["token_file"]["state"], "ready");
    // The host here is explicit, so it wrote no log; doctor makes none.
    assert_eq!(installation["host_log"]["state"], "not_created_yet");
    assert!(!fixture.host_log().exists());
    let endpoint = &installation["endpoint"];
    assert_eq!(endpoint["state"], "verified", "{report}");
    assert_eq!(endpoint["address"], format!("127.0.0.1:{port}"));
    assert_eq!(endpoint["launch"], "explicit");
    assert!(endpoint["build"].is_string(), "{report}");
    // The registry half is the host's report, as native and MCP callers get it.
    assert_eq!(report["registry"]["state"], "reported");
    assert_eq!(report["registry"]["report"], native);

    // JSON Lines carries the same composite on one line.
    let out = cli(&fixture, port, &["doctor", "--format", "jsonl"], 0);
    assert_eq!(
        out.stdout_text().lines().count(),
        1,
        "{}",
        out.stdout_text()
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        report
    );

    // The human view renders both halves as two reports.
    let out = cli(&fixture, port, &["doctor"], 0);
    let human = out.stdout_text();
    for expected in [
        "Installation",
        "Config directory",
        "Token file",
        "Endpoint",
        &format!("127.0.0.1:{port}"),
        "Registry",
        "Vaults: 1",
        "sound",
    ] {
        assert!(human.contains(expected), "{expected}: {human}");
    }
    let installation_at = human.find("Installation").unwrap();
    let registry_at = human.find("Registry").unwrap();
    assert!(installation_at < registry_at, "{human}");

    // doctor takes no vault, in either global position.
    for args in [
        vec!["--vault", "notes", "doctor"],
        vec!["doctor", "--vault", "notes", "--format", "json"],
    ] {
        let out = cli(&fixture, port, &args, 2);
        assert!(out.stdout.is_empty(), "{}", out.stdout_text());
        assert!(
            out.stderr_text().contains("--vault"),
            "{}",
            out.stderr_text()
        );
    }

    // Nothing doctor read changed, and the registration still serves.
    assert_eq!(std::fs::read(&registry_file).unwrap(), registry_bytes);
    assert_eq!(std::fs::read(fixture.tokens_file()).unwrap(), token_bytes);
    assert_eq!(doctor_registry(port, &bearer), native);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A registry problem is part of a successful diagnosis: the report names
/// it and the command exits 0, since the operator asked what stands and was
/// told.
#[test]
fn doctor_renders_a_registry_problem_and_still_exits_zero() {
    let (fixture, served, port, bearer) = host("cli-doctor-problem", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    std::fs::remove_dir_all(&root).unwrap();
    let native = doctor_registry(port, &bearer);
    assert_eq!(native["registry"]["state"], "problems", "{native}");

    let out = cli(&fixture, port, &["doctor", "--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["registry"]["report"], native);
    let out = cli(&fixture, port, &["doctor"], 0);
    let human = out.stdout_text();
    assert!(human.contains("root missing"), "{human}");
    assert!(human.contains("notes"), "{human}");
    assert_eq!(served.terminate().0.code(), Some(0));
}
