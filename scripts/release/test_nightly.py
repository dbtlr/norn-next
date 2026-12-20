"""Nightly publication: changed main as one signed prerelease, independent of the canary, and 14 kept.

Every publication here runs against a simulated release destination and signs with
disposable identities generated when the test runs. The production destination and
both production signers are replaced with objects that fail the test if anything
reaches them.
"""

import contextlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from unittest import mock

import build
import evidence
import nightly
import promote
import test_evidence as fixtures

ROOT = Path(__file__).resolve().parents[2]
COMMIT = fixtures.COMMIT
OTHER = fixtures.OTHER
NOW = fixtures.NOW
STABLE = "0.49.0"
STABLE_SOURCE = "a" * 40
VERSION = "0.50.0-nightly.20261219.1"
TAG = f"v{VERSION}"
WORKFLOW_AUTHOR = "github-actions[bot]"
MAINTAINER = "a-maintainer"
ASSETS = promote.ASSETS
WORKFLOW = ROOT / ".github" / "workflows" / "nightly.yml"


def sha(number):
    return format(number, "040x")


def day(number, n=1, base="0.50.0"):
    return f"{base}-nightly.202612{number:02d}.{n}"


class Interrupted(Exception):
    """The runner stopped: no later step of this attempt runs."""


class Shared:
    """A destination handle that rereads the shared directory before every call, as a real
    destination does, and runs `hook` just before the `at`-th call of `operation`."""

    def __init__(self, directory, operation=None, at=1, hook=None):
        self.directory = Path(directory)
        self.operation, self.at, self.hook = operation, at, hook
        self.calls = {}

    def __getattr__(self, name):
        def call(*args):
            self.calls[name] = self.calls.get(name, 0) + 1
            if name == self.operation and self.calls[name] == self.at and self.hook is not None:
                self.hook()
            return getattr(promote.SimulatedDestination(self.directory), name)(*args)
        return call


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name)
        # The package suite's reference moves with the suite: a nightly toward 0.50.0 runs
        # against a 0.50.0 reference, so it is not version skew.
        self.enterContext(mock.patch.object(build, "PACKAGE_REFERENCE_VERSION", "0.50.0"))
        self.tree = fixtures.provisioned_tree(self.base / "tree")
        self.directory = self.base / "destination"
        promote.SimulatedDestination.create(self.directory, main=COMMIT)
        # Nothing may reach the production destination or either production signer.
        self.github = self.enterContext(mock.patch.object(promote, "GitHubDestination"))
        self.stable_signer = self.enterContext(mock.patch.object(promote, "production_signer"))
        self.nightly_signer = self.enterContext(mock.patch.object(nightly, "production_signer"))
        self.addCleanup(self.assert_production_untouched)

    def assert_production_untouched(self):
        self.assertEqual(self.github.mock_calls, [])
        self.assertEqual(self.stable_signer.mock_calls, [])
        self.assertEqual(self.nightly_signer.mock_calls, [])

    # ---- fixtures ------------------------------------------------------------------------------

    def evidence_for(self, commit, version=VERSION):
        directory = self.base / f"evidence-{commit[:8]}-{version}"
        if not directory.exists():
            fixtures.Candidate(directory, {**self.tree, "commit": commit}, version=version, candidate=commit,
                               stable=False)
        return directory

    def destination(self, actor=None):
        return promote.SimulatedDestination(self.directory, actor=actor)

    def identities(self):
        return build.Disposable(self.destination().signing_directory())

    def seed(self, version, commit, author=WORKFLOW_AUTHOR, signer=None, prerelease=None, draft=False,
             assets=ASSETS):
        """A release written straight into the destination, signed with the rehearsal's keys."""
        release_class = build.release_class(version)
        destination = self.destination(actor=author)
        tag = f"v{version}"
        destination.create_tag(tag, commit)
        destination.create_draft(tag, release_class == "nightly" if prerelease is None else prerelease)
        files = self.base / "seed" / version
        files.mkdir(parents=True)
        records = {}
        for target in build.TARGETS:
            archive = files / build.archive_name(target)
            archive.write_bytes(f"{version} {target}".encode())
            records[target] = (archive.stat().st_size, build.sha256(archive))
        (files / promote.MANIFEST).write_text(build.release_manifest(version, commit, records))
        self.identities().sign(signer or release_class, files / promote.MANIFEST)
        for name in assets:
            destination.upload(tag, name, files / name)
        if not draft:
            destination.publish(tag)

    def seed_stable(self, version=STABLE, commit=STABLE_SOURCE):
        self.seed(version, commit)

    def seed_nightlies(self, count, first=1):
        """`count` successful workflow-owned nightlies, one a day from December `first`."""
        for number in range(first, first + count):
            self.seed(day(number), sha(number))

    def set_main(self, commit):
        destination = self.destination()
        destination.state["branches"]["main"] = commit
        destination.save()

    def set_prerelease(self, value):
        destination = self.destination()
        destination.state["releases"][TAG]["prerelease"] = value
        destination.save()

    def context(self, commit=COMMIT):
        return promote.Context(tree={**self.tree, "commit": commit}, root=ROOT, clock=lambda: NOW,
                               is_ancestor=lambda *_: False)

    def selection(self, commit=COMMIT, version=VERSION, package_run=902):
        return nightly.Selection(commit, version, package_run)

    def rehearse(self, commit=COMMIT, version=VERSION, destination=None, evidence_directory=None):
        return nightly.rehearse(self.selection(commit, version),
                                evidence_directory or self.evidence_for(commit, version),
                                destination or self.destination(), self.context(commit))

    def select(self, commit=COMMIT):
        return nightly.rehearse_select(commit, self.destination(), self.context(commit))

    # ---- observations --------------------------------------------------------------------------

    def state_bytes(self):
        return (self.directory / "destination.json").read_bytes()

    def assert_staged_evidence(self, report, checks):
        expected = evidence.verify("nightly", self.evidence_for(COMMIT), COMMIT, self.tree, NOW)
        self.assertEqual(report.get("archive_evidence"), expected["archive_evidence"])
        self.assertEqual(report["evidence_checked_at"], [t.strftime("%Y-%m-%dT%H:%M:%SZ") for t in checks])

    def releases(self):
        return {release["tag"]: release for release in self.destination().releases()}

    def tags(self):
        return dict(self.destination().state["tags"])

    def exposed_nightlies_of(self, commit):
        destination = self.destination()
        return [tag for tag, release in self.releases().items()
                if not release["draft"] and release["prerelease"] and destination.tag(tag) == commit]

    def download(self, tag):
        downloaded = self.base / "downloaded" / tag
        downloaded.mkdir(parents=True)
        for name in ASSETS:
            self.destination().download(tag, name, downloaded / name)
        return downloaded

    def verify_with(self, release_class, version, downloaded, target="x86_64-unknown-linux-musl"):
        verifier = self.base / "verifier"
        if not verifier.exists():
            verifier.mkdir()
            shutil.copy2(ROOT / "scripts" / "release" / "bootstrap-verify.sh", verifier)
            self.identities().trust_directory(verifier / "trust")
        return subprocess.run(
            ["sh", str(verifier / "bootstrap-verify.sh"), "--class", release_class, "--version", version,
             "--target", target, "--manifest", str(downloaded / promote.MANIFEST),
             "--signature", str(downloaded / promote.SIGNATURE),
             "--archive", str(downloaded / build.archive_name(target))], capture_output=True, text=True)


def codes(report):
    return [item["code"] for item in report["refusals"]]


def messages(report, code):
    return [item["message"] for item in report["refusals"] if item["code"] == code]


def skipped(report):
    return report["skipped"] and report["skipped"]["code"]


# ---- the lock ---------------------------------------------------------------------------------


class LockTests(Fixture):
    def test_the_tree_holds_nightly_publication_locked(self):
        lock = json.loads((ROOT / "scripts" / "release" / "publication-lock.json").read_text())
        self.assertEqual((lock["format"], lock["kind"], lock["nightly"]), (1, "norn-publication-lock", "locked"))
        self.assertEqual(nightly.lock_refusal(ROOT),
                         f"nightly publication is locked in this tree: {lock['nightly_reason']}")
        # The stable entry keeps its own state and reason.
        self.assertEqual(promote.lock_refusal(ROOT), f"stable publication is locked in this tree: {lock['reason']}")

    def test_a_missing_nightly_entry_refuses_nightly_without_changing_stable(self):
        root = self.base / "locks"
        lock = root / "scripts" / "release" / "publication-lock.json"
        lock.parent.mkdir(parents=True)
        lock.write_text(json.dumps({"format": 1, "kind": "norn-publication-lock", "stable": "open"}))
        self.assertIn("nightly entry", nightly.lock_refusal(root))
        self.assertIsNone(promote.lock_refusal(root))
        for record in ({"format": 1, "kind": "norn-publication-lock", "nightly": "unlocked"},
                       {"format": 2, "kind": "norn-publication-lock", "nightly": "open"}):
            lock.write_text(json.dumps(record))
            self.assertIsNotNone(nightly.lock_refusal(root))
        lock.write_text(json.dumps({"format": 1, "kind": "norn-publication-lock", "nightly": "open"}))
        self.assertIsNone(nightly.lock_refusal(root))
        # Opening nightly never opens stable.
        self.assertIsNotNone(promote.lock_refusal(root))

    def test_publishing_and_selecting_refuse_at_the_lock_whatever_the_environment_says(self):
        self.seed_stable()
        before = self.state_bytes()
        overrides = {"NORN_PUBLICATION_LOCK": "open", "NORN_NIGHTLY_LOCK": "open", "NORN_NIGHTLY_UNLOCK": "1"}
        with mock.patch.dict(os.environ, overrides):
            report = nightly.publish(self.selection(), self.evidence_for(COMMIT), self.base / "no-key", self.context())
            selected = nightly.select_production(COMMIT, self.context())
        self.assertEqual((report["published"], codes(report), report["steps"]), (False, ["lock/held"], []))
        self.assertEqual((selected["publish"], codes(selected)), (False, ["lock/held"]))
        self.assertEqual(self.state_bytes(), before)

    def test_the_commands_refuse_at_the_lock(self):
        arguments = {
            "publish": ["publish", "--evidence", str(self.base / "evidence"), "--signing-key", str(self.base / "k"),
                        "--candidate", COMMIT, "--version", VERSION, "--package-run", "902"],
            "select": ["select", "--candidate", COMMIT]}
        for name, argv in arguments.items():
            out = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                status = nightly.main(argv)
            self.assertEqual((name, status, codes(json.loads(out.getvalue()))), (name, 1, ["lock/held"]))
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(nightly.main(["lock"]), 1)
        self.assertEqual(json.loads(out.getvalue())["nightly"], "locked")

    def test_the_driver_reads_no_environment_and_offers_no_unlock(self):
        source = Path(nightly.__file__).read_text()
        self.assertNotIn("os.environ", source)
        self.assertNotIn("getenv", source)
        flags = set(re.findall(r'add_argument\("(--[a-z-]+)"', source))
        self.assertEqual(flags, {"--candidate", "--destination", "--evidence", "--signing-key", "--version",
                                 "--package-run"})


# ---- selection --------------------------------------------------------------------------------


class SelectionTests(Fixture):
    def test_a_stable_tag_counts_as_stable_only_with_a_false_prerelease_flag(self):
        self.seed_stable()
        destination = self.destination()
        for flag in (True, None):
            with self.subTest(prerelease=flag):
                destination.state["releases"][f"v{STABLE}"]["prerelease"] = flag
                self.assertIsNone(nightly.latest_stable(destination))
                self.assertEqual(destination.stable_versions(), [])

    def test_nothing_is_selected_or_published_before_the_first_stable_release(self):
        report = self.select()
        self.assertEqual((report["publish"], skipped(report)), (False, "skip/no-stable"))
        before = self.state_bytes()
        self.assertEqual(skipped(self.rehearse()), "skip/no-stable")
        self.assertEqual(self.state_bytes(), before)

    def test_changed_main_after_the_first_stable_is_selected_at_the_next_minor_and_date(self):
        self.seed_stable()
        report = self.select()
        self.assertEqual((report["publish"], report["version"], report["refusals"]), (True, VERSION, []))

    def test_unchanged_main_publishes_nothing(self):
        self.seed_stable()
        self.seed_nightlies(2)
        self.seed(day(18), COMMIT)
        report = self.select()
        self.assertEqual(report["skipped"], {"code": "skip/unchanged",
                                             "message": f"main has not changed since nightly {day(18)}"})
        before = self.state_bytes()
        self.assertEqual(skipped(self.rehearse()), "skip/unchanged")
        self.assertEqual(self.state_bytes(), before)

    def test_the_latest_stable_snapshot_publishes_nothing(self):
        self.seed_stable(commit=COMMIT)
        self.assertEqual(self.select()["skipped"], {
            "code": "skip/latest-stable", "message": f"{COMMIT} is already published as the latest stable 0.49.0"})
        before = self.state_bytes()
        self.assertEqual(skipped(self.rehearse()), "skip/latest-stable")
        self.assertEqual(self.state_bytes(), before)

    def test_a_snapshot_already_published_as_an_older_nightly_publishes_nothing(self):
        self.seed_stable()
        self.seed(day(3), COMMIT)
        self.seed(day(4), OTHER)
        self.assertEqual(self.select()["skipped"], {
            "code": "skip/published-nightly", "message": f"{COMMIT} is already published as nightly {day(3)}"})

    def test_a_snapshot_that_is_not_the_head_of_main_is_stale(self):
        self.seed_stable()
        self.set_main(OTHER)
        self.assertEqual(skipped(self.select()), "stale/snapshot")

    def test_a_second_snapshot_on_one_day_takes_the_next_number_above_every_tag(self):
        self.seed_stable()
        # Even a hand-made tag of today's form is never reused.
        self.destination().create_tag("v0.50.0-nightly.20261219.3", OTHER)
        self.assertEqual(self.select()["version"], "0.50.0-nightly.20261219.4")

    def test_the_select_command_selects_against_a_simulated_destination(self):
        self.seed_stable()
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()), \
                mock.patch.object(evidence, "this_tree", lambda: {**self.tree, "commit": COMMIT}):
            status = nightly.main(["select", "--candidate", COMMIT, "--destination", str(self.directory)])
        report = json.loads(out.getvalue())
        self.assertEqual((status, report["kind"], report["publish"]), (0, "norn-nightly-selection", True))


# ---- publication ------------------------------------------------------------------------------


class PublicationTests(Fixture):
    def setUp(self):
        super().setUp()
        self.seed_stable()

    def test_a_published_nightly_counts_as_unchanged_only_with_the_prerelease_flag(self):
        self.assertTrue(self.rehearse()["published"])
        self.assertEqual(skipped(self.rehearse()), "skip/unchanged")
        for flag in (False, 1):
            with self.subTest(prerelease=flag):
                self.set_prerelease(flag)
                before = self.state_bytes()
                report = self.rehearse()
                self.assertEqual(codes(report), ["collision/prerelease"])
                self.assertIsNone(report["skipped"])
                self.assertFalse(report["already_published"])
                self.assertFalse(report["published"])
                self.assertEqual((report["steps"], report["pruned"], report["kept"]), ([], [], []))
                self.assertEqual(self.state_bytes(), before)

    def test_a_rehearsal_publishes_one_signed_prerelease_with_the_full_commit(self):
        report = self.rehearse()
        self.assertEqual((report["refusals"], report["published"], report["mode"]), ([], True, "rehearsal"))
        self.assertEqual(self.releases()[TAG], {"tag": TAG, "draft": False, "prerelease": True,
                                                "author": WORKFLOW_AUTHOR, "assets": ASSETS})
        self.assertEqual(self.destination().tag(TAG), COMMIT)
        downloaded = self.download(TAG)
        manifest = (downloaded / promote.MANIFEST).read_text().splitlines()
        self.assertEqual(manifest[4:9], ["class nightly", f"version {VERSION}", f"tag {TAG}", f"source {COMMIT}",
                                         f"build {VERSION}+{COMMIT[:8]}"])
        for target in build.TARGETS:
            self.assertEqual((downloaded / build.archive_name(target)).read_bytes(),
                             (self.evidence_for(COMMIT) / "packages" / f"package-{target}-1" /
                              build.archive_name(target)).read_bytes())
        verified = self.verify_with("nightly", VERSION, downloaded)
        self.assertEqual((verified.returncode, verified.stderr), (0, ""))

    def test_the_nightly_needs_no_regression_or_soak_and_never_reads_them(self):
        def refuse(*_args, **_kwargs):
            raise AssertionError("the nightly read regression or soak evidence")
        with mock.patch.object(evidence, "judge_regression", refuse), mock.patch.object(evidence, "judge_soak", refuse):
            self.assertTrue(self.rehearse()["published"])

    def test_the_publication_path_has_no_build_step(self):
        def refuse(*_args, **_kwargs):
            raise AssertionError("the nightly path built or packaged something")
        tested = self.evidence_for(COMMIT)
        with contextlib.ExitStack() as stack:
            for name in ("build_release", "package", "check_package", "assemble", "write_archive", "exercise"):
                stack.enter_context(mock.patch.object(build, name, refuse))
            self.assertTrue(self.rehearse(evidence_directory=tested)["published"])
        source = Path(nightly.__file__).read_text()
        for building in ("cargo", "rustc", "build_release", "build.package", "write_archive", "assemble("):
            self.assertNotIn(building, source)

    def test_a_stable_version_cannot_be_published_as_a_nightly(self):
        report = self.rehearse(version="0.50.0")
        self.assertEqual(messages(report, "selection/version"), [
            "version 0.50.0 is not a nightly MAJOR.MINOR.0-nightly.YYYYMMDD.N version"])
        self.assertNotIn("v0.50.0", self.tags())


class NewSnapshotTests(Fixture):
    def setUp(self):
        super().setUp()
        self.seed_stable()

    def test_a_new_snapshot_during_the_upload_keeps_the_older_one_unexposed(self):
        # Main moves while the older run uploads; its last check before exposing sees it.
        destination = Shared(self.directory, "upload", at=3, hook=lambda: self.set_main(OTHER))
        times = [NOW, NOW.replace(second=1)]
        context = promote.Context(tree=self.tree, clock=iter(times).__next__)
        report = nightly.rehearse(self.selection(), self.evidence_for(COMMIT), destination, context)
        self.assertEqual((report["published"], report["refusals"]), (False, []))
        self.assertEqual(report["skipped"], {"code": "stale/snapshot", "message": (
            f"main is now {OTHER}, not {COMMIT}: a newer snapshot supersedes this run, which publishes nothing")})
        self.assertTrue(self.releases()[TAG]["draft"])
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [])
        self.assert_staged_evidence(report, times)
        self.assertEqual(report["verified"], ASSETS)

    def test_a_new_snapshot_before_signing_stops_the_older_run_before_it_writes(self):
        destination = Shared(self.directory, "head", at=2, hook=lambda: self.set_main(OTHER))
        report = self.rehearse(destination=destination)
        self.assertEqual(skipped(report), "stale/snapshot")
        self.assertNotIn("signed", report["steps"])
        self.assertNotIn(TAG, self.tags())
        self.assert_staged_evidence(report, [NOW])
        self.assertEqual(report["verified"], [])

    def test_later_uploads_preserve_a_flag_change_saved_by_another_handle(self):
        destination = self.destination()
        upload = destination.upload

        def change_after_first_upload(tag, name, path):
            upload(tag, name, path)
            if name == ASSETS[0]:
                self.set_prerelease(False)

        with mock.patch.object(destination, "upload", change_after_first_upload):
            report = self.rehearse(destination=destination)
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertFalse(report["published"])
        self.assertEqual((report["pruned"], report["kept"]), ([], []))
        release = self.releases()[TAG]
        self.assertEqual((release["draft"], release["prerelease"], release["assets"]), (True, False, ASSETS))

    def test_a_nightly_unmarked_after_verification_stays_a_draft_and_skips_retention(self):
        destination = self.destination()
        publish = destination.publish

        def changed_by_another_handle(tag):
            self.set_prerelease(False)
            return publish(tag)

        with mock.patch.object(destination, "publish", changed_by_another_handle):
            report = self.rehearse(destination=destination)
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertFalse(report["published"])
        self.assertEqual(report["verified"], ASSETS)
        self.assert_staged_evidence(report, [NOW, NOW])
        self.assertEqual((report["pruned"], report["kept"]), ([], []))
        self.assertNotIn(f"published {TAG}", report["steps"])
        release = self.releases()[TAG]
        self.assertEqual((release["draft"], release["prerelease"], release["assets"]), (True, False, ASSETS))

    def test_an_older_run_cannot_replace_or_follow_a_newer_publication(self):
        # The newer snapshot publishes first, at the day's first number.
        self.set_main(OTHER)
        self.assertTrue(self.rehearse(commit=OTHER)["published"])
        # The older run, which selected the same version before main moved, is stale.
        self.assertEqual(skipped(self.rehearse()), "stale/snapshot")
        self.assertEqual(self.destination().tag(TAG), OTHER)
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [])
        # A run selected earlier, at a version below the newest nightly, cannot follow it,
        # even when main names its snapshot again.
        self.set_main(sha(77))
        older = self.rehearse(commit=sha(77), version="0.50.0-nightly.20261218.5")
        self.assertEqual(older["skipped"], {"code": "stale/newer-nightly", "message": (
            f"nightly {VERSION} is already published: 0.50.0-nightly.20261218.5 cannot follow it")})
        self.assertNotIn("v0.50.0-nightly.20261218.5", self.tags())

    def test_a_stable_released_after_selection_makes_the_run_stale(self):
        self.seed_stable("0.50.0", sha(60))
        self.assertEqual(skipped(self.rehearse()), "stale/stable-released")
        self.assertNotIn(TAG, self.tags())


class FailedBuildTests(Fixture):
    def setUp(self):
        super().setUp()
        self.seed_stable()
        self.seed(day(18), OTHER)

    def test_a_failed_package_exposes_nothing_and_the_retry_publishes_once(self):
        failed = self.base / "failed"
        shutil.copytree(self.evidence_for(COMMIT), failed)
        fixtures.edit(failed / "packages" / "jobs.json", lambda jobs: jobs["jobs"][2].update(conclusion="failure"))
        report = self.rehearse(evidence_directory=failed)
        self.assertEqual((report["published"], codes(report)), (False, ["packages/failed-job"]))
        self.assertNotIn(TAG, self.tags())
        self.assertNotIn(TAG, self.releases())
        # The successful-publication marker did not move: the same snapshot is still owed.
        selected = self.select()
        self.assertEqual((selected["publish"], selected["version"]), (True, VERSION))
        retry = self.rehearse()
        self.assertEqual((retry["published"], retry["refusals"]), (True, []))
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [TAG])
        self.assertEqual(skipped(self.rehearse()), "skip/unchanged")
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [TAG])

    def test_a_swapped_archive_stops_before_signing_then_a_complete_rerun_publishes_its_own_bytes(self):
        fixture = fixtures.Candidate(self.base / "retry", self.tree, version=VERSION, stable=False)
        target = "aarch64-apple-darwin"
        first = fixture.package_receipt(target).parent / build.archive_name(target)
        fixture.write_packages(attempt=2)
        second = fixture.package_receipt(target).parent / build.archive_name(target)
        selected = second.read_bytes()
        shutil.copyfile(first, second)
        report = self.rehearse(evidence_directory=fixture.root)
        self.assertEqual(codes(report), ["packages/replaced-archive"])
        self.assertNotIn("signed", report["steps"])
        self.assertNotIn(TAG, self.tags())
        second.write_bytes(selected)
        retry = self.rehearse(evidence_directory=fixture.root)
        self.assertTrue(retry["published"])
        self.assertEqual(retry["archive_evidence"]["attempt"], 2)
        self.assertEqual(retry["archive_evidence"]["archives"][target]["artifact_id"], 200)
        downloaded = self.download(TAG)
        for target in build.TARGETS:
            self.assertEqual((downloaded / build.archive_name(target)).read_bytes(),
                             (fixture.package_receipt(target).parent / build.archive_name(target)).read_bytes())

    def test_a_missing_package_target_is_refused(self):
        partial = self.base / "partial"
        shutil.copytree(self.evidence_for(COMMIT), partial)
        shutil.rmtree(partial / "packages" / "package-aarch64-apple-darwin-1")
        report = self.rehearse(evidence_directory=partial)
        self.assertIn("no package for aarch64-apple-darwin", messages(report, "packages/missing-target"))
        self.assertNotIn(TAG, self.tags())


class CanaryTests(Fixture):
    def test_a_failed_canary_neither_gates_the_nightly_nor_changes(self):
        self.seed_stable()
        with_canary = self.base / "with-canary"
        shutil.copytree(self.evidence_for(COMMIT), with_canary)
        # A failed soak of this very snapshot sits beside the package evidence.
        fixtures.Candidate(self.base / "canary", {**self.tree, "commit": COMMIT}, candidate=COMMIT)
        shutil.copytree(self.base / "canary" / "soak", with_canary / "soak")
        fixtures.edit(with_canary / "soak" / "run.json", lambda run: run.update(conclusion="failure"))
        # The canary's record of this commit: one scheduled check, cancelled before its load ran.
        history = {"runs": [dict(json.loads((with_canary / "soak" / "run.json").read_text()), event="schedule",
                                 jobs=[{"name": "serve soak", "run_id": 901, "run_attempt": 1, "head_sha": COMMIT,
                                        "status": "completed", "conclusion": "cancelled", "steps": []}])]}

        def canary():
            return evidence.SOAK.decide("schedule", COMMIT, fixtures.REPOSITORY_ID, history)
        decision = canary()
        soak = {path: path.read_bytes() for path in (with_canary / "soak").rglob("*") if path.is_file()}
        report = self.rehearse(evidence_directory=with_canary)
        self.assertEqual((report["published"], report["refusals"]), (True, []))
        # The canary still owes this commit, and its record is unchanged.
        self.assertEqual(decision, (True, f"no completed soak has tested {COMMIT}"))
        self.assertEqual(canary(), decision)
        self.assertEqual({path: path.read_bytes() for path in soak}, soak)

    def test_a_nightly_never_counts_as_a_stable(self):
        self.seed_stable()
        self.assertTrue(self.rehearse()["published"])
        self.assertEqual(self.destination().stable_versions(), [STABLE])
        self.assertEqual(nightly.latest_stable(self.destination()), {"version": STABLE, "source": STABLE_SOURCE})
        verdict = evidence.verify("stable", self.evidence_for(COMMIT), COMMIT, {**self.tree, "commit": COMMIT}, NOW)
        self.assertFalse(verdict["qualified"])


class OverlapTests(Fixture):
    def setUp(self):
        super().setUp()
        self.seed_stable()

    def other_run(self):
        self.assertTrue(self.rehearse()["published"])

    def test_a_run_overlapping_a_completed_publication_of_its_snapshot_publishes_nothing(self):
        # The other run completes just before this one's check before signing lists releases.
        report = self.rehearse(destination=Shared(self.directory, "releases", at=3, hook=self.other_run))
        self.assertEqual((report["published"], skipped(report)), (False, "skip/unchanged"))
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [TAG])

    def test_a_run_overlapping_inside_the_write_window_stops_at_the_immutable_tag(self):
        with self.assertRaisesRegex(build.ContractError, f"tag {re.escape(TAG)} already exists: a tag is immutable"):
            self.rehearse(destination=Shared(self.directory, "create_tag", hook=self.other_run))
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [TAG])
        self.assertEqual(sorted(self.releases()), ["v0.49.0", TAG])

    def test_the_workflow_serializes_publication(self):
        self.assertRegex(WORKFLOW.read_text(),
                         r"(?m)^concurrency:\n  group: nightly-publication\n  cancel-in-progress: false$")


class PartialUploadTests(Fixture):
    def setUp(self):
        super().setUp()
        self.seed_stable()

    def test_an_unmarked_nightly_draft_is_left_untouched_until_the_owner_corrects_the_flag(self):
        destination = self.destination()
        destination.create_tag(TAG, COMMIT)
        destination.create_draft(TAG, prerelease=False)
        target = "x86_64-unknown-linux-musl"
        archive = self.evidence_for(COMMIT) / "packages" / f"package-{target}-1" / build.archive_name(target)
        destination.upload(TAG, archive.name, archive)
        before = self.state_bytes()
        with mock.patch.object(promote.KeySigner, "sign", side_effect=AssertionError("signed a conflicting draft")), \
                mock.patch.object(nightly, "retain", side_effect=AssertionError("ran retention on refusal")):
            report = self.rehearse()
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertIn(f"release {TAG} has prerelease=false. A nightly release requires prerelease=true",
                      report["refusals"][0]["message"])
        self.assertFalse(report["published"])
        self.assertEqual((report["steps"], report["pruned"], report["kept"]), ([], [], []))
        self.assert_staged_evidence(report, [NOW])
        self.assertEqual(self.state_bytes(), before)
        self.destination().download(TAG, archive.name, self.base / "held")
        self.assertEqual((self.base / "held").read_bytes(), archive.read_bytes())
        self.set_prerelease(True)
        retry = self.rehearse()
        self.assertTrue(retry["published"])
        self.assertNotIn(f"uploaded {archive.name}", retry["steps"])

    def test_a_partial_upload_stays_unexposed_and_the_retry_completes_it_without_retagging(self):
        class Stop(Shared):
            def __getattr__(self, name):
                if name == "upload" and self.calls.get("upload", 0) == 2:
                    raise Interrupted(name)
                return super().__getattr__(name)
        with self.assertRaises(Interrupted):
            self.rehearse(destination=Stop(self.directory))
        release = self.releases()[TAG]
        self.assertEqual((release["draft"], len(release["assets"])), (True, 2))
        self.assertEqual(self.exposed_nightlies_of(COMMIT), [])
        retry = Shared(self.directory)
        report = self.rehearse(destination=retry)
        self.assertEqual((report["published"], report["refusals"]), (True, []))
        self.assertEqual(retry.calls.get("upload"), 4)
        self.assertNotIn("create_tag", retry.calls)
        self.assertEqual(self.releases()[TAG]["assets"], ASSETS)

    def test_a_tag_of_the_version_at_another_commit_is_a_collision_and_never_moves(self):
        self.destination().create_tag(TAG, OTHER)
        report = self.rehearse()
        self.assertEqual(messages(report, "collision/tag"), [
            f"tag {TAG} already names {OTHER}, not the candidate {COMMIT}: a published tag is never retargeted"])
        self.assertEqual(self.destination().tag(TAG), OTHER)
        self.assertNotIn(TAG, self.releases())


# ---- retention --------------------------------------------------------------------------------


class RetentionTests(Fixture):
    def interleaved(self):
        """Stable releases, unrelated tags and lookalikes between 14 owned nightlies."""
        self.seed_nightlies(7)
        self.seed_stable()
        destination = self.destination()
        destination.create_tag("v0.50.0-nightly.20261208.1", sha(208))  # a hand-made tag, no release
        destination.create_tag("docs-snapshot", sha(300))
        self.seed(day(8, 2), sha(209), author=MAINTAINER)  # signed and well formed, made by hand
        self.seed(day(8, 3), sha(210), signer="stable")  # another identity's signature
        self.seed(day(8, 4), sha(211), draft=True)  # a draft
        self.seed(day(8, 5), sha(212), assets=ASSETS[:3])  # a partial release, exposed
        self.seed_nightlies(7, first=9)
        self.seed_stable("0.49.1", sha(400))

    def test_fifteen_releases_keep_exactly_the_fourteen_newest_owned_nightlies(self):
        self.interleaved()
        tags_before, releases_before = self.tags(), self.releases()
        report = self.rehearse()
        self.assertEqual((report["published"], report["refusals"]), (True, []))
        self.assertEqual(report["pruned"], [f"v{day(1)}"])
        self.assertEqual(report["kept"], [TAG] + [f"v{day(n)}" for n in range(15, 8, -1)]
                         + [f"v{day(n)}" for n in range(7, 1, -1)])
        expected_tags = {name: commit for name, commit in tags_before.items() if name != f"v{day(1)}"}
        expected_tags[TAG] = COMMIT
        self.assertEqual(self.tags(), expected_tags)
        self.assertEqual(set(self.releases()), {tag for tag in releases_before if tag != f"v{day(1)}"} | {TAG})
        for tag in ("v0.49.0", "v0.49.1", f"v{day(8, 2)}", f"v{day(8, 3)}", f"v{day(8, 4)}", f"v{day(8, 5)}"):
            self.assertEqual(self.releases()[tag], releases_before[tag])
        self.assertFalse((self.directory / "assets" / f"v{day(1)}").exists())

    def test_exactly_fourteen_prunes_nothing(self):
        self.seed_stable()
        self.seed_nightlies(13)
        report = self.rehearse()
        self.assertEqual((report["published"], report["pruned"], len(report["kept"])), (True, [], 14))

    def test_sixteen_after_a_missed_prune_deletes_the_two_oldest(self):
        self.seed_stable()
        self.seed_nightlies(15)
        report = self.rehearse()
        self.assertEqual(report["pruned"], [f"v{day(2)}", f"v{day(1)}"])
        self.assertEqual(sorted(name for name in self.tags() if "nightly" in name),
                         sorted([TAG] + [f"v{day(n)}" for n in range(3, 16)]))

    def test_a_failed_publication_prunes_nothing(self):
        self.seed_stable()
        self.seed_nightlies(15)
        before = self.state_bytes()
        broken = self.base / "broken"
        shutil.copytree(self.evidence_for(COMMIT), broken)
        (broken / "packages" / "package-x86_64-apple-darwin-1" / "norn-x86_64-apple-darwin.tar.xz").write_bytes(b"x")
        report = self.rehearse(evidence_directory=broken)
        self.assertFalse(report["published"])
        self.assertIn("packages/replaced-archive", codes(report))
        self.assertEqual(report["pruned"], [])
        self.assertEqual(self.state_bytes(), before)

    def test_an_upload_that_does_not_verify_prunes_nothing(self):
        self.seed_stable()
        self.seed_nightlies(15)

        class Corrupting(Shared):
            def download(self, tag, name, path):
                promote.SimulatedDestination(self.directory).download(tag, name, path)
                if tag == TAG and name == promote.MANIFEST:
                    Path(path).write_bytes(Path(path).read_bytes() + b"x")
        report = self.rehearse(destination=Corrupting(self.directory))
        self.assertEqual((report["published"], codes(report), report["pruned"]), (False, ["publish/verify"], []))
        self.assertTrue(self.releases()[TAG]["draft"])
        self.assertEqual([tag for tag in self.tags() if tag.startswith("v0.50.0-nightly.202612")],
                         [f"v{day(n)}" for n in range(1, 16)] + [TAG])

    def test_an_unexposed_publication_prunes_nothing(self):
        self.seed_stable()
        self.seed_nightlies(15)
        report = self.rehearse(destination=Shared(self.directory, "upload", at=3, hook=lambda: self.set_main(OTHER)))
        self.assertEqual((report["published"], report["pruned"]), (False, []))
        self.assertEqual([tag for tag in self.tags() if tag.startswith("v0.50.0-nightly.202612")],
                         [f"v{day(n)}" for n in range(1, 16)] + [TAG])

    def test_a_nightly_older_than_the_oldest_stable_is_an_owned_nightly_like_any_other(self):
        self.seed("0.49.0-nightly.20261101.1", sha(500))
        self.seed_stable()
        self.seed_nightlies(12)
        kept = self.rehearse()
        self.assertEqual((kept["pruned"], len(kept["kept"])), ([], 14))
        self.assertIn("v0.49.0-nightly.20261101.1", kept["kept"])
        self.set_main(OTHER)
        report = self.rehearse(commit=OTHER, version="0.50.0-nightly.20261219.2")
        self.assertEqual(report["pruned"], ["v0.49.0-nightly.20261101.1"])
        self.assertEqual(self.destination().tag("v0.49.0"), STABLE_SOURCE)
        self.assertFalse(self.releases()["v0.49.0"]["draft"])

    def test_the_prune_refuses_a_list_holding_anything_ineligible_and_deletes_nothing(self):
        self.seed_stable()
        self.seed_nightlies(15)
        self.destination().create_tag("docs-snapshot", sha(300))
        destination = self.destination()
        with tempfile.TemporaryDirectory() as scratch:
            nightly.rehearsal_verifier(destination, self.context(), scratch)
            owned = nightly.owned_nightlies(destination, Path(scratch), Path(scratch) / "work")
        newest = owned[0]["tag"]
        before = self.state_bytes()
        for plan in (["v0.49.0"], ["docs-snapshot"], [f"v{day(1)}", newest], [f"v{day(1)}", f"v{day(1)}"]):
            with self.assertRaisesRegex(build.ContractError, "which is not an eligible workflow-owned nightly: "
                                                             "nothing is deleted"):
                nightly.prune(self.destination(), plan, owned, f"v{day(15)}")
            self.assertEqual(self.state_bytes(), before)
        self.assertEqual(nightly.prune(self.destination(), [f"v{day(1)}"], owned, f"v{day(15)}"), [f"v{day(1)}"])
        self.assertNotIn(f"v{day(1)}", self.tags())
        self.assertNotIn(f"v{day(1)}", self.releases())

    def test_retention_refuses_when_the_publication_is_not_a_verified_owned_nightly(self):
        owned = [{"tag": f"v{day(n)}", "version": day(n), "source": sha(n)} for n in range(15, 0, -1)]
        with self.assertRaisesRegex(build.ContractError, f"nightly {re.escape(TAG)} is not a verified workflow-owned "
                                                         "publication: nothing is pruned"):
            nightly.retention_plan(owned, TAG)


# ---- no stable authority ----------------------------------------------------------------------


class AuthorityTests(Fixture):
    def setUp(self):
        super().setUp()
        self.seed_stable()

    def test_the_nightly_refuses_the_stable_identity(self):
        with tempfile.TemporaryDirectory() as scratch:
            identities = nightly.rehearsal_verifier(self.destination(), self.context(), scratch)
            report = nightly.publish_nightly(self.selection(), self.evidence_for(COMMIT), self.destination(),
                                             promote.KeySigner(identities.keys["stable"][0]), Path(scratch),
                                             self.context(), "rehearsal")
        self.assertEqual(messages(report, "signer/unpinned"), [
            f"the signing key {identities.keys['stable'][2]} is not a nightly root the verifier pins"])
        self.assertNotIn(TAG, self.tags())

    def test_the_stable_promotion_refuses_the_nightly_identity(self):
        stable_evidence = self.base / "stable-evidence"
        fixtures.Candidate(stable_evidence, {**self.tree, "commit": COMMIT}, version="0.49.1")
        blockers = self.base / "blockers.json"
        blockers.write_text(json.dumps({"format": 1, "kind": "norn-release-blockers", "candidate": COMMIT,
                                        "blockers": []}))
        selection = promote.Selection(COMMIT, "0.49.1", 900, 901, 902, blockers)
        with tempfile.TemporaryDirectory() as scratch:
            identities = nightly.rehearsal_verifier(self.destination(), self.context(), scratch)
            report = promote.promote(selection, stable_evidence, self.destination(),
                                     promote.KeySigner(identities.keys["nightly"][0]), Path(scratch),
                                     self.context(), "rehearsal")
        self.assertEqual(messages(report, "signer/unpinned"), [
            f"the signing key {identities.keys['nightly'][2]} is not a stable root the verifier pins"])
        self.assertNotIn("v0.49.1", self.tags())

    def test_a_nightly_signature_never_verifies_as_a_stable(self):
        self.assertTrue(self.rehearse()["published"])
        self.assertEqual(self.verify_with("stable", VERSION, self.download(TAG)).returncode, 2)


class Gh:
    """Stands in for every `gh` process, through `subprocess.run`: records each argument
    vector and answers with scripted output, as `gh` prints it after its own `--jq`."""

    def __init__(self, test):
        self.test, self.calls, self.replies = test, [], []

    def reply(self, stdout=""):
        self.replies.append(stdout)

    def __call__(self, args, check=False, text=False, capture_output=False, **kwargs):
        self.test.assertEqual((args[0], text, capture_output, kwargs), ("gh", True, True, {}))
        self.calls.append(list(args))
        self.test.assertTrue(self.replies, f"no reply scripted for {args}")
        return subprocess.CompletedProcess(args, 0, self.replies.pop(0), "")


class GitHubDestinationSeamTests(unittest.TestCase):
    """The production destination's nightly reads and retention deletions, held to the exact
    `gh` calls they make and the replies they read. No real `gh` runs."""

    API = f"repositories/{build.REPOSITORY_ID}"

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        (Path(self.tmp.name) / "empty-path").mkdir()
        self.gh = Gh(self)
        self.enterContext(mock.patch("subprocess.run", self.gh))
        self.enterContext(mock.patch("subprocess.Popen", side_effect=AssertionError("a real process started")))
        self.enterContext(mock.patch.dict(os.environ, {"PATH": str(Path(self.tmp.name) / "empty-path")}))
        self.addCleanup(lambda: self.assertEqual(self.gh.replies, [], "every scripted reply is read"))
        self.destination = promote.GitHubDestination()

    def test_a_nightly_draft_is_created_as_a_prerelease(self):
        self.gh.reply("{}")
        self.destination.create_draft(TAG, True)
        self.assertEqual(self.gh.calls, [["gh", "api", "-X", "POST", f"{self.API}/releases", "-f", f"tag_name={TAG}",
                                          "-f", f"name={TAG}", "-F", "draft=true", "-F", "prerelease=true"]])

    def test_head_reads_the_commit_the_branch_names(self):
        # GET /repositories/{id}/branches/{branch}
        self.gh.reply(json.dumps({"name": "main", "commit": {"sha": COMMIT, "url": "u"}, "protected": True}))
        self.assertEqual(self.destination.head("main"), COMMIT)
        self.assertEqual(self.gh.calls, [["gh", "api", f"{self.API}/branches/main"]])

    def test_tags_lists_every_tag_with_the_prefix(self):
        # GET /repositories/{id}/git/matching-refs/tags/{prefix}, filtered by gh to each ref
        self.gh.reply("refs/tags/v0.50.0-nightly.20261219.2\nrefs/tags/v0.50.0-nightly.20261219.1\n")
        self.assertEqual(self.destination.tags("v0.50.0-nightly.20261219."),
                         ["v0.50.0-nightly.20261219.1", "v0.50.0-nightly.20261219.2"])
        self.assertEqual(self.gh.calls, [["gh", "api", "--paginate",
                                          f"{self.API}/git/matching-refs/tags/v0.50.0-nightly.20261219.", "--jq",
                                          ".[].ref"]])

    def test_releases_lists_each_release_with_its_author_and_files(self):
        listed = {"tag": TAG, "draft": False, "prerelease": True, "author": WORKFLOW_AUTHOR, "assets": ASSETS}
        self.gh.reply(json.dumps(listed) + "\n" + json.dumps(dict(listed, tag="v0.49.0", prerelease=False)) + "\n")
        self.assertEqual(self.destination.releases(), [listed, dict(listed, tag="v0.49.0", prerelease=False)])
        self.assertEqual(self.gh.calls, [["gh", "api", "--paginate", f"{self.API}/releases?per_page=100", "--jq",
                                          ".[] | {tag: .tag_name, draft, prerelease, author: .author.login, "
                                          "assets: [.assets[].name] | sort}"]])

    def test_delete_release_deletes_the_release_found_for_the_tag_by_its_id(self):
        self.gh.reply(json.dumps({"id": 77, "tag_name": TAG, "draft": False, "assets": []}) + "\n")
        self.gh.reply("")
        self.destination.delete_release(TAG)
        self.assertEqual(self.gh.calls, [
            ["gh", "api", "--paginate", f"{self.API}/releases?per_page=100", "--jq",
             f'.[] | select(.tag_name == "{TAG}")'],
            ["gh", "api", "-X", "DELETE", f"{self.API}/releases/77"]])

    def test_delete_tag_deletes_exactly_that_tag_ref(self):
        self.gh.reply("")
        self.destination.delete_tag(TAG)
        self.assertEqual(self.gh.calls, [["gh", "api", "-X", "DELETE", f"{self.API}/git/refs/tags/{TAG}"]])


class LockStepTests(unittest.TestCase):
    """Run just the workflow's lock step with a disposable tree and no credentials."""

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.lock = self.root / "scripts/release/publication-lock.json"
        self.lock.parent.mkdir(parents=True)
        for script in ("build.py", "evidence.py", "promote.py", "nightly.py"):
            shutil.copy(ROOT / "scripts/release" / script, self.lock.parent)
        for directory in ("scripts/performance", ".github/scripts"):
            (self.root / directory).mkdir(parents=True)
            for script in (ROOT / directory).glob("*.py"):
                shutil.copy(script, self.root / directory)
        # Only the interpreter and comparison tool are real. Trap any attempt to
        # dispatch, sign, write a release or tag, or perform retention.
        tools = self.root / "bin"
        tools.mkdir()
        (tools / "python3").symlink_to(sys.executable)
        (tools / "cmp").symlink_to(shutil.which("cmp"))
        for tool in ("gh", "ssh-keygen", "git"):
            trap = tools / tool
            trap.write_text('#!/bin/sh\necho "$0" >> calls\nexit 1\n')
            trap.chmod(0o755)

    def run_step(self):
        lock_job, publish_job = WORKFLOW.read_text().split("\n  publish:\n")
        self.assertNotIn("continue-on-error:", lock_job)
        self.assertIn("      open: ${{ steps.lock.outputs.open }}\n", lock_job)
        self.assertRegex(publish_job, r"(?m)^    needs: lock\n    if: needs\.lock\.outputs\.open == 'true'$")
        step = re.search(r"^        id: lock\n        run: \|\n((?:          .*\n|\n)+)", lock_job, re.M)
        output, summary = self.root / "output", self.root / "summary"
        output.write_text("")
        summary.write_text("")
        result = subprocess.run([shutil.which("bash"), "-e", "-c", textwrap.dedent(step[1])],
                                cwd=self.root, capture_output=True, text=True,
                                env={"PATH": str(self.root / "bin"), "RUNNER_TEMP": str(self.root),
                                     "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary),
                                     "PYTHONDONTWRITEBYTECODE": "1", "TMPDIR": str(self.root)})
        self.assertFalse((self.root / "calls").exists())
        return result, output.read_text(), summary.read_text()

    def assert_check_failed(self):
        result, output, summary = self.run_step()
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output, "open=false\n")
        self.assertIn("Nightly lock check failed", summary)
        self.assertIn("Nightly lock check failed", result.stderr)
        self.assertNotIn("publication is locked", summary)
        return result

    def test_missing_lock_fails_the_job(self):
        self.assertIn("missing or unreadable", self.assert_check_failed().stderr)

    def test_only_an_explicit_open_selects_publication(self):
        for state, expected in (("locked", "open=false\n"), ("open", "open=true\n")):
            with self.subTest(state=state):
                self.lock.write_text(json.dumps({"format": 1, "kind": "norn-publication-lock", "nightly": state}))
                result, output, summary = self.run_step()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(output, expected)
                if state == "locked":
                    self.assertIn("Nightly publication is locked in this tree", summary)
                else:
                    self.assertEqual(summary, "")

    def test_missing_or_invalid_nightly_entry_fails_the_job(self):
        for entry in ({}, {"nightly": "unlocked"}, {"nightly": True}, {"nightly": ["open"]}):
            with self.subTest(entry=entry):
                self.lock.write_text(json.dumps({"format": 1, "kind": "norn-publication-lock", "stable": "open",
                                                 **entry}))
                self.assert_check_failed()

    def test_unreadable_record_fails_the_job(self):
        self.lock.mkdir()
        self.assert_check_failed()

    def test_import_failure_is_not_a_lock(self):
        self.lock.write_text(json.dumps({"format": 1, "kind": "norn-publication-lock", "nightly": "locked"}))
        (self.lock.parent / "evidence.py").write_text("raise ImportError('broken evidence import')\n")
        self.assertIn("ImportError: broken evidence import", self.assert_check_failed().stderr)

    def test_failed_driver_or_invalid_output_fails_the_job(self):
        driver = self.lock.parent / "nightly.py"
        for status, data in ((1, b"locked\n"), (2, b"open\n"), (0, b""), (0, b"unlocked\n"),
                             (0, b"open\nlocked\n"), (0, b"open\n\n"), (0, b"op\x00en\n")):
            with self.subTest(status=status, data=data):
                driver.write_text(f"import sys\nsys.stdout.buffer.write({data!r})\nsys.exit({status})\n")
                self.assert_check_failed()

    def test_malformed_or_unsupported_record_fails_the_job_even_if_it_says_open(self):
        record = {"format": 1, "kind": "norn-publication-lock", "nightly": "open"}
        for fields in ({"format": 2}, {"format": True}, {"format": 1.0}, {"kind": "other"},
                       {"nightly_reason": []}, {"extra": float("nan")}):
            with self.subTest(fields=fields):
                self.lock.write_text(json.dumps({**record, **fields}))
                self.assert_check_failed()
        for data in (b"\xff", b"{", b"[]"):
            with self.subTest(data=data):
                self.lock.write_bytes(data)
                self.assert_check_failed()

    def test_conflicting_entries_are_reported_instead_of_taking_the_last(self):
        self.lock.write_text('{"format":1,"kind":"norn-publication-lock","nightly":"locked","nightly":"open"}')
        self.assertIn("duplicate field", self.assert_check_failed().stderr)


class WorkflowTests(unittest.TestCase):
    """The scheduled nightly workflow: no inputs, its own environment, no stable authority."""

    def text(self):
        return WORKFLOW.read_text()

    def test_it_runs_on_a_schedule_or_by_dispatch_with_no_inputs(self):
        triggers = re.search(r"^on:\n((?:  .*\n|\n)*)", self.text(), re.M).group(1)
        self.assertEqual(re.findall(r"^  ([a-z_]+):", triggers, re.M), ["schedule", "workflow_dispatch"])
        self.assertNotRegex(self.text(), r"(?m)^\s+inputs:")
        self.assertNotIn("${{ inputs.", self.text())
        self.assertNotIn("pull_request", self.text())

    def test_permissions_are_read_only_in_the_nightly_environment(self):
        text = self.text()
        self.assertRegex(text, r"(?m)^permissions: \{\}$")
        self.assertEqual(re.findall(r"(?m)^\s+environment: (\S+)$", text), ["nightly-release"])
        grants = re.findall(r"^\s+([a-z-]+): (read|write|none)$", text, re.M)
        self.assertEqual(sorted(set(grants)), [("actions", "read"), ("contents", "read")])
        self.assertEqual(text.count("persist-credentials: false"), text.count("actions/checkout@"))

    def test_it_names_only_the_nightly_secret_and_no_stable_authority(self):
        text = self.text()
        self.assertEqual(set(re.findall(r"secrets\.([A-Z_]+)", text)), {"NORN_NIGHTLY_SIGNING_KEY"})
        for stable in ("NORN_STABLE_SIGNING_KEY", "stable-release", "NORN_PROMOTION_ENVIRONMENT", "promote.py",
                       "promote-stable"):
            self.assertNotIn(stable, text)

    def test_only_the_nightly_workflow_names_the_nightly_signing_authority(self):
        for workflow in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
            if workflow != WORKFLOW:
                self.assertNotIn("NORN_NIGHTLY_SIGNING_KEY", workflow.read_text(), workflow.name)
                self.assertNotIn("nightly-release", workflow.read_text(), workflow.name)

    def test_every_third_party_action_is_pinned_by_sha(self):
        for action in re.findall(r"uses: (\S+)", self.text()):
            self.assertRegex(action, r"^[\w-]+/[\w-]+@[0-9a-f]{40}$")

    def test_no_expression_is_interpolated_inside_a_run_block(self):
        for line in re.findall(r"(?m)^\s+run: (.*)$", self.text()):
            self.assertNotIn("${{", line)
        for block in re.findall(r"(?ms)^\s+run: \|\n(.*?)(?=^\s+- |\Z)", self.text()):
            self.assertNotIn("${{", block)

    def test_the_lock_is_held_before_anything_is_selected_built_or_signed(self):
        text = self.text()
        text = text[text.index("\njobs:"):]
        lock = text.index("nightly.py lock")
        for later in ("nightly.py select", "package.yml", "secrets.NORN_NIGHTLY_SIGNING_KEY", "nightly.py publish"):
            self.assertLess(lock, text.index(later), later)


if __name__ == "__main__":
    unittest.main()
