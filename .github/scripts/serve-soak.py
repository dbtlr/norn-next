#!/usr/bin/env python3
"""Select, identify, record and verify the real serving soak (serve-soak.yml).

Subcommands:

  identity <receipt>   Refuse a soak job whose checkout, event, workflow and
                       expected candidate are not one full commit SHA.
  history              Fetch this workflow's completed runs for one commit,
                       with each run's latest-attempt jobs, from the GitHub API.
  decide               Say whether the scheduled canary still owes a soak for
                       the latest main commit, or run a manual dispatch.
  record               Write the job's evidence: identity, job and workflow
                       identity, step outcome and the soak's own summary line.
  verify <evidence>    Refuse evidence that does not qualify a candidate: the
                       wrong commit, run or attempt, a failed or shortened
                       hour, a missing recovery dose or a breached limit.

Every value from a workflow input or the API is validated here and passed as
data; no input is ever interpolated into a shell command. See docs/ci.md.
"""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys

WORKFLOW_PATH = ".github/workflows/serve-soak.yml"
SOAK_JOB = "soak"
SOAK_JOB_NAME = "serve soak"
SOAK_STEP_NAME = "MCP real process soak"
SUITE_CONTRACT = "serve-soak-v1"
# A qualifying run exercises the serving process for an hour.
QUALIFYING_SECS = 3600
REQUIRED_FEATURES = {"counters", "induced-failure"}
CANARY_EVENTS = {"schedule", "workflow_dispatch"}
# A completed job that ran the soak has tested its commit, passed or failed.
# Cancelled, timed-out and skipped jobs supply nothing and leave it owed.
TESTED_CONCLUSIONS = {"success", "failure"}
STEP_OUTCOMES = {"success", "failure", "cancelled", "skipped"}
EVIDENCE_PREFIX = "soak_evidence "
SHA = re.compile(r"[0-9a-f]{40}")


class Refusal(Exception):
    """Input this script cannot judge; it never degrades into a decision."""


def full_sha(value):
    return isinstance(value, str) and SHA.fullmatch(value) is not None


# ---- identity ----------------------------------------------------------------


def identity(receipt_path):
    checkout = subprocess.run(
        ["git", "rev-parse", "--verify", "HEAD"], capture_output=True, text=True
    )
    shas = {
        "candidate_sha": os.environ.get("NORN_SOAK_CANDIDATE", ""),
        "event_sha": os.environ.get("NORN_SOAK_EVENT_SHA", ""),
        "workflow_sha": os.environ.get("NORN_SOAK_WORKFLOW_SHA", ""),
        "checkout_sha": checkout.stdout.strip() if checkout.returncode == 0 else "",
    }
    # The candidate asserts identity. It never selects a different checkout.
    matches = all(full_sha(sha) for sha in shas.values()) and len(set(shas.values())) == 1
    receipt = {**shas, "identity_matches": matches}
    rendered = json.dumps(receipt, indent=2, sort_keys=True) + "\n"
    Path(receipt_path).write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    if not matches:
        print(
            "::error::Soak candidate, event, workflow and checkout must name one full SHA.",
            file=sys.stderr,
        )
        return 1
    return 0


# ---- canary selection --------------------------------------------------------


def gh_json_lines(path, jq):
    result = subprocess.run(
        ["gh", "api", "--paginate", "--jq", jq, path],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        raise Refusal(f"GitHub API request failed: {result.stderr.strip()}")
    return [json.loads(line) for line in result.stdout.splitlines() if line.strip()]


def history(repository, candidate):
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository or ""):
        raise Refusal("repository must be owner/name")
    if not full_sha(candidate):
        raise Refusal("candidate must be a full lowercase SHA")
    runs = gh_json_lines(
        f"repos/{repository}/actions/workflows/serve-soak.yml/runs"
        f"?head_sha={candidate}&status=completed&per_page=100",
        ".workflow_runs[]",
    )
    for run in runs:
        run_id, attempt = run.get("id"), run.get("run_attempt")
        if not isinstance(run_id, int) or not isinstance(attempt, int):
            raise Refusal("a run carries no numeric id or attempt")
        run["jobs"] = gh_json_lines(
            f"repos/{repository}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100",
            ".jobs[]",
        )
    return {"runs": runs}


def tested_by(run, candidate, repository_id):
    """Whether this run's latest attempt completed a soak job on the candidate."""
    for key in ("id", "run_attempt", "event", "path", "head_sha", "status", "repository", "jobs"):
        if key not in run:
            raise Refusal(f"history run lacks `{key}`")
    if not (
        run["status"] == "completed"
        and run["event"] in CANARY_EVENTS
        and run["path"] == WORKFLOW_PATH
        and run["head_sha"] == candidate
        and (run["repository"] or {}).get("id") == repository_id
    ):
        return False
    return any(
        job.get("name") == SOAK_JOB_NAME
        and job.get("run_id") == run["id"]
        and job.get("run_attempt") == run["run_attempt"]
        and job.get("head_sha") == candidate
        and job.get("status") == "completed"
        and job.get("conclusion") in TESTED_CONCLUSIONS
        # A setup failure can finish the job without ever running the load.
        and any(
            step.get("name") == SOAK_STEP_NAME
            and step.get("status") == "completed"
            and step.get("conclusion") in TESTED_CONCLUSIONS
            for step in job.get("steps", [])
        )
        for job in run["jobs"]
    )


def decide(event, candidate, repository_id, history_doc):
    """Return (run, reason) for one canary check."""
    if not full_sha(candidate):
        raise Refusal("candidate must be a full lowercase SHA")
    if event == "workflow_dispatch":
        return True, "a manual dispatch soaks its exact commit"
    if event != "schedule":
        raise Refusal(f"the soak takes schedule and workflow_dispatch, not {event!r}")
    runs = history_doc.get("runs") if isinstance(history_doc, dict) else None
    if not isinstance(runs, list):
        raise Refusal("history has no run list")
    for run in runs:
        if not isinstance(run, dict):
            raise Refusal("history run is not an object")
        if tested_by(run, candidate, repository_id):
            return False, f"run {run['id']} attempt {run['run_attempt']} already soaked {candidate}"
    return True, f"no completed soak has tested {candidate}"


# ---- evidence ----------------------------------------------------------------


def summary_line(log_text):
    """The soak test's own last summary line, or None when it never printed one."""
    found = None
    for line in log_text.splitlines():
        if line.startswith(EVIDENCE_PREFIX):
            found = line[len(EVIDENCE_PREFIX):]
    if found is None:
        return None
    measurements = json.loads(found)
    if not isinstance(measurements, dict):
        raise Refusal("the soak summary is not an object")
    return measurements


def workflow_path(workflow_ref):
    # owner/repo/.github/workflows/file.yml@ref
    parts = workflow_ref.split("@", 1)[0].split("/", 2)
    return parts[2] if len(parts) == 3 else ""


def record(receipt_path, log_path, output_path):
    outcome = os.environ.get("NORN_SOAK_OUTCOME", "")
    if outcome not in STEP_OUTCOMES:
        raise Refusal(f"unknown soak step outcome {outcome!r}")
    receipt = json.loads(Path(receipt_path).read_text(encoding="utf-8"))
    try:
        log_text = Path(log_path).read_text(encoding="utf-8", errors="replace")
    except FileNotFoundError:
        log_text = ""
    try:
        measurements = summary_line(log_text)
    except (ValueError, Refusal) as error:
        print(f"::warning::Unreadable soak summary: {error}", file=sys.stderr)
        measurements = None
    evidence = {
        "schema_version": 1,
        "suite_contract": SUITE_CONTRACT,
        "identity": receipt,
        "job": os.environ.get("GITHUB_JOB", ""),
        "run_id": os.environ.get("GITHUB_RUN_ID", ""),
        "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT", ""),
        "event": os.environ.get("GITHUB_EVENT_NAME", ""),
        "repository_id": os.environ.get("GITHUB_REPOSITORY_ID", ""),
        "workflow_ref": os.environ.get("GITHUB_WORKFLOW_REF", ""),
        "workflow_path": workflow_path(os.environ.get("GITHUB_WORKFLOW_REF", "")),
        "features": sorted(
            f for f in os.environ.get("LANE_FEATURES", "").split(",") if f
        ),
        "os": platform.system(),
        "arch": platform.machine(),
        "outcome": outcome,
        "measurements": measurements,
    }
    rendered = json.dumps(evidence, indent=2, sort_keys=True) + "\n"
    Path(output_path).write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return 0


def number(measurements, key, failures):
    value = measurements.get(key)
    if type(value) is not int or value < 0:
        failures.append(f"measurement `{key}` is missing or not a nonnegative integer")
        return None
    return value


def at_most(measurements, limits, key, failures, limit_key=None):
    value = number(measurements, key, failures)
    limit = number(limits, limit_key or key, failures)
    if value is not None and limit is not None and value > limit:
        failures.append(f"{key} {value} exceeds its limit {limit}")


def judge(evidence, candidate, run_id, attempt, repository_id):
    """Every reason the evidence fails to qualify the candidate; empty when it does."""
    failures = []
    if not full_sha(candidate):
        return ["candidate must be a full lowercase SHA"]
    if evidence.get("schema_version") != 1 or evidence.get("suite_contract") != SUITE_CONTRACT:
        failures.append(f"suite contract is not {SUITE_CONTRACT} schema 1")
    receipt = evidence.get("identity") or {}
    if receipt.get("identity_matches") is not True:
        failures.append("identity did not match")
    for key in ("candidate_sha", "event_sha", "workflow_sha", "checkout_sha"):
        if receipt.get(key) != candidate:
            failures.append(f"identity {key} is not the candidate {candidate}")
    if evidence.get("job") != SOAK_JOB:
        failures.append(f"job is not `{SOAK_JOB}`")
    if evidence.get("workflow_path") != WORKFLOW_PATH:
        failures.append(f"workflow is not {WORKFLOW_PATH}")
    if run_id is not None and evidence.get("run_id") != run_id:
        failures.append(f"run {evidence.get('run_id')!r} is not run {run_id}")
    if attempt is not None and evidence.get("run_attempt") != attempt:
        failures.append(f"attempt {evidence.get('run_attempt')!r} is not attempt {attempt}")
    if repository_id is not None and evidence.get("repository_id") != repository_id:
        failures.append("repository id does not match")
    if evidence.get("event") not in CANARY_EVENTS:
        failures.append("event is not a schedule or a manual dispatch")
    if not REQUIRED_FEATURES <= set(evidence.get("features") or []):
        failures.append("the soak did not run with counters and induced-failure")
    if evidence.get("outcome") != "success":
        failures.append(f"soak step outcome is {evidence.get('outcome')!r}, not success")

    measurements = evidence.get("measurements")
    if not isinstance(measurements, dict):
        failures.append("the soak recorded no measurements")
        return failures
    limits = measurements.get("limits")
    if not isinstance(limits, dict):
        failures.append("the soak recorded no limits")
        return failures
    for field in ("warm_reads", "warm_calls", "ticks", "peak_descriptors"):
        if number(measurements, field, failures) == 0:
            failures.append(f"no {field} recorded")
    for field in ("null_rss_bytes", "null_hwm_bytes"):
        number(measurements, field, failures)
    configured = number(measurements, "configured_duration_secs", failures)
    load = number(measurements, "load_secs", failures)
    if configured is not None and configured < QUALIFYING_SECS:
        failures.append(f"configured duration {configured}s is shorter than {QUALIFYING_SECS}s")
    if load is not None and load < QUALIFYING_SECS:
        failures.append(f"load duration {load}s is shorter than {QUALIFYING_SECS}s")
    dose = number(measurements, "dose_hits", failures)
    if dose is not None and dose != 1:
        failures.append(f"recovery dose fired {dose} times, not once")
    recoveries = number(measurements, "recoveries", failures)
    dose_floor = number(limits, "recovery_dose", failures)
    if recoveries is not None and dose_floor is not None and recoveries < max(dose_floor, 1):
        failures.append(f"recovery dose shows {recoveries} recoveries, fewer than {max(dose_floor, 1)}")
    if measurements.get("slope_judged") is not True:
        failures.append("memory slope was not judged")
    at_most(measurements, limits, "slope_per_mille", failures)
    at_most(measurements, limits, "peak_rss_above_null_bytes", failures)
    at_most(measurements, limits, "high_water_above_null_bytes", failures)
    at_most(measurements, limits, "descriptor_growth", failures)
    at_most(measurements, limits, "settle_ms", failures)
    initial = number(measurements, "initial_descriptors", failures)
    final = number(measurements, "final_descriptors", failures)
    retention = number(limits, "quiescent_descriptor_retention", failures)
    if None not in (initial, final, retention) and final > initial + retention:
        failures.append(
            f"final_descriptors {final} exceeds {initial} initial plus {retention} retained"
        )
    trend = measurements.get("quarter_mean_bytes")
    if not (isinstance(trend, list) and len(trend) == 4 and all(type(v) is int and v >= 0 for v in trend)):
        failures.append("memory trend quarter_mean_bytes is missing")
    return failures


def verify(evidence_path, candidate, run_id, attempt, repository_id):
    evidence = json.loads(Path(evidence_path).read_text(encoding="utf-8"))
    if not isinstance(evidence, dict):
        raise Refusal("evidence is not an object")
    failures = judge(evidence, candidate, run_id, attempt, repository_id)
    for failure in failures:
        print(f"::error::Soak evidence refused: {failure}", file=sys.stderr)
    if failures:
        return 1
    print(f"Soak evidence qualifies {candidate}.")
    return 0


# ---- command line ------------------------------------------------------------


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("identity")
    command.add_argument("receipt")
    command = commands.add_parser("history")
    command.add_argument("--repository", required=True)
    command.add_argument("--candidate", required=True)
    command = commands.add_parser("decide")
    command.add_argument("--event", required=True)
    command.add_argument("--candidate", required=True)
    command.add_argument("--repository-id", required=True, type=int)
    command.add_argument("--history")
    command = commands.add_parser("record")
    command.add_argument("--identity", required=True)
    command.add_argument("--log", required=True)
    command.add_argument("--output", required=True)
    command = commands.add_parser("verify")
    command.add_argument("evidence")
    command.add_argument("--candidate", required=True)
    command.add_argument("--run-id")
    command.add_argument("--attempt")
    command.add_argument("--repository-id")
    args = parser.parse_args(argv)

    try:
        if args.command == "identity":
            return identity(args.receipt)
        if args.command == "history":
            json.dump(history(args.repository, args.candidate), sys.stdout)
            return 0
        if args.command == "decide":
            history_doc = {"runs": []}
            if args.event == "schedule":
                if not args.history:
                    raise Refusal("a scheduled check needs --history")
                history_doc = json.loads(Path(args.history).read_text(encoding="utf-8"))
            run, reason = decide(args.event, args.candidate, args.repository_id, history_doc)
            print(f"run={'true' if run else 'false'}")
            print(f"Soak canary: {reason}.", file=sys.stderr)
            return 0
        if args.command == "record":
            return record(args.identity, args.log, args.output)
        return verify(args.evidence, args.candidate, args.run_id, args.attempt, args.repository_id)
    except (Refusal, ValueError, OSError) as error:
        print(f"::error::serve-soak {args.command}: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
