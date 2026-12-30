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
    let (installation, registry) = human.split_once("\n\nRegistry\n").expect(&human);
    let labels = ["Config directory", "Token file", "Host log", "Endpoint"];
    let mut lines = installation.lines();
    assert_eq!(lines.next(), Some("Installation"), "{human}");
    for label in labels {
        let line = lines.next().unwrap_or_default();
        assert!(line.starts_with(label), "{label}: {human}");
    }
    assert_eq!(lines.next(), None, "{human}");
    assert!(
        installation.contains(&format!("127.0.0.1:{port} answers")),
        "{human}"
    );
    let state = |name: &str| native["roll_up"][name].as_u64().unwrap();
    assert_eq!(
        registry,
        format!(
            "  1 vault by state\n\
             \x20   ready       ··········  {}\n\
             \x20   warming     ··········  {}\n\
             \x20   untrusted   ··········  {}\n\
             \x20   parked      ··········  {}\n\
             \x20   unattached  ··········  {}\n\
             \n\
             name   notes\n\
             state  section not delivered, engine off.\n\
             \n\
             1 record\n\
             Registry: sound\n",
            state("ready"),
            state("warming"),
            state("untrusted"),
            state("parked"),
            state("unattached"),
        ),
        "{human}"
    );

    // doctor does not declare --vault: the grammar refuses it on either side.
    for args in [
        vec!["--vault", "notes", "doctor"],
        vec!["doctor", "--vault", "notes", "--format", "json"],
    ] {
        let out = cli(&fixture, port, &args, 2);
        assert!(out.stdout.is_empty(), "{}", out.stdout_text());
        assert!(
            out.stderr_text().contains("doctor takes no --vault."),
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
    assert!(
        human.ends_with("\n1 record\nProblem: root missing: notes\n"),
        "{human}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// What wants attention is said in sentences that name the vault and the
/// next step: a vault with no schema, and one whose `.norn` is a regular
/// file, so its schema cannot be read. The machine report is the host's.
#[test]
fn doctor_explains_what_wants_attention_in_sentences() {
    let (fixture, served, port, bearer) = host("cli-doctor-attention", "");
    let bare = a_vault(&fixture, "bare");
    assert_eq!(register(port, &bearer, "bare", &bare).status, 200);
    let broken = a_vault(&fixture, "broken");
    std::fs::write(broken.join(".norn"), "not a directory").unwrap();
    assert_eq!(register(port, &bearer, "broken", &broken).status, 200);
    // A read attaches each vault; the broken one may refuse it.
    for name in ["bare", "broken"] {
        norn_testkit::process::Run::new(&fixture.sandbox, &fixture.binary)
            .args(["--port", &port.to_string(), "count", "--vault", name])
            .wait()
            .unwrap();
    }
    // The attention stands from the first failed attach on, also while a later
    // attach runs, so it does not say that the vaults have come to rest. Their
    // states do: only a read starts an attach, and none is waiting any more.
    let native = support::observed("one vault ready and the broken one untrusted", || {
        let report = doctor_registry(port, &bearer);
        let roll_up = &report["roll_up"];
        if roll_up["ready"] == 1 && roll_up["untrusted"] == 1 {
            Observed::Met(report)
        } else {
            Observed::pending(report.to_string())
        }
    });
    let kinds: Vec<&str> = native["roll_up"]["attention"]
        .as_array()
        .unwrap()
        .iter()
        .map(|attention| attention["attention"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["advisory", "reload_failed"], "{native}");

    let out = cli(&fixture, port, &["doctor", "--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["registry"]["report"], native);

    // Each command a next step names carries the --port this run gave, so
    // it reaches the same host.
    let command = format!("norn --port {port} ");
    let human = cli(&fixture, port, &["doctor"], 0).stdout_text();
    let attention: Vec<&str> = human
        .lines()
        .filter(|line| line.starts_with("Attention: "))
        .collect();
    assert_eq!(attention.len(), 2, "{human}");
    assert!(
        attention[0].starts_with("Attention: bare: The vault has no schema at .norn/schema.yaml")
            && attention[0].ends_with(&format!(
                "Run {command}init --vault bare to write a starter schema."
            )),
        "{human}"
    );
    // The roll-up does not say whether the vault serves, and this one does
    // not: its first attach failed, so a reload is refused and a read is
    // what picks the fix up. Both steps are named.
    assert!(
        attention[1]
            .starts_with("Attention: broken: reload failed: the vault schema cannot be read")
            && attention[1].contains("not a directory")
            && attention[1].ends_with(&format!(
                "Fix the schema. If the vault is serving, run {command}vault reload --vault \
                 broken; if not, the next command that reads it picks the fix up."
            )),
        "{human}"
    );
    for line in &attention {
        assert!(!line.contains('{') && !line.contains("\"kind\""), "{line}");
    }

    // One vault's status says the same in its own lines.
    let status = cli(&fixture, port, &["vault", "status", "--vault", "bare"], 0).stdout_text();
    assert!(
        status.contains("Warning: The vault has no schema at .norn/schema.yaml")
            && status.contains(&format!("Run {command}init --vault bare ")),
        "{status}"
    );
    // Status knows the broken vault is not serving, so it names the read
    // alone: a reload would be refused.
    let status = cli(&fixture, port, &["vault", "status", "--vault", "broken"], 0).stdout_text();
    let field = |label: &str| {
        let lines = status.lines().filter_map(|line| line.split_once("  "));
        let mut values = lines.filter(|(found, _)| *found == label);
        values.next().expect(label).1.trim_start().to_owned()
    };
    assert!(
        field("last_reload_failure").starts_with("the vault schema cannot be read")
            && field("last_reload_failure").ends_with(
                "Fix the schema. The vault is not serving, so the next command that reads it \
                 picks the fix up."
            )
            && !status.contains("vault reload"),
        "{status}"
    );
    // The untrusted state names the control file that refused, and the step
    // is that file's, never the disk's.
    assert!(
        field("state")
            .starts_with("untrusted. The schema was refused: the vault schema cannot be read")
            && field("state")
                .ends_with("Make the schema readable, then run any command that reads the vault.")
            && !status.contains("free disk space"),
        "{status}"
    );
    assert!(!status.contains('{'), "{status}");
    let roll_up = cli(&fixture, port, &["vault", "status"], 0).stdout_text();
    // The roll-up of every vault prints the lines `doctor` prints.
    let told: Vec<&str> = roll_up
        .lines()
        .filter(|line| line.starts_with("Attention: "))
        .collect();
    assert_eq!(told, attention, "{roll_up}");
    for text in [&human, &roll_up] {
        for line in text.lines().filter(|line| line.contains("--vault")) {
            assert!(line.contains(&command), "{line}");
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}
