"""Run package and promotion workflow steps against fixture executables and a local GitHub API."""

import contextlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import textwrap
from types import SimpleNamespace
from unittest import mock
import zipfile

import build
import evidence
import test_evidence as fixtures

# Both the driver subprocess and the verifier judge the same fixed fixture
# releases, even when the repository advances to the next minor version.
REFERENCE = "0.49.0"


def simulated_driver():
    """Run the real package and exercise commands with a fixture executable and no network."""
    build.PACKAGE_REFERENCE_VERSION = REFERENCE
    target = os.environ["TARGET"]
    version = os.environ["VERSION"]
    commit = os.environ["GITHUB_SHA"]
    identity = f"{version}+{commit[:8]}"

    def build_fixture(args):
        out = Path(args.out)
        out.mkdir()
        binary = out / "norn"
        report = dict(name="norn", version=version, commit=commit, dirty=False, target=target, channel="live",
                      app_directory="norn", default_port=28471, identity=identity)
        failure = os.environ["FAILURE"]
        if failure == "wrong":
            report.update(version="0.50.0", identity="0.50.0+dddddddd")
        if failure == "target":
            report.update(target="x86_64-unknown-linux-gnu")
        version_command = "exit 7" if failure == "early" else f"echo '{json.dumps(report)}'"
        if failure == "installed-version":
            version_command = 'case "$0" in */bin/norn) exit 7 ;; esac; ' + version_command
        if failure in ("installed-json", "updated-json"):
            folder = "bin" if failure == "installed-json" else "managed"
            version_command = f'case "$0" in */{folder}/norn) echo invalid; exit 0 ;; esac; ' + version_command
        rows = [] if failure == "query" else [{"path": "alpha.md"}, {"path": "beta.md"}]
        manager, service = ("launchd", "norn") if sys.platform == "darwin" else ("systemd", "norn.service")
        status = dict(manager=manager, service=service, host=dict(build=identity),
                      definition=dict(state="absent"), unit=dict(state="absent"))
        endpoint = dict(state="verified", address="127.0.0.1:28471", build=identity)
        installation = dict(config_directory=dict(path="%s/norn"), endpoint=endpoint)
        binary.write_text(f"""#!/bin/sh
case "$1" in
    --version) {version_command} ;;
    doctor) printf '{json.dumps(dict(installation=installation))}' "$XDG_CONFIG_HOME" ;;
    vault)
        case "$2" in
            register) echo "$3" > "$HOME/vault"; echo '{{}}' ;;
            rebuild)
                if test "$5" = --dry-run; then echo '{{"started":false,"work":[]}}'
                else echo '{{"started":true}}'; fi ;;
            status) echo '{{"status":{{"published":{{"state":{{"state":"ready"}}}}}}}}' ;;
        esac ;;
    --vault)
        case "$3" in
            find) echo '{json.dumps(dict(report=dict(page=dict(rows=rows))))}' ;;
            new) printf '%s' "${{5#--content=}}" > "$(cat "$HOME/vault")/delta.md"; echo '{{}}' ;;
        esac ;;
    service) echo '{json.dumps(dict(status=status))}' ;;
    manpage|completions) echo help ;;
    install)
        if test "{failure}" = install-config; then echo changed > "$XDG_CONFIG_HOME/changed"; fi
        if test "{failure}" = unreadable-after-refusal; then touch "$0.unreadable"; fi
        echo '{{"error":{{"code":"install/untrusted"}}}}'; exit 10 ;;
    self-update)
        if test "{failure}" = update-bytes; then echo >> "$0"; fi
        echo '{{"error":{{"code":"self-update/origin-unreachable"}}}}'; exit 1 ;;
    *) exit 2 ;;
esac
""")
        binary.chmod(0o755)
        receipt = {"expected": dict(target=target, version=version, commit=commit),
                   "binary": {"sha256": build.sha256(binary)},
                   "features": {name: ["channel-live"] for name in build.LIVE_PATH}}
        fixtures.write_json(out / "receipt.json", receipt)
        return receipt, out

    # Stand in for a native machine. The package driver still starts a child
    # process and receives its failure through the normal isolation boundary.
    tree = Path(os.environ["FIXTURE_TREE"])
    build.TRUST = tree / "scripts/release/trust"
    build.POLICY = tree / "crates/norn-trust/src/policy.rs"
    build.build_release = build_fixture
    build.git = lambda *args: "0"
    build.native_platform = lambda: build.TARGETS[target]
    build.enter_isolation = lambda _: "fixture"
    build.code_signature = lambda _: None
    build.Host = lambda *_: contextlib.nullcontext(SimpleNamespace(exit_code=0))
    build.debug_status = lambda *_: 404
    if os.environ["FAILURE"] in ("unreadable-after-refusal", "unreadable-update"):
        digest = build.sha256

        def read_digest(path):
            copy = Path(path)
            if copy.with_suffix(".unreadable").exists():
                raise PermissionError("unreadable copy")
            return digest(path)

        build.sha256 = read_digest
    sys.executable = str(Path(os.environ["RUNNER_TEMP"]) / "python3")
    if sys.argv[1] == "-I":
        sys.argv.pop(1)
    sys.argv.pop(0)
    sys.exit(build.main())


class FetchTests(fixtures.Fixture):
    def setUp(self):
        self.enterContext(mock.patch.object(build, "PACKAGE_REFERENCE_VERSION", REFERENCE))
        super().setUp()
        self.api = self.base / "repos/example/project/actions"
        self.run_api = self.api / "runs/902"
        self.run_api.mkdir(parents=True)
        gh = self.base / "gh"
        gh.write_text('''#!/bin/sh
set -eu
test "$1" = api
printf '%s\\n' "$2" >> "$RUNNER_TEMP/requests"
path="$FIXTURE/$2"
if test -d "$path"; then path="$path/run.json"; fi
cat "$path"
''')
        gh.chmod(0o755)

    def serve(self, fixture):
        directory = fixture.path("packages")
        run = evidence.read_json(directory / "run.json")
        attempt = run["run_attempt"]
        fixtures.write_json(self.run_api / f"attempts/{attempt}/jobs?per_page=100",
                            evidence.read_json(directory / "jobs.json"))
        listing = evidence.read_json(directory / "artifacts.json")
        # The workflow runs the CLI against the real clock, unlike the library fixtures.
        for artifact in listing["artifacts"]:
            artifact["expires_at"] = "9999-01-01T00:00:00Z"
        fixtures.write_json(self.run_api / "artifacts?per_page=100", listing)
        for artifact in listing["artifacts"]:
            path = self.api / f"artifacts/{artifact['id']}/zip"
            path.parent.mkdir(parents=True, exist_ok=True)
            with zipfile.ZipFile(path, "w") as zipped:
                for file in (directory / artifact["name"]).iterdir():
                    zipped.write(file, file.name)
        fixtures.write_json(self.run_api / "run.json", run)

    def fetch(self, workflow, runner):
        text = (fixtures.ROOT / f".github/workflows/{workflow}.yml").read_text()
        step = text.split("      - name: Fetch the package evidence\n", 1)[1].split("\n      - ", 1)[0]
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        runner.mkdir()
        environment = {"PATH": f"{self.base}{os.pathsep}{os.environ['PATH']}", "FIXTURE": str(self.base),
                       "RUNNER_TEMP": str(runner), "TMPDIR": str(runner), "GITHUB_REPOSITORY": "example/project",
                       "PACKAGE_RUN": "902", "GITHUB_SHA": fixtures.COMMIT}
        return subprocess.run(["bash", "-e", "-c", script], cwd=fixtures.ROOT, env=environment,
                              text=True, capture_output=True, timeout=30)

    def package_step(self, fixture, target, failure="query"):
        runner = fixture.path("runner", target)
        runner.mkdir(parents=True)
        harness = runner / "norn-harness"
        harness.write_text(f"""#!/bin/sh
if test "$1" = --version; then
    echo '{{"commit":"{fixture.candidate}","identity":"fixture","channel":"dev"}}'
    exit
fi
if test "$1" = self-update; then
    cp "$(dirname "$0")/package/norn" "$NORN_TEST_CURRENT_EXE" || exit 1
    if test "{failure}" = unreadable-update; then touch "$NORN_TEST_CURRENT_EXE.unreadable"; fi
    if test "{failure}" = updated-mode; then chmod 0644 "$NORN_TEST_CURRENT_EXE"; fi
    echo '{{"outcome":"updated","available":{{"release":"{fixture.version}"}},"replaced":{{"release":"{build.older_release(fixture.version)}"}}}}'
    exit
fi
while test "$#" -gt 1; do
    case "$1" in
        --archive) archive="$2" ;;
        --bin-dir) destination="$2" ;;
    esac
    shift
done
case "$archive" in */bad/*) exit 10 ;; esac
if test "{failure}" = missing-copy; then echo '{{}}'; exit 0; fi
if test "{failure}" = wrong-copy; then
    echo wrong > "$destination/norn"
else
    tar -xJf "$archive" -C "$destination" norn || exit 1
fi
echo '{{}}'
""")
        harness.chmod(0o755)
        driver = runner / "python3"
        driver.write_text(f"#!/bin/sh\nexec {shlex.quote(sys.executable)} -c "
                          "'from test_fetch_packages import simulated_driver; simulated_driver()' \"$@\"\n")
        driver.chmod(0o755)
        unshare = runner / "unshare"
        unshare.write_text('#!/bin/sh\nshift 3\nexec "$@"\n')
        unshare.chmod(0o755)
        workflow = (fixtures.ROOT / ".github/workflows/package.yml").read_text()
        step = workflow.split("      - name: Package and check natively\n")[1].split("\n      - ", 1)[0]
        script = textwrap.dedent(step.split("        run: |\n")[1])
        environment = {"PATH": f"{runner}{os.pathsep}{os.environ['PATH']}", "TMPDIR": str(runner),
                       "PYTHONPATH": str(fixtures.ROOT / "scripts/release"), "RUNNER_TEMP": str(runner),
                       "HOST_NETWORK": "--disposable-host" if sys.platform == "darwin" else "",
                       "FIXTURE_TREE": str(self.base / "tree"),
                       "FAILURE": failure, "TARGET": target, "VERSION": fixture.version, "GITHUB_ACTIONS": "true",
                       "GITHUB_REPOSITORY_ID": str(fixtures.REPOSITORY_ID), "GITHUB_SHA": fixture.candidate,
                       "GITHUB_OUTPUT": str(runner / "outputs"),
                       "GITHUB_RUN_ID": "902", "GITHUB_RUN_ATTEMPT": str(fixture.package_attempt)}
        result = subprocess.run(["bash", "-e", "-c", script], cwd=fixtures.ROOT, env=environment,
                                text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 1 if failure else 0, result.stderr)
        error = {"query": "the known query answered []", "wrong": "--version version is",
                 "target": "--version target is", "early": "--version exited 7",
                 "wrong-copy": "the installed copy is not", "install-config": "changed",
                 "update-bytes": "changed the installed copy", "installed-version": "installed --version exited 7",
                 "updated-mode": "updated --version could not run",
                 "installed-json": "installed --version", "updated-json": "updated --version",
                 "missing-copy": "No such file", "unreadable-update": "unreadable copy",
                 "unreadable-after-refusal": "unreadable copy"}
        if failure:
            self.assertIn(error[failure], result.stderr)
        self.assertIn("id: package", step)
        self.assertIn("receipt=true", (runner / "outputs").read_text().splitlines())
        self.assertNotIn("continue-on-error", workflow)
        self.assertIn("fail-fast: false", workflow)
        upload = workflow.split("      - uses: actions/upload-artifact@")[1]
        self.assertIn("if: ${{ !cancelled() && steps.package.outputs.receipt == 'true' }}", upload)
        self.assertIn("name: package-${{ matrix.target }}-${{ github.run_attempt }}", upload)
        files = [path.replace("${{ matrix.target }}", target)
                 for path in re.findall(r"\$\{\{ runner.temp \}\}/package/(.+)", upload)]
        self.assertCountEqual(files, [build.archive_name(target), "receipt.json", "package-receipt.json"])
        for file in files:
            shutil.copyfile(runner / "package" / file, fixture.package_receipt(target).parent / file)
        return runner / "package"

    def test_the_same_workflow_with_correct_answers_produces_a_qualifying_receipt(self):
        fixture = self.candidate()
        target = next(iter(build.TARGETS))
        self.package_step(fixture, target, failure="")
        record = evidence.read_json(fixture.package_receipt(target))
        self.assertEqual(record["kind"], "norn-package-receipt")
        expected = [{"name": case, "outcome": "passed"} for case in build.PACKAGE_CASES]
        self.assertEqual(record["suite"]["cases"], expected)
        report = self.verify()
        self.assertTrue(report["qualified"], report["refusals"])

    def test_a_failed_native_check_records_the_observation_and_where_it_stopped(self):
        fixture = self.candidate(version="0.50.0")
        target = next(iter(build.TARGETS))
        directory = self.package_step(fixture, target)
        record = evidence.read_json(directory / "package-receipt.json")
        self.assertEqual(record["target"], target)
        self.assertEqual(record["workflow_run"], dict(id=902, run_attempt=1, head_sha=fixtures.COMMIT,
                                                       repository_id=fixtures.REPOSITORY_ID))
        suite = record["suite"]
        self.assertEqual(suite["installed"], dict(sha256=build.sha256(directory / "norn"),
                                                  version="0.50.0", identity="0.50.0+cccccccc"))
        self.assertEqual(suite["reference"]["norn_version"], "0.49.0")
        self.assertEqual([c["name"] for c in suite["cases"]], list(build.PACKAGE_CASES))
        self.assertEqual([c["outcome"] for c in suite["cases"]], ["passed"] * 3 + ["failed"] + ["unrun"] * 8)

    def failed_run(self, version, count):
        fixture = fixtures.Candidate(self.base / f"{version}-{count}", self.tree, version)
        fixture.write_packages(attempt=2)
        targets = list(build.TARGETS)[:count]
        for target in targets:
            self.package_step(fixture, target)

        def fail_jobs(page):
            for job in page["jobs"]:
                if job["name"].split()[1] in targets:
                    job["conclusion"] = "failure"
                    job["steps"][-1]["conclusion"] = "failure"
        fixtures.edit(fixture.path("packages", "run.json"), lambda run: run.update(conclusion="failure"))
        fixtures.edit(fixture.path("packages", "jobs.json"), fail_jobs)
        self.serve(fixture)
        return fixture

    def test_a_failed_attempt_downloads_only_its_own_evidence_and_still_stops_promotion(self):
        fixture = self.failed_run("0.50.0", 1)
        for workflow in ("nightly", "promote-stable"):
            with self.subTest(workflow=workflow):
                runner = self.base / workflow
                result = self.fetch(workflow, runner)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("[packages/failed-job]", result.stderr)
                self.assertIn("[packages/failed-step]", result.stderr)
                self.assertNotIn("[packages/skipped-step]", result.stderr)
                requests = (runner / "requests").read_text()
                self.assertCountEqual(re.findall(r"/artifacts/(\d+)/zip", requests), ["200", "201", "202", "203"])
                receipt = fixture.package_receipt(next(iter(build.TARGETS)))
                self.assertEqual((runner / "evidence" / receipt.relative_to(fixture.root)).read_bytes(),
                                 receipt.read_bytes())

    def test_one_or_all_failed_checks_at_the_reference_and_ahead(self):
        for version in ("0.50.0", "0.49.0"):
            for count in (1, 4):
                with self.subTest(version=version, failures=count):
                    fixture = self.failed_run(version, count)
                    runner = fixture.path("download")
                    result = self.fetch("promote-stable", runner)
                    self.assertEqual(result.returncode, 1, result.stderr)
                    directory = runner / "evidence"
                    for kind in ("regression", "soak"):
                        fixture.path(kind).rename(directory / kind)
                    report = evidence.verify("stable", directory, fixtures.COMMIT, self.tree, fixtures.NOW)
                    self.assertFalse(report["qualified"])
                    self.assertEqual(len(fixtures.messages(report, "packages/check-failed")), count)
                    self.assertEqual(len(fixtures.messages(report, "suite/unrun-case")), count * 8)
                    self.assertNotIn("suite/missing-case", fixtures.codes(report))
                    self.assertNotIn("suite/identity", fixtures.codes(report))
                    self.assertEqual(len(report["archive_evidence"]["archives"]), 4 - count)
                    if version == "0.50.0":
                        self.assertNotIn("suite/regression", fixtures.codes(report))
                        self.assertEqual(report["skew"], [
                            dict(target=target, installed_version="0.50.0", reference_version="0.49.0")
                            for target in build.TARGETS])
                        skew = fixtures.messages(report, "suite/skew")
                        self.assertEqual(sum("known-query" in text for text in skew), count)
                    else:
                        self.assertEqual(report["skew"], [])
                        self.assertEqual(fixtures.messages(report, "suite/regression"),
                                         [f"{t}: cases failed: known-query" for t in list(build.TARGETS)[:count]])

    def test_an_observed_wrong_build_and_an_unobserved_version_are_distinct(self):
        fixture = self.candidate()
        wrong, early = list(build.TARGETS)[:2]
        self.package_step(fixture, wrong, "wrong")
        self.package_step(fixture, early, "early")
        report = self.verify()
        self.assertFalse(report["qualified"])
        self.assertEqual(report["skew"], [dict(target=wrong, installed_version="0.50.0", reference_version="0.49.0")])
        self.assertNotIn("suite/regression", fixtures.codes(report))
        errors = fixtures.messages(report, "suite/identity")
        self.assertTrue(any(wrong in item and "0.50.0+dddddddd" in item for item in errors), errors)
        self.assertTrue(any(early in item and "installed version was not observed" in item for item in errors), errors)
        record = evidence.read_json(fixture.package_receipt(early))
        self.assertIsNone(record["suite"]["installed"].get("version"))
        self.assertEqual(record["suite"]["cases"][0]["outcome"], "failed")

    def test_a_missing_target_on_a_failed_run_never_falls_back_to_the_old_attempt(self):
        fixture = self.failed_run("0.50.0", 1)
        listing = self.run_api / "artifacts?per_page=100"
        rows = evidence.read_json(listing)["artifacts"][:-1]
        fixtures.write_json(listing, {"total_count": len(rows), "artifacts": rows})
        runner = fixture.path("partial")
        result = self.fetch("promote-stable", runner)
        self.assertEqual(result.returncode, 1)
        self.assertIn("[packages/missing-artifact]", result.stderr)
        requests = (runner / "requests").read_text()
        self.assertCountEqual(re.findall(r"/artifacts/(\d+)/zip", requests), ["200", "201", "202"])
        rows[-1]["workflow_run"]["head_sha"] = fixtures.OTHER
        fixtures.write_json(listing, {"total_count": len(rows), "artifacts": rows})
        runner = fixture.path("stale")
        result = self.fetch("promote-stable", runner)
        self.assertEqual(result.returncode, 1)
        self.assertIn("[packages/artifact-run]", result.stderr)
        self.assertNotIn("/zip", (runner / "requests").read_text())

    def test_a_failure_record_cannot_qualify_even_with_all_passes_or_supply_another_attempt(self):
        fixture = self.candidate()
        fixture.write_packages(attempt=2)
        target = next(iter(build.TARGETS))
        self.package_step(fixture, target)
        path = fixture.package_receipt(target)
        record = evidence.read_json(path)
        for case in record["suite"]["cases"]:
            case["outcome"] = "passed"
        fixtures.write_json(path, record)
        report = self.verify()
        self.assertFalse(report["qualified"])
        self.assertEqual(fixtures.codes(report), ["packages/check-failed"])
        record["suite"]["installed"]["version"] = "0.50.0"
        for field, value in (("workflow_run", dict(record["workflow_run"], run_attempt=1)),
                             ("target", list(build.TARGETS)[1]), ("commit", fixtures.OTHER)):
            with self.subTest(field=field):
                fixtures.write_json(path, dict(record, **{field: value}))
                report = self.verify()
                self.assertEqual(report["skew"], [])
                self.assertFalse(report["qualified"])
                self.assertNotIn(target, report["archive_evidence"]["archives"])

    def test_a_wrong_target_is_reported_even_when_the_short_identity_matches(self):
        fixture = self.candidate(version="0.50.0")
        target = next(iter(build.TARGETS))
        self.package_step(fixture, target, "target")
        report = self.verify()
        self.assertEqual(len(report["skew"]), 4)
        self.assertNotIn("suite/regression", fixtures.codes(report))
        errors = fixtures.messages(report, "suite/identity")
        self.assertTrue(any(target in item and "x86_64-unknown-linux-gnu" in item for item in errors), errors)

    def test_a_refused_install_that_changes_config_stops_before_the_update(self):
        fixture = self.candidate(version="0.50.0")
        target = next(iter(build.TARGETS))
        self.package_step(fixture, target, "install-config")
        suite = evidence.read_json(fixture.package_receipt(target))["suite"]
        outcomes = {case["name"]: case["outcome"] for case in suite["cases"]}
        self.assertEqual(outcomes["production-refusal"], "failed")
        self.assertEqual(outcomes["update-check"], "unrun")
        report = self.verify()
        self.assertNotIn("suite/identity", fixtures.codes(report))
        self.assertTrue(any("production-refusal" in m for m in fixtures.messages(report, "suite/skew")))

    def test_a_refused_update_that_changes_the_executable_reports_its_new_digest(self):
        fixture = self.candidate(version="0.50.0")
        target = next(iter(build.TARGETS))
        directory = self.package_step(fixture, target, "update-bytes")
        changed_digest = build.hashlib.sha256((directory / "norn").read_bytes() + b"\n").hexdigest()
        report = self.verify()
        self.assertTrue(any(changed_digest in m for m in fixtures.messages(report, "suite/identity")))
        self.assertTrue(any("update-check" in m for m in fixtures.messages(report, "suite/skew")))

    def test_a_failed_version_probe_identifies_the_copy_without_losing_skew(self):
        fixture = self.candidate(version="0.50.0")
        installed, updated = list(build.TARGETS)[:2]
        self.package_step(fixture, installed, "installed-version")
        self.package_step(fixture, updated, "updated-mode")
        report = self.verify()
        self.assertEqual(len(report["skew"]), 4)
        self.assertNotIn("suite/regression", fixtures.codes(report))
        errors = fixtures.messages(report, "suite/identity")
        self.assertTrue(any(installed in m and "installed --version exited 7" in m for m in errors), errors)
        self.assertTrue(any(updated in m and "updated --version could not run" in m for m in errors), errors)

    def test_invalid_json_from_either_copy_preserves_the_unpacked_version_and_identity_failure(self):
        fixture = self.candidate(version="0.50.0")
        installed, updated = list(build.TARGETS)[:2]
        self.package_step(fixture, installed, "installed-json")
        self.package_step(fixture, updated, "updated-json")
        report = self.verify()
        self.assertFalse(report["qualified"])
        self.assertEqual(len(report["skew"]), 4)
        errors = fixtures.messages(report, "suite/identity")
        for target, label in ((installed, "installed"), (updated, "updated")):
            self.assertTrue(any(target in m and f"{label} --version" in m for m in errors), errors)

    def test_copy_read_failures_also_report_identity_under_skew(self):
        fixture = self.candidate(version="0.50.0")
        cases = [("missing-copy", "installed"), ("unreadable-update", "updated"),
                 ("unreadable-after-refusal", "refused install")]
        for target, (failure, _) in zip(build.TARGETS, cases):
            self.package_step(fixture, target, failure)
        report = self.verify()
        self.assertFalse(report["qualified"])
        self.assertEqual(len(report["skew"]), 4)
        errors = fixtures.messages(report, "suite/identity")
        for target, (_, label) in zip(build.TARGETS, cases):
            self.assertTrue(any(target in m and label in m for m in errors), errors)

    def test_a_wrong_install_is_reported_beside_the_unpacked_executables_version_skew(self):
        fixture = self.candidate(version="0.50.0")
        target = next(iter(build.TARGETS))
        self.package_step(fixture, target, "wrong-copy")
        report = self.verify()
        self.assertFalse(report["qualified"])
        self.assertNotIn("suite/regression", fixtures.codes(report))
        self.assertEqual(len(report["skew"]), 4)
        errors = fixtures.messages(report, "suite/identity")
        self.assertTrue(any(target in item and "installed copy" in item for item in errors), errors)

    def test_bad_metadata_stops_both_workflows_before_the_first_download(self):
        fixture = self.candidate()
        self.serve(fixture)
        listing = self.run_api / "artifacts?per_page=100"
        artifacts = evidence.read_json(listing)["artifacts"]
        for workflow in ("nightly", "promote-stable"):
            for reason, rows in [
                    ("ambiguous-artifact", artifacts + [dict(artifacts[0], id=999)]),
                    ("mixed-attempts", artifacts + [dict(artifacts[0], id=200,
                                                        name="package-aarch64-apple-darwin-2")]),
                    ("missing-artifact", artifacts[:-1]),
                    ("artifact-run", artifacts[:-1] + [dict(artifacts[-1], workflow_run={"id": 999})]),
                    ("expired", artifacts[:-1] + [dict(artifacts[-1], expired=True)])]:
                with self.subTest(workflow=workflow, reason=reason):
                    fixtures.write_json(listing, {"total_count": len(rows), "artifacts": rows})
                    runner = self.base / f"{workflow}-{reason}"
                    result = self.fetch(workflow, runner)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(f"[packages/{reason}]", result.stderr)
                    self.assertNotIn("/zip", (runner / "requests").read_text())

    def test_an_incomplete_download_cannot_reuse_an_earlier_receipt(self):
        fixture = self.candidate()
        self.serve(fixture)
        with zipfile.ZipFile(self.api / "artifacts/100/zip", "w") as zipped:
            zipped.writestr("receipt.json", "{}")
        result = self.fetch("nightly", self.base / "runner")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("archive and both receipts", result.stderr)

    def test_both_workflows_download_just_the_four_ids_of_the_latest_attempt(self):
        for workflow in ("nightly", "promote-stable"):
            with self.subTest(workflow=workflow):
                nightly = workflow == "nightly"
                version = "0.49.0-nightly.20261219.1" if nightly else "0.49.0"
                fixture = fixtures.Candidate(self.base / workflow, self.tree, version, stable=not nightly)
                fixture.write_packages(attempt=2)
                self.serve(fixture)
                runner = self.base / f"runner-{workflow}"
                result = self.fetch(workflow, runner)
                self.assertEqual(result.returncode, 0, result.stderr)
                requests = (runner / "requests").read_text()
                self.assertCountEqual(re.findall(r"/artifacts/(\d+)/zip", requests), ["200", "201", "202", "203"])
                downloaded = runner / "evidence"
                if not nightly:
                    for kind in ("regression", "soak"):
                        fixture.path(kind).rename(downloaded / kind)
                verdict = evidence.verify("nightly" if nightly else "stable", downloaded, fixtures.COMMIT,
                                          self.tree, fixtures.NOW)
                self.assertEqual(verdict["refusals"], [])
                for target in build.TARGETS:
                    name = build.archive_name(target)
                    self.assertEqual((downloaded / "packages" / f"package-{target}-2" / name).read_bytes(),
                                     (fixture.package_receipt(target).parent / name).read_bytes())
