"""Stable promotion: the exact tested archives, signed and tagged once, exposed only when complete.

Every promotion here runs against a simulated release destination and signs with
disposable identities generated when the test runs. In those tests the production
destination and signer are replaced with objects that fail the test if anything reaches
them. The production destination's own methods are covered apart, at the `gh` call they
go through, which a fake answers: no test reaches GitHub.
"""

import contextlib
from datetime import timedelta
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest
from unittest import mock

import build
import promote
import test_evidence as fixtures

ROOT = Path(__file__).resolve().parents[2]
COMMIT = fixtures.COMMIT
OTHER = fixtures.OTHER
NOW = fixtures.NOW
VERSION = "0.49.0"
TAG = "v0.49.0"
LEGACY_REPOSITORY_ID = 1242282804
ASSETS = sorted([build.archive_name(target) for target in build.TARGETS]
                + ["norn-release-manifest", "norn-release-manifest.sig"])
WORKFLOW = ROOT / ".github" / "workflows" / "promote-stable.yml"


class Interrupted(Exception):
    """The runner stopped: no later step of this attempt runs."""


class Interrupting:
    """A destination that stops the promotion when `operation` is called for the `at`-th time."""

    def __init__(self, inner, operation, at=1):
        self.inner, self.operation, self.at = inner, operation, at
        self.directory = inner.directory
        self.calls = {}

    def __getattr__(self, name):
        method = getattr(self.inner, name)

        def call(*args):
            self.calls[name] = self.calls.get(name, 0) + 1
            if name == self.operation and self.calls[name] == self.at:
                raise Interrupted(name)
            return method(*args)
        return call


class Corrupting:
    """A destination whose stored copy of `name` is not the bytes that were uploaded."""

    def __init__(self, inner, name):
        self.inner, self.name = inner, name
        self.directory = inner.directory

    def __getattr__(self, attribute):
        return getattr(self.inner, attribute)

    def download(self, tag, name, path):
        self.inner.download(tag, name, path)
        if name == self.name:
            Path(path).write_bytes(Path(path).read_bytes() + b"x")


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name)
        self.tree = fixtures.provisioned_tree(self.base / "tree")
        self.evidence = fixtures.Candidate(self.base / "evidence", self.tree)
        self.blockers = self.base / "blockers.json"
        self.write_blockers([])
        self.destination = promote.SimulatedDestination.create(self.base / "destination")
        # Nothing may reach the production destination or signer in any test.
        self.github = self.enterContext(mock.patch.object(promote, "GitHubDestination"))
        self.production_signer = self.enterContext(mock.patch.object(promote, "production_signer"))
        self.addCleanup(self.assert_production_untouched)

    def assert_production_untouched(self):
        self.assertEqual(self.github.mock_calls, [])
        self.assertEqual(self.production_signer.mock_calls, [])

    def write_blockers(self, blockers, **fields):
        record = {"format": 1, "kind": "norn-release-blockers", "candidate": COMMIT, "blockers": blockers}
        record.update(fields)
        self.blockers.write_text(json.dumps(record))

    def selection(self, **fields):
        values = {"candidate": COMMIT, "version": VERSION, "regression_run": 900, "soak_run": 901,
                  "package_run": 902, "blockers": self.blockers}
        values.update(fields)
        return promote.Selection(**values)

    def context(self, tree=None, clock=None, ancestors=(OTHER,)):
        return promote.Context(tree=tree or self.tree, root=ROOT, clock=clock or (lambda: NOW),
                               is_ancestor=lambda commit, candidate: commit in ancestors)

    def rehearse(self, destination=None, selection=None, **context):
        return promote.rehearse(selection or self.selection(), self.base / "evidence",
                                destination or self.destination, self.context(**context))

    def archive_of(self, target):
        return self.evidence.package_receipt(target).parent / build.archive_name(target)

    def state(self):
        """The simulated destination as a reader sees it, reloaded from disk."""
        return promote.SimulatedDestination(self.base / "destination")

    def assert_nothing_written(self):
        state = self.state()
        self.assertIsNone(state.tag(TAG))
        self.assertIsNone(state.release(TAG))

    def assert_complete_release(self):
        state = self.state()
        self.assertEqual(state.tag(TAG), COMMIT)
        self.assertEqual(state.release(TAG), {"draft": False, "prerelease": False, "assets": ASSETS})
        downloaded = self.base / "downloaded"
        downloaded.mkdir(exist_ok=True)
        for name in ASSETS:
            state.download(TAG, name, downloaded / name)
        for target in build.TARGETS:
            self.assertEqual((downloaded / build.archive_name(target)).read_bytes(),
                             self.archive_of(target).read_bytes())
        return downloaded


def codes(report):
    return [item["code"] for item in report["refusals"]]


def messages(report, code):
    return [item["message"] for item in report["refusals"] if item["code"] == code]


class PromotionTests(Fixture):
    def test_a_rehearsal_publishes_the_exact_archive_ofs_with_a_signed_manifest(self):
        report = self.rehearse()
        self.assertEqual(report["refusals"], [])
        self.assertTrue(report["promoted"])
        self.assertEqual(report["mode"], "rehearsal")
        downloaded = self.assert_complete_release()
        manifest = (downloaded / "norn-release-manifest").read_text()
        records = re.findall(r"^archive (\S+) (\d+) ([0-9a-f]{64})$", manifest, re.M)
        self.assertEqual(records, [
            (build.archive_name(target), str(self.archive_of(target).stat().st_size),
             build.sha256(self.archive_of(target))) for target in build.TARGETS])
        self.assertEqual(manifest.splitlines()[4:9], [
            "class stable", f"version {VERSION}", f"tag {TAG}", f"source {COMMIT}", f"build {VERSION}+{COMMIT[:8]}"])
        # The bootstrap verifier, unchanged, accepts the release for every target under the
        # rehearsal's own identities.
        verifier = self.base / "verifier"
        verifier.mkdir()
        shutil.copy2(ROOT / "scripts" / "release" / "bootstrap-verify.sh", verifier)
        build.Disposable(self.base / "destination" / "signing").trust_directory(verifier / "trust")
        for target in build.TARGETS:
            result = subprocess.run(
                ["sh", str(verifier / "bootstrap-verify.sh"), "--class", "stable", "--version", VERSION,
                 "--target", target, "--manifest", str(downloaded / "norn-release-manifest"),
                 "--signature", str(downloaded / "norn-release-manifest.sig"),
                 "--archive", str(downloaded / build.archive_name(target))], capture_output=True, text=True)
            self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(report["verified"], ASSETS)

    def test_the_promotion_path_has_no_build_step(self):
        def refuse(*_args, **_kwargs):
            raise AssertionError("the promotion path built or packaged something")
        with contextlib.ExitStack() as stack:
            for name in ("build_release", "package", "check_package", "assemble", "write_archive",
                         "generate_help", "exercise"):
                stack.enter_context(mock.patch.object(build, name, refuse))
            report = self.rehearse()
        self.assertTrue(report["promoted"])
        source = Path(promote.__file__).read_text()
        for building in ("cargo", "rustc", "build_release", "build.package", "write_archive", "assemble("):
            self.assertNotIn(building, source)

    def test_an_already_complete_publication_is_reported_and_left_alone(self):
        self.assertTrue(self.rehearse()["promoted"])
        before = json.loads((self.base / "destination" / "destination.json").read_text())
        report = self.rehearse()
        self.assertTrue(report["promoted"])
        self.assertTrue(report["already_published"])
        self.assertEqual(json.loads((self.base / "destination" / "destination.json").read_text()), before)


class EvidenceTests(Fixture):
    def test_a_rerun_between_staging_and_signing_needs_a_fresh_rehearsal(self):
        checks = iter([1, 2])

        def clock():
            if next(checks) == 2:
                self.evidence.write_packages(attempt=2)
            return NOW

        report = self.rehearse(clock=clock)
        self.assertEqual(codes(report), ["selection/changed"])
        self.assertNotIn("signed", report["steps"])
        self.assert_nothing_written()
        retry = self.rehearse()
        self.assertTrue(retry["promoted"])
        self.assertEqual(retry["archive_evidence"]["attempt"], 2)
        self.assertEqual(retry["archive_evidence"]["archives"]["aarch64-apple-darwin"]["artifact_id"], 200)
        self.assert_complete_release()

    def test_expired_evidence_is_refused_before_anything_is_written(self):
        fixtures.edit(self.evidence.path("packages", "artifacts.json"),
                      lambda listing: listing["artifacts"][0].update(expires_at="2026-12-01T00:00:00Z"))
        report = self.rehearse()
        self.assertFalse(report["promoted"])
        self.assertEqual(messages(report, "packages/expired"), [
            "artifact package-aarch64-apple-darwin-1 expired at 2026-12-01T00:00:00Z: a new qualifying run is needed"])
        self.assert_nothing_written()

    def test_evidence_that_expires_during_the_promotion_is_refused_at_the_check_before_signing(self):
        soon = (NOW + timedelta(minutes=30)).strftime("%Y-%m-%dT%H:%M:%SZ")
        fixtures.edit(self.evidence.path("packages", "artifacts.json"),
                      lambda listing: listing["artifacts"][0].update(expires_at=soon))
        times = [NOW, NOW + timedelta(hours=1)]
        report = self.rehearse(clock=iter(times).__next__)
        self.assertEqual(codes(report), ["packages/expired"])
        self.assertEqual(report["evidence_checked_at"], [t.strftime("%Y-%m-%dT%H:%M:%SZ") for t in times])
        self.assertNotIn("signed", report["steps"])
        self.assert_nothing_written()

    def test_an_unqualified_candidate_is_refused(self):
        tree = fixtures.without_roots(self.tree)
        fixtures.Candidate(self.base / "unqualified", tree)
        shutil.rmtree(self.base / "evidence")
        (self.base / "unqualified").rename(self.base / "evidence")
        report = self.rehearse(tree=tree)
        self.assertEqual(messages(report, "trust/missing-production-root"), [
            "missing production root: no stable signing root is pinned",
            "missing production root: no nightly signing root is pinned"])
        self.assert_nothing_written()

    def test_incomplete_evidence_is_refused(self):
        shutil.rmtree(self.evidence.package_receipt("x86_64-unknown-linux-musl").parent)
        report = self.rehearse()
        self.assertIn("no package for x86_64-unknown-linux-musl", messages(report, "packages/missing-target"))
        self.assert_nothing_written()

    def test_evidence_from_runs_other_than_the_selected_ones_conflicts(self):
        report = self.rehearse(selection=self.selection(package_run=903))
        self.assertEqual(messages(report, "selection/run"), [
            "the selected packages run is 903, but the evidence is from run 902"])
        self.assert_nothing_written()

    def test_packages_of_another_version_than_the_selected_one_conflict(self):
        report = self.rehearse(selection=self.selection(version="0.49.1"))
        self.assertIn("aarch64-apple-darwin: the package is version 0.49.0, not the selected 0.49.1",
                      messages(report, "selection/version"))
        self.assert_nothing_written()

    def test_a_prerelease_cannot_be_promoted_as_a_stable(self):
        report = self.rehearse(selection=self.selection(version="0.49.0-nightly.20261219"))
        self.assertIn("version 0.49.0-nightly.20261219 is not a stable MAJOR.MINOR.PATCH release",
                      messages(report, "selection/version"))
        self.assert_nothing_written()


class AddressTests(Fixture):
    def test_the_legacy_repository_at_the_release_address_is_refused_before_any_tag(self):
        promote.SimulatedDestination.create(self.base / "legacy", repository_id=LEGACY_REPOSITORY_ID)
        destination = promote.SimulatedDestination(self.base / "legacy")
        report = self.rehearse(destination=destination)
        self.assertEqual(messages(report, "address/legacy"), [
            "https://github.com/dbtlr/norn/releases resolves to the legacy repository 1242282804, not the "
            "rewrite's 1314137500: the address has not moved, so nothing is tagged or published"])
        self.assertIsNone(promote.SimulatedDestination(self.base / "legacy").tag(TAG))

    def test_another_repository_at_the_release_address_is_refused(self):
        promote.SimulatedDestination.create(self.base / "other", repository_id=42)
        report = self.rehearse(destination=promote.SimulatedDestination(self.base / "other"))
        self.assertEqual(codes(report), ["address/repository"])
        self.assertIsNone(promote.SimulatedDestination(self.base / "other").tag(TAG))


class VersionTests(Fixture):
    def test_the_first_stable_must_still_be_the_next_minor_above_the_legacy_line(self):
        promote.SimulatedDestination.create(self.base / "moved", legacy=("0.48.3", "0.49.0"))
        report = self.rehearse(destination=promote.SimulatedDestination(self.base / "moved"))
        self.assertEqual(messages(report, "version/not-next-minor"), [
            "the first stable must be the next minor above the legacy line's latest release 0.49.0, "
            "which is 0.50.0, not 0.49.0: a new version needs a new candidate and evidence for its bytes"])

    def test_an_unknown_legacy_line_is_refused(self):
        promote.SimulatedDestination.create(self.base / "unknown", legacy=())
        report = self.rehearse(destination=promote.SimulatedDestination(self.base / "unknown"))
        self.assertEqual(codes(report), ["version/legacy-unknown"])


class BlockerTests(Fixture):
    def test_a_missing_blocker_record_is_refused(self):
        self.blockers.unlink()
        self.assertEqual(codes(self.rehearse()), ["blockers/missing"])
        self.assert_nothing_written()

    def test_an_undisposed_blocker_is_refused(self):
        self.write_blockers([{"id": "soak-leak", "summary": "descriptor growth", "disposition": "open"}])
        self.assertEqual(messages(self.rehearse(), "blockers/undisposed"), [
            "release blocker soak-leak has disposition 'open', not one of accepted, fixed, not-affected"])
        self.assert_nothing_written()

    def test_a_fix_outside_the_candidate_does_not_clear_its_blocker(self):
        self.write_blockers([{"id": "soak-leak", "summary": "descriptor growth", "disposition": "fixed",
                              "fixed_by": "e" * 40}])
        self.assertEqual(messages(self.rehearse(), "blockers/not-fixed"), [
            f"release blocker soak-leak is fixed by {'e' * 40}, which the candidate does not contain"])

    def test_dispositions_with_a_fix_in_the_candidate_are_accepted(self):
        self.write_blockers([
            {"id": "soak-leak", "summary": "descriptor growth", "disposition": "fixed", "fixed_by": OTHER},
            {"id": "mac-only", "summary": "a flake on another platform", "disposition": "not-affected"}])
        self.assertTrue(self.rehearse()["promoted"])

    def test_a_record_for_another_candidate_or_a_newer_format_is_refused(self):
        self.write_blockers([], candidate=OTHER)
        self.assertEqual(codes(self.rehearse()), ["blockers/stale-sha"])
        self.write_blockers([], format=2)
        self.assertEqual(codes(self.rehearse()), ["blockers/format"])


class CollisionTests(Fixture):
    def test_a_published_stable_marked_as_a_prerelease_is_not_reported_as_complete(self):
        self.assertTrue(self.rehearse()["promoted"])
        self.destination.state["releases"][TAG]["prerelease"] = True
        self.destination.save()
        before = self.state().state
        report = self.rehearse()
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertFalse(report["promoted"])
        self.assertFalse(report["already_published"])
        self.assertEqual(report["steps"], [])
        self.assertEqual(self.state().state, before)

    def test_a_stable_draft_marked_as_a_prerelease_is_left_untouched_before_signing(self):
        # A second handle saves the draft after the promoting handle opens.
        other = self.state()
        other.create_tag(TAG, COMMIT)
        other.create_draft(TAG, prerelease=True)
        archive = self.archive_of("x86_64-unknown-linux-musl")
        other.upload(TAG, archive.name, archive)
        before = self.state().state
        with mock.patch.object(promote.KeySigner, "sign", side_effect=AssertionError("signed a conflicting draft")):
            report = self.rehearse()
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertIn(f"release {TAG} has prerelease=true. A stable release requires prerelease=false",
                      report["refusals"][0]["message"])
        self.assertFalse(report["promoted"])
        self.assertEqual(report["steps"], [])
        self.assertEqual(len(report["evidence_checked_at"]), 1)
        self.assertEqual(report["archive_evidence"]["run_id"], 902)
        self.assertEqual(self.state().state, before)
        self.state().download(TAG, archive.name, self.base / "held")
        self.assertEqual((self.base / "held").read_bytes(), archive.read_bytes())

    def test_an_existing_tag_at_another_commit_is_refused_and_never_moved(self):
        self.destination.create_tag(TAG, OTHER)
        report = self.rehearse()
        self.assertEqual(messages(report, "collision/tag"), [
            f"tag {TAG} already names {OTHER}, not the candidate {COMMIT}: a published tag is never retargeted"])
        self.assertEqual(self.state().tag(TAG), OTHER)
        self.assertIsNone(self.state().release(TAG))
        self.assertNotIn("signed", report["steps"])

    def test_an_existing_release_whose_files_differ_is_refused(self):
        self.destination.create_tag(TAG, COMMIT)
        self.destination.create_draft(TAG)
        other = self.base / build.archive_name("x86_64-unknown-linux-musl")
        other.write_bytes(b"another archive")
        self.destination.upload(TAG, build.archive_name("x86_64-unknown-linux-musl"), other)
        report = self.rehearse()
        self.assertEqual(messages(report, "collision/release"), [
            f"release {TAG} already holds norn-x86_64-unknown-linux-musl.tar.xz with other bytes: "
            "it is not this candidate's publication"])
        self.assertEqual(self.state().release(TAG), {"draft": True, "prerelease": False, "assets": [other.name]})

    def test_an_unexpected_file_on_the_release_is_refused(self):
        self.destination.create_tag(TAG, COMMIT)
        self.destination.create_draft(TAG)
        extra = self.base / "notes.txt"
        extra.write_text("extra")
        self.destination.upload(TAG, "notes.txt", extra)
        self.assertEqual(codes(self.rehearse()), ["collision/release"])


class InterruptionTests(Fixture):
    def interrupted_then_retried(self, operation, at=1):
        with self.assertRaises(Interrupted):
            self.rehearse(destination=Interrupting(self.destination, operation, at))
        # Whatever the stopped attempt left is never an exposed release.
        release = self.state().release(TAG)
        self.assertTrue(release is None or release["draft"])
        retry = Interrupting(promote.SimulatedDestination(self.base / "destination"), "none")
        report = self.rehearse(destination=retry)
        self.assertEqual(report["refusals"], [])
        self.assertTrue(report["promoted"])
        self.assert_complete_release()
        return report, retry

    def test_a_promotion_stopped_after_signing_completes_on_retry(self):
        report, retry = self.interrupted_then_retried("create_tag")
        self.assertEqual(retry.calls.get("create_tag"), 1)

    def test_a_promotion_stopped_after_the_tag_completes_without_retagging(self):
        report, retry = self.interrupted_then_retried("create_draft")
        self.assertNotIn("create_tag", retry.calls)
        self.assertIn(f"tag {TAG} already names the candidate", report["steps"])

    def test_a_promotion_stopped_after_a_partial_upload_completes_the_matching_release(self):
        with self.assertRaises(Interrupted):
            self.rehearse(destination=Interrupting(self.destination, "upload", at=3))
        self.assertEqual(len(self.state().release(TAG)["assets"]), 2)
        self.assertTrue(self.state().release(TAG)["draft"])
        retry = Interrupting(promote.SimulatedDestination(self.base / "destination"), "none")
        report = self.rehearse(destination=retry)
        self.assertTrue(report["promoted"])
        self.assertEqual(retry.calls.get("upload"), 4)
        self.assertNotIn("create_tag", retry.calls)
        self.assert_complete_release()

    def test_a_promotion_stopped_before_publishing_leaves_a_draft_and_completes_on_retry(self):
        self.interrupted_then_retried("publish")


class CompletenessTests(Fixture):
    def test_a_wrong_flag_takes_priority_over_an_unexpected_asset_on_upload_and_retry(self):
        upload = self.destination.upload

        def change_draft(tag, name, path):
            upload(tag, name, path)
            if name == ASSETS[-1]:
                self.destination.state["releases"][tag]["prerelease"] = True
                self.destination.save()
                upload(tag, "notes.txt", self.blockers)

        with mock.patch.object(self.destination, "upload", change_draft):
            report = self.rehearse()
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertEqual(codes(self.rehearse()), ["collision/prerelease"])
        release = self.state().release(TAG)
        self.assertTrue(release["draft"])
        self.assertIn("notes.txt", release["assets"])

    def test_a_stable_draft_marked_as_a_prerelease_during_upload_is_not_verified_or_exposed(self):
        upload = self.destination.upload

        def mark_prerelease(tag, name, path):
            upload(tag, name, path)
            if name == ASSETS[-1]:
                self.destination.state["releases"][tag]["prerelease"] = True
                self.destination.save()

        with mock.patch.object(self.destination, "upload", mark_prerelease):
            report = self.rehearse()
        self.assertEqual(codes(report), ["collision/prerelease"])
        self.assertFalse(report["promoted"])
        self.assertIn("signed", report["steps"])
        self.assertEqual(len(report["evidence_checked_at"]), 2)
        self.assertEqual(report["archive_evidence"]["run_id"], 902)
        self.assertEqual(report["verified"], [])
        self.assertEqual(self.state().release(TAG), {"draft": True, "prerelease": True, "assets": ASSETS})

    def test_a_file_that_does_not_verify_after_upload_keeps_the_release_unexposed(self):
        report = self.rehearse(destination=Corrupting(self.destination, "norn-x86_64-apple-darwin.tar.xz"))
        self.assertFalse(report["promoted"])
        self.assertEqual(messages(report, "publish/verify"), [
            "norn-x86_64-apple-darwin.tar.xz on the destination is not the bytes that were uploaded: "
            "the release stays a draft"])
        self.assertEqual(self.state().release(TAG)["draft"], True)

    def test_a_signer_the_verification_roots_do_not_pin_is_refused(self):
        stranger = build.Disposable(self.make("stranger"))
        verifier = self.make("verifier")
        shutil.copy2(ROOT / "scripts" / "release" / "bootstrap-verify.sh", verifier)
        build.Disposable(self.make("pinned")).trust_directory(verifier / "trust")
        report = promote.promote(self.selection(), self.base / "evidence", self.destination,
                                 promote.KeySigner(stranger.keys["stable"][0]), verifier, self.context(),
                                 "rehearsal")
        self.assertEqual(codes(report), ["signer/unpinned"])
        self.assert_nothing_written()

    def make(self, name):
        path = self.base / name
        path.mkdir()
        return path


class LockTests(Fixture):
    def test_the_tree_holds_stable_publication_locked(self):
        lock = json.loads((ROOT / "scripts" / "release" / "publication-lock.json").read_text())
        self.assertEqual((lock["format"], lock["kind"], lock["stable"]), (1, "norn-publication-lock", "locked"))
        self.assertIsNotNone(promote.lock_refusal(ROOT))

    def test_publishing_refuses_at_the_lock_before_anything_production_is_reached(self):
        overrides = {"NORN_PUBLICATION_LOCK": "open", "NORN_PROMOTION_UNLOCK": "1", "NORN_STABLE_LOCK": "open"}
        with mock.patch.dict(os.environ, overrides):
            report = promote.publish(self.selection(), self.base / "evidence", self.base / "no-key",
                                     self.context())
        self.assertFalse(report["promoted"])
        self.assertEqual(codes(report), ["lock/held"])
        self.assertEqual(report["steps"], [])
        self.assert_nothing_written()

    def test_the_publish_command_refuses_at_the_lock(self):
        arguments = ["publish", "--evidence", str(self.base / "evidence"), "--signing-key", str(self.base / "k"),
                     "--candidate", COMMIT, "--version", VERSION, "--regression-run", "900", "--soak-run", "901",
                     "--package-run", "902", "--blockers", str(self.blockers)]
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            status = promote.main(arguments)
        self.assertEqual(status, 1)
        self.assertEqual(codes(json.loads(out.getvalue())), ["lock/held"])

    def test_the_lock_command_reports_locked(self):
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(promote.main(["lock"]), 1)

    def test_only_a_known_lock_that_says_open_opens_publication(self):
        root = self.base / "locks"
        lock = root / "scripts" / "release" / "publication-lock.json"
        lock.parent.mkdir(parents=True)
        self.assertEqual(promote.lock_refusal(root),
                         "the publication lock is missing or unreadable: stable publication stays locked")
        for record in ({"format": 2, "kind": "norn-publication-lock", "stable": "open"},
                       {"format": 1, "kind": "norn-publication-lock", "stable": "unlocked"},
                       {"format": 1, "kind": "norn-publication-lock"}):
            lock.write_text(json.dumps(record))
            self.assertIsNotNone(promote.lock_refusal(root))
        lock.write_text(json.dumps({"format": 1, "kind": "norn-publication-lock", "stable": "open"}))
        self.assertIsNone(promote.lock_refusal(root))

    def test_the_driver_reads_no_environment_and_offers_no_unlock(self):
        source = Path(promote.__file__).read_text()
        self.assertNotIn("os.environ", source)
        self.assertNotIn("getenv", source)
        parser_flags = set(re.findall(r'add_argument\("(--[a-z-]+)"', source))
        self.assertEqual(parser_flags, {"--evidence", "--destination", "--signing-key", "--candidate", "--version",
                                        "--regression-run", "--soak-run", "--package-run", "--blockers"})


class SimulatedDestinationTests(unittest.TestCase):
    def test_a_format_one_draft_from_before_nightlies_is_stable(self):
        with tempfile.TemporaryDirectory() as directory:
            destination = promote.SimulatedDestination.create(Path(directory) / "d")
            destination.create_tag(TAG, COMMIT)
            destination.create_draft(TAG)
            del destination.state["releases"][TAG]["prerelease"]
            destination.save()
            retry = promote.SimulatedDestination(destination.directory)
            self.assertIs(retry.release(TAG)["prerelease"], False)
            self.assertIsNone(retry.publish(TAG))
            self.assertEqual(retry.stable_versions(), [VERSION])

    def test_a_newer_destination_format_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            promote.SimulatedDestination.create(Path(directory) / "d")
            fixtures.edit(Path(directory) / "d" / "destination.json", lambda state: state.update(format=2))
            with self.assertRaisesRegex(build.ContractError, "simulated destination format 2 is not one"):
                promote.SimulatedDestination(Path(directory) / "d")

    def test_a_tag_is_immutable_and_an_exposed_release_takes_no_upload(self):
        with tempfile.TemporaryDirectory() as directory:
            destination = promote.SimulatedDestination.create(Path(directory) / "d")
            destination.create_tag(TAG, COMMIT)
            with self.assertRaisesRegex(build.ContractError, "tag v0.49.0 already exists"):
                destination.create_tag(TAG, OTHER)
            destination.create_draft(TAG)
            destination.publish(TAG)
            with self.assertRaisesRegex(build.ContractError, "release v0.49.0 is published"):
                destination.upload(TAG, "late", Path(directory) / "d" / "destination.json")


class FakeGh:
    """Stands in for every `gh` process: records each argument vector and answers from a script.

    It replaces `subprocess.run`, the one boundary `GitHubDestination` reaches `gh` through
    (directly in `tag`, through `build.run` everywhere else). A reply is what `gh` prints
    after its own `--jq` filter has run, so a test asserts the filter text in the argument
    vector and feeds the filtered output.
    """

    def __init__(self, test):
        self.test = test
        self.calls = []
        self.replies = []

    def reply(self, stdout="", stderr="", returncode=0, effect=None):
        self.replies.append((stdout, stderr, returncode, effect))

    def __call__(self, args, check=False, text=False, capture_output=False, **kwargs):
        self.test.assertEqual(args[0], "gh", "only gh may run")
        self.test.assertTrue(text and capture_output, "gh output is captured as text")
        self.test.assertEqual(kwargs, {})
        self.calls.append(list(args))
        self.test.assertTrue(self.replies, f"no reply scripted for {args}")
        stdout, stderr, returncode, effect = self.replies.pop(0)
        if effect:
            effect(args)
        if check and returncode:
            raise subprocess.CalledProcessError(returncode, args, stdout, stderr)
        return subprocess.CompletedProcess(args, returncode, stdout, stderr)


def release_listing(*releases):
    """`gh api --paginate .../releases --jq '.[] | select(...)'` output: one JSON value per line.

    Each value is a release object of GET /repos/{owner}/{repo}/releases, trimmed to the
    fields the destination reads plus a few that surround them.
    """
    return "".join(json.dumps(release) + "\n" for release in releases)


def release_object(release_id, draft, assets, tag=TAG):
    return {"id": release_id, "tag_name": tag, "name": tag, "draft": draft, "prerelease": False,
            "target_commitish": "main", "upload_url": f"https://uploads.github.com/repos/dbtlr/norn/releases/"
            f"{release_id}/assets{{?name,label}}",
            "assets": [{"id": 9000 + index, "name": name, "state": "uploaded", "size": 1024,
                        "content_type": "application/octet-stream"} for index, name in enumerate(assets)]}


class GitHubDestinationSeamTests(unittest.TestCase):
    """The dormant production destination, held to the exact `gh` calls it makes and the replies it reads.

    No real `gh` runs and nothing reaches the network: `subprocess.run` is the fake,
    `subprocess.Popen` fails the test if anything goes around it, and PATH holds no `gh`.
    """

    API = f"repositories/{build.REPOSITORY_ID}"
    REPOSITORY = "dbtlr/norn"

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name)
        (self.base / "empty-path").mkdir()
        self.gh = FakeGh(self)
        self.enterContext(mock.patch("subprocess.run", self.gh))
        self.enterContext(mock.patch("subprocess.Popen", side_effect=AssertionError("a real process started")))
        self.enterContext(mock.patch.dict(os.environ, {"PATH": str(self.base / "empty-path")}))
        self.addCleanup(lambda: self.assertEqual(self.gh.replies, [], "every scripted reply is read"))
        self.destination = promote.GitHubDestination()

    def test_no_real_gh_is_reachable(self):
        self.assertIsNone(shutil.which("gh"))
        self.assertIs(subprocess.run, self.gh)
        self.assertIs(build.subprocess.run, self.gh)
        self.assertIs(promote.subprocess.run, self.gh)

    def test_the_release_origin_names_the_repository_and_the_api_uses_the_pinned_id(self):
        self.assertEqual(self.destination.repository, self.REPOSITORY)
        self.assertEqual(self.destination.api, self.API)
        other = promote.GitHubDestination("https://github.com/someone/fork/releases")
        self.assertEqual(other.repository, "someone/fork")
        self.assertEqual(other.api, self.API)

    def test_repository_id_reads_the_id_the_release_address_resolves_to(self):
        # GET /repos/{owner}/{repo}
        self.gh.reply(json.dumps({"id": LEGACY_REPOSITORY_ID, "node_id": "R_kgDOSomething", "name": "norn",
                                  "full_name": self.REPOSITORY, "private": False}))
        self.assertEqual(self.destination.repository_id(), LEGACY_REPOSITORY_ID)
        self.assertEqual(self.gh.calls, [["gh", "api", f"repos/{self.REPOSITORY}"]])

    def test_legacy_versions_lists_the_legacy_repositorys_published_stable_tags(self):
        # GET /repositories/{id}/releases, filtered by gh to tag_name<TAB>prerelease per release
        self.gh.reply("v0.48.3\tfalse\nv0.49.0-rc.1\ttrue\n0.40.0\tfalse\nv0.48.2\tfalse\n")
        self.assertEqual(self.destination.legacy_versions(), ["0.48.3", "0.48.2"])
        self.assertEqual(self.gh.calls, [[
            "gh", "api", "--paginate", f"repositories/{LEGACY_REPOSITORY_ID}/releases?per_page=100",
            "--jq", ".[] | select(.draft | not) | [.tag_name, .prerelease] | @tsv"]])

    def test_legacy_versions_of_a_repository_without_releases_is_empty(self):
        self.gh.reply("")
        self.assertEqual(self.destination.legacy_versions(), [])

    def test_stable_versions_leaves_out_prereleases_and_nightlies(self):
        self.gh.reply("v0.49.0\tfalse\nv0.50.0-nightly.20261201\tfalse\nv0.50.0-rc.1\ttrue\n")
        self.assertEqual(self.destination.stable_versions(), ["0.49.0"])
        self.assertEqual(self.gh.calls, [[
            "gh", "api", "--paginate", f"{self.API}/releases?per_page=100",
            "--jq", ".[] | select(.draft | not) | [.tag_name, .prerelease] | @tsv"]])

    def test_tag_reads_the_commit_an_existing_tag_points_at(self):
        # GET /repositories/{id}/git/ref/tags/{tag}, filtered by gh to .object.sha
        self.gh.reply(f"{COMMIT}\n")
        self.assertEqual(self.destination.tag(TAG), COMMIT)
        self.assertEqual(self.gh.calls, [["gh", "api", f"{self.API}/git/ref/tags/{TAG}", "--jq", ".object.sha"]])

    def test_tag_reports_a_missing_tag_as_none(self):
        self.gh.reply(stderr="gh: Not Found (HTTP 404)\n", returncode=1)
        self.assertIsNone(self.destination.tag(TAG))

    def test_tag_refuses_any_other_error(self):
        self.gh.reply(stderr="gh: Bad credentials (HTTP 401)\n", returncode=1)
        with self.assertRaisesRegex(build.ContractError, r"reading tag v0\.49\.0: gh: Bad credentials \(HTTP 401\)$"):
            self.destination.tag(TAG)

    def test_create_tag_posts_a_lightweight_ref_at_the_commit(self):
        # POST /repositories/{id}/git/refs; gh prints the created ref, which is not read
        self.gh.reply(json.dumps({"ref": f"refs/tags/{TAG}", "object": {"sha": COMMIT, "type": "commit"}}))
        self.destination.create_tag(TAG, COMMIT)
        self.assertEqual(self.gh.calls, [["gh", "api", "-X", "POST", f"{self.API}/git/refs",
                                          "-f", f"ref=refs/tags/{TAG}", "-f", f"sha={COMMIT}"]])

    def test_find_without_a_release_is_none(self):
        self.gh.reply("")
        self.assertIsNone(self.destination.find(TAG))
        self.gh.reply("\n")
        self.assertIsNone(self.destination.release(TAG))
        expected = ["gh", "api", "--paginate", f"{self.API}/releases?per_page=100",
                    "--jq", f'.[] | select(.tag_name == "{TAG}")']
        self.assertEqual(self.gh.calls, [expected, expected])

    def test_find_returns_the_one_release_with_the_tag_and_release_summarises_it(self):
        found = release_object(77, True, ["norn-release-manifest", "b.tar.gz", "a.tar.gz"])
        self.gh.reply(release_listing(found))
        self.assertEqual(self.destination.find(TAG), found)
        for prerelease in (False, True):
            with self.subTest(prerelease=prerelease):
                self.gh.reply(release_listing(dict(found, prerelease=prerelease)))
                self.assertEqual(self.destination.release(TAG), {
                    "draft": True, "prerelease": prerelease,
                    "assets": ["a.tar.gz", "b.tar.gz", "norn-release-manifest"]})

    @unittest.expectedFailure  # defect: several matches reach json.loads as "Extra data", not a refusal
    def test_find_refuses_several_drafts_that_share_the_tag_name(self):
        self.gh.reply(release_listing(release_object(77, True, []), release_object(78, True, ["a.tar.gz"])))
        with self.assertRaises(build.ContractError):
            self.destination.find(TAG)

    def test_create_draft_posts_a_draft_release_for_the_existing_tag(self):
        # POST /repositories/{id}/releases; gh prints the created release, which is not read
        self.gh.reply(json.dumps(release_object(77, True, [])))
        self.destination.create_draft(TAG)
        self.assertEqual(self.gh.calls, [["gh", "api", "-X", "POST", f"{self.API}/releases",
                                          "-f", f"tag_name={TAG}", "-f", f"name={TAG}", "-F", "draft=true"]])

    def test_upload_sends_the_file_to_the_draft_under_its_own_name(self):
        path = self.base / "norn-release-manifest"
        path.write_text("manifest")
        self.gh.reply("")
        self.destination.upload(TAG, "norn-release-manifest", path)
        self.assertEqual(self.gh.calls, [["gh", "release", "upload", TAG, str(path), "--repo", self.REPOSITORY]])

    def test_upload_refuses_a_file_whose_name_is_not_the_asset_name(self):
        path = self.base / "renamed"
        path.write_text("manifest")
        with self.assertRaisesRegex(build.ContractError, "is not named norn-release-manifest"):
            self.destination.upload(TAG, "norn-release-manifest", path)
        self.assertEqual(self.gh.calls, [])

    def test_download_fetches_exactly_one_asset_of_the_draft_to_the_path(self):
        def write_asset(args):
            directory = Path(args[args.index("--dir") + 1])
            (directory / args[args.index("--pattern") + 1]).write_bytes(b"held bytes")
        self.gh.reply("", effect=write_asset)
        target = self.base / "downloaded"
        self.destination.download(TAG, "norn-release-manifest.sig", target)
        self.assertEqual(target.read_bytes(), b"held bytes")
        [call] = self.gh.calls
        directory = call[call.index("--dir") + 1]
        self.assertEqual(call, ["gh", "release", "download", TAG, "--pattern", "norn-release-manifest.sig",
                                "--dir", directory, "--repo", self.REPOSITORY])
        self.assertFalse(Path(directory).exists(), "the download directory is temporary")

    def test_publish_exposes_the_release_found_for_the_tag_by_its_id(self):
        for tag, flag in ((TAG, False), ("v0.50.0-nightly.20261219.1", True)):
            with self.subTest(tag=tag):
                found = dict(release_object(77, True, ASSETS, tag), prerelease=flag)
                self.gh.reply(release_listing(found))
                self.gh.reply(json.dumps(dict(found, draft=False)))
                self.assertIsNone(self.destination.publish(tag))
                self.assertEqual(self.gh.calls[-2:], [
                    ["gh", "api", "--paginate", f"{self.API}/releases?per_page=100",
                     "--jq", f'.[] | select(.tag_name == "{tag}")'],
                    ["gh", "api", "-X", "PATCH", f"{self.API}/releases/77", "-F", "draft=false"]])

    def test_publish_checks_the_flag_on_the_same_read_that_supplies_the_release_id(self):
        for tag, flag in ((TAG, True), ("v0.50.0-nightly.20261219.1", False), (TAG, None)):
            with self.subTest(tag=tag, prerelease=flag):
                found = release_object(77, True, ASSETS, tag)
                found["prerelease"] = flag
                self.gh.reply(release_listing(found))
                self.assertIn(tag, self.destination.publish(tag))
        self.assertFalse(any("PATCH" in call for call in self.gh.calls))

    def test_a_failing_gh_call_surfaces_as_a_process_error(self):
        self.gh.reply(stderr="gh: Not Found (HTTP 404)\n", returncode=1)
        with self.assertRaises(subprocess.CalledProcessError):
            self.destination.repository_id()


class WorkflowTests(unittest.TestCase):
    """The protected promotion workflow: manual only, one protected environment, least permissions."""

    def text(self):
        return WORKFLOW.read_text()

    def test_it_runs_only_by_manual_dispatch(self):
        triggers = re.search(r"^on:\n((?:  .*\n|\n)*)", self.text(), re.M).group(1)
        self.assertEqual(re.findall(r"^  ([a-z_]+):", triggers, re.M), ["workflow_dispatch"])

    def test_the_checkout_holds_the_candidates_history(self):
        # A `fixed` blocker's fix must be an ancestor of the candidate, and the default
        # checkout of one commit holds no ancestor to judge that against.
        checkout = re.search(r"- uses: actions/checkout@\S+.*\n        with:\n((?:          .*\n)+)", self.text()).group(1)
        self.assertIn("          fetch-depth: 0\n", checkout)

    def test_the_job_runs_in_the_protected_environment_with_read_permissions_only(self):
        text = self.text()
        self.assertRegex(text, r"(?m)^permissions: \{\}$")
        self.assertEqual(re.findall(r"(?m)^\s+environment: (\S+)$", text), ["stable-release"])
        grants = re.findall(r"^\s+([a-z-]+): (read|write|none)$", text, re.M)
        self.assertEqual(sorted(set(grants)), [("actions", "read"), ("contents", "read")])
        self.assertIn("persist-credentials: false", text)
        self.assertNotIn("pull_request_target", text)

    def test_every_third_party_action_is_pinned_by_sha(self):
        for action in re.findall(r"uses: (\S+)", self.text()):
            self.assertRegex(action, r"^[\w-]+/[\w-]+@[0-9a-f]{40}$")

    def test_workflow_inputs_reach_scripts_only_through_the_environment(self):
        for line in re.findall(r"(?m)^\s+run: (.*)$", self.text()):
            self.assertNotIn("${{", line)
        for block in re.findall(r"(?ms)^\s+run: \|\n(.*?)(?=^\s+- |\Z)", self.text()):
            self.assertNotIn("${{", block)

    def test_the_workflow_refuses_publishing_at_the_tree_lock_before_naming_the_signing_secret(self):
        text = self.text()
        lock = text.index("promote.py lock")
        secret = text.index("secrets.NORN_STABLE_SIGNING_KEY")
        self.assertLess(lock, secret)
        self.assertIn("vars.NORN_PROMOTION_ENVIRONMENT", text)

    def test_only_the_promotion_workflow_names_the_stable_signing_authority(self):
        for workflow in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
            if workflow == WORKFLOW:
                continue
            text = workflow.read_text()
            self.assertNotIn("NORN_STABLE_SIGNING_KEY", text, workflow.name)
            self.assertNotIn("stable-release", text, workflow.name)
            self.assertNotIn("promote.py", text, workflow.name)


if __name__ == "__main__":
    unittest.main()
