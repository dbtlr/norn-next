//! `scripts/gate.sh`, run against scratch workflows.
//!
//! Each case runs the real script through the real reader: `tests/gate/cargo`
//! stands in for cargo on `PATH` and runs the `norn-gate-steps` binary this
//! suite was built with, so the record format the script parses is the one the
//! reader writes. A step's command reaches the sandbox through `$TMPDIR`, which
//! the script passes on from its caller.
//!
//! The script needs bash 4.4, which a stock macOS does not put on `PATH`. A
//! case that finds an older bash says so and passes without judging anything.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use norn_testkit::process::{Outcome, Run, RunStatus, Sandbox};
use norn_testkit::wait::{Budget, Observed, wait_until};

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A sandbox holding `workflow`, or `None` where bash is too old for the gate.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the case's own workflow file.
fn sandbox(label: &str, workflow: &str) -> Option<Sandbox> {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label)
        .expect("an isolated gate sandbox");
    let recent = Run::new(&sandbox, "bash")
        .args([
            "-c",
            "((BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4)))",
        ])
        .wait()
        .expect("asking bash its version");
    if recent.status != RunStatus::Exited(0) {
        eprintln!("skipped: scripts/gate.sh needs bash 4.4 or newer on PATH");
        return None;
    }
    std::fs::write(sandbox.work_dir().join("workflow.yml"), workflow).expect("the workflow");
    Some(sandbox)
}

/// A run of the gate on the sandbox's workflow, with the cargo stand-in first
/// on `PATH`.
fn gate<'a>(sandbox: &'a Sandbox, arguments: &[&str]) -> Run<'a> {
    let reader = sandbox
        .install_binary(Path::new(env!("CARGO_BIN_EXE_norn-gate-steps")))
        .expect("installing the reader");
    let stand_in = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gate");
    let path = std::env::var("PATH").expect("a PATH");
    Run::new(sandbox, repository().join("scripts/gate.sh"))
        .arg("--workflow")
        .arg(sandbox.work_dir().join("workflow.yml"))
        .args(arguments)
        .env("PATH", format!("{}:{path}", stand_in.display()))
        .env("NORN_GATE_STEPS", reader)
}

fn output(outcome: &Outcome) -> String {
    format!("{}{}", outcome.stdout_text(), outcome.stderr_text())
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: what a step left in the sandbox.
fn left(sandbox: &Sandbox, name: &str) -> Option<String> {
    std::fs::read_to_string(sandbox.root().join("tmp").join(name)).ok()
}

/// How long a case waits for something the gate or a step does in moments.
const PROMPT: Budget = Budget::new(Duration::from_secs(20), Duration::from_secs(5));

fn shell(sandbox: &Sandbox, script: &str, argument: &str) -> RunStatus {
    let run = Run::new(sandbox, "bash").args(["-ec", script, "gate-case", argument]);
    run.wait().expect("running a shell probe").status
}

/// Wait until none of `pids` names a process. A stopped process stays visible
/// until its parent reaps it, so its end is waited for, not read once.
fn assert_gone(sandbox: &Sandbox, pids: &str) {
    assert!(!pids.trim().is_empty(), "the step recorded no process");
    wait_until("the step's processes are gone", PROMPT, || {
        let alive: Vec<&str> = pids
            .split_whitespace()
            .filter(|pid| shell(sandbox, "kill -0 \"$1\"", pid) == RunStatus::Exited(0))
            .collect();
        if alive.is_empty() {
            Observed::Met(())
        } else {
            Observed::pending(format!("still running: {alive:?}"))
        }
    })
    .expect("the gate left a step's process behind");
}

/// A job whose first step never ends, then a job that passes. The hung step
/// has one child that ignores `TERM` and one that leads a process group of its
/// own, as a test's child process does, and records its own pid and theirs.
const HUNG_THEN_PASSING: &str = r#"
jobs:
  hung:
    runs-on: ubuntu-latest
    timeout-minutes: 0.02
    steps:
      - name: Hang
        run: |
          sleep 300 &
          polite=$!
          (trap '' TERM; exec sleep 300) &
          deaf=$!
          set -m
          sleep 300 &
          set +m
          echo "$$ $polite $deaf $!" > "$TMPDIR/pids"
          sleep 300
      - name: After the hang
        run: echo ran > "$TMPDIR/after"
  next:
    runs-on: ubuntu-latest
    steps:
      - name: Later job
        run: echo ran > "$TMPDIR/later"
"#;

#[test]
fn a_step_past_its_jobs_guard_is_stopped_and_the_next_job_runs() {
    let Some(sandbox) = sandbox("gate-guard", HUNG_THEN_PASSING) else {
        return;
    };
    let outcome = gate(&sandbox, &[]).wait().expect("running the gate");
    let said = output(&outcome);

    assert_eq!(outcome.status, RunStatus::Exited(1), "{said}");
    assert!(said.contains("GUARD hung / Hang (stopped"), "{said}");
    assert!(
        said.contains("GUARD hung / After the hang (not run"),
        "{said}"
    );
    assert!(said.contains("PASS next / Later job"), "{said}");
    assert!(said.contains("3 step(s), 2 failed"), "{said}");
    assert_eq!(left(&sandbox, "after"), None, "a step ran past the guard");
    assert_eq!(left(&sandbox, "later").as_deref(), Some("ran\n"), "{said}");
    assert_gone(&sandbox, &left(&sandbox, "pids").expect("the step's pids"));
}

/// One step that never ends, under a guard far beyond the case. Its child
/// leads a process group of its own and ignores `TERM`, so stopping it takes
/// the whole stop: the listing of the step's descendants, then the `KILL`.
const HUNG: &str = r#"
jobs:
  hung:
    runs-on: ubuntu-latest
    timeout-minutes: 30
    steps:
      - name: Hang
        run: |
          set -m
          (trap '' TERM; exec sleep 300) &
          set +m
          echo "$$ $!" > "$TMPDIR/pids"
          sleep 300
"#;

/// Run the gate on [`HUNG`] and, once its step has started, send it each of
/// `signals` in turn, half a second apart.
fn hung_gate_after(label: &str, signals: &[&str]) -> Option<(Sandbox, Outcome)> {
    let sandbox = sandbox(label, HUNG)?;
    let outcome = gate(&sandbox, &[])
        .wait_controlled(|group| {
            wait_until("the step started", PROMPT, || {
                match left(&sandbox, "pids") {
                    Some(pids) if !pids.is_empty() => Observed::Met(()),
                    _ => Observed::pending("the step has recorded no pid"),
                }
            })
            .expect("the hung step never started");
            let sends: Vec<String> = signals
                .iter()
                .map(|signal| format!("kill -{signal} -- \"-$1\""))
                .collect();
            let sent = shell(&sandbox, &sends.join("; sleep 0.5; "), &group.to_string());
            assert_eq!(sent, RunStatus::Exited(0), "signalling the gate");
        })
        .expect("running the gate");
    Some((sandbox, outcome))
}

#[test]
fn a_signal_that_stops_the_gate_stops_the_step_it_is_running() {
    let Some((sandbox, outcome)) = hung_gate_after("gate-term", &["TERM"]) else {
        return;
    };
    let said = output(&outcome);
    assert_eq!(outcome.status, RunStatus::Exited(143), "{said}");
    assert!(said.contains("gate: stopped by SIGTERM"), "{said}");
    assert_gone(&sandbox, &left(&sandbox, "pids").expect("the step's pids"));
}

#[test]
fn a_second_signal_does_not_cut_the_stop_short() {
    let Some((sandbox, outcome)) = hung_gate_after("gate-twice", &["TERM", "TERM"]) else {
        return;
    };
    let said = output(&outcome);
    assert_eq!(outcome.status, RunStatus::Exited(143), "{said}");
    assert_gone(&sandbox, &left(&sandbox, "pids").expect("the step's pids"));
}

#[test]
fn a_gate_killed_outright_takes_its_step_with_it() {
    let Some((sandbox, outcome)) = hung_gate_after("gate-kill", &["KILL"]) else {
        return;
    };
    assert_eq!(
        outcome.status,
        RunStatus::Signaled(9),
        "{}",
        output(&outcome)
    );
    assert_gone(&sandbox, &left(&sandbox, "pids").expect("the step's pids"));
}

const FAILING_THEN_PASSING: &str = r#"
jobs:
  only:
    runs-on: ubuntu-latest
    timeout-minutes: 5
    steps:
      - name: Fails
        run: exit 3
      - name: Still runs
        run: echo ran > "$TMPDIR/after"
"#;

#[test]
fn a_failed_step_fails_the_gate_and_the_steps_after_it_still_run() {
    let Some(sandbox) = sandbox("gate-failure", FAILING_THEN_PASSING) else {
        return;
    };
    let outcome = gate(&sandbox, &[]).wait().expect("running the gate");
    let said = output(&outcome);

    assert_eq!(outcome.status, RunStatus::Exited(1), "{said}");
    assert!(said.contains("FAIL only / Fails (exit 3,"), "{said}");
    assert!(said.contains("PASS only / Still runs (exit 0,"), "{said}");
    assert!(said.contains("2 step(s), 1 failed"), "{said}");
    assert_eq!(left(&sandbox, "after").as_deref(), Some("ran\n"), "{said}");

    let passing = gate(&sandbox, &["--step", "Still runs"])
        .wait()
        .expect("running the gate");
    assert_eq!(passing.status, RunStatus::Exited(0), "{}", output(&passing));
}

/// `Test` stands in both jobs, as it does in ci.yml.
const TWO_JOBS: &str = r#"
jobs:
  first:
    name: First job
    runs-on: ubuntu-latest
    steps:
      - name: Build
        run: echo first-build
      - name: Test
        run: echo first-test
  second:
    runs-on: ubuntu-latest
    steps:
      - name: Test
        run: echo second-test
"#;

#[test]
fn job_and_step_select_what_the_gate_lists_and_runs() {
    let Some(sandbox) = sandbox("gate-selection", TWO_JOBS) else {
        return;
    };
    let list = |arguments: &[&str]| {
        let mut all = vec!["--list"];
        all.extend(arguments);
        gate(&sandbox, &all).wait().expect("listing the gate")
    };
    let headings = |outcome: &Outcome| -> Vec<String> {
        outcome
            .stdout_text()
            .lines()
            .filter(|line| !line.starts_with(' '))
            .map(str::to_string)
            .collect()
    };

    assert_eq!(
        list(&[]).stdout_text(),
        "1. first (First job) / Build\n    echo first-build\n\
         2. first (First job) / Test\n    echo first-test\n\
         3. second (second) / Test\n    echo second-test\n"
    );
    for (arguments, expected) in [
        (&["--job", "second"][..], "1. second (second) / Test"),
        (&["--step", "2"][..], "2. first (First job) / Test"),
        (&["--step", "Build"][..], "1. first (First job) / Build"),
        // With --job the number counts within that job.
        (
            &["--job", "second", "--step", "1"][..],
            "1. second (second) / Test",
        ),
        (
            &["--job", "first", "--step", "Test"][..],
            "2. first (First job) / Test",
        ),
    ] {
        assert_eq!(headings(&list(arguments)), [expected], "for {arguments:?}");
    }

    for (arguments, refusal) in [
        (&["--step", "Test"][..], "names 2 steps"),
        (&["--step", "Deploy"][..], "no step matches"),
        (&["--job", "third"][..], "no step matches"),
        (&["--job"][..], "--job needs a value"),
    ] {
        let refused = list(arguments);
        assert_eq!(refused.status, RunStatus::Exited(2), "for {arguments:?}");
        assert!(
            refused.stderr_text().contains(refusal),
            "for {arguments:?}: {}",
            refused.stderr_text()
        );
    }

    let ran = gate(&sandbox, &["--job", "second", "--step", "Test"])
        .wait()
        .expect("running the gate");
    let said = output(&ran);
    assert_eq!(ran.status, RunStatus::Exited(0), "{said}");
    assert!(said.contains("PASS second / Test"), "{said}");
    assert!(!said.contains("first"), "{said}");
}
