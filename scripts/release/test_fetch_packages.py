"""Run the promotion workflows' package fetch steps against a local GitHub API fixture."""

import os
import re
import subprocess
import textwrap
import zipfile

import build
import evidence
import test_evidence as fixtures


class FetchTests(fixtures.Fixture):
    def setUp(self):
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
