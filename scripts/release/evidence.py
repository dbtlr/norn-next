#!/usr/bin/env python3
"""Decide whether a candidate's release evidence qualifies it, and say exactly why not.

    python3 scripts/release/evidence.py stable EVIDENCE --candidate SHA
    python3 scripts/release/evidence.py nightly EVIDENCE --candidate SHA

EVIDENCE is a directory of downloaded evidence, one subdirectory per workflow run:
`regression/` and `soak/` (stable only) and `packages/`. Each holds the run's metadata
as GitHub's API returns it (`run.json`, `jobs.json`, `artifacts.json`) and its
downloaded artifacts, one directory per artifact name. docs/ci.md, "Verify a release
candidate", gives the `gh` commands that fetch them.

A stable candidate needs one successful `regression.yml` attempt that executed all
nine full jobs on the candidate, both complete performance records, a qualifying hour
of `serve-soak.yml` on the same commit and the four final packages. A nightly needs
the four packages alone, under the nightly class, and never qualifies a stable.
Repository identity comes from the run metadata, never from a file inside an
artifact. The product, release origin, repository ID and trust pins of every package
receipt must agree with each other and with this checkout, which must be the
candidate. Trust roots come only from this checkout: no option names another.

The report is JSON on stdout. Exit 0 qualifies, 1 refuses with every reason listed,
and 2 means the command could not judge at all.
"""

import argparse
from datetime import datetime, timezone
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build  # noqa: E402
from build import ContractError  # noqa: E402

ROOT = build.ROOT
FORMAT = 1
KIND = "norn-release-evidence"
SHA = re.compile(r"[0-9a-f]{40}")


def load_script(name, path):
    """A hyphen-named script in .github/scripts, imported so its checks are reused, not copied."""
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SOAK = load_script("serve_soak", ROOT / ".github" / "scripts" / "serve-soak.py")
IDENTITY = load_script("regression_identity", ROOT / ".github" / "scripts" / "regression-identity.py")

# The nine full jobs of regression.yml: job key (the receipt's `job`) and display name.
REGRESSION_JOBS = {
    "build": "full build and test",
    "performance-current": "full nightly performance (current)",
    "performance-serve": "full nightly performance (serve)",
    "induced-failure": "full induced-failure recovery",
    "platform": "full determinism and filesystem (macOS ARM64)",
    "folding-counters": "full counter bars on a folding root (macOS ARM64)",
    "architecture": "full architecture gate",
    "gates": "full counter gates",
    "memory": "full memory invariant",
}
PERFORMANCE_ENGINES = ("current", "serve")
PERFORMANCE_RECORD_VERSION = 1

# Each workflow whose run supplies evidence: its path, the events that may supply it,
# and, per job name, the steps that must have succeeded (None: every step).
REGRESSION = {"kind": "regression", "path": ".github/workflows/regression.yml",
              "events": {"schedule", "workflow_dispatch"},
              "jobs": {name: None for name in REGRESSION_JOBS.values()}}
SOAK_RUN = {"kind": "soak", "path": SOAK.WORKFLOW_PATH, "events": SOAK.CANARY_EVENTS,
            "jobs": {SOAK.SOAK_JOB_NAME: (SOAK.SOAK_STEP_NAME, "Record soak evidence", "Verify soak evidence")},
            "optional_jobs": {"select canary commit"}}
PACKAGE_STEP = "Package and check natively"
# A pull request packages a merge result, which is never an exact candidate.
PACKAGES = {"kind": "packages", "path": ".github/workflows/package.yml", "events": {"workflow_dispatch"},
            "jobs": {f"package {target}": (PACKAGE_STEP,) for target in build.TARGETS}}


class Refusals:
    """Every reason a candidate does not qualify, each with a stable code."""

    def __init__(self):
        self.items = []

    def add(self, code, message):
        self.items.append({"code": code, "message": message})

    def codes(self):
        return [item["code"] for item in self.items]


# ---- the tree the verifier runs from -------------------------------------------------------


def rust_constant(source, name):
    found = re.search(rf"pub const {name}: [^=]+= ([^;]+);", source)
    if found is None:
        raise ContractError(f"norn-trust declares no {name}")
    value = found.group(1).strip()
    return json.loads(value) if value.startswith('"') else int(value.replace("_", ""))


def tree_pins(root):
    """What the tree at `root` compiles in and pins: identity, trust roots and the suite reference."""
    root = Path(root)
    lib = (root / "crates" / "norn-trust" / "src" / "lib.rs").read_text()
    return {
        "product": rust_constant(lib, "PRODUCT"),
        "release_origin": rust_constant(lib, "ORIGIN"),
        "repository_id": rust_constant(lib, "REPOSITORY_ID"),
        "roots": build.trust_roots(root / "scripts" / "release" / "trust"),
        "compiled": build.compiled_fingerprints((root / "crates" / "norn-trust" / "src" / "policy.rs").read_text()),
    }


def suite_reference():
    """The package suite and the reference versioned with it, as this tree defines them."""
    return {"name": build.PACKAGE_SUITE, "version": build.PACKAGE_SUITE_VERSION,
            "reference_version": build.PACKAGE_REFERENCE_VERSION, "cases": list(build.PACKAGE_CASES)}


def this_tree():
    """This checkout: its commit, whether it is clean, its pins and its suite reference."""
    head = subprocess.run(["git", "rev-parse", "--verify", "HEAD"], cwd=ROOT, capture_output=True, text=True)
    status = subprocess.run(["git", "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True)
    return {"commit": head.stdout.strip() if head.returncode == 0 else "",
            "clean": status.returncode == 0 and not status.stdout.strip(),
            **tree_pins(ROOT), "suite": suite_reference()}


def judge_tree(tree, candidate, refusals):
    if tree["commit"] != candidate:
        refusals.add("tree/not-candidate", f"the verifier's checkout is {tree['commit'] or 'unknown'}, not the "
                     f"candidate {candidate}: run it from a clean checkout of the candidate")
    if not tree["clean"]:
        refusals.add("tree/dirty", "the verifier's checkout has changes: its pins are not the candidate's")
    driver = {"product": "norn", "release_origin": build.RELEASE_ORIGIN, "repository_id": build.REPOSITORY_ID}
    for field, value in driver.items():
        if tree[field] != value:
            refusals.add("tree/inconsistent", f"the release driver's {field} {value!r} is not norn-trust's "
                         f"{tree[field]!r}")


# ---- run metadata, from GitHub's API -------------------------------------------------------


def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def expiry(value):
    return datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)


def began_before_attempt(job, run):
    """Whether a job began before its run attempt did: a job that attempt did not run again.

    After "Re-run failed jobs", GitHub lists every job under the new attempt, and a job
    that was not rerun keeps its first start. A start that is absent or unreadable
    counts as before: the job cannot be placed in the attempt.
    """
    try:
        return expiry(job["started_at"]) < expiry(run["run_started_at"])
    except (KeyError, TypeError, ValueError):
        return True


def positive_id(value):
    return type(value) is int and value > 0


def matches_identity(record, **expected):
    """A JSON boolean or float cannot stand for an integer ID, even when it compares equal."""
    return isinstance(record, dict) and all(type(record.get(key)) is type(value) and record[key] == value
                                            for key, value in expected.items())


def judge_run(directory, workflow, candidate, tree, now, refusals):
    """The run's trusted metadata, or None when it is missing; adds every refusal it finds.

    The package index holds only unambiguous artifacts of this attempt.
    """
    kind = workflow["kind"]
    try:
        run = read_json(directory / "run.json")
        jobs = read_json(directory / "jobs.json")
        artifacts = read_json(directory / "artifacts.json")
    except FileNotFoundError as missing:
        refusals.add(f"{kind}/missing", f"no {kind} run metadata: {Path(missing.filename).name} is absent")
        return None
    run_id, attempt = run.get("id"), run.get("run_attempt")
    if not positive_id(run_id) or not positive_id(attempt):
        refusals.add(f"{kind}/missing", f"the {kind} run metadata carries no numeric id and attempt")
        return None
    for field in ("repository", "head_repository"):
        found = (run.get(field) or {}).get("id")
        if not matches_identity(run.get(field), id=tree["repository_id"]):
            refusals.add(f"{kind}/repository", f"the {kind} run's {field} is {found}, not the rewrite's "
                         f"{tree['repository_id']}")
    if run.get("path") != workflow["path"]:
        refusals.add(f"{kind}/workflow", f"run {run_id} is {run.get('path')!r}, not {workflow['path']}")
    if run.get("event") not in workflow["events"]:
        refusals.add(f"{kind}/event", f"run {run_id} was started by {run.get('event')!r}, "
                     f"not {' or '.join(sorted(workflow['events']))}")
    if run.get("head_sha") != candidate:
        refusals.add(f"{kind}/stale-sha", f"run {run_id} tested {run.get('head_sha')}, not the candidate {candidate}")
    if (run.get("status"), run.get("conclusion")) != ("completed", "success"):
        refusals.add(f"{kind}/unsuccessful", f"run {run_id} attempt {attempt} is {run.get('status')} "
                     f"{run.get('conclusion')}, not completed success")

    listed = jobs.get("jobs") if isinstance(jobs, dict) else None
    if not isinstance(listed, list) or jobs.get("total_count") != len(listed):
        refusals.add(f"{kind}/jobs-incomplete", f"the {kind} job list is not one complete page")
        listed = listed if isinstance(listed, list) else []
    by_name = {}
    for job in listed:
        by_name.setdefault(job.get("name"), []).append(job)
    known = set(workflow["jobs"]) | workflow.get("optional_jobs", set())
    for name in sorted(set(by_name) - known, key=str):
        refusals.add(f"{kind}/unknown-job", f"run {run_id} holds a job this verifier does not know: {name!r}")
    for name, steps in workflow["jobs"].items():
        found = by_name.get(name, [])
        if len(found) != 1:
            refusals.add(f"{kind}/missing-job", f"run {run_id} attempt {attempt} holds {len(found)} `{name}` jobs, "
                         "not one")
            continue
        job = found[0]
        if not matches_identity(job, run_attempt=attempt, run_id=run_id):
            refusals.add(f"{kind}/mixed-attempts", f"`{name}` is from run {job.get('run_id')} attempt "
                         f"{job.get('run_attempt')}, not run {run_id} attempt {attempt}")
        if began_before_attempt(job, run):
            refusals.add(f"{kind}/mixed-attempts", f"`{name}` started {job.get('started_at')}, before attempt "
                         f"{attempt} of run {run_id} began at {run.get('run_started_at')}: retrying only failed "
                         "jobs mixes attempts")
        if job.get("head_sha") != candidate:
            refusals.add(f"{kind}/stale-sha", f"`{name}` tested {job.get('head_sha')}, not the candidate")
        if (job.get("status"), job.get("conclusion")) != ("completed", "success"):
            refusals.add(f"{kind}/failed-job", f"`{name}` is {job.get('status')} {job.get('conclusion')}")
        ran = {step.get("name"): step.get("conclusion") for step in job.get("steps") or []}
        required = list(ran) if steps is None else steps
        if not ran:
            refusals.add(f"{kind}/skipped-step", f"`{name}` reports no steps")
        for step in required:
            if kind == "packages" and ran.get(step) == "failure":
                refusals.add("packages/failed-step", f"`{name}` step `{step}` failed")
            elif ran.get(step) != "success":
                refusals.add(f"{kind}/skipped-step", f"`{name}` step `{step}` is {ran.get(step) or 'absent'}, "
                             "not success: its obligation was not executed")

    listed_artifacts = artifacts.get("artifacts") if isinstance(artifacts, dict) else None
    if not isinstance(listed_artifacts, list) or artifacts.get("total_count") != len(listed_artifacts):
        refusals.add(f"{kind}/artifacts-incomplete", f"the {kind} artifact list is not one complete page")
        listed_artifacts = listed_artifacts if isinstance(listed_artifacts, list) else []
    if kind == "packages":
        held = package_artifacts(listed_artifacts, run_id, attempt, candidate, tree["repository_id"], refusals)
    else:
        held = {}
        for artifact in listed_artifacts:
            if (artifact.get("workflow_run") or {}).get("id") != run_id:
                refusals.add(f"{kind}/artifact-run", f"artifact {artifact.get('name')!r} belongs to another run")
                continue
            held[artifact.get("name")] = artifact
    return {"repository_id": (run.get("repository") or {}).get("id"), "run_id": run_id,
            "attempt": attempt, "artifacts": held, "kind": kind, "now": now}


def listed_artifact(run, name, refusals):
    """The metadata for one required artifact, refusing an unlisted or expired one."""
    kind = run["kind"]
    listed = run["artifacts"].get(name)
    if listed is None:
        refusals.add(f"{kind}/missing-artifact", f"run {run['run_id']} holds no artifact {name}")
        return None
    expires = listed.get("expires_at")
    if listed.get("expired") is not False or not expires or expiry(expires) <= run["now"]:
        refusals.add(f"{kind}/expired", f"artifact {name} expired at {expires}: a new qualifying run is needed")
    return listed


def artifact(run, name, directory, refusals):
    """The downloaded directory of one required artifact."""
    if listed_artifact(run, name, refusals) is None:
        return None
    kind = run["kind"]
    path = directory / name
    if not path.is_dir():
        refusals.add(f"{kind}/missing-artifact", f"artifact {name} was not downloaded to {kind}/{name}")
        return None
    return path


def earliest(run, names):
    dates = [run["artifacts"][name].get("expires_at") for name in names if name in run["artifacts"]]
    dates = [date for date in dates if date]
    return min(dates) if dates else None


# ---- full regression -----------------------------------------------------------------------


def judge_regression(directory, candidate, tree, now, refusals):
    run = judge_run(directory, REGRESSION, candidate, tree, now, refusals)
    if run is None:
        return None
    attempt = run["attempt"]
    names = []
    for job in REGRESSION_JOBS:
        name = f"regression-{job}-{attempt}"
        names.append(name)
        if name not in run["artifacts"]:
            earlier = sorted(other for other in run["artifacts"] if re.fullmatch(rf"regression-{re.escape(job)}-\d+", other))
            if earlier:
                refusals.add("regression/mixed-attempts", f"job {job} executed in {', '.join(earlier)}, not attempt "
                             f"{attempt}: a green rollup after retrying only failed jobs mixes attempts")
                continue
        path = artifact(run, name, directory, refusals)
        if path is None:
            continue
        try:
            receipt = read_json(path / "regression-identity.json")
        except (FileNotFoundError, ValueError):
            refusals.add("regression/missing-receipt", f"{name} holds no readable regression-identity.json")
            continue
        judge_receipt(receipt, job, run, candidate, refusals)
    records = {}
    for engine in PERFORMANCE_ENGINES:
        name = f"nightly-performance-{engine}-{attempt}"
        names.append(name)
        path = artifact(run, name, directory, refusals)
        records[engine] = judge_performance(path, engine, candidate, refusals) if path else None
    return {"run_id": run["run_id"], "attempt": attempt, "binds": "source", "expires_at": earliest(run, names),
            "performance": records}


def judge_receipt(receipt, job, run, candidate, refusals):
    if receipt.get("schema_version") != IDENTITY.SCHEMA_VERSION or receipt.get("suite_contract") != IDENTITY.SUITE_CONTRACT:
        refusals.add("regression/contract", f"job {job}'s receipt is not {IDENTITY.SUITE_CONTRACT} schema "
                     f"{IDENTITY.SCHEMA_VERSION}")
    if receipt.get("job") != job:
        refusals.add("regression/missing-receipt", f"the receipt for job {job} names job {receipt.get('job')!r}")
    if receipt.get("run_id") != str(run["run_id"]) or receipt.get("run_attempt") != str(run["attempt"]):
        refusals.add("regression/mixed-attempts", f"job {job}'s receipt is from run {receipt.get('run_id')} attempt "
                     f"{receipt.get('run_attempt')}, not run {run['run_id']} attempt {run['attempt']}")
    if receipt.get("identity_matches") is not True:
        refusals.add("regression/identity", f"job {job}'s checkout identity did not match")
    for field in ("candidate_sha", "event_sha", "workflow_sha", "checkout_sha"):
        if receipt.get(field) != candidate:
            refusals.add("regression/stale-sha", f"job {job}'s {field} is {receipt.get(field)!r}, not the candidate")


def judge_performance(path, engine, candidate, refusals):
    """One engine's complete record from its packaged evidence, or None with the refusal."""
    def missing(why):
        refusals.add("regression/performance-missing", f"the {engine} performance record is incomplete: {why}")
        return None
    try:
        with tarfile.open(path / "evidence.tar.gz", "r:gz") as tar:
            members = {member.name: member for member in tar.getmembers() if member.isfile()}
            if f"{engine}/record.json" not in members or "summary.md" not in members:
                return missing(f"evidence.tar.gz lacks {engine}/record.json or summary.md")
            record = json.loads(tar.extractfile(members[f"{engine}/record.json"]).read())
    except (OSError, tarfile.TarError, ValueError) as error:
        return missing(f"evidence.tar.gz is unreadable: {error}")
    if record.get("record_version") != PERFORMANCE_RECORD_VERSION:
        refusals.add("regression/performance-format", f"the {engine} record is version "
                     f"{record.get('record_version')!r}; this verifier reads version {PERFORMANCE_RECORD_VERSION}")
        return None
    if record.get("engine") != engine:
        return missing(f"the record is for engine {record.get('engine')!r}")
    if record.get("completed") is not True or record.get("failure"):
        return missing(f"the record did not complete: {record.get('failure') or 'no completion'}")
    if record.get("commit") != candidate:
        refusals.add("regression/stale-sha", f"the {engine} record measured {record.get('commit')!r}, "
                     "not the candidate")
    # A row counts every document, the fixture's own beside the background size, so
    # each size is matched by its frozen fixture and one distinct document count.
    rows = record.get("rows") or []
    sizes = sorted(record.get("sizes") or [])
    counts = sorted({row.get("documents") for row in rows if type(row.get("documents")) is int})
    fixtures = record.get("fixtures") or {}
    if not rows or not sizes:
        return missing("it holds no results")
    if len(counts) != len(sizes) or any(count < size for count, size in zip(counts, sizes)) \
            or any(str(size) not in fixtures for size in sizes):
        return missing(f"it holds results at {len(counts)} document counts for {len(sizes)} recorded sizes "
                       f"({', '.join(map(str, sizes))})")
    return {"engine": engine, "build_sha256": record.get("build_sha256"), "sizes": record["sizes"],
            "rows": len(rows)}


# ---- the serving soak ----------------------------------------------------------------------


def judge_soak(directory, candidate, tree, now, refusals):
    run = judge_run(directory, SOAK_RUN, candidate, tree, now, refusals)
    if run is None:
        return None
    name = f"serve-soak-{run['attempt']}"
    path = artifact(run, name, directory, refusals)
    if path is None:
        return None
    try:
        evidence = read_json(path / "evidence.json")
    except (FileNotFoundError, ValueError):
        refusals.add("soak/missing-artifact", f"{name} holds no readable evidence.json")
        return None
    # serve-soak.py's own verification, under the trusted run's id, attempt and repository.
    for failure in SOAK.judge(evidence, candidate, str(run["run_id"]), str(run["attempt"]),
                              str(tree["repository_id"])):
        refusals.add("soak/refused", f"soak evidence refused: {failure}")
    measured = evidence.get("measurements") or {}
    return {"run_id": run["run_id"], "attempt": run["attempt"], "binds": "source",
            "expires_at": earliest(run, [name]), "load_secs": measured.get("load_secs")}


# ---- the four packages ---------------------------------------------------------------------


def package_facts(record):
    """Every package receipt field the verifier reads, in one place, so a rename costs one edit."""
    build_receipt = record["build_receipt"]
    facts = {
        "product": record["product"],
        "release_origin": record["release_origin"],
        "repository_id": record["repository_id"],
        "target": record["target"],
        "version": record["version"],
        "commit": record["commit"],
        "archive": record["archive"],
        "executable_sha256": record["executable"]["sha256"],
        "build_expected": build_receipt["expected"],
        "build_sha256": build_receipt["binary"]["sha256"],
        "features": build_receipt["features"],
        "suite": record.get("suite"),
    }
    if record["kind"] == build.PACKAGE_FAILURE_KIND:
        return facts
    replacement = record["claims"]["fixture_replacement"]
    return {
        **facts,
        "roots": record["trust"]["roots"],
        "qualification": record["qualification"],
        "native": (record["native"]["system"], record["native"]["cpu"]),
        "production": record["claims"]["production"],
        "installed_sha256": replacement["installed_sha256"],
        "disposable_roots": replacement["disposable_roots"],
    }


def precedence(version):
    """A SemVer precedence key: a prerelease sorts below its release."""
    core, _, pre = version.partition("-")
    numbers = tuple(int(part) for part in core.split("."))
    if not pre:
        return numbers, (1,)
    return numbers, (0, *((0, int(part), "") if part.isdigit() else (1, 0, part) for part in pre.split(".")))


def judge_cases(target, suite, required, refusals):
    cases = suite.get("cases")
    if not isinstance(cases, list):
        cases = []
    if suite.get("filter") is not None and (suite.get("matched") == 0 or not cases):
        refusals.add("suite/zero-match", f"{target}: the filter {suite.get('filter')!r} matched zero cases")
    elif not cases:
        refusals.add("suite/zero-match", f"{target}: the suite ran zero cases")
    elif not matches_identity(suite, matched=len(required)):
        refusals.add("suite/invalid", f"{target}: the check did not match all {len(required)} cases")

    seen = set()
    failed = []
    for case in cases:
        if not isinstance(case, dict) or case.get("name") not in required:
            refusals.add("suite/invalid", f"{target}: unrecognized case {case!r}")
            continue
        name, outcome = case["name"], case.get("outcome")
        if name in seen:
            refusals.add("suite/invalid", f"{target}: repeated case {name}")
        seen.add(name)
        if outcome == "unrun":
            refusals.add("suite/unrun-case", f"{target}: the check stopped before {name}")
        elif outcome == "skipped":
            refusals.add("suite/skipped-case", f"{target}: required case {name} was skipped")
        elif outcome == "failed":
            failed.append(name)
        elif outcome != "passed":
            refusals.add("suite/invalid", f"{target}: invalid outcome {outcome!r} for {name}")
    for case in required:
        if case not in seen:
            refusals.add("suite/missing-case", f"{target}: required case {case} did not run")
    return sorted(failed)


def judge_suite(facts, tree, refusals):
    """The suite run on the installed archive against its versioned reference.

    Skew, identity and refusals are separate findings: a binary ahead of the
    reference is skew, never a regression and never positive evidence; a binary that
    is not the candidate is an identity failure whether or not it is skewed; and a
    missing suite, case or match is a refusal of its own.
    """
    target = facts["target"]
    suite = facts["suite"]
    reference = tree["suite"]
    if not isinstance(suite, dict):
        refusals.add("suite/missing", f"{target}: the package receipt holds no {reference['name']} suite result")
        return {"skew": None}
    if suite.get("name") != reference["name"]:
        refusals.add("suite/missing", f"{target}: the suite run is {suite.get('name')!r}, not {reference['name']}")
        return {"skew": None}
    recorded = suite.get("reference")
    if not isinstance(recorded, dict):
        recorded = {}
    if not matches_identity(suite, version=reference["version"]) or not matches_identity(
            recorded, suite_version=reference["version"]):
        refusals.add("suite/moved", f"{target}: the suite ran at version {suite.get('version')!r} against a reference "
                     f"for suite version {recorded.get('suite_version')!r}; this tree's suite "
                     f"is version {reference['version']}: a reference moves with its suite")
    reference_version = recorded.get("norn_version")
    if reference_version != reference["reference_version"]:
        refusals.add("suite/moved", f"{target}: the suite ran against reference {reference_version!r}, this tree pins "
                     f"{reference['reference_version']}")
    failed = judge_cases(target, suite, reference["cases"], refusals)

    installed = suite.get("installed")
    if not isinstance(installed, dict):
        installed = {}
    if installed.get("identity_error"):
        refusals.add("suite/identity", f"{target}: {installed['identity_error']}")
    digest = installed.get("sha256")
    if not digest:
        refusals.add("suite/identity", f"{target}: the installed executable digest was not observed")
    elif digest != facts["executable_sha256"] or digest != facts.get("installed_sha256", digest):
        refusals.add("suite/identity", f"{target}: the installed binary {digest} is not the "
                     f"candidate's executable {facts['executable_sha256']}")
    expected_identity = f"{facts['version']}+{facts['commit'][:8]}"
    if not installed.get("identity"):
        refusals.add("suite/identity", f"{target}: the installed build identity was not observed")
    elif installed["identity"] != expected_identity:
        refusals.add("suite/identity", f"{target}: the installed binary reports {installed['identity']!r}, "
                     f"not {expected_identity}")

    version = installed.get("version")
    if version is None:
        refusals.add("suite/identity", f"{target}: the installed version was not observed, cannot judge skew")
        return {"skew": None}
    if build.release_class(version) is None or build.release_class(reference_version) is None:
        refusals.add("suite/identity", f"{target}: invalid installed version {version!r} or reference "
                     f"{reference_version!r}, cannot judge skew")
        return {"skew": None}
    if version != facts["version"]:
        refusals.add("suite/identity", f"{target}: installed version {version!r} differs from {facts['version']!r}")
    ahead = precedence(version) > precedence(reference_version)
    skew = None
    if ahead:
        skew = {"target": target, "installed_version": version, "reference_version": reference_version}
        refusals.add("suite/skew", f"{target}: version skew: the installed binary {version} is ahead "
                     f"of the suite's reference {reference_version}; refresh the reference with the suite and rerun. "
                     "Skew is not a product regression and is never release evidence"
                     + (f". Cases failed under skew: {', '.join(failed)}" if failed else ""))
    elif failed:
        refusals.add("suite/regression", f"{target}: cases failed: {', '.join(failed)}")
    return {"skew": skew, "failed_under_skew": failed if ahead else []}


def package_names(attempt):
    return {target: f"package-{target}-{attempt}" for target in build.TARGETS}


def package_artifacts(listed, run_id, attempt, candidate, repository_id, refusals):
    """Select by exact attempt name before indexing. GitHub lists all attempts together."""
    # A retry can start between reading the run and listing its artifacts.
    for item in listed:
        name = item.get("name")
        if not isinstance(name, str) or not name.startswith("package-"):
            continue
        target, _, suffix = name.removeprefix("package-").rpartition("-")
        if target in build.TARGETS and re.fullmatch(r"[1-9][0-9]*", suffix) and int(suffix) > attempt:
            refusals.add("packages/mixed-attempts", f"{name} supersedes run {run_id} attempt {attempt}. "
                         "Fetch the latest complete attempt again")
            break
    held = {}
    for name in package_names(attempt).values():
        matches = [item for item in listed if item.get("name") == name]
        if not matches:
            continue  # artifact() reports the missing target
        artifact_id = matches[0].get("id")
        if len(matches) != 1 or not positive_id(artifact_id) or sum(
                item.get("id") == artifact_id for item in listed) != 1:
            refusals.add("packages/ambiguous-artifact", f"run {run_id} needs one {name} with a unique artifact ID")
            continue
        if not matches_identity(matches[0].get("workflow_run"), id=run_id, head_sha=candidate,
                                repository_id=repository_id, head_repository_id=repository_id):
            refusals.add("packages/artifact-run", f"{name} does not belong to run {run_id} of repository "
                         f"{repository_id} at {candidate}")
            continue
        held[name] = matches[0]
    return held


def judge_package(directory, target, name, run, candidate, release_class, tree, refusals):
    path = artifact(run, name, directory, refusals)
    if path is None:
        refusals.add("packages/missing-target", f"no package for {target}")
        return None
    try:
        receipt = (path / "package-receipt.json").read_bytes()
        record = json.loads(receipt)
    except (FileNotFoundError, ValueError):
        refusals.add("packages/missing-target", f"{name} holds no readable package-receipt.json")
        return None
    if not isinstance(record, dict):
        refusals.add("packages/format", f"{target}: the package receipt is not an object")
        return None
    diagnostic = record.get("kind") == build.PACKAGE_FAILURE_KIND
    if not matches_identity(record, format=build.PACKAGE_FORMAT) or (
            record.get("kind") != build.PACKAGE_KIND and not diagnostic):
        refusals.add("packages/format", f"{target}: package receipt format {record.get('format')!r} "
                     f"{record.get('kind')!r} is not one this verifier reads")
        return None
    try:
        facts = package_facts(record)
    except (KeyError, TypeError) as error:
        refusals.add("packages/format", f"{target}: the package receipt lacks {error}")
        return None
    if diagnostic:
        refusals.add("packages/check-failed", f"{target}: the native package check failed")
    before_binding = len(refusals.items)
    if not matches_identity(record.get("workflow_run"), id=run["run_id"], run_attempt=run["attempt"],
                            repository_id=tree["repository_id"], head_sha=candidate):
        refusals.add("packages/mixed-attempts", f"{target}: the package receipt does not identify repository "
                     f"{tree['repository_id']} run {run['run_id']} attempt {run['attempt']} at {candidate}. "
                     "Rerun all package jobs at the candidate")
    try:
        uploaded = read_json(path / "receipt.json")
    except (OSError, ValueError):
        uploaded = None
    if uploaded != record["build_receipt"]:
        refusals.add("packages/build-receipt", f"{target}: receipt.json is missing or differs from the build "
                     "receipt in package-receipt.json")
    if facts["target"] != target:
        refusals.add("packages/missing-target", f"{name} holds the package for {facts['target']}, not {target}")
    if facts["commit"] != candidate or facts["build_expected"].get("commit") != candidate:
        refusals.add("packages/stale-sha", f"{target}: the package is of {facts['commit']}, not the candidate")
    kind = build.release_class(facts["version"])
    if kind is None or facts["version"].partition("-")[0] == "0.0.0":
        refusals.add("packages/class", f"{target}: unsupported release version {facts['version']!r}")
    elif kind != release_class:
        refusals.add("packages/class", f"{target}: version {facts['version']} is a {kind} "
                     f"release, not {release_class}")
    if (facts["build_expected"].get("version"), facts["build_expected"].get("target")) != (facts["version"], target) \
            or facts["build_sha256"] != facts["executable_sha256"]:
        refusals.add("packages/build-receipt", f"{target}: the build receipt is not this package's build")
    if diagnostic:
        if not matches_identity(record, **{key: tree[key] for key in ("product", "release_origin", "repository_id")}):
            refusals.add("packages/pins", f"{target}: the diagnostic names another product or repository")
        # Never attribute a different target's or attempt's observation to this check.
        if len(refusals.items) != before_binding:
            return None
    elif facts["native"] != build.TARGETS[target]:
        refusals.add("packages/native", f"{target}: the check ran on {facts['native'][0]} {facts['native'][1]}, "
                     "not the target's own CPU and OS")
    try:
        build.check_recorded_features(facts["features"])
    except ContractError as error:
        refusals.add("packages/features", f"{target}: {error}")
    if not diagnostic:
        production = facts["production"]
        if production.get("installed_copy_unchanged") is not True or \
                (production.get("fixture_manifest") or {}).get("code") != "install/untrusted":
            refusals.add("packages/production-claim", f"{target}: the packaged verifier's refusal of a fixture-signed "
                         "release is not recorded")

    archive_path = path / build.archive_name(target)
    try:
        # build.py check's own first step: the file is the one its receipt names.
        build.receipt_names(record, archive_path, allow_failure=True)
        entries = build.read_archive(archive_path)
        recorded = {entry["name"]: entry["sha256"] for entry in facts["archive"]["entries"]}
        actual = {entry: None if data is None else build.hashlib.sha256(data).hexdigest()
                  for entry, (data, _) in entries.items()}
        if actual != recorded or actual["norn"] != facts["executable_sha256"] \
                or archive_path.stat().st_size != facts["archive"]["bytes"]:
            raise ContractError("its entries are not the ones its package receipt records")
    except FileNotFoundError:
        refusals.add("packages/missing-target", f"{name} holds no {build.archive_name(target)}")
    except (ContractError, OSError, tarfile.TarError) as error:
        refusals.add("packages/replaced-archive", f"{target}: the archive is not the receipt's bytes: {error}")
    suite = judge_suite(facts, tree, refusals)
    if diagnostic:
        return {"suite": suite, "archive": None}
    return {"facts": facts, "suite": suite, "archive": {
        "artifact_name": name, "artifact_id": run["artifacts"][name]["id"],
        "receipt_sha256": build.hashlib.sha256(receipt).hexdigest(),
        "native": record["native"], "version": facts["version"],
        "archive": facts["archive"]["name"], "sha256": facts["archive"]["sha256"],
        "executable_sha256": facts["executable_sha256"], "binds": "archive-digest",
    }}


def judge_packages(directory, candidate, release_class, tree, now, refusals):
    run = judge_run(directory, PACKAGES, candidate, tree, now, refusals)
    if run is None:
        refusals.add("packages/missing-target", "no package run: every target's package is missing")
        return None, []
    names = package_names(run["attempt"])
    judged = {target: judge_package(directory, target, name, run, candidate, release_class, tree, refusals)
              for target, name in names.items()}
    present = {target: item for target, item in judged.items() if item and item["archive"] is not None}
    pins = ("product", "release_origin", "repository_id")
    for field in pins:
        values = {target: item["facts"][field] for target, item in present.items()}
        if len(set(map(json.dumps, values.values()))) > 1:
            refusals.add("packages/disagree", f"the packages disagree on {field}: {values}")
        for target, value in values.items():
            if value != tree[field]:
                refusals.add("packages/pins", f"{target}: {field} {value!r} is not the tree's {tree[field]!r}")
    versions = {item["facts"]["version"] for item in present.values() if isinstance(item["facts"]["version"], str)}
    if len(versions) > 1:
        refusals.add("packages/disagree", f"the packages disagree on the version: {sorted(versions)}")
    tree_roots = sorted(json.dumps(root, sort_keys=True) for root in tree["roots"])
    for target, item in present.items():
        if sorted(json.dumps(root, sort_keys=True) for root in item["facts"]["roots"]) != tree_roots:
            refusals.add("packages/pins", f"{target}: the recorded trust pins are not this tree's")
    # Qualification, recomputed from this tree's pins with every package check's own
    # disposable identities: a missing, shared, unapproved or fixture root refuses.
    disposable = sorted({fp for item in present.values() for fp in item["facts"]["disposable_roots"]})
    verdict = build.qualification(tree["roots"], tree["compiled"], disposable)
    for reason in verdict["refusals"]:
        refusals.add("trust/" + reason.split(":", 1)[0].replace(" ", "-"), reason)
    if verdict["qualified"]:
        for target, item in present.items():
            if item["facts"]["qualification"].get("qualified") is not True:
                refusals.add("trust/receipt", f"{target}: the package receipt recorded no qualification")
    archives = {target: item["archive"] for target, item in present.items()}
    skew = [item["suite"]["skew"] for item in judged.values() if item and item["suite"]["skew"]]
    return {"repository_id": run["repository_id"], "run_id": run["run_id"], "attempt": run["attempt"],
            "expires_at": earliest(run, names.values()), "archives": archives}, skew


# ---- the decision --------------------------------------------------------------------------


def verify(release_class, evidence, candidate, tree, now):
    """The report for one candidate: qualified, or every reason it is not."""
    evidence = Path(evidence)
    refusals = Refusals()
    if not SHA.fullmatch(candidate or ""):
        raise ContractError("the candidate must be a full lowercase commit SHA")
    judge_tree(tree, candidate, refusals)
    source = {}
    if release_class == "stable":
        source["regression"] = judge_regression(evidence / "regression", candidate, tree, now, refusals)
        source["soak"] = judge_soak(evidence / "soak", candidate, tree, now, refusals)
    packages, skew = judge_packages(evidence / "packages", candidate, release_class, tree, now, refusals)
    return {
        "format": FORMAT,
        "kind": KIND,
        "class": release_class,
        "candidate": candidate,
        "qualified": not refusals.items,
        "refusals": refusals.items,
        # Source evidence tests the commit; archive evidence binds the exact bytes.
        "source_evidence": source,
        "archive_evidence": packages,
        "skew": skew,
        "checked_at": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
    }


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    for name, text in (("stable", "regression, soak and the four packages"), ("nightly", "the four packages")):
        command = commands.add_parser(name, help=f"verify a {name} candidate: {text}")
        command.add_argument("evidence", help="directory of downloaded evidence (docs/ci.md)")
        command.add_argument("--candidate", required=True, help="the full source commit SHA")
    args = parser.parse_args(argv)
    try:
        report = verify(args.command, args.evidence, args.candidate, this_tree(), datetime.now(timezone.utc))
    except (ContractError, OSError, ValueError) as error:
        print(json.dumps({"format": FORMAT, "kind": KIND, "class": args.command, "error": str(error)}))
        print(f"release evidence: {error}", file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2))
    for refusal in report["refusals"]:
        print(f"refused [{refusal['code']}]: {refusal['message']}", file=sys.stderr)
    return 0 if report["qualified"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
