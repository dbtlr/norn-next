//! `norn serve --prepare` through the installed CLI: the reviewed report is
//! checked against this build's own check, then the transition ledger's
//! pending records are written through whichever host owns the channel — by
//! this process under `serve.lock` where none serves, or by the verified host
//! that does — and never by two.
use norn_testkit::process::{Outcome, Run, RunStatus};

use super::cli::cli;
use super::*;

/// A build before any this suite runs as.
const OLD: &str = "0.0.1+aaaaaaaa";

/// The transition ledger in the fixture's config directory.
fn ledger(fixture: &Fixture) -> PathBuf {
    fixture.dirs().config_dir().join("transitions.toml")
}

fn ledger_bytes(fixture: &Fixture) -> Option<Vec<u8>> {
    std::fs::read(ledger(fixture)).ok()
}

/// Record `vaults` in the registry file, as a host that registered them
/// would have.
fn registered(fixture: &Fixture, vaults: &[(&str, &Path)]) {
    let mut text = String::from("version = 1\n");
    for (name, root) in vaults {
        text.push_str(&format!(
            "\n[vaults.{name}]\nroot = {:?}\n",
            root.to_str().unwrap()
        ));
    }
    std::fs::write(fixture.config_dir().join("registry.toml"), text).unwrap();
}

/// This build's `serve --check --format json`, saved as the report an
/// operator reviews, and its exit.
fn reviewed(fixture: &Fixture, exit: i32) -> PathBuf {
    let out = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["serve", "--check", "--format", "json"])
        .wait()
        .unwrap();
    assert_eq!(out.status, RunStatus::Exited(exit), "{}", out.stdout_text());
    let path = fixture.sandbox.work_dir().join("report.json");
    std::fs::write(&path, &out.stdout).unwrap();
    path
}

/// `serve --prepare --report REPORT --format json` at `port`, with `extra`,
/// exiting `exit`.
fn prepare(fixture: &Fixture, port: u16, report: &Path, extra: &[&str], exit: i32) -> Outcome {
    let mut args = vec![
        "serve",
        "--prepare",
        "--report",
        report.to_str().unwrap(),
        "--format",
        "json",
    ];
    args.extend_from_slice(extra);
    cli(fixture, port, &args, exit)
}

fn receipt(out: &Outcome) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stdout_text()))
}

fn refusal(out: &Outcome) -> Value {
    serde_json::from_slice(&out.stderr)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stderr_text()))
}

/// Whether anything accepts a connection at `port`.
fn listening(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

fn status_json(fixture: &Fixture, port: u16, name: &str) -> Value {
    let out = cli(
        fixture,
        port,
        &["vault", "status", "--vault", name, "--format", "json"],
        0,
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// **With no host, the step prepares under `serve.lock` and serves
/// nothing**: the pending record is written with an unknown previous build
/// (no host answered), no port is bound and no token minted, and the lock is
/// free afterwards for a start, whose status reports the record.
#[test]
fn a_stopped_channel_is_prepared_under_the_lock_and_nothing_listens() {
    let fixture = Fixture::new("prepare-stopped");
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    let report = reviewed(&fixture, 0);
    let port = free_port();

    let out = prepare(&fixture, port, &report, &[], 0);
    let receipt = receipt(&out);
    let record = &receipt["records"][0];
    assert_eq!(record["name"], "notes", "{receipt}");
    assert_eq!(record["previous"], Value::Null);
    assert_eq!(record["direction"], "unknown");
    assert_eq!(record["offline"], false);
    let target = receipt["target"].as_str().unwrap().to_owned();
    let text = String::from_utf8(ledger_bytes(&fixture).unwrap()).unwrap();
    assert!(text.contains("[vaults.notes.pending]"), "{text}");
    assert!(text.contains(&format!("target = \"{target}\"")), "{text}");
    assert!(!fixture.tokens_file().exists(), "the step minted a token");
    assert!(!listening(port), "the step bound its port");

    let human = cli(
        &fixture,
        port,
        &["serve", "--prepare", "--report", report.to_str().unwrap()],
        0,
    );
    assert_eq!(
        human.stdout_text(),
        format!(
            "Prepared the change to build {target}\n\
             \n\
             name        notes\n\
             transition  change from an unknown build\n\
             \n\
             1 record\n"
        )
    );

    let (served, _bearer) = fixture.serve_on(port);
    let status = status_json(&fixture, port, "notes");
    let pending = &status["status"]["transition"]["pending"];
    assert_eq!(pending["target"], target.as_str(), "{status}");
    assert_eq!(pending["direction"], "unknown");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A running host answers `transition_prepare`**: every vault is prepared
/// from the answering host's own build, the build installed, whether the
/// ledger records another build as its last or none; the records are written
/// while the host serves on, and its status reports them.
#[test]
fn a_running_host_prepares_from_its_own_build() {
    let (fixture, served, port, bearer) = host("prepare-running", "");
    let notes = a_vault(&fixture, "notes");
    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    assert_eq!(register(port, &bearer, "other", &other).status, 200);
    for name in ["notes", "other"] {
        cli(
            &fixture,
            port,
            &["find", "--vault", name, "--format", "json"],
            0,
        );
    }
    // `notes` was last opened by another build, and `other` by none the
    // ledger knows of.
    std::fs::write(
        ledger(&fixture),
        format!(
            "version = 1\n\n[vaults.notes]\nroot = {:?}\nactivated = \"{OLD}\"\n",
            notes.to_str().unwrap()
        ),
    )
    .unwrap();
    let report = reviewed(&fixture, 0);

    let out = prepare(&fixture, port, &report, &[], 0);
    let receipt = receipt(&out);
    let target = receipt["target"].as_str().unwrap();
    let records = receipt["records"].as_array().unwrap();
    assert_eq!(records[0]["name"], "notes", "{receipt}");
    assert_eq!(records[0]["previous"], target, "not the recorded build");
    assert_eq!(records[0]["direction"], "same_version");
    assert_eq!(records[1]["name"], "other");
    assert_eq!(records[1]["previous"], target, "the answering host's build");
    assert_eq!(records[1]["direction"], "same_version");

    let status = status_json(&fixture, port, "notes");
    let transition = &status["status"]["transition"];
    assert_eq!(transition["activated"], OLD, "{status}");
    assert_eq!(transition["pending"]["previous"], target);
    assert_eq!(transition["pending"]["target"], target);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A report binds only what was shown.** A report another build made, and
/// one whose registration changed class since, are `serve/report-stale`;
/// nothing is written.
#[test]
fn a_report_from_another_build_or_one_that_moved_is_stale() {
    let fixture = Fixture::new("prepare-stale");
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    let report = reviewed(&fixture, 0);
    let port = free_port();

    let mut other: Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    other["target"]["identity"] = json!(OLD);
    let forged = fixture.sandbox.work_dir().join("other-build.json");
    std::fs::write(&forged, other.to_string()).unwrap();
    let refused = refusal(&prepare(&fixture, port, &forged, &[], 22));
    assert_eq!(refused["error"]["code"], "serve/report-stale", "{refused}");
    assert!(
        refused["error"]["detail"]["reason"]
            .as_str()
            .unwrap()
            .contains(OLD),
        "{refused}"
    );

    std::fs::rename(&notes, fixture.sandbox.work_dir().join("away")).unwrap();
    let refused = refusal(&prepare(&fixture, port, &report, &[], 22));
    assert_eq!(refused["error"]["code"], "serve/report-stale", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("offline"),
        "{refused}"
    );
    assert_eq!(ledger_bytes(&fixture), None, "a stale report wrote records");
}

/// **A blocked report refuses before anything is sent**, in the code the
/// guard would withhold the vault under, with the operator's exit.
#[test]
fn a_blocked_report_is_refused_in_its_findings_code() {
    let fixture = Fixture::new("prepare-blocked");
    let notes = a_vault(&fixture, "notes");
    std::fs::create_dir_all(notes.join(".norn")).unwrap();
    std::fs::write(notes.join(".norn/config.toml"), "engine = 3\n").unwrap();
    registered(&fixture, &[("notes", &notes)]);
    let report = reviewed(&fixture, 9);

    let refused = refusal(&prepare(&fixture, free_port(), &report, &[], 25));
    assert_eq!(
        refused["error"]["code"], "vault/transition-withheld",
        "{refused}"
    );
    assert_eq!(refused["error"]["detail"]["withheld"]["kind"], "blocked");
    assert_eq!(ledger_bytes(&fixture), None);
}

/// **An unavailable root on a transition from an unknown build needs
/// `--allow-offline`**: the stopped step knows no previous build, so the
/// host's preparation refuses it `host/transition-unapproved` naming the
/// vault and writes nothing; approved, the record marks the root offline.
#[test]
fn an_offline_root_needs_approval_on_an_unknown_transition() {
    let fixture = Fixture::new("prepare-offline");
    let gone = fixture.sandbox.work_dir().join("gone");
    registered(&fixture, &[("gone", &gone)]);
    let report = reviewed(&fixture, 8);
    let port = free_port();

    let refused = refusal(&prepare(&fixture, port, &report, &[], 22));
    assert_eq!(
        refused["error"]["code"], "host/transition-unapproved",
        "{refused}"
    );
    assert_eq!(refused["error"]["detail"]["vaults"], json!(["gone"]));
    assert_eq!(ledger_bytes(&fixture), None);

    let out = prepare(&fixture, port, &report, &["--allow-offline"], 0);
    let receipt = receipt(&out);
    assert_eq!(receipt["records"][0]["offline"], true, "{receipt}");
    let text = String::from_utf8(ledger_bytes(&fixture).unwrap()).unwrap();
    assert!(text.contains("offline = true"), "{text}");
}

/// **The grammar**: `--prepare` with `--check`, the approval flags or
/// `--report` without `--prepare` (on a start or a check), `--prepare`
/// without a report and a report that does not read are usage errors, and
/// none starts a host.
#[test]
fn the_preparation_flags_are_refused_outside_their_mode() {
    let fixture = Fixture::new("prepare-grammar");
    let garbage = fixture.sandbox.work_dir().join("garbage.json");
    std::fs::write(&garbage, "not a report").unwrap();
    let garbage = garbage.to_str().unwrap();
    let port = free_port();
    for args in [
        vec!["serve", "--prepare", "--check", "--report", garbage],
        vec!["serve", "--allow-offline"],
        vec!["serve", "--approve-regeneration", "notes"],
        vec!["serve", "--report", garbage],
        vec!["serve", "--check", "--allow-offline"],
        vec!["serve", "--prepare"],
        vec!["serve", "--prepare", "--report", garbage],
        vec![
            "serve",
            "--prepare",
            "--report",
            garbage,
            "--approve-regeneration",
            "Not A Name",
        ],
    ] {
        let out = cli(&fixture, port, &args, 2);
        assert!(out.stdout.is_empty(), "{args:?}: {}", out.stdout_text());
    }
    assert!(!listening(port));
    assert!(!fixture.tokens_file().exists());
}

/// The induced-failure cases: a host of a build before the verb, a lost
/// acknowledgment, the lock race, and a start waiting on the stopped step.
/// (A discard prepared for the build that then opens the vault is the host
/// suite's: the serving binary composes no semantic engine to leave one.)
#[cfg(feature = "induced-failure")]
mod induced {
    use std::io::Read;
    use std::net::TcpListener;
    use std::process::Stdio;
    use std::time::Duration;

    use super::*;

    /// A host on `port` started with `env`, listening, and its bearer.
    fn host_with(fixture: &Fixture, port: u16, env: &[(&str, &str)]) -> (Served, String) {
        let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
            for (name, value) in env {
                command.env(name, value);
            }
        });
        assert_eq!(served.listening_port(), port);
        (served, fixture.default_bearer())
    }

    /// A gate the step connects to and waits at, by the environment
    /// variable it reads.
    struct Gate {
        listener: TcpListener,
    }

    impl Gate {
        fn new() -> Gate {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            Gate { listener }
        }

        fn port(&self) -> String {
            self.listener.local_addr().unwrap().port().to_string()
        }

        /// Wait, within the start bound, for the step to reach the gate, so
        /// a step that exits before it fails the case rather than hanging
        /// it; dropping what this answers with one byte opens it.
        fn reached(&self) -> Opening {
            let mut reached = None;
            support::eventually("the step to reach its gate", || {
                reached = self.listener.accept().ok();
                reached.is_some()
            });
            let (stream, _) = reached.unwrap();
            stream.set_nonblocking(false).unwrap();
            Opening(stream)
        }
    }

    struct Opening(std::net::TcpStream);

    impl Opening {
        fn open(mut self) {
            use std::io::Write;
            self.0.write_all(&[1]).unwrap();
        }
    }

    /// `serve --prepare` at `port`, left running with `gate` set, its
    /// stdout captured.
    fn prepare_behind(fixture: &Fixture, port: u16, report: &Path, gate: (&str, &Gate)) -> Served {
        fixture.start_with(
            &[
                "--port",
                &port.to_string(),
                "serve",
                "--prepare",
                "--report",
                report.to_str().unwrap(),
                "--format",
                "json",
            ],
            |command| {
                command.env(gate.0, gate.1.port()).stdout(Stdio::piped());
            },
        )
    }

    /// The step's exit and its receipt.
    fn finished(mut served: Served) -> (Option<i32>, Value) {
        let mut stdout = served.child.stdout.take().unwrap();
        let (status, lines) = served.wait_within(Duration::from_secs(60));
        let mut text = String::new();
        stdout.read_to_string(&mut text).unwrap();
        let receipt =
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("no receipt: {text} {lines:?}"));
        (status.code(), receipt)
    }

    /// **A host of a build before the verb** answers it `serve/unknown-verb`,
    /// which the step refuses as `serve/host-unprepared` naming that host's
    /// build: stop it and run the step again. Nothing is written.
    #[test]
    fn a_host_that_lacks_the_verb_is_unprepared_and_nothing_is_written() {
        let fixture = Fixture::new("prepare-unserved");
        fixture.write_settings("");
        let port = free_port();
        let (served, bearer) = host_with(&fixture, port, &[("NORN_TEST_PREPARE_UNSERVED", "1")]);
        let notes = a_vault(&fixture, "notes");
        assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
        let report = reviewed(&fixture, 0);
        let before = ledger_bytes(&fixture);

        let refused = refusal(&prepare(&fixture, port, &report, &[], 25));
        assert_eq!(
            refused["error"]["code"], "serve/host-unprepared",
            "{refused}"
        );
        let target: Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
        assert_eq!(
            refused["error"]["detail"]["build"], target["target"]["identity"],
            "the running host's build, from its hello"
        );
        assert_eq!(ledger_bytes(&fixture), before);
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    /// **An acknowledgment lost after the host wrote** is an unknown outcome,
    /// exit 7; `vault status` then shows the pending record, and running the
    /// step again writes the same records.
    #[test]
    fn a_lost_answer_is_unknown_and_a_rerun_writes_the_same_records() {
        let fixture = Fixture::new("prepare-lost-answer");
        fixture.write_settings("");
        let port = free_port();
        let (served, bearer) = host_with(&fixture, port, &[("NORN_TEST_PREPARE_LOSE_ANSWER", "1")]);
        let notes = a_vault(&fixture, "notes");
        assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
        let report = reviewed(&fixture, 0);

        let refused = refusal(&prepare(&fixture, port, &report, &[], 7));
        assert_eq!(
            refused["error"]["code"], "serve/outcome-unknown",
            "{refused}"
        );
        let (status, _) = served.wait_within(Duration::from_secs(30));
        assert_eq!(status.code(), Some(1), "the host left with the answer");
        let written = ledger_bytes(&fixture).expect("the host wrote before the answer was lost");

        let (served, _) = fixture.serve_on(port);
        let status = status_json(&fixture, port, "notes");
        assert!(
            status["status"]["transition"]["pending"].is_object(),
            "{status}"
        );
        let out = prepare(&fixture, port, &report, &[], 0);
        assert_eq!(receipt(&out)["records"][0]["name"], "notes");
        assert_eq!(ledger_bytes(&fixture), Some(written), "the same records");
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    /// **The lock race**: a start takes the channel between the step's lock
    /// try and its dial. The step finds the new host by its verified hello
    /// and sends it the request; the new host serves on.
    #[test]
    fn a_start_that_takes_the_channel_after_the_try_gets_the_request() {
        let (fixture, first, port, bearer) = host("prepare-race", "");
        let notes = a_vault(&fixture, "notes");
        assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
        let report = reviewed(&fixture, 0);
        let gate = Gate::new();
        let step = prepare_behind(
            &fixture,
            port,
            &report,
            ("NORN_TEST_PREPARE_RACE_GATE", &gate),
        );
        let opening = gate.reached();
        assert_eq!(first.terminate().0.code(), Some(0));
        let (mut second, _) = fixture.serve_on(port);
        opening.open();

        let (status, receipt) = finished(step);
        assert_eq!(status, Some(0), "{receipt}");
        assert_eq!(
            receipt["records"][0]["previous"], receipt["target"],
            "the new host answered, with its own build"
        );
        assert!(second.running(), "the new host serves on");
        let status = status_json(&fixture, port, "notes");
        assert!(
            status["status"]["transition"]["pending"].is_object(),
            "{status}"
        );
        assert_eq!(second.terminate().0.code(), Some(0));
    }

    /// **A start meeting the stopped step waits**: while the step holds
    /// `serve.lock` nothing listens, and once it frees the lock the start
    /// takes it and serves normally.
    #[test]
    fn a_start_waits_for_the_stopped_step_and_then_serves() {
        let fixture = Fixture::new("prepare-held");
        fixture.write_settings("");
        let notes = a_vault(&fixture, "notes");
        registered(&fixture, &[("notes", &notes)]);
        let report = reviewed(&fixture, 0);
        let port = free_port();
        let gate = Gate::new();
        let step = prepare_behind(
            &fixture,
            port,
            &report,
            ("NORN_TEST_PREPARE_HOLD_GATE", &gate),
        );
        let opening = gate.reached();
        let mut start = fixture.start(&["serve", "--port", &port.to_string()]);
        std::thread::sleep(Duration::from_millis(500));
        assert!(start.running(), "the start gave up on a held lock");
        assert!(
            !listening(port),
            "a host listened while the step held the lock"
        );
        opening.open();

        let (status, receipt) = finished(step);
        assert_eq!(status, Some(0), "{receipt}");
        assert_eq!(receipt["records"][0]["previous"], Value::Null);
        assert_eq!(start.listening_port(), port);
        let status = status_json(&fixture, port, "notes");
        assert!(
            status["status"]["transition"]["pending"].is_object(),
            "{status}"
        );
        assert_eq!(start.terminate().0.code(), Some(0));
    }
}
