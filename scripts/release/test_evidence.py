"""Release evidence verification: complete candidates qualify; partial, stale or skewed ones are refused."""

import contextlib
from datetime import datetime, timezone
import io
import json
from pathlib import Path
import re
import shutil
import tarfile
import tempfile
import unittest

import build
import evidence

ROOT = Path(__file__).resolve().parents[2]
COMMIT = "c" * 40
OTHER = "d" * 40
NOW = datetime(2026, 12, 19, 12, 0, tzinfo=timezone.utc)
LIVE_UNTIL = "2027-03-01T00:00:00Z"
RUN_STARTED = "2026-12-18T01:12:20Z"
JOB_STARTED = "2026-12-18T01:12:40Z"
EARLIER_ATTEMPT = "2026-12-18T00:41:05Z"
REPOSITORY_ID = 1314137500
LEGACY_REPOSITORY_ID = 1242282804

SOAK_MEASUREMENTS = {
    "configured_duration_secs": 3600, "load_secs": 3601, "ticks": 3580, "warm_reads": 716, "warm_calls": 2145,
    "recoveries": 1, "dose_hits": 1, "null_rss_bytes": 6_737_920, "null_hwm_bytes": 7_000_000,
    "peak_rss_above_null_bytes": 29_515_776, "high_water_above_null_bytes": 18_165_760,
    "quarter_mean_bytes": [15_000_000, 19_548_282, 20_100_000, 21_008_733], "slope_per_mille": 1075,
    "slope_judged": True, "initial_descriptors": 40, "peak_descriptors": 46, "final_descriptors": 41,
    "descriptor_growth": 1, "settle_ms": 410,
    "limits": {"peak_rss_above_null_bytes": 37_748_736, "high_water_above_null_bytes": 37_748_736,
               "slope_per_mille": 1150, "slope_min_secs": 1800, "descriptor_growth": 4,
               "quiescent_descriptor_retention": 4, "settle_ms": 5000, "recovery_dose": 1},
}


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value))


def edit(path, change):
    value = json.loads(path.read_text())
    change(value)
    path.write_text(json.dumps(value))


def without_roots(tree):
    """The same candidate with empty bootstrap and compiled pin lists."""
    return dict(tree, roots=[], compiled={"stable": [], "nightly": [], "revoked": []})


def provisioned_tree(directory, candidate=COMMIT):
    """A tree whose production roots are disposable identities generated for this test run.

    Nothing here reaches a packaged executable or the repository: the keys live in the
    test's temporary directory and are passed to the verifier's library entry as data.
    """
    root = Path(directory)
    trust = root / "scripts" / "release" / "trust"
    source = root / "crates" / "norn-trust" / "src"
    trust.mkdir(parents=True)
    source.mkdir(parents=True)
    shutil.copy(ROOT / "crates" / "norn-trust" / "src" / "lib.rs", source / "lib.rs")
    pins = {}
    for label in ("stable", "nightly"):
        key = root / f"owner-{label}"
        build.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", f"release-owner-{label}", "-f", str(key)])
        line = key.with_suffix(".pub").read_text().strip()
        (trust / f"{label}.allowed_signers").write_text(f'norn-{label} namespaces="norn-release-manifest" {line}\n')
        pins[label] = build.fingerprint(line.split()[1])
    (trust / "revoked_keys").write_text("")
    (source / "policy.rs").write_text(
        f'pub const STABLE_ROOTS: &[Pin<\'static>] = &[Pin {{ fingerprint: "{pins["stable"]}" }}];\n'
        f'pub const NIGHTLY_ROOTS: &[Pin<\'static>] = &[Pin {{ fingerprint: "{pins["nightly"]}" }}];\n'
        "pub const REVOKED: &[Pin<'static>] = &[];\n")
    return {**evidence.tree_pins(root), "suite": evidence.suite_reference(), "commit": candidate, "clean": True}


def job(name, run_id, attempt, candidate, steps=("Set up job", "Record candidate identity", "Run checks")):
    return {"name": name, "run_id": run_id, "run_attempt": attempt, "head_sha": candidate, "status": "completed",
            "started_at": JOB_STARTED,
            "conclusion": "success", "steps": [{"name": step, "conclusion": "success"} for step in steps]}


def run_metadata(directory, path, run_id, attempt, candidate, jobs, artifacts, event="workflow_dispatch"):
    write_json(directory / "run.json", {
        "id": run_id, "run_attempt": attempt, "run_started_at": RUN_STARTED, "path": path, "event": event,
        "head_sha": candidate,
        "status": "completed", "conclusion": "success",
        "repository": {"id": REPOSITORY_ID}, "head_repository": {"id": REPOSITORY_ID}})
    write_json(directory / "jobs.json", {"total_count": len(jobs), "jobs": jobs})
    write_json(directory / "artifacts.json", {"total_count": len(artifacts), "artifacts": [
        {"id": attempt * 100 + index, "name": name, "expired": False, "expires_at": LIVE_UNTIL,
         "workflow_run": {"id": run_id, "repository_id": REPOSITORY_ID,
                          "head_repository_id": REPOSITORY_ID, "head_sha": candidate}}
        for index, name in enumerate(artifacts)]})


def performance_tar(path, engine, record=None, members=None):
    record = record if record is not None else {
        "record_version": 1, "engine": engine, "completed": True, "commit": COMMIT, "build_sha256": "b" * 64,
        "sizes": [2000, 10000], "fixtures": {"2000": "1" * 64, "10000": "2" * 64},
        # A row counts the fixture's own documents beside the background size, as recorded.
        "rows": [{"documents": count, "metric": "ready", "value": 1.0, "unit": "ms", "status": "measured",
                  "note": ""} for count in (2014, 10014)]}
    members = members if members is not None else {f"{engine}/record.json": json.dumps(record).encode(),
                                                   "summary.md": b"## Nightly performance\n"}
    path.mkdir(parents=True, exist_ok=True)
    with tarfile.open(path / "evidence.tar.gz", "w:gz") as tar:
        for name, data in members.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            tar.addfile(info, io.BytesIO(data))


class Candidate:
    """A complete evidence directory for one candidate, written for one tree's pins."""

    def __init__(self, directory, tree, version="0.49.0", candidate=COMMIT, stable=True):
        self.root = Path(directory)
        self.tree = tree
        self.version = version
        self.candidate = candidate
        if stable:
            self.write_regression()
            self.write_soak()
        self.write_packages()

    def write_regression(self, attempt=1, run_id=900):
        directory = self.root / "regression"
        names = [f"regression-{key}-{attempt}" for key in evidence.REGRESSION_JOBS]
        names += [f"nightly-performance-{engine}-{attempt}" for engine in evidence.PERFORMANCE_ENGINES]
        run_metadata(directory, evidence.REGRESSION["path"], run_id, attempt, self.candidate,
                     [job(name, run_id, attempt, self.candidate) for name in evidence.REGRESSION_JOBS.values()], names)
        for key in evidence.REGRESSION_JOBS:
            write_json(directory / f"regression-{key}-{attempt}" / "regression-identity.json", {
                "schema_version": 1, "suite_contract": "active-regression-v1", "candidate_sha": self.candidate,
                "event_sha": self.candidate, "workflow_sha": self.candidate, "checkout_sha": self.candidate,
                "identity_matches": True, "job": key, "run_id": str(run_id), "run_attempt": str(attempt),
                "os": "Linux", "arch": "x86_64"})
        for engine in evidence.PERFORMANCE_ENGINES:
            performance_tar(directory / f"nightly-performance-{engine}-{attempt}", engine)

    def write_soak(self, run_id=901, attempt=1):
        directory = self.root / "soak"
        steps = ("Set up job", "Check candidate identity", "MCP real process soak", "Record soak evidence",
                 "Upload soak evidence", "Verify soak evidence")
        run_metadata(directory, ".github/workflows/serve-soak.yml", run_id, attempt, self.candidate,
                     [job("select canary commit", run_id, attempt, self.candidate),
                      job("serve soak", run_id, attempt, self.candidate, steps)], [f"serve-soak-{attempt}"])
        identity = {key: self.candidate for key in ("candidate_sha", "event_sha", "workflow_sha", "checkout_sha")}
        write_json(directory / f"serve-soak-{attempt}" / "evidence.json", {
            "schema_version": 1, "suite_contract": "serve-soak-v1", "identity": dict(identity, identity_matches=True),
            "job": "soak", "run_id": str(run_id), "run_attempt": str(attempt), "event": "workflow_dispatch",
            "repository_id": str(REPOSITORY_ID), "workflow_ref": "o/r/.github/workflows/serve-soak.yml@refs/heads/x",
            "workflow_path": ".github/workflows/serve-soak.yml", "features": ["counters", "induced-failure"],
            "os": "Linux", "arch": "x86_64", "outcome": "success", "measurements": SOAK_MEASUREMENTS})

    def write_packages(self, run_id=902, attempt=1):
        directory = self.root / "packages"
        self.package_attempt = attempt
        listing = directory / "artifacts.json"
        earlier = evidence.read_json(listing)["artifacts"] if listing.exists() else []
        run_metadata(directory, ".github/workflows/package.yml", run_id, attempt, self.candidate,
                     [job(f"package {target}", run_id, attempt, self.candidate,
                          ("Set up job", "Assert native CPU", "Package and check natively"))
                      for target in build.TARGETS], [f"package-{target}-{attempt}" for target in build.TARGETS])
        if earlier:
            edit(listing, lambda page: page.update(artifacts=earlier + page["artifacts"],
                                                   total_count=len(earlier) + page["total_count"]))
        for target in build.TARGETS:
            self.write_package(self.package_receipt(target).parent, target, run_id, attempt)

    def write_package(self, directory, target, run_id, attempt):
        directory.mkdir(parents=True)
        executable = f"norn for {target} attempt {attempt}".encode()
        generated = {name: f"{name} help".encode() for name in build.GENERATED_HELP}
        archive = directory / build.archive_name(target)
        binary = directory / "norn"
        binary.write_bytes(executable)
        build.write_archive(archive, build.assemble(binary, generated, b"license"), 0)
        binary.unlink()
        entries = build.read_archive(archive)
        digest = build.hashlib.sha256(executable).hexdigest()
        system, cpu = build.TARGETS[target]
        identity = f"{self.version}+{self.candidate[:8]}"
        receipt = {"expected": {"version": self.version, "commit": self.candidate, "target": target},
                   "binary": {"name": "norn", "sha256": digest, "bytes": len(executable)},
                   "features": {"norn": ["channel-live"], "norn-serve": ["channel-live"],
                                "norn-config": ["channel-live"], "norn-db": []}}
        replacement = {"disposable_roots": ["SHA256:disposableCheckKey"], "bootstrap_verifier": "accepted",
                       "installed_sha256": digest, "installed_identity": identity, "refused_archives": []}
        evidence_doc = {
            "cases": [{"name": case, "outcome": "passed"} for case in build.PACKAGE_CASES],
            "native": {"system": system, "cpu": cpu}, "facts": {"version": {"version": self.version}},
            "exercise": {},
            "production": {"fixture_manifest": {"exit": 10, "code": "install/untrusted", "message": "untrusted"},
                           "installed_copy_unchanged": True},
            "fixture_replacement": replacement,
            "updater_selection": {"replaced": "0.48.0", "selected": self.version, "updated_sha256": digest}}
        verdict = build.qualification(self.tree["roots"], self.tree["compiled"], replacement["disposable_roots"])
        environment = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY_ID": str(REPOSITORY_ID),
                       "GITHUB_RUN_ID": str(run_id), "GITHUB_RUN_ATTEMPT": str(attempt), "GITHUB_SHA": self.candidate}
        record = build.package_record(archive, entries, receipt, self.tree["roots"], evidence_doc, verdict,
                                      environment=environment)
        write_json(directory / "package-receipt.json", record)
        write_json(directory / "receipt.json", receipt)

    # -- mutations ---------------------------------------------------------------------------

    def path(self, *parts):
        return self.root.joinpath(*parts)

    def package_receipt(self, target):
        return self.path("packages", f"package-{target}-{self.package_attempt}", "package-receipt.json")

    def each_package(self, change):
        for target in build.TARGETS:
            edit(self.package_receipt(target), change)


def codes(report):
    return [item["code"] for item in report["refusals"]]


def messages(report, code):
    return [item["message"] for item in report["refusals"] if item["code"] == code]


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name)
        self.tree = provisioned_tree(self.base / "tree")

    def candidate(self, **options):
        return Candidate(self.base / "evidence", options.pop("tree", self.tree), **options)

    def verify(self, kind="stable", tree=None, candidate=COMMIT):
        return evidence.verify(kind, self.base / "evidence", candidate, tree or self.tree, NOW)


class QualifyingTests(Fixture):
    def test_a_complete_stable_candidate_qualifies_under_provisioned_roots(self):
        self.candidate()
        report = self.verify()
        self.assertEqual(report["refusals"], [])
        self.assertTrue(report["qualified"])
        self.assertEqual(report["source_evidence"]["regression"]["binds"], "source")
        self.assertEqual(report["source_evidence"]["soak"]["load_secs"], 3601)
        self.assertEqual(sorted(report["archive_evidence"]["archives"]), sorted(build.TARGETS))
        self.assertEqual({a["binds"] for a in report["archive_evidence"]["archives"].values()}, {"archive-digest"})
        self.assertEqual(report["archive_evidence"]["expires_at"], LIVE_UNTIL)

    def test_a_complete_stable_candidate_is_refused_only_for_the_missing_production_roots(self):
        tree = without_roots(self.tree)
        self.candidate(tree=tree)
        report = self.verify(tree=tree)
        self.assertFalse(report["qualified"])
        self.assertEqual(report["refusals"], [
            {"code": "trust/missing-production-root", "message": "missing production root: no stable signing root is pinned"},
            {"code": "trust/missing-production-root", "message": "missing production root: no nightly signing root is pinned"},
        ])

    def test_a_complete_nightly_candidate_qualifies_with_the_four_packages_alone(self):
        self.candidate(version="0.49.0-nightly.20261219", stable=False)
        report = self.verify("nightly")
        self.assertEqual(report["refusals"], [])
        self.assertEqual(report["class"], "nightly")
        self.assertEqual(report["source_evidence"], {})

    def test_missing_production_roots_also_refuse_a_nightly(self):
        tree = without_roots(self.tree)
        self.candidate(tree=tree, version="0.49.0-nightly.20261219", stable=False)
        report = self.verify("nightly", tree=tree)
        self.assertFalse(report["qualified"])
        self.assertEqual(codes(report), ["trust/missing-production-root", "trust/missing-production-root"])


class ReleaseClassTests(Fixture):
    def test_only_manifest_release_versions_can_qualify(self):
        # Include the malformed and misclassified versions from norn-trust's
        # release test, which runs the Rust and bootstrap verifiers together.
        unsupported = ("0.49.0-rc.1", "0.50.0-nightly", "0.50.0-nightly.", "0.50.0-rc-nightly.1",
                       "0.50.0-nightly.20261217.01", "0.50.0-nightly.18446744073709551616",
                       "0.49.0+meta", "01.49.0", "0.49", "18446744073709551616.0.0", "0.0.0",
                       None, ["0.49.0"], {})
        for index, version in enumerate(unsupported):
            with self.subTest(version=version):
                fixture = Candidate(self.base / f"candidate-{index}", self.tree, version)
                for kind in ("stable", "nightly"):
                    report = evidence.verify(kind, fixture.root, COMMIT, self.tree, NOW)
                    self.assertFalse(report["qualified"])
                    self.assertEqual(len(messages(report, "packages/class")), 4)

    def test_the_first_prerelease_identifier_decides_the_class(self):
        self.assertEqual(build.release_class("18446744073709551615.0.0"), "stable")
        self.assertEqual(build.release_class("0.49.0-nightly.test-2.18446744073709551615"), "nightly")


class NightlyTests(Fixture):
    def test_a_nightly_needs_package_evidence(self):
        self.candidate(version="0.49.0-nightly.20261219", stable=False)
        shutil.rmtree(self.path("packages"))
        report = self.verify("nightly")
        self.assertFalse(report["qualified"])
        self.assertIn("packages/missing", codes(report))
        self.assertIn("no package run: every target's package is missing", messages(report, "packages/missing-target"))

    def test_a_nightly_needs_every_package_job_to_pass(self):
        self.candidate(version="0.49.0-nightly.20261219", stable=False)
        target = "aarch64-apple-darwin"
        edit(self.path("packages", "jobs.json"),
             lambda jobs: jobs["jobs"][0].update(conclusion="failure"))
        report = self.verify("nightly")
        self.assertEqual(messages(report, "packages/failed-job"), [f"`package {target}` is completed failure"])

    def test_a_nightly_needs_no_regression_or_soak_and_ignores_their_absence(self):
        self.candidate(version="0.49.0-nightly.20261219", stable=False)
        report = self.verify("nightly")
        self.assertFalse([code for code in codes(report) if code.startswith(("regression/", "soak/"))])

    def test_nightly_evidence_never_qualifies_a_stable(self):
        self.candidate(version="0.49.0-nightly.20261219", stable=False)
        report = self.verify("stable")
        self.assertFalse(report["qualified"])
        self.assertIn("regression/missing", codes(report))
        self.assertIn("soak/missing", codes(report))
        self.assertIn("aarch64-apple-darwin: version 0.49.0-nightly.20261219 is a nightly release, not stable",
                      messages(report, "packages/class"))

    def test_a_stable_package_is_not_nightly_evidence(self):
        self.candidate(stable=False)
        self.assertIn("x86_64-unknown-linux-musl: version 0.49.0 is a stable release, not nightly",
                      messages(self.verify("nightly"), "packages/class"))

    def path(self, *parts):
        return self.base.joinpath("evidence", *parts)


class SuiteReferenceTests(Fixture):
    def setUp(self):
        super().setUp()
        self.reference = self.tree["suite"]["reference_version"]
        major, minor, _ = self.reference.split(".", 2)
        self.ahead = f"{major}.{int(minor) + 1}.0"

    def test_an_installed_binary_ahead_of_the_reference_reports_skew_and_never_a_regression(self):
        fixture = self.candidate(version=self.ahead)
        # A case failing under skew is the expected-answer drift skew explains, not a regression.
        fixture.each_package(lambda r: r["suite"]["cases"][3].update(outcome="failed"))
        report = self.verify()
        self.assertFalse(report["qualified"])
        self.assertNotIn("suite/regression", codes(report))
        self.assertNotIn("suite/identity", codes(report))
        self.assertEqual(report["skew"], [{"target": target, "installed_version": self.ahead,
                                           "reference_version": self.reference}
                                          for target in build.TARGETS])
        self.assertEqual(len(messages(report, "suite/skew")), 4)
        self.assertEqual(set(codes(report)), {"suite/skew"})

    def test_the_same_failure_without_skew_is_a_regression(self):
        fixture = self.candidate(version=self.reference)
        fixture.each_package(lambda r: r["suite"]["cases"][3].update(outcome="failed"))
        report = self.verify()
        self.assertIn("aarch64-apple-darwin: cases failed: known-query", messages(report, "suite/regression"))
        self.assertEqual(report["skew"], [])

    def test_a_different_executable_is_an_identity_failure_without_skew(self):
        fixture = self.candidate(version=self.reference)
        target = "x86_64-unknown-linux-musl"
        edit(fixture.package_receipt(target), lambda r: r["suite"]["installed"].update(sha256="e" * 64))
        report = self.verify()
        self.assertEqual(set(codes(report)), {"suite/identity"})
        self.assertEqual(report["skew"], [])

    def test_a_different_executable_is_an_identity_failure_reported_beside_skew(self):
        fixture = self.candidate(version=self.ahead)
        target = "x86_64-unknown-linux-musl"
        edit(fixture.package_receipt(target), lambda r: r["suite"]["installed"].update(sha256="e" * 64))
        report = self.verify()
        self.assertEqual(len(messages(report, "suite/identity")), 1)
        self.assertEqual(len(messages(report, "suite/skew")), 4)

    def test_a_missing_suite_is_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("aarch64-apple-darwin"), lambda r: r.pop("suite"))
        self.assertEqual(messages(self.verify(), "suite/missing"),
                         ["aarch64-apple-darwin: the package receipt holds no package-check suite result"])

    def test_a_later_pass_cannot_hide_a_failure_or_an_incomplete_suite(self):
        fixture = self.candidate()
        path = fixture.package_receipt(next(iter(build.TARGETS)))
        original = evidence.read_json(path)
        for label, change in [
                ("retry", lambda s: s["cases"].insert(0, {"name": "identity", "outcome": "failed"})),
                ("unknown", lambda s: s["cases"][0].update(outcome="pending")),
                ("unrun", lambda s: s["cases"][0].update(outcome="unrun")),
                ("incomplete", lambda s: s.update(matched=1)),
                ("no outcome", lambda s: s["cases"][0].pop("outcome")),
                ("invalid case", lambda s: s["cases"].append(None)),
                ("bad reference", lambda s: s.update(reference=["0.49.0"])),
                ("wrong version", lambda s: s["installed"].update(version="0.48.0"))]:
            with self.subTest(label=label):
                write_json(path, original)
                edit(path, lambda r: change(r["suite"]))
                report = self.verify()
                self.assertFalse(report["qualified"])
                if label == "retry":
                    self.assertIn("suite/regression", codes(report))
                if label == "unrun":
                    self.assertIn("suite/unrun-case", codes(report))
                    self.assertNotIn("suite/regression", codes(report))

    def test_a_missing_case_is_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("aarch64-apple-darwin"),
             lambda r: r["suite"].update(cases=[c for c in r["suite"]["cases"] if c["name"] != "rebuild"]))
        self.assertEqual(messages(self.verify(), "suite/missing-case"),
                         ["aarch64-apple-darwin: required case rebuild did not run"])

    def test_a_skipped_case_is_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("aarch64-apple-darwin"), lambda r: r["suite"]["cases"][4].update(outcome="skipped"))
        report = self.verify()
        self.assertEqual(messages(report, "suite/skipped-case"),
                         ["aarch64-apple-darwin: required case rebuild was skipped"])
        self.assertNotIn("suite/regression", codes(report))

    def test_a_filter_matching_zero_cases_is_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("aarch64-apple-darwin"),
             lambda r: r["suite"].update(filter="no-such-case", matched=0, cases=[]))
        report = self.verify()
        self.assertEqual(messages(report, "suite/zero-match"),
                         ["aarch64-apple-darwin: the filter 'no-such-case' matched zero cases"])
        self.assertNotIn("suite/skew", codes(report))
        self.assertNotIn("suite/identity", codes(report))

    def test_a_moved_suite_is_refused(self):
        fixture = self.candidate()
        moved = self.tree["suite"]["version"] + 1
        edit(fixture.package_receipt("aarch64-apple-darwin"), lambda r: r["suite"].update(version=moved))
        self.assertEqual(len(messages(self.verify(), "suite/moved")), 1)

    def test_a_reference_the_tree_no_longer_pins_is_refused(self):
        stale = build.older_release(self.reference)
        fixture = self.candidate(version=stale)
        edit(fixture.package_receipt("aarch64-apple-darwin"),
             lambda r: r["suite"]["reference"].update(norn_version=stale))
        report = self.verify()
        self.assertEqual(codes(report), ["suite/moved"])
        self.assertEqual(messages(report, "suite/moved"), [
            f"aarch64-apple-darwin: the suite ran against reference {stale!r}, this tree pins {self.reference}"])

    def test_versions_order_by_semver_precedence(self):
        order = ["0.49.0-nightly.2", "0.49.0-nightly.10", "0.49.0", "0.49.1", "0.50.0", "1.0.0"]
        self.assertEqual(sorted(order, key=evidence.precedence), order)


class RegressionTests(Fixture):
    def test_a_green_rollup_after_retrying_only_failed_jobs_mixes_attempts(self):
        fixture = self.candidate()
        # Attempt 2 reran only the build job; GitHub reports every job under attempt 2.
        regression = fixture.path("regression")
        shutil.rmtree(regression)
        fixture.write_regression(attempt=1)
        build_receipt = regression / "regression-build-1"
        shutil.copytree(build_receipt, regression / "regression-build-2")
        edit(regression / "regression-build-2" / "regression-identity.json", lambda r: r.update(run_attempt="2"))
        edit(regression / "run.json", lambda r: r.update(run_attempt=2))
        edit(regression / "jobs.json", lambda j: [item.update(run_attempt=2) for item in j["jobs"]])
        edit(regression / "artifacts.json", lambda a: (a["artifacts"].append(
            {"name": "regression-build-2", "expired": False, "expires_at": LIVE_UNTIL, "workflow_run": {"id": 900}}),
            a.update(total_count=len(a["artifacts"]))))
        report = self.verify()
        self.assertEqual(len(messages(report, "regression/mixed-attempts")), 8)
        self.assertIn("job gates executed in regression-gates-1, not attempt 2: a green rollup after retrying "
                      "only failed jobs mixes attempts", messages(report, "regression/mixed-attempts"))

    def test_a_receipt_from_another_attempt_is_mixed(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "regression-memory-1", "regression-identity.json"),
             lambda r: r.update(run_attempt="2"))
        self.assertEqual(messages(self.verify(), "regression/mixed-attempts"),
                         ["job memory's receipt is from run 900 attempt 2, not run 900 attempt 1"])

    def test_a_run_of_another_commit_is_stale(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "run.json"), lambda r: r.update(head_sha=OTHER))
        self.assertEqual(messages(self.verify(), "regression/stale-sha"),
                         [f"run 900 tested {OTHER}, not the candidate {COMMIT}"])

    def test_a_receipt_for_another_commit_is_stale(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "regression-gates-1", "regression-identity.json"),
             lambda r: r.update(checkout_sha=OTHER))
        self.assertEqual(messages(self.verify(), "regression/stale-sha"),
                         [f"job gates's checkout_sha is '{OTHER}', not the candidate"])

    def test_a_missing_job_is_refused(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "jobs.json"),
             lambda j: j.update(jobs=j["jobs"][1:], total_count=len(j["jobs"]) - 1))
        self.assertEqual(messages(self.verify(), "regression/missing-job"),
                         ["run 900 attempt 1 holds 0 `full build and test` jobs, not one"])

    def test_a_skipped_step_executed_no_obligation(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "jobs.json"), lambda j: j["jobs"][0]["steps"][2].update(conclusion="skipped"))
        self.assertEqual(messages(self.verify(), "regression/skipped-step"),
                         ["`full build and test` step `Run checks` is skipped, not success: its obligation was "
                          "not executed"])

    def test_a_missing_receipt_is_refused(self):
        fixture = self.candidate()
        shutil.rmtree(fixture.path("regression", "regression-architecture-1"))
        self.assertEqual(messages(self.verify(), "regression/missing-artifact"),
                         ["artifact regression-architecture-1 was not downloaded to regression/regression-architecture-1"])

    def test_missing_performance_results_are_refused(self):
        fixture = self.candidate()
        performance_tar(fixture.path("regression", "nightly-performance-serve-1"), "serve",
                        members={"summary.md": b"partial diagnostics\n"})
        self.assertEqual(messages(self.verify(), "regression/performance-missing"),
                         ["the serve performance record is incomplete: evidence.tar.gz lacks serve/record.json or "
                          "summary.md"])

    def test_a_failed_or_partial_record_is_missing_results(self):
        fixture = self.candidate()
        failed = {"record_version": 1, "engine": "current", "completed": False, "failure": "TimeoutError()",
                  "commit": COMMIT}
        performance_tar(fixture.path("regression", "nightly-performance-current-1"), "current", record=failed)
        partial = {"record_version": 1, "engine": "serve", "completed": True, "commit": COMMIT,
                   "sizes": [2000, 10000], "fixtures": {"2000": "1" * 64, "10000": "2" * 64},
                   "rows": [{"documents": 2014, "metric": "ready"}]}
        performance_tar(fixture.path("regression", "nightly-performance-serve-1"), "serve", record=partial)
        self.assertEqual(messages(self.verify(), "regression/performance-missing"), [
            "the current performance record is incomplete: the record did not complete: TimeoutError()",
            "the serve performance record is incomplete: it holds results at 1 document counts for 2 recorded "
            "sizes (2000, 10000)"])

    def test_a_newer_record_format_is_refused(self):
        fixture = self.candidate()
        record = {"record_version": 2, "engine": "current", "completed": True}
        performance_tar(fixture.path("regression", "nightly-performance-current-1"), "current", record=record)
        self.assertEqual(codes(self.verify()), ["regression/performance-format"])

    def test_a_run_from_another_repository_is_refused_from_its_metadata(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "run.json"), lambda r: r.update(repository={"id": LEGACY_REPOSITORY_ID}))
        self.assertEqual(messages(self.verify(), "regression/repository"),
                         [f"the regression run's repository is {LEGACY_REPOSITORY_ID}, not the rewrite's {REPOSITORY_ID}"])

    def test_a_fork_head_is_another_repository(self):
        fixture = self.candidate()
        edit(fixture.path("packages", "run.json"), lambda r: r.update(head_repository={"id": 7}))
        self.assertEqual(codes(self.verify()), ["packages/repository"])

    def test_expired_evidence_is_refused(self):
        fixture = self.candidate()
        edit(fixture.path("regression", "artifacts.json"),
             lambda a: a["artifacts"][0].update(expires_at="2026-12-01T00:00:00Z"))
        self.assertEqual(messages(self.verify(), "regression/expired"),
                         ["artifact regression-build-1 expired at 2026-12-01T00:00:00Z: a new qualifying run is needed"])

    def test_a_pull_request_package_run_is_not_candidate_evidence(self):
        fixture = self.candidate()
        edit(fixture.path("packages", "run.json"), lambda r: r.update(event="pull_request"))
        self.assertEqual(codes(self.verify()), ["packages/event"])


class SoakTests(Fixture):
    def test_a_shortened_soak_is_refused_by_the_soak_verifier(self):
        fixture = self.candidate()
        edit(fixture.path("soak", "serve-soak-1", "evidence.json"),
             lambda e: e["measurements"].update(load_secs=1800))
        self.assertEqual(messages(self.verify(), "soak/refused"),
                         ["soak evidence refused: load duration 1800s is shorter than 3600s"])

    def test_an_incomplete_soak_is_refused(self):
        fixture = self.candidate()
        edit(fixture.path("soak", "serve-soak-1", "evidence.json"), lambda e: e.update(measurements=None))
        self.assertEqual(messages(self.verify(), "soak/refused"),
                         ["soak evidence refused: the soak recorded no measurements"])

    def test_a_missing_soak_is_refused(self):
        fixture = self.candidate()
        shutil.rmtree(fixture.path("soak"))
        self.assertEqual(messages(self.verify(), "soak/missing"), ["no soak run metadata: run.json is absent"])

    def test_the_soak_must_be_of_the_same_commit(self):
        fixture = self.candidate()
        edit(fixture.path("soak", "run.json"), lambda r: r.update(head_sha=OTHER))
        self.assertIn("soak/stale-sha", codes(self.verify()))


class PackageTests(Fixture):
    def test_a_refused_run_reports_the_repository_github_identified(self):
        fixture = self.candidate()
        edit(fixture.path("packages", "run.json"), lambda r: r.update(repository={"id": LEGACY_REPOSITORY_ID}))
        report = self.verify()
        self.assertIn("packages/repository", codes(report))
        self.assertEqual(report["archive_evidence"]["repository_id"], LEGACY_REPOSITORY_ID)

    def test_copying_a_whole_earlier_package_cannot_supply_a_new_attempt(self):
        fixture = self.candidate()
        target = "x86_64-apple-darwin"
        old = fixture.package_receipt(target).parent
        fixture.write_packages(attempt=2)
        shutil.copytree(old, fixture.package_receipt(target).parent, dirs_exist_ok=True)
        self.assertEqual(codes(self.verify()), ["packages/mixed-attempts"])

    def test_a_package_receipt_must_identify_the_selected_workflow_run(self):
        fixture = self.candidate()
        receipt = fixture.package_receipt("x86_64-apple-darwin")
        original = evidence.read_json(receipt)
        for change in ({"id": 901}, {"run_attempt": True}, {"run_attempt": 2}, {"head_sha": OTHER},
                       {"repository_id": LEGACY_REPOSITORY_ID}):
            with self.subTest(change=change):
                write_json(receipt, dict(original, workflow_run=dict(original["workflow_run"], **change)))
                self.assertEqual(codes(self.verify()), ["packages/mixed-attempts"])
        edit(receipt, lambda r: r.pop("workflow_run"))
        self.assertEqual(codes(self.verify()), ["packages/mixed-attempts"])
        receipt.unlink()
        self.assertEqual(codes(self.verify()), ["packages/missing-target"])

    def test_the_uploaded_build_receipt_must_match_the_checked_package(self):
        fixture = self.candidate()
        fixture.write_packages(attempt=2)
        receipt = fixture.package_receipt("aarch64-apple-darwin").with_name("receipt.json")
        shutil.copyfile(fixture.path("packages", "package-aarch64-apple-darwin-1", "receipt.json"), receipt)
        self.assertEqual(codes(self.verify()), ["packages/build-receipt"])
        receipt.unlink()
        self.assertEqual(codes(self.verify()), ["packages/build-receipt"])

    def test_a_duplicate_selected_name_is_ambiguous_in_either_order(self):
        fixture = self.candidate()
        listing = fixture.path("packages", "artifacts.json")
        original = evidence.read_json(listing)["artifacts"]
        duplicate = dict(original[0], id=999, expired=True)
        for rows in ([duplicate] + original, original + [duplicate]):
            write_json(listing, {"total_count": 5, "artifacts": rows})
            report = self.verify()
            self.assertIn("packages/ambiguous-artifact", codes(report))
            self.assertNotIn("aarch64-apple-darwin", report["archive_evidence"]["archives"])

    def test_the_selected_artifact_needs_a_unique_id_and_the_run_repository_and_commit(self):
        fixture = self.candidate()
        listing = fixture.path("packages", "artifacts.json")
        original = evidence.read_json(listing)["artifacts"]
        run = original[0]["workflow_run"]
        for change, refusal in [
                ({"id": None}, "packages/ambiguous-artifact"),
                ({"id": True}, "packages/ambiguous-artifact"),
                ({"id": original[1]["id"]}, "packages/ambiguous-artifact"),
                ({"workflow_run": dict(run, id=901)}, "packages/artifact-run"),
                ({"workflow_run": dict(run, head_sha=OTHER)}, "packages/artifact-run"),
                ({"workflow_run": dict(run, repository_id=LEGACY_REPOSITORY_ID)}, "packages/artifact-run"),
                ({"workflow_run": dict(run, head_repository_id=LEGACY_REPOSITORY_ID)}, "packages/artifact-run")]:
            with self.subTest(change=change):
                rows = [dict(original[0], **change)] + original[1:]
                write_json(listing, {"total_count": 4, "artifacts": rows})
                self.assertIn(refusal, codes(self.verify()))

    def test_a_newer_package_in_the_listing_supersedes_the_run_metadata(self):
        fixture = self.candidate()
        listing = fixture.path("packages", "artifacts.json")
        original = evidence.read_json(listing)["artifacts"]
        later = dict(original[0], id=200, name="package-aarch64-apple-darwin-2")
        for rows in (original + [later], [later] + original):
            write_json(listing, {"total_count": 5, "artifacts": rows})
            report = self.verify()
            self.assertFalse(report["qualified"])
            self.assertIn("packages/mixed-attempts", codes(report))
        unrelated = dict(later, name="package-diagnostic-2")
        write_json(listing, {"total_count": 5, "artifacts": original + [unrelated]})
        self.assertTrue(self.verify()["qualified"])

    def test_a_partial_rerun_cannot_borrow_an_earlier_artifact_even_with_green_job_times(self):
        fixture = self.candidate()
        fixture.write_packages(attempt=2)
        edit(fixture.path("packages", "artifacts.json"),
             lambda page: page.update(total_count=5, artifacts=page["artifacts"][:5]))
        report = self.verify()
        self.assertEqual(len(messages(report, "packages/missing-artifact")), 3)
        self.assertEqual(list(report["archive_evidence"]["archives"]), ["aarch64-apple-darwin"])

    def test_a_full_rerun_keeps_only_the_selected_artifact_and_receipt_per_target(self):
        fixture = self.candidate()
        for attempt in (1, 2):
            if attempt == 2:
                fixture.write_packages(attempt=2)
                edit(fixture.path("packages", "artifacts.json"),
                     lambda a: a["artifacts"][0].update(expired=True, expires_at=EARLIER_ATTEMPT))
            report = self.verify()
            self.assertEqual(report["refusals"], [])
            packages = report["archive_evidence"]
            self.assertEqual((packages["repository_id"], packages["run_id"], packages["attempt"],
                              packages["expires_at"]), (REPOSITORY_ID, 902, attempt, LIVE_UNTIL))
            for index, target in enumerate(build.TARGETS):
                selected = packages["archives"][target]
                receipt = fixture.package_receipt(target)
                self.assertEqual(selected["artifact_name"], f"package-{target}-{attempt}")
                self.assertEqual(selected["artifact_id"], attempt * 100 + index)
                self.assertEqual(selected["receipt_sha256"], build.sha256(receipt))
                self.assertEqual(selected["native"], evidence.read_json(receipt)["native"])
                self.assertEqual(selected["sha256"], build.sha256(receipt.parent / build.archive_name(target)))

    def test_a_package_run_that_retried_only_a_failed_job_mixes_attempts(self):
        fixture = self.candidate()
        # GitHub reports every job under attempt 2, even those that kept their first start.
        retried = "package x86_64-apple-darwin"
        edit(fixture.path("packages", "run.json"), lambda r: r.update(run_attempt=2))
        edit(fixture.path("packages", "jobs.json"), lambda j: [
            item.update(run_attempt=2, started_at=JOB_STARTED if item["name"] == retried else EARLIER_ATTEMPT)
            for item in j["jobs"]])
        found = messages(self.verify(), "packages/mixed-attempts")
        self.assertEqual(len(found), 3)
        self.assertIn(f"`package aarch64-apple-darwin` started {EARLIER_ATTEMPT}, before attempt 2 of run 902 "
                      f"began at {RUN_STARTED}: retrying only failed jobs mixes attempts", found)

    def test_a_job_with_no_start_time_cannot_be_placed_in_its_attempt(self):
        fixture = self.candidate()
        edit(fixture.path("packages", "jobs.json"), lambda j: j["jobs"][0].pop("started_at"))
        self.assertEqual(len(messages(self.verify(), "packages/mixed-attempts")), 1)

    def test_a_replaced_archive_is_refused(self):
        fixture = self.candidate()
        target = "aarch64-unknown-linux-musl"
        archive = fixture.package_receipt(target).parent / build.archive_name(target)
        archive.write_bytes(archive.read_bytes() + b"\0")
        self.assertEqual(messages(self.verify(), "packages/replaced-archive"),
                         [f"{target}: the archive is not the receipt's bytes: the archive is not the one its package "
                          "receipt names"])

    def test_a_missing_target_is_refused(self):
        fixture = self.candidate()
        target = "x86_64-apple-darwin"
        shutil.rmtree(fixture.package_receipt(target).parent)
        edit(fixture.path("packages", "artifacts.json"),
             lambda a: a.update(artifacts=[x for x in a["artifacts"] if x["name"] != f"package-{target}-1"],
                                total_count=3))
        report = self.verify()
        self.assertEqual(messages(report, "packages/missing-target"), [f"no package for {target}"])
        self.assertNotIn(target, report["archive_evidence"]["archives"])

    def test_a_package_of_another_commit_is_stale(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("aarch64-apple-darwin"), lambda r: r.update(commit=OTHER))
        self.assertEqual(messages(self.verify(), "packages/stale-sha"),
                         [f"aarch64-apple-darwin: the package is of {OTHER}, not the candidate"])

    def test_disagreeing_release_origins_are_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("aarch64-apple-darwin"),
             lambda r: r.update(release_origin="https://github.com/dbtlr/norn-next/releases"))
        report = self.verify()
        self.assertEqual(len(messages(report, "packages/disagree")), 1)
        self.assertEqual(messages(report, "packages/pins"), [
            "aarch64-apple-darwin: release_origin 'https://github.com/dbtlr/norn-next/releases' is not the tree's "
            "'https://github.com/dbtlr/norn/releases'"])

    def test_disagreeing_trust_pins_are_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("x86_64-apple-darwin"), lambda r: r["trust"].update(roots=[]))
        self.assertEqual(messages(self.verify(), "packages/pins"),
                         ["x86_64-apple-darwin: the recorded trust pins are not this tree's"])

    def test_a_fixture_root_is_refused(self):
        fixture = self.candidate()
        stable = next(root["fingerprint"] for root in self.tree["roots"] if root["class"] == "stable")
        edit(fixture.package_receipt("x86_64-apple-darwin"),
             lambda r: r["claims"]["fixture_replacement"].update(disposable_roots=[stable]))
        self.assertEqual(codes(self.verify()), ["trust/fixture-root"])

    def test_an_unreadable_receipt_field_is_refused_not_guessed(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("x86_64-apple-darwin"), lambda r: r.pop("executable"))
        self.assertEqual(messages(self.verify(), "packages/format"),
                         ["x86_64-apple-darwin: the package receipt lacks 'executable'"])

    def test_a_newer_receipt_format_is_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("x86_64-apple-darwin"), lambda r: r.update(format=2))
        self.assertEqual(codes(self.verify()), ["packages/format"])

    def test_a_check_that_did_not_run_natively_is_refused(self):
        fixture = self.candidate()
        edit(fixture.package_receipt("x86_64-apple-darwin"), lambda r: r["native"].update(cpu="aarch64"))
        self.assertEqual(codes(self.verify()), ["packages/native"])


class TreeTests(Fixture):
    def test_the_verifier_runs_from_a_clean_checkout_of_the_candidate(self):
        self.candidate()
        report = self.verify(tree=dict(self.tree, commit=OTHER, clean=False))
        self.assertEqual(codes(report), ["tree/not-candidate", "tree/dirty"])

    def test_todays_tree_pins_the_rewrite_identity(self):
        tree = evidence.tree_pins(ROOT)
        self.assertEqual((tree["product"], tree["release_origin"], tree["repository_id"]),
                         ("norn", "https://github.com/dbtlr/norn/releases", REPOSITORY_ID))


class CommandTests(unittest.TestCase):
    def run_main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = evidence.main(list(argv))
        return status, out.getvalue(), err.getvalue()

    def test_a_refusal_exits_one_with_every_reason_listed(self):
        with tempfile.TemporaryDirectory() as tmp:
            status, out, err = self.run_main("stable", tmp, "--candidate", OTHER)
        report = json.loads(out)
        self.assertEqual(status, 1)
        self.assertFalse(report["qualified"])
        self.assertIn("tree/not-candidate", codes(report))
        self.assertIn("regression/missing", codes(report))
        self.assertEqual(len(err.strip().splitlines()), len(report["refusals"]))

    def test_a_malformed_candidate_cannot_be_judged(self):
        with tempfile.TemporaryDirectory() as tmp:
            status, out, _ = self.run_main("nightly", tmp, "--candidate", "main")
        self.assertEqual(status, 2)
        self.assertEqual(json.loads(out)["error"], "the candidate must be a full lowercase commit SHA")

    def test_no_option_or_environment_setting_supplies_a_root_or_skips_a_refusal(self):
        source = Path(evidence.__file__).read_text()
        self.assertNotIn("os.environ", source)
        self.assertNotIn("getenv", source)
        options = set(re.findall(r'add_argument\("([^"]+)"', source))
        self.assertEqual(options, {"evidence", "--candidate"})


class ContractTests(unittest.TestCase):
    """The verifier's job, step and artifact names are the workflows' own."""

    def test_the_nine_full_jobs_are_regression_yml_s(self):
        text = (ROOT / ".github/workflows/regression.yml").read_text()
        jobs = dict(re.findall(r"^  ([a-z-]+):\n    name: (.+)$", text, re.M))
        self.assertEqual(jobs, evidence.REGRESSION_JOBS)
        self.assertEqual(text.count("name: regression-${{ github.job }}-${{ github.run_attempt }}"), 9)
        for engine in evidence.PERFORMANCE_ENGINES:
            self.assertIn(f"name: nightly-performance-{engine}-${{{{ github.run_attempt }}}}", text)

    def test_the_package_and_soak_names_are_their_workflows(self):
        package = (ROOT / ".github/workflows/package.yml").read_text()
        self.assertIn("name: package ${{ matrix.target }}", package)
        self.assertIn(f"- name: {evidence.PACKAGE_STEP}\n", package)
        self.assertIn("name: package-${{ matrix.target }}-${{ github.run_attempt }}\n", package)
        soak = (ROOT / ".github/workflows/serve-soak.yml").read_text()
        for step in evidence.SOAK_RUN["jobs"]["serve soak"]:
            self.assertIn(f"- name: {step}\n", soak)
        for name in evidence.SOAK_RUN["optional_jobs"]:
            self.assertIn(f"name: {name}\n", soak)

    def test_the_package_receipt_records_the_suite_and_its_reference(self):
        evidence_doc = {"facts": {"version": {"version": "0.49.0"}},
                        "cases": [{"name": case, "outcome": "passed"} for case in build.PACKAGE_CASES],
                        "fixture_replacement": {"installed_sha256": "a" * 64, "installed_identity": "0.49.0+cccccccc"}}
        suite = build.suite_record(evidence_doc)
        self.assertEqual(suite["reference"], {"suite_version": build.PACKAGE_SUITE_VERSION,
                                              "norn_version": build.PACKAGE_REFERENCE_VERSION})
        self.assertEqual([case["name"] for case in suite["cases"]], list(build.PACKAGE_CASES))
        self.assertEqual(suite["installed"], {"sha256": "a" * 64, "identity": "0.49.0+cccccccc", "version": "0.49.0"})

    def test_every_refusal_code_has_a_documented_response(self):
        source = Path(evidence.__file__).read_text()
        emitted = set(re.findall(r'refusals\.add\(f?"([a-z]+/[a-z-]+)"', source))
        emitted |= {f"*/{suffix}" for suffix in re.findall(r'refusals\.add\(f"\{kind\}/([a-z-]+)"', source)}
        emitted.add("trust/*")
        documented = set(re.findall(r"`([a-z*]+/[a-z*-]+)`", (ROOT / "docs/ci.md").read_text()))
        self.assertGreater(len(emitted), 30)

        def covered(code):
            prefix, suffix = code.split("/")
            return bool({code, f"*/{suffix}", f"{prefix}/*"} & documented)
        self.assertEqual(sorted(code for code in emitted if not covered(code)), [])

    def test_the_reference_version_is_a_release_version(self):
        self.assertIsNone(build.check_version(build.PACKAGE_REFERENCE_VERSION))


if __name__ == "__main__":
    unittest.main()
