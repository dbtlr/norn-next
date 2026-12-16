//! Fail or hold publication at a known stage of the real host.
use super::*;

pub(super) fn armed(label: &str, arm: &str) -> (Fixture, Served, u16, PathBuf) {
    let fixture = Fixture::new(label);
    let port = free_port();
    let root = a_vault(&fixture, "notes");
    fixture.write_settings(&format!(
        "[endpoint]\nport={port}\n[serve]\ndrain_bound=\"1s\"\n"
    ));
    let mut served = fixture.start_with(&["serve"], |command| {
        command
            .env("NORN_FS_ARMED_STAGES", arm)
            .env("NORN_FS_ARM_HITS", fixture.sandbox.work_dir().join("hits"))
            .env("NORN_FS_HOLD_LOCK", fixture.sandbox.work_dir().join("hold"));
    });
    assert_eq!(served.listening_port(), port);
    assert_eq!(
        register(port, &fixture.default_bearer(), "notes", &root).status,
        200
    );
    (fixture, served, port, root)
}

const WRITE: &[&str] = &[
    "set",
    "--vault",
    "notes",
    "--path",
    "*.md",
    "--set",
    "status=done",
    "--yes",
];

#[test]
fn a_write_failure_before_publication_is_not_an_interruption() {
    let (fixture, served, port, root) = armed("cli-stage-failed", "stage-write=full-disk");
    let before = std::fs::read(root.join("alpha.md")).unwrap();
    let output = cli(&fixture, port, &[WRITE, &["--format", "json"]].concat(), 25);
    let value = plan_error(&output, "vault/write-failed");
    let detail = &value["error"]["detail"];
    assert_eq!(detail["landed"], json!([]));
    assert!(detail["detail"].is_string());
    assert_eq!(detail["plan"]["plan"], "resolved");
    let human = cli(&fixture, port, WRITE, 25).stderr_text();
    assert!(
        human.contains("apply") && human.contains("alpha.md"),
        "{human}"
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), before);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn interruption_names_the_cause_landed_target_and_reusable_plan_in_the_terminal() {
    let (fixture, served, port, root) = armed("cli-swap-failed", "swap@2=fails");
    let human = cli(&fixture, port, WRITE, 6).stderr_text();
    let recovered: Value = human
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no plan in {human}"));
    assert_eq!(recovered["plan"], "resolved");
    assert!(
        human.contains("Landed")
            && human.contains("alpha.md")
            && human.contains("The filesystem stopped the write to notes")
            && human.contains("apply"),
        "{human}"
    );
    assert!(
        std::fs::read_to_string(root.join("alpha.md"))
            .unwrap()
            .contains("done")
    );
    assert!(
        !std::fs::read_to_string(root.join("beta.md"))
            .unwrap()
            .contains("done")
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(target_os = "linux")]
mod pending {
    use super::*;
    use norn_testkit::process::{Run, RunStatus};
    use std::time::Duration;

    fn once(fixture: &Fixture) {
        #[cfg(feature = "counters")]
        {
            let data = std::fs::read(fixture.sandbox.work_dir().join("counts")).unwrap();
            let counts: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(counts["client"]["dispatches"], 1, "{counts}");
            assert_eq!(counts["client"]["launches"], 0, "{counts}");
        }
        #[cfg(not(feature = "counters"))]
        let _ = fixture;
    }

    /// One CLI with permission to launch, held at an observed write boundary.
    /// A draining host gives a definitive refusal or reports publication as
    /// uncertain. A killed host gives no answer at all.
    fn stopped(arm: &str, kill: bool) {
        let (fixture, mut served, port, root) = armed("cli-stop", arm);
        let lock = fixture.sandbox.work_dir().join("hold");
        let gate = support::hold_file_lock(&lock);
        let alpha = root.join("alpha.md");
        let original = std::fs::read(&alpha).unwrap();
        let preview = cli(
            &fixture,
            port,
            &[
                "set",
                "--vault",
                "notes",
                "--path",
                "*.md",
                "--set",
                "status=done",
                "--dry-run",
                "--format",
                "json",
            ],
            0,
        );
        let plan = resolved_plan(&serde_json::from_slice(&preview.stdout).unwrap()).unwrap();
        std::fs::write(
            fixture.sandbox.work_dir().join("resolved.json"),
            plan.to_string(),
        )
        .unwrap();
        let published = arm.starts_with("swap");
        let run = Run::new(&fixture.sandbox, &fixture.binary)
            .env(
                "NORN_CLIENT_COUNTERS",
                fixture.sandbox.work_dir().join("counts"),
            )
            .args(if kill {
                &["apply", "resolved.json", "--yes"][..]
            } else {
                WRITE
            })
            .args(["--format", "jsonl"])
            .deadline(Duration::from_secs(12));
        let output = std::thread::scope(|scope| {
            let job = scope.spawn(|| run.wait().unwrap());
            support::wait_for_file_lock(&served, &lock);
            assert_eq!(std::fs::read(&alpha).unwrap() != original, published);
            // Reverting the first write before the client loses its answer
            // makes reapplying even a resolved plan observable.
            if kill {
                std::fs::write(&alpha, &original).unwrap();
            }
            served.send(if kill { libc::SIGKILL } else { libc::SIGTERM });
            job.join().unwrap()
        });
        drop(gate);
        let (status, lines) = served.wait_within(Duration::from_secs(10));
        assert_eq!(status.code(), (!kill).then_some(0), "{lines:?}");
        assert_eq!(
            output.status,
            RunStatus::Exited(if published { 7 } else { 24 }),
            "{}",
            output.stderr_text()
        );
        once(&fixture);
        if kill {
            let error = plan_error(&output, "outcome-unknown");
            let message = error["error"]["message"].as_str().unwrap();
            assert!(
                message.contains("notes") && !message.contains("vault list"),
                "{message}"
            );
            assert_eq!(std::fs::read(&alpha).unwrap(), original);
            assert!(
                !std::fs::read_to_string(root.join("beta.md"))
                    .unwrap()
                    .contains("done")
            );
        } else if published {
            let error = plan_error(&output, "host/apply-outcome-unknown");
            assert_eq!(error["error"]["detail"]["plan"], plan);
            // An abandoned publication may finish after the client exits.
            assert!(
                std::fs::read_to_string(root.join("beta.md"))
                    .unwrap()
                    .contains("done")
            );
        } else {
            let error = plan_error(&output, "host/apply-not-run");
            assert_eq!(error["error"]["detail"]["cause"]["code"], "serve/draining");
            assert_eq!(error["error"]["detail"]["plan"], plan);
            assert_eq!(std::fs::read(&alpha).unwrap(), original);
        }
    }

    #[test]
    fn a_drain_before_publication_keeps_the_not_run_cause() {
        stopped("stage-sync=hold", false);
    }
    #[test]
    fn a_drain_after_publication_keeps_the_plan_and_never_reissues_operations() {
        stopped("swap@2=hold", false);
    }
    #[test]
    fn losing_a_worker_does_not_resend_a_resolved_plan_after_an_intervening_revert() {
        stopped("swap@2=hold", true);
    }
}

#[test]
fn a_direct_write_timeout_recommends_inspection_without_assuming_a_saved_plan() {
    let (fixture, served, port, root) = armed("cli-set-timeout", "swap@1=hold");
    let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
    let error = cli(
        &fixture,
        port,
        &[
            "set",
            "alpha.md",
            "--vault",
            "notes",
            "--set",
            "status=done",
            "--yes",
            "--timeout",
            "1s",
        ],
        7,
    )
    .stderr_text();
    drop(gate);
    support::eventually("publication after timeout", || {
        std::fs::read_to_string(root.join("alpha.md"))
            .unwrap()
            .contains("done")
    });
    assert_eq!(served.terminate().0.code(), Some(0));
    assert!(
        error.contains("Inspect") && error.contains("notes") && !error.contains("resolved plan"),
        "{error}"
    );
}

#[test]
fn a_timed_out_resolved_apply_keeps_the_exact_plan_in_the_human_diagnostic() {
    let (fixture, served, port, root) = armed("cli-apply-timeout", "swap@1=hold");
    let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
    let preview = cli(
        &fixture,
        port,
        &[
            "set",
            "alpha.md",
            "--set",
            "status=done",
            "--vault",
            "notes",
            "--dry-run",
            "--format",
            "jsonl",
        ],
        0,
    );
    let expected = resolved_plan(&serde_json::from_slice(&preview.stdout).unwrap()).unwrap();
    std::fs::write(
        fixture.sandbox.work_dir().join("plan.json"),
        expected.to_string(),
    )
    .unwrap();
    let error = cli(
        &fixture,
        port,
        &["apply", "plan.json", "--yes", "--timeout", "1s"],
        7,
    )
    .stderr_text();
    drop(gate);
    let plan: Value = error
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("no plan in {error}"));
    assert_eq!(plan, expected);
    assert!(
        error.contains("--timeout") && error.contains("notes"),
        "{error}"
    );
    support::eventually("publication after timeout", || {
        std::fs::read_to_string(root.join("alpha.md"))
            .unwrap()
            .contains("done")
    });
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The machine error of an unknown outcome carries the submitted plan, so a
/// pipeline that fed the plan through stdin still has a copy to recover from.
#[cfg(target_os = "linux")]
mod machine_recovery {
    use super::*;
    use norn_testkit::process::{Outcome, Run};
    use std::time::Duration;

    /// A resolved preview of every document with a float and a map whose keys are
    /// out of alphabetical order, as the exact text the host returned.
    fn preview_text(fixture: &Fixture, port: u16) -> String {
        let preview = cli(
            fixture,
            port,
            &[
                "set",
                "--vault",
                "notes",
                "--path",
                "*.md",
                "--set-json",
                r#"map={"z":3.0,"a":9007199254740993}"#,
                "--dry-run",
                "--format",
                "json",
            ],
            0,
        );
        let answer: norn_wire::VaultAnswer<norn_wire::ApplyReport> =
            serde_json::from_slice(&preview.stdout).unwrap();
        let norn_wire::ApplyReport::Previewed { plan, .. } = answer.report else {
            panic!("expected a preview")
        };
        assert_eq!(plan.transitions.len(), 3);
        let text = serde_json::to_string(&plan).unwrap();
        assert!(text.contains(r#"{"z":3.0,"a":9007199254740993}"#), "{text}");
        text
    }

    /// Pipe `plan` into `apply - --yes --timeout 1s` and return its outcome.
    fn piped_apply(fixture: &Fixture, port: u16, plan: &str, format: &str) -> Outcome {
        Run::new(&fixture.sandbox, "/bin/sh")
            .env(
                "NORN_CLIENT_COUNTERS",
                fixture.sandbox.work_dir().join("counts"),
            )
            .args([
                "-c",
                r#"input=$1; shift; printf '%s' "$input" | "$@""#,
                "sh",
                plan,
            ])
            .arg(&fixture.binary)
            .args(["--port", &port.to_string()])
            .args(["apply", "-", "--yes", "--timeout", "1s", "--format", format])
            .deadline(Duration::from_secs(12))
            .wait()
            .unwrap()
    }

    fn landed(root: &Path, name: &str) -> bool {
        std::fs::read_to_string(root.join(name))
            .unwrap()
            .contains("map")
    }

    fn timed_out(format: &str) {
        let (fixture, served, port, root) = armed("cli-unknown-machine", "swap@2=hold");
        let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
        let text = preview_text(&fixture, port);
        let output = piped_apply(&fixture, port, &text, format);
        assert_eq!(output.status, norn_testkit::process::RunStatus::Exited(7));
        let error = plan_error(&output, "outcome-unknown");
        assert_eq!(error["error"]["exitCode"], 7);
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--timeout")
        );
        assert_eq!(error["error"]["hints"], json!([]));
        assert_eq!(
            error["error"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["code", "exitCode", "message", "hints", "detail"]
        );
        // The envelope matches a real Loom failure line from this binary: the
        // same leading keys in the same order, with the detail after them.
        let loom = cli(
            &fixture,
            port,
            &["find", "--bad\u{1b}[1m", "--format", format],
            2,
        );
        let loom = plan_error(&loom, "unknown-option");
        let loom_keys: Vec<_> = loom["error"].as_object().unwrap().keys().collect();
        assert_eq!(loom_keys[..4], ["code", "exitCode", "message", "hints"]);
        assert_eq!(
            error["error"]
                .as_object()
                .unwrap()
                .keys()
                .take(4)
                .collect::<Vec<_>>(),
            loom_keys[..4]
        );
        // Control characters read as Loom's literal escapes them.
        assert!(
            loom["error"]["message"]
                .as_str()
                .unwrap()
                .contains("\\u001b")
        );
        // The submitted text is carried verbatim: types and map order intact.
        let line = output.stderr_text();
        assert!(
            line.contains(&format!(r#""detail":{{"plan":{text}}}"#)),
            "{line}"
        );
        // The first edit landed while the second was held.
        assert!(landed(&root, "alpha.md") && !landed(&root, "delta.md"));
        #[cfg(feature = "counters")]
        {
            let counts = std::fs::read(fixture.sandbox.work_dir().join("counts")).unwrap();
            let counts: Value = serde_json::from_slice(&counts).unwrap();
            assert_eq!(counts["client"]["dispatches"], 1, "{counts}");
        }
        drop(gate);
        support::eventually("the held publication", || landed(&root, "delta.md"));
        // An explicit caller step: extract the plan, preview it, then apply it.
        let recovered = error["error"]["detail"]["plan"].to_string();
        std::fs::write(fixture.sandbox.work_dir().join("recovered.json"), recovered).unwrap();
        let preview = cli(
            &fixture,
            port,
            &["apply", "recovered.json", "--dry-run", "--format", "json"],
            0,
        );
        let preview: Value = serde_json::from_slice(&preview.stdout).unwrap();
        assert_eq!(
            preview["report"]["forecast"]["landed"],
            json!(["alpha.md", "beta.md", "delta.md"])
        );
        cli(&fixture, port, &["apply", "recovered.json", "--yes"], 0);
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    #[test]
    fn a_timed_out_plan_apply_carries_the_exact_plan_in_json() {
        timed_out("json");
    }

    #[test]
    fn a_timed_out_plan_apply_carries_the_exact_plan_in_jsonl() {
        timed_out("jsonl");
    }

    #[test]
    fn a_direct_write_timeout_and_an_unread_plan_carry_no_plan() {
        let (fixture, served, port, root) = armed("cli-unknown-no-plan", "swap@1=hold");
        let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
        let output = cli(
            &fixture,
            port,
            &[
                "set",
                "alpha.md",
                "--vault",
                "notes",
                "--set",
                "status=done",
                "--yes",
                "--timeout",
                "1s",
                "--format",
                "json",
            ],
            7,
        );
        let error = plan_error(&output, "outcome-unknown");
        assert!(error["error"].get("detail").is_none(), "{error}");
        drop(gate);
        support::eventually("publication after timeout", || {
            std::fs::read_to_string(root.join("alpha.md"))
                .unwrap()
                .contains("done")
        });
        // A plan that never parsed is refused before any submission.
        let bad = Run::new(&fixture.sandbox, "/bin/sh")
            .args(["-c", r#"printf '%s' '{' | "$@""#, "sh"])
            .arg(&fixture.binary)
            .args([
                "--port",
                &port.to_string(),
                "apply",
                "-",
                "--yes",
                "--format",
                "json",
            ])
            .wait()
            .unwrap();
        assert!(
            bad.stderr_text().lines().count() == 1,
            "{}",
            bad.stderr_text()
        );
        let value: Value = serde_json::from_slice(&bad.stderr).unwrap();
        assert!(value["error"].get("detail").is_none(), "{value}");
        assert_eq!(served.terminate().0.code(), Some(0));
    }
}
