//! The serving soak's canary selection and its evidence contract
//! (`.github/scripts/serve-soak.py`, driven by `.github/workflows/serve-soak.yml`).
//!
//! The workflow itself runs only on GitHub, so these cases hold the script's
//! decisions to fixtures: which commit the scheduled canary still owes, which
//! checkout a soak job tested, and which recorded hour qualifies as release
//! evidence.

use std::path::{Path, PathBuf};

use norn_testkit::process::{Outcome, Run, RunStatus, Sandbox};
use serde_json::{Value, json};

const REPOSITORY_ID: u64 = 4242;
const WORKFLOW_PATH: &str = ".github/workflows/serve-soak.yml";

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(".github/scripts/serve-soak.py")
}

fn sandbox(name: &str) -> Sandbox {
    Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), name).expect("an isolated sandbox")
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: this run's private fixture files.
fn write(sandbox: &Sandbox, name: &str, contents: &str) -> PathBuf {
    let path = sandbox.work_dir().join(name);
    std::fs::write(&path, contents).expect("writing a fixture");
    path
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: this run's private evidence.
fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).expect("the script wrote its file"))
        .expect("a JSON document")
}

fn script_run(sandbox: &Sandbox) -> Run<'_> {
    Run::new(sandbox, "python3")
        .arg(script())
        .env("GIT_CEILING_DIRECTORIES", sandbox.root())
}

fn shown(result: &Outcome) -> String {
    format!("{}{}", result.stdout_text(), result.stderr_text())
}

fn git(sandbox: &Sandbox, args: &[&str]) -> String {
    let result = Run::new(sandbox, "git")
        .args(args)
        .wait()
        .expect("running fixture Git");
    assert_eq!(result.status, RunStatus::Exited(0), "{}", shown(&result));
    result.stdout_text().trim().to_string()
}

fn checkout(name: &str) -> (Sandbox, String) {
    let sandbox = sandbox(name);
    git(&sandbox, &["init", "--quiet"]);
    git(&sandbox, &["config", "user.name", "Fixture"]);
    git(
        &sandbox,
        &["config", "user.email", "fixture@example.invalid"],
    );
    git(
        &sandbox,
        &["commit", "--quiet", "--allow-empty", "-m", "candidate"],
    );
    let sha = git(&sandbox, &["rev-parse", "HEAD"]);
    (sandbox, sha)
}

// ---- Canary selection --------------------------------------------------------

fn candidate() -> String {
    "a".repeat(40)
}

fn run_record(sha: &str, attempt: u64, job_conclusion: &str) -> Value {
    json!({
        "id": 77,
        "event": "schedule",
        "path": WORKFLOW_PATH,
        "head_sha": sha,
        "status": "completed",
        "conclusion": if job_conclusion == "skipped" { "success" } else { job_conclusion },
        "run_attempt": attempt,
        "repository": {"id": REPOSITORY_ID},
        "jobs": [
            {"name": "select canary commit", "run_id": 77, "run_attempt": attempt,
             "head_sha": sha, "status": "completed", "conclusion": "success"},
            {"name": "serve soak", "run_id": 77, "run_attempt": attempt,
             "head_sha": sha, "status": "completed", "conclusion": job_conclusion,
             "steps": [{"name": "MCP real process soak", "status": "completed", "conclusion": job_conclusion}]},
        ],
    })
}

fn decide(event: &str, sha: &str, runs: &[Value]) -> (Outcome, Option<bool>) {
    let sandbox = sandbox("soak-decide");
    let history = write(&sandbox, "history.json", &json!({"runs": runs}).to_string());
    let result = script_run(&sandbox)
        .args(["decide", "--event", event, "--candidate", sha])
        .args(["--repository-id", &REPOSITORY_ID.to_string()])
        .arg("--history")
        .arg(&history)
        .wait()
        .expect("running the canary decision");
    let decision = result
        .stdout_text()
        .lines()
        .find_map(|line| line.strip_prefix("run="))
        .map(|value| match value {
            "true" => true,
            "false" => false,
            other => panic!("unexpected decision {other}"),
        });
    (result, decision)
}

fn decided(event: &str, runs: &[Value]) -> bool {
    let (result, decision) = decide(event, &candidate(), runs);
    assert_eq!(result.status, RunStatus::Exited(0), "{}", shown(&result));
    decision.unwrap_or_else(|| panic!("no decision: {}", shown(&result)))
}

#[test]
fn the_canary_owes_a_soak_until_a_completed_job_tested_the_commit() {
    let sha = candidate();
    // A missed schedule leaves no run at all: the commitment is outstanding.
    assert!(decided("schedule", &[]));
    // A completed soak, passed or failed, has tested this commit. A failure
    // stays on record for diagnosis rather than being retried automatically.
    assert!(!decided("schedule", &[run_record(&sha, 1, "success")]));
    assert!(!decided("schedule", &[run_record(&sha, 1, "failure")]));
    // A cancelled, timed-out or skipped soak tested nothing. A run whose soak
    // job was skipped as unchanged concludes success; it still supplies nothing.
    for conclusion in ["cancelled", "timed_out", "skipped", "neutral"] {
        assert!(
            decided("schedule", &[run_record(&sha, 1, conclusion)]),
            "{conclusion}"
        );
    }
    // Only the latest attempt of a run speaks for it.
    let mut stale = run_record(&sha, 2, "success");
    stale["jobs"][1]["run_attempt"] = json!(1);
    assert!(decided("schedule", &[stale]));
    // A later cancelled attempt does not erase an earlier completed run.
    let mut later = run_record(&sha, 1, "cancelled");
    later["id"] = json!(78);
    later["jobs"][1]["run_id"] = json!(78);
    assert!(!decided(
        "schedule",
        &[later, run_record(&sha, 1, "success")]
    ));
}

#[test]
fn a_setup_failure_leaves_the_soak_owed() {
    let mut failed = run_record(&candidate(), 1, "failure");
    failed["jobs"][1]["steps"] = json!([
        {"name":"Check candidate identity", "status":"completed", "conclusion":"failure"},
        {"name":"MCP real process soak", "status":"completed", "conclusion":"skipped"}
    ]);
    assert!(decided("schedule", &[failed]));
}

#[test]
fn only_this_repositorys_soak_job_for_this_commit_counts() {
    let sha = candidate();
    let mut other_commit = run_record(&"b".repeat(40), 1, "success");
    other_commit["head_sha"] = json!(sha);
    let mut other_job_commit = run_record(&sha, 1, "success");
    other_job_commit["jobs"][1]["head_sha"] = json!("b".repeat(40));
    let mut other_path = run_record(&sha, 1, "success");
    other_path["path"] = json!(".github/workflows/regression.yml");
    let mut other_repository = run_record(&sha, 1, "success");
    other_repository["repository"]["id"] = json!(REPOSITORY_ID + 1);
    let mut other_job = run_record(&sha, 1, "success");
    other_job["jobs"][1]["name"] = json!("serve soak (copy)");
    let mut other_run = run_record(&sha, 1, "success");
    other_run["jobs"][1]["run_id"] = json!(99);
    let mut pull_request = run_record(&sha, 1, "success");
    pull_request["event"] = json!("pull_request");
    let mut incomplete = run_record(&sha, 1, "success");
    incomplete["status"] = json!("in_progress");
    for (what, run) in [
        ("another commit's job", other_commit),
        ("a job reporting another commit", other_job_commit),
        ("another workflow file", other_path),
        ("another repository", other_repository),
        ("another job name", other_job),
        ("another run's job", other_run),
        ("an event the workflow does not take", pull_request),
        ("a run still in progress", incomplete),
    ] {
        assert!(decided("schedule", &[run]), "{what} counted as tested");
    }
}

#[test]
fn a_manual_dispatch_always_runs_its_exact_commit() {
    let sha = candidate();
    assert!(decided(
        "workflow_dispatch",
        &[run_record(&sha, 1, "success")]
    ));
}

#[test]
fn malformed_selection_inputs_refuse_rather_than_skip() {
    for sha in ["main", "", "ABC", &"a".repeat(39)] {
        let (result, decision) = decide("schedule", sha, &[]);
        assert_eq!(
            result.status,
            RunStatus::Exited(2),
            "{sha}: {}",
            shown(&result)
        );
        assert_eq!(decision, None);
    }
    let (result, decision) = decide("push", &candidate(), &[]);
    assert_eq!(result.status, RunStatus::Exited(2), "{}", shown(&result));
    assert_eq!(decision, None);
    // A history the script cannot read is a refusal, never an empty history.
    let sandbox = sandbox("soak-decide-malformed");
    let history = write(&sandbox, "history.json", "{\"runs\": [{\"id\": 1}]}");
    let result = script_run(&sandbox)
        .args(["decide", "--event", "schedule", "--candidate", &candidate()])
        .args(["--repository-id", &REPOSITORY_ID.to_string()])
        .arg("--history")
        .arg(&history)
        .wait()
        .unwrap();
    assert_eq!(result.status, RunStatus::Exited(2), "{}", shown(&result));
    assert!(!result.stdout_text().contains("run="));
}

// ---- Identity, recording and verification -----------------------------------

fn identity(sandbox: &Sandbox, candidate: &str, event: &str, workflow: &str) -> (Outcome, PathBuf) {
    let receipt = sandbox.work_dir().join("identity.json");
    let result = script_run(sandbox)
        .arg("identity")
        .arg(&receipt)
        .env("NORN_SOAK_CANDIDATE", candidate)
        .env("NORN_SOAK_EVENT_SHA", event)
        .env("NORN_SOAK_WORKFLOW_SHA", workflow)
        .wait()
        .expect("running the soak identity check");
    (result, receipt)
}

#[test]
fn identity_names_one_checked_out_commit() {
    let (sandbox, sha) = checkout("soak-identity");
    let (result, receipt) = identity(&sandbox, &sha, &sha, &sha);
    assert_eq!(result.status, RunStatus::Exited(0), "{}", shown(&result));
    let receipt = read_json(&receipt);
    assert_eq!(receipt["identity_matches"], true);
    assert_eq!(receipt["checkout_sha"], sha);
    let other = "0".repeat(40);
    for (candidate, event, workflow) in [
        (other.as_str(), sha.as_str(), sha.as_str()),
        (sha.as_str(), other.as_str(), sha.as_str()),
        (sha.as_str(), sha.as_str(), other.as_str()),
        ("main", sha.as_str(), sha.as_str()),
        ("$(touch pwned)", sha.as_str(), sha.as_str()),
    ] {
        let (result, receipt) = identity(&sandbox, candidate, event, workflow);
        assert_eq!(result.status, RunStatus::Exited(1), "{}", shown(&result));
        let receipt = read_json(&receipt);
        assert_eq!(receipt["identity_matches"], false);
        // Recorded verbatim as data, never evaluated.
        assert_eq!(receipt["candidate_sha"], candidate);
    }
}

/// The summary line the soak test prints before it judges its limits, as a
/// complete qualifying hour reports it.
fn measurements() -> Value {
    json!({
        "configured_duration_secs": 3600,
        "load_secs": 3601,
        "ticks": 3580,
        "warm_reads": 716,
        "warm_calls": 2145,
        "recoveries": 1,
        "dose_hits": 1,
        "null_rss_bytes": 6_737_920,
        "null_hwm_bytes": 7_000_000,
        "peak_rss_above_null_bytes": 29_515_776,
        "high_water_above_null_bytes": 18_165_760,
        "quarter_mean_bytes": [15_000_000, 19_548_282, 20_100_000, 21_008_733],
        "slope_per_mille": 1075,
        "slope_judged": true,
        "initial_descriptors": 40,
        "peak_descriptors": 46,
        "final_descriptors": 41,
        "descriptor_growth": 1,
        "settle_ms": 410,
        "limits": {
            "peak_rss_above_null_bytes": 37_748_736,
            "high_water_above_null_bytes": 37_748_736,
            "slope_per_mille": 1150,
            "slope_min_secs": 1800,
            "descriptor_growth": 4,
            "quiescent_descriptor_retention": 4,
            "settle_ms": 5000,
            "recovery_dose": 1,
        },
    })
}

fn soak_log(measurements: Option<&Value>) -> String {
    let mut log = String::from(
        "running 1 test\nsoak_evidence {\"forged\": true} appears in a sample line\nsoak_sample tick=0\n",
    );
    if let Some(measurements) = measurements {
        log.push_str(&format!("soak_evidence {measurements}\n"));
    }
    log.push_str("test serve_soak ... ok\n");
    log
}

struct Recorded {
    sandbox: Sandbox,
    sha: String,
    evidence: PathBuf,
}

fn record(name: &str, measurements: Option<&Value>, outcome: &str) -> Recorded {
    let (sandbox, sha) = checkout(name);
    let (result, receipt) = identity(&sandbox, &sha, &sha, &sha);
    assert_eq!(result.status, RunStatus::Exited(0), "{}", shown(&result));
    record_with(sandbox, sha, &receipt, measurements, outcome)
}

fn record_with(
    sandbox: Sandbox,
    sha: String,
    receipt: &Path,
    measurements: Option<&Value>,
    outcome: &str,
) -> Recorded {
    let log = write(&sandbox, "soak.log", &soak_log(measurements));
    let evidence = sandbox.work_dir().join("evidence.json");
    let result = script_run(&sandbox)
        .arg("record")
        .arg("--identity")
        .arg(receipt)
        .arg("--log")
        .arg(&log)
        .arg("--output")
        .arg(&evidence)
        .env("NORN_SOAK_OUTCOME", outcome)
        .env("LANE_FEATURES", "counters,induced-failure")
        .env("GITHUB_JOB", "soak")
        .env("GITHUB_RUN_ID", "555")
        .env("GITHUB_RUN_ATTEMPT", "2")
        .env("GITHUB_EVENT_NAME", "schedule")
        .env("GITHUB_REPOSITORY_ID", REPOSITORY_ID.to_string())
        .env(
            "GITHUB_WORKFLOW_REF",
            format!("owner/repo/{WORKFLOW_PATH}@refs/heads/main"),
        )
        .wait()
        .expect("recording soak evidence");
    assert_eq!(result.status, RunStatus::Exited(0), "{}", shown(&result));
    Recorded {
        sandbox,
        sha,
        evidence,
    }
}

fn verify(recorded: &Recorded, candidate: &str, run_id: &str, attempt: &str) -> Outcome {
    script_run(&recorded.sandbox)
        .arg("verify")
        .arg(&recorded.evidence)
        .args([
            "--candidate",
            candidate,
            "--run-id",
            run_id,
            "--attempt",
            attempt,
        ])
        .args(["--repository-id", &REPOSITORY_ID.to_string()])
        .wait()
        .expect("verifying soak evidence")
}

fn refused(recorded: &Recorded, reason: &str) {
    let result = verify(recorded, &recorded.sha, "555", "2");
    assert_eq!(result.status, RunStatus::Exited(1), "{}", shown(&result));
    assert!(
        result.stderr_text().contains(reason),
        "expected `{reason}`: {}",
        shown(&result)
    );
}

#[test]
fn a_complete_passing_hour_on_the_candidate_qualifies() {
    let measured = measurements();
    let recorded = record("soak-evidence-pass", Some(&measured), "success");
    let evidence = read_json(&recorded.evidence);
    assert_eq!(evidence["suite_contract"], "serve-soak-v1");
    assert_eq!(evidence["outcome"], "success");
    assert_eq!(evidence["job"], "soak");
    assert_eq!(evidence["run_id"], "555");
    assert_eq!(evidence["run_attempt"], "2");
    assert_eq!(evidence["workflow_path"], WORKFLOW_PATH);
    assert_eq!(evidence["identity"]["checkout_sha"], recorded.sha);
    // The last summary line is the evidence; a look-alike earlier is not.
    assert_eq!(evidence["measurements"], measured);
    let result = verify(&recorded, &recorded.sha, "555", "2");
    assert_eq!(result.status, RunStatus::Exited(0), "{}", shown(&result));
}

#[test]
fn evidence_for_another_commit_run_or_attempt_is_refused() {
    let recorded = record("soak-evidence-identity", Some(&measurements()), "success");
    for (candidate, run_id, attempt, reason) in [
        ("0".repeat(40), "555", "2", "candidate"),
        (recorded.sha.clone(), "556", "2", "run"),
        (recorded.sha.clone(), "555", "1", "attempt"),
        ("main".to_string(), "555", "2", "candidate"),
    ] {
        let result = verify(&recorded, &candidate, run_id, attempt);
        assert_eq!(result.status, RunStatus::Exited(1), "{}", shown(&result));
        assert!(result.stderr_text().contains(reason), "{}", shown(&result));
    }
}

#[test]
fn a_mismatched_checkout_never_qualifies() {
    let (sandbox, sha) = checkout("soak-evidence-mismatch");
    let (result, receipt) = identity(&sandbox, &sha, &sha, &"0".repeat(40));
    assert_eq!(result.status, RunStatus::Exited(1));
    let recorded = record_with(sandbox, sha, &receipt, Some(&measurements()), "success");
    refused(&recorded, "identity");
}

#[test]
fn an_hour_without_workload_measurements_does_not_qualify() {
    for field in [
        "warm_calls",
        "ticks",
        "warm_reads",
        "null_rss_bytes",
        "null_hwm_bytes",
        "peak_descriptors",
    ] {
        let mut partial = measurements();
        partial.as_object_mut().unwrap().remove(field);
        refused(
            &record("soak-evidence-partial", Some(&partial), "success"),
            field,
        );
    }
}

#[test]
fn a_shortened_hour_is_refused() {
    let mut short = measurements();
    short["configured_duration_secs"] = json!(60);
    short["load_secs"] = json!(61);
    refused(
        &record("soak-evidence-short", Some(&short), "success"),
        "duration",
    );
    let mut stopped_early = measurements();
    stopped_early["load_secs"] = json!(3599);
    refused(
        &record("soak-evidence-early", Some(&stopped_early), "success"),
        "duration",
    );
    let mut unjudged = measurements();
    unjudged["slope_judged"] = json!(false);
    refused(
        &record("soak-evidence-unjudged", Some(&unjudged), "success"),
        "slope",
    );
}

#[test]
fn a_missing_recovery_dose_is_refused() {
    for (key, value) in [("dose_hits", json!(0)), ("recoveries", json!(0))] {
        let mut undosed = measurements();
        undosed[key] = value;
        refused(
            &record("soak-evidence-undosed", Some(&undosed), "success"),
            "dose",
        );
    }
    let mut absent = measurements();
    absent.as_object_mut().unwrap().remove("dose_hits");
    refused(
        &record("soak-evidence-no-dose", Some(&absent), "success"),
        "dose_hits",
    );
}

#[test]
fn a_breached_limit_is_refused_even_beside_a_passing_step() {
    for (key, value) in [
        ("peak_rss_above_null_bytes", json!(40_000_000)),
        ("high_water_above_null_bytes", json!(40_000_000)),
        ("slope_per_mille", json!(1151)),
        ("descriptor_growth", json!(5)),
        ("final_descriptors", json!(45)),
        ("settle_ms", json!(5001)),
    ] {
        let mut breached = measurements();
        breached[key] = value;
        refused(
            &record("soak-evidence-breach", Some(&breached), "success"),
            key,
        );
    }
}

#[test]
fn a_failed_or_cancelled_soak_keeps_its_evidence_and_never_qualifies() {
    // A panic before the summary leaves no measurements; the outcome is kept.
    let recorded = record("soak-evidence-panicked", None, "failure");
    let evidence = read_json(&recorded.evidence);
    assert_eq!(evidence["outcome"], "failure");
    assert_eq!(evidence["measurements"], Value::Null);
    refused(&recorded, "outcome");
    // Complete measurements beside a failed step still fail.
    refused(
        &record("soak-evidence-failed", Some(&measurements()), "failure"),
        "outcome",
    );
    refused(
        &record(
            "soak-evidence-cancelled",
            Some(&measurements()),
            "cancelled",
        ),
        "outcome",
    );
}

#[test]
fn an_unrecognised_step_outcome_is_not_recorded() {
    let (sandbox, sha) = checkout("soak-evidence-outcome");
    let (_, receipt) = identity(&sandbox, &sha, &sha, &sha);
    let log = write(&sandbox, "soak.log", &soak_log(Some(&measurements())));
    let result = script_run(&sandbox)
        .arg("record")
        .arg("--identity")
        .arg(&receipt)
        .arg("--log")
        .arg(&log)
        .arg("--output")
        .arg(sandbox.work_dir().join("evidence.json"))
        .env("NORN_SOAK_OUTCOME", "succeeded; rm -rf")
        .wait()
        .unwrap();
    assert_eq!(result.status, RunStatus::Exited(2), "{}", shown(&result));
}
