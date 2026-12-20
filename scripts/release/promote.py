#!/usr/bin/env python3
"""Promote one verified candidate to a stable release: the exact tested archives, signed once.

    python3 scripts/release/promote.py rehearse --evidence DIR --destination DIR SELECTION
    python3 scripts/release/promote.py publish --evidence DIR --signing-key FILE SELECTION
    python3 scripts/release/promote.py lock

SELECTION is `--candidate SHA --version VERSION --regression-run ID --soak-run ID
--package-run ID --blockers FILE`: the maintainer's choice of one candidate, its stable
version, the three workflow runs whose evidence qualifies it, and the record of every
known release blocker's disposition. EVIDENCE is the directory `evidence.py` reads
(docs/ci.md, "Verify a release candidate").

Before anything is written, the driver revalidates: the pinned product, release origin
and rewrite repository ID; that the release address resolves to that repository and not
to the legacy one; that the version is a stable release still the next minor above the
legacy line; the blocker dispositions; the full verdict of `evidence.py`, and that its
runs and version are the selected ones; and that the signer is pinned. Then it checks
the destination for a collision, checks the evidence again, signs the manifest for the
tested bytes, creates the tag at the candidate, uploads into a draft, downloads and
verifies every file, and only then exposes the release. It never builds: every archive
it publishes is the file the package check tested, taken from the evidence.

A retry reconciles a tag at the candidate and a draft with the same release class and
file bytes. It refuses a conflicting prerelease flag and never moves a tag.

`rehearse` promotes into a simulated destination, a directory, and signs with
disposable identities kept beside it. `publish` is the production promotion. It refuses
at the publication lock in this tree (`scripts/release/publication-lock.json`) before it
reaches the production destination or signer; no option, input or environment variable
lifts the lock. `lock` prints the lock's state and exits 0 only when it is open.

The report is JSON on stdout, `"format": 1` and `"kind": "norn-stable-promotion"`. Exit 0
means the release is complete and exposed, 1 a refusal with every reason listed, and 2
that the command stopped on an error: input it could not judge at all, or a destination
call that failed, which can be after the tag, the draft or some uploads exist.
"""

import argparse
from dataclasses import dataclass, field
from datetime import datetime, timezone
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from typing import Callable

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build  # noqa: E402
from build import ContractError  # noqa: E402
import evidence  # noqa: E402

FORMAT = 1
KIND = "norn-stable-promotion"
PRODUCT = "norn"
LEGACY_REPOSITORY_ID = 1242282804
MANIFEST = "norn-release-manifest"
SIGNATURE = f"{MANIFEST}.sig"
ARCHIVES = [build.archive_name(target) for target in build.TARGETS]
ASSETS = sorted(ARCHIVES + [MANIFEST, SIGNATURE])
LOCK = Path("scripts") / "release" / "publication-lock.json"
LOCK_FORMAT = 1
LOCK_KIND = "norn-publication-lock"
# The author GitHub records on a release that a workflow's own token creates.
WORKFLOW_AUTHOR = "github-actions[bot]"
BLOCKERS_FORMAT = 1
BLOCKERS_KIND = "norn-release-blockers"
DISPOSITIONS = ("accepted", "fixed", "not-affected")
# The legacy line's latest release that a new simulated destination records. A real
# promotion reads the legacy line from the legacy repository's own release listing.
REHEARSAL_LEGACY_RELEASE = "0.48.3"


@dataclass(frozen=True)
class Selection:
    """The maintainer's choice: one candidate, its version, its evidence runs and blocker record."""
    candidate: str
    version: str
    regression_run: int
    soak_run: int
    package_run: int
    blockers: Path

    @property
    def tag(self):
        return f"v{self.version}"


@dataclass(frozen=True)
class Context:
    """What the promotion reads besides its inputs: the candidate's tree and the clock."""
    tree: dict
    root: Path = build.ROOT
    clock: Callable[[], datetime] = field(default=lambda: datetime.now(timezone.utc))
    is_ancestor: Callable[[str, str], bool] = None

    def contains(self, commit, candidate):
        if self.is_ancestor is not None:
            return self.is_ancestor(commit, candidate)
        found = subprocess.run(["git", "-C", str(self.root), "merge-base", "--is-ancestor", commit, candidate],
                               capture_output=True)
        return found.returncode == 0


# ---- the publication lock --------------------------------------------------------------------


def lock_refusal(root, channel="stable"):
    """None when the tree at `root` opens `channel` publication, else why it stays locked.

    `channel` is `stable` or `nightly`; each has its own entry in the one lock file. Only
    a lock file of a known format whose entry for the channel says `"open"` opens it. A
    missing, unreadable, newer or unexpected lock, or one with no entry for the channel,
    keeps publication locked. Nothing but the file in the tree is read.
    """
    try:
        return check_lock(root, channel)
    except ContractError as error:
        return str(error)


def nightly_lock_record(text):
    """Reject ambiguous JSON before a workflow can treat a lock as a successful check."""
    def unique_fields(pairs):
        fields = dict(pairs)
        if len(fields) != len(pairs):
            raise ContractError("duplicate field in publication lock")
        return fields

    def invalid_number(value):
        raise ContractError(f"invalid JSON number {value} in publication lock")

    lock = json.loads(text, object_pairs_hook=unique_fields, parse_constant=invalid_number)
    if not isinstance(lock, dict) or type(lock.get("format")) is not int:
        raise ContractError("the publication lock needs an integer format")
    if lock.get("nightly") not in ("locked", "open"):
        raise ContractError("the publication lock needs a nightly entry of 'locked' or 'open'")
    if "nightly_reason" in lock and not isinstance(lock["nightly_reason"], str):
        raise ContractError("the publication lock's nightly_reason must be a string")
    return lock


def check_lock(root, channel):
    """Return the lock reason or None when open. A broken check raises instead."""
    try:
        text = (Path(root) / LOCK).read_text(encoding="utf-8")
        lock = nightly_lock_record(text) if channel == "nightly" else json.loads(text)
    except (OSError, ValueError) as error:
        raise ContractError("the publication lock is missing or unreadable: "
                            f"{channel} publication stays locked") from error
    if not isinstance(lock, dict) or lock.get("format") != LOCK_FORMAT or lock.get("kind") != LOCK_KIND:
        raise ContractError(f"the publication lock is not format {LOCK_FORMAT} {LOCK_KIND}: "
                            f"{channel} publication stays locked")
    if lock.get(channel) != "open":
        # The stable entry's reason predates the nightly entry, which was added beside it.
        reason = lock.get("reason" if channel == "stable" else f"{channel}_reason")
        return f"{channel} publication is locked in this tree: {reason or 'no reason recorded'}"
    return None


# ---- destinations ----------------------------------------------------------------------------


class SimulatedDestination:
    """A release destination in a directory: what a rehearsal tags and publishes into.

    `destination.json` (format 1, kind `norn-simulated-destination`) records the
    repository ID the release address resolves to, the legacy line's releases, the
    tags and the releases with their files, which live under `assets/<tag>/`. Like
    the real destination it never moves a tag and takes no file on an exposed release.

    Added within format 1 for the nightly publication: `branches` (the commit each
    branch names), and on each release `prerelease` and `author`, the identity that
    created it, `actor` below, as GitHub records a release's author. A record without
    them has no branches, and releases that are not prereleases and have no author.
    """

    FORMAT = 1
    KIND = "norn-simulated-destination"

    def __init__(self, directory, actor=None):
        self.directory = Path(directory)
        self.reload()
        # Who writes through this handle: the workflow's token unless a test makes a hand-made release.
        self.actor = actor or WORKFLOW_AUTHOR

    def reload(self):
        state = json.loads((self.directory / "destination.json").read_text(encoding="utf-8"))
        if state.get("format") != self.FORMAT or state.get("kind") != self.KIND:
            raise ContractError(f"simulated destination format {state.get('format')!r} is not one this "
                                f"driver reads ({self.FORMAT})")
        self.state = state

    @classmethod
    def create(cls, directory, repository_id=build.REPOSITORY_ID, legacy=(REHEARSAL_LEGACY_RELEASE,), main=None):
        directory = Path(directory)
        directory.mkdir(parents=True)
        (directory / "destination.json").write_text(json.dumps({
            "format": cls.FORMAT, "kind": cls.KIND, "address_repository_id": repository_id,
            "legacy_releases": list(legacy), "branches": {"main": main} if main else {}, "tags": {},
            "releases": {}}, indent=2))
        return cls(directory)

    def head(self, branch):
        return self.state.get("branches", {}).get(branch)

    def tags(self, prefix):
        return sorted(name for name in self.state["tags"] if name.startswith(prefix))

    def releases(self):
        return [{"tag": tag, "draft": release["draft"], "prerelease": release.get("prerelease", False),
                 "author": release.get("author"), "assets": sorted(release["assets"])}
                for tag, release in self.state["releases"].items()]

    def delete_release(self, tag):
        if tag not in self.state["releases"]:
            raise ContractError(f"no release {tag} to delete")
        del self.state["releases"][tag]
        shutil.rmtree(self.directory / "assets" / tag, ignore_errors=True)
        self.save()

    def delete_tag(self, name):
        if name not in self.state["tags"]:
            raise ContractError(f"no tag {name} to delete")
        del self.state["tags"][name]
        self.save()

    def save(self):
        (self.directory / "destination.json").write_text(json.dumps(self.state, indent=2))

    def signing_directory(self):
        """The rehearsal's disposable signing authority, kept so a retry signs with the same key."""
        path = self.directory / "signing"
        path.mkdir(exist_ok=True)
        return path

    def repository_id(self):
        return self.state["address_repository_id"]

    def legacy_versions(self):
        return list(self.state["legacy_releases"])

    def stable_versions(self):
        return [tag[1:] for tag, release in self.state["releases"].items()
                if not release["draft"] and release.get("prerelease", False) is False
                and build.release_class(tag[1:]) == "stable"]

    def tag(self, name):
        self.reload()
        return self.state["tags"].get(name)

    def create_tag(self, name, commit):
        self.reload()
        if name in self.state["tags"]:
            raise ContractError(f"tag {name} already exists: a tag is immutable")
        self.state["tags"][name] = commit
        self.save()

    def release(self, tag):
        self.reload()
        release = self.state["releases"].get(tag)
        return None if release is None else {"draft": release["draft"], "prerelease": release.get("prerelease", False),
                                             "assets": sorted(release["assets"])}

    def create_draft(self, tag, prerelease=False):
        self.reload()
        if tag not in self.state["tags"] or tag in self.state["releases"]:
            raise ContractError(f"a draft for {tag} needs its tag and no release")
        self.state["releases"][tag] = {"draft": True, "prerelease": prerelease, "author": self.actor, "assets": []}
        self.save()

    def upload(self, tag, name, path):
        # Each upload saves the whole record, including flags another handle can edit.
        self.reload()
        release = self.state["releases"][tag]
        if not release["draft"]:
            raise ContractError(f"release {tag} is published: it takes no new file")
        if name in release["assets"]:
            raise ContractError(f"release {tag} already holds {name}")
        stored = self.directory / "assets" / tag / name
        stored.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, stored)
        release["assets"].append(name)
        self.save()

    def download(self, tag, name, path):
        shutil.copyfile(self.directory / "assets" / tag / name, path)

    def publish(self, tag):
        """Expose the draft, returning a refusal if its prerelease flag changed."""
        release = self.release(tag)
        if release is None:
            raise ContractError(f"no release {tag} to publish")
        refused = prerelease_refusal(tag, release["prerelease"])
        if refused:
            return refused
        self.state["releases"][tag]["draft"] = False
        self.save()


class GitHubDestination:
    """The production destination: the repository at the release origin, through `gh`.

    Dormant carrier. Its consuming layer is Graduation, which moves the release address
    to the rewrite repository and lifts the publication lock. Until then `publish`
    refuses at the lock before it constructs this class, so the current call graph never
    reaches it; the rehearsal runs the same promotion through `SimulatedDestination`.
    """

    def __init__(self, origin=build.RELEASE_ORIGIN):
        owner, name = origin.removeprefix("https://github.com/").removesuffix("/releases").split("/")
        self.repository = f"{owner}/{name}"
        self.api = f"repositories/{build.REPOSITORY_ID}"

    def gh(self, *args):
        return build.run(["gh", *args])

    def repository_id(self):
        return json.loads(self.gh("api", f"repos/{self.repository}"))["id"]

    def versions(self, repository_api, prereleases=False):
        listed = self.gh("api", "--paginate", f"{repository_api}/releases?per_page=100",
                         "--jq", ".[] | select(.draft | not) | [.tag_name, .prerelease] | @tsv")
        return [tag[1:] for tag, pre in (line.split("\t") for line in listed.splitlines())
                if tag.startswith("v") and (prereleases or pre == "false")]

    def legacy_versions(self):
        return self.versions(f"repositories/{LEGACY_REPOSITORY_ID}")

    def stable_versions(self):
        return [version for version in self.versions(self.api) if build.release_class(version) == "stable"]

    def tag(self, name):
        found = subprocess.run(["gh", "api", f"{self.api}/git/ref/tags/{name}", "--jq", ".object.sha"],
                               capture_output=True, text=True)
        if found.returncode != 0:
            if "Not Found" in found.stderr:
                return None
            raise ContractError(f"reading tag {name}: {found.stderr.strip()}")
        return found.stdout.strip()

    def create_tag(self, name, commit):
        self.gh("api", "-X", "POST", f"{self.api}/git/refs", "-f", f"ref=refs/tags/{name}", "-f", f"sha={commit}")

    def find(self, tag):
        listed = self.gh("api", "--paginate", f"{self.api}/releases?per_page=100",
                         "--jq", f'.[] | select(.tag_name == "{tag}")')
        return json.loads(listed) if listed.strip() else None

    def release(self, tag):
        found = self.find(tag)
        return None if found is None else {"draft": found["draft"], "prerelease": found.get("prerelease"),
                                           "assets": sorted(asset["name"] for asset in found["assets"])}

    def create_draft(self, tag, prerelease=False):
        # GitHub creates a release that is not a prerelease unless asked.
        marked = ["-F", "prerelease=true"] if prerelease else []
        self.gh("api", "-X", "POST", f"{self.api}/releases", "-f", f"tag_name={tag}", "-f", f"name={tag}",
                "-F", "draft=true", *marked)

    # The nightly publication's reads and its retention's deletions. They share this class's
    # dormancy: `nightly.py` refuses at the nightly entry of the same lock before it
    # constructs the class.

    def head(self, branch):
        return json.loads(self.gh("api", f"{self.api}/branches/{branch}"))["commit"]["sha"]

    def tags(self, prefix):
        listed = self.gh("api", "--paginate", f"{self.api}/git/matching-refs/tags/{prefix}", "--jq", ".[].ref")
        return sorted(line.removeprefix("refs/tags/") for line in listed.splitlines() if line)

    def releases(self):
        listed = self.gh("api", "--paginate", f"{self.api}/releases?per_page=100", "--jq",
                         ".[] | {tag: .tag_name, draft, prerelease, author: .author.login, "
                         "assets: [.assets[].name] | sort}")
        return [json.loads(line) for line in listed.splitlines() if line.strip()]

    def delete_release(self, tag):
        self.gh("api", "-X", "DELETE", f"{self.api}/releases/{self.find(tag)['id']}")

    def delete_tag(self, name):
        self.gh("api", "-X", "DELETE", f"{self.api}/git/refs/tags/{name}")

    def upload(self, tag, name, path):
        if Path(path).name != name:
            raise ContractError(f"{path} is not named {name}")
        self.gh("release", "upload", tag, str(path), "--repo", self.repository)

    def download(self, tag, name, path):
        with tempfile.TemporaryDirectory() as directory:
            self.gh("release", "download", tag, "--pattern", name, "--dir", directory, "--repo", self.repository)
            shutil.copyfile(Path(directory) / name, path)

    def publish(self, tag):
        """Check the record whose ID we expose, returning a refusal if the flag changed."""
        found = self.find(tag)
        refused = prerelease_refusal(tag, found.get("prerelease"))
        if refused:
            return refused
        self.gh("api", "-X", "PATCH", f"{self.api}/releases/{found['id']}", "-F", "draft=false")


# ---- signing ---------------------------------------------------------------------------------


class KeySigner:
    """Signs a manifest with one Ed25519 private key, as docs/release.md "The signature" shows."""

    def __init__(self, key):
        self.key = Path(key)

    def fingerprint(self):
        public = build.run(["ssh-keygen", "-y", "-f", str(self.key)]).split()
        return build.fingerprint(public[1])

    def sign(self, manifest):
        build.run(["ssh-keygen", "-q", "-Y", "sign", "-n", build.MANIFEST_NAMESPACE, "-f", str(self.key),
                   str(manifest)])
        return Path(f"{manifest}.sig")


def production_signer(key):
    """The stable signing authority's key, reached only by `publish` once the lock is lifted."""
    return KeySigner(key)


def bootstrap_verify(verifier, version, target, manifest, signature, archive):
    """None when `bootstrap-verify.sh` in `verifier`, under the `trust/` beside it, accepts
    the release for `target` in the class its version names; otherwise its refusal."""
    result = subprocess.run(
        ["sh", str(Path(verifier) / "bootstrap-verify.sh"), "--class", build.release_class(version),
         "--version", version,
         "--target", target, "--manifest", str(manifest), "--signature", str(signature), "--archive", str(archive)],
        capture_output=True, text=True, timeout=build.WAIT_SECONDS)
    return None if result.returncode == 0 else (result.stderr.strip() or f"exit {result.returncode}")


# ---- revalidation ----------------------------------------------------------------------------


def judge_selection(selection, refusals):
    if not evidence.SHA.fullmatch(selection.candidate or ""):
        refusals.add("selection/candidate", f"the candidate {selection.candidate!r} is not a full lowercase commit")
    try:
        build.check_version(selection.version)
        stable = "-" not in selection.version and "+" not in selection.version
    except ContractError:
        stable = False
    if not stable:
        refusals.add("selection/version", f"version {selection.version} is not a stable MAJOR.MINOR.PATCH release")
    for name in ("regression_run", "soak_run", "package_run"):
        value = getattr(selection, name)
        if type(value) is not int or value <= 0:
            refusals.add("selection/run", f"the selected {name.replace('_', ' ')} {value!r} is not a run ID")


def judge_identity(tree, refusals):
    """The pinned product, release origin and rewrite repository ID, as the tree compiles them."""
    pinned = {"product": PRODUCT, "release_origin": build.RELEASE_ORIGIN, "repository_id": build.REPOSITORY_ID}
    for name, value in pinned.items():
        if tree.get(name) != value:
            refusals.add("identity/pins", f"the tree's {name} is {tree.get(name)!r}, not the pinned {value!r}")


def judge_address(destination, refusals):
    found = destination.repository_id()
    if found == LEGACY_REPOSITORY_ID:
        refusals.add("address/legacy", f"{build.RELEASE_ORIGIN} resolves to the legacy repository {found}, not "
                     f"the rewrite's {build.REPOSITORY_ID}: the address has not moved, so nothing is tagged or published")
    elif found != build.REPOSITORY_ID:
        refusals.add("address/repository", f"{build.RELEASE_ORIGIN} resolves to repository {found}, not the "
                     f"rewrite's {build.REPOSITORY_ID}: a different destination needs new candidate bytes")


def stable(versions):
    return [version for version in versions if build.SEMVER.fullmatch(version) and "-" not in version]


def judge_version(selection, destination, refusals):
    """A first stable is the next minor above the legacy line's latest release; a later one
    is newer than every published stable."""
    legacy = stable(destination.legacy_versions())
    if not legacy:
        refusals.add("version/legacy-unknown", "the legacy line's releases cannot be read: the first stable's "
                     "version cannot be checked against it")
        return
    latest = max(legacy, key=evidence.precedence)
    published = [v for v in stable(destination.stable_versions()) if v != selection.version]
    try:
        chosen = evidence.precedence(selection.version)
    except ValueError:
        return  # judge_selection already refused it
    if not published:
        major, minor, _ = (int(part) for part in latest.split("."))
        expected = f"{major}.{minor + 1}.0"
        if selection.version != expected:
            refusals.add("version/not-next-minor", f"the first stable must be the next minor above the legacy line's "
                         f"latest release {latest}, which is {expected}, not {selection.version}: a new version "
                         "needs a new candidate and evidence for its bytes")
    elif chosen <= max(evidence.precedence(v) for v in published):
        refusals.add("version/regression", f"version {selection.version} is not newer than the published stable "
                     f"{max(published, key=evidence.precedence)}")


def judge_blockers(selection, context, refusals):
    """Every known release blocker has an explicit disposition; a fix is in the candidate."""
    try:
        record = json.loads(Path(selection.blockers).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        refusals.add("blockers/missing", f"no readable release blocker record at {Path(selection.blockers).name}: "
                     "record every known blocker's disposition, or an empty list")
        return
    if not isinstance(record, dict) or record.get("format") != BLOCKERS_FORMAT or record.get("kind") != BLOCKERS_KIND:
        refusals.add("blockers/format", f"the blocker record is not format {BLOCKERS_FORMAT} {BLOCKERS_KIND}")
        return
    if record.get("candidate") != selection.candidate:
        refusals.add("blockers/stale-sha", f"the blocker record is for {record.get('candidate')}, not the candidate")
    blockers = record.get("blockers")
    if not isinstance(blockers, list):
        refusals.add("blockers/format", "the blocker record holds no list of blockers")
        return
    seen = set()
    for blocker in blockers:
        name = blocker.get("id") if isinstance(blocker, dict) else None
        if not isinstance(name, str) or not name or name in seen:
            refusals.add("blockers/format", f"release blocker {name!r} has no unique id")
            continue
        seen.add(name)
        disposition = blocker.get("disposition")
        if disposition not in DISPOSITIONS:
            refusals.add("blockers/undisposed", f"release blocker {name} has disposition {disposition!r}, not one "
                         f"of {', '.join(DISPOSITIONS)}")
        elif disposition == "fixed":
            fix = blocker.get("fixed_by")
            if not evidence.SHA.fullmatch(fix or "") or not context.contains(fix, selection.candidate):
                refusals.add("blockers/not-fixed", f"release blocker {name} is fixed by {fix}, which the candidate "
                             "does not contain")


def judge_evidence(selection, directory, context, refusals, release_class="stable"):
    """The evidence verifier's verdict at this moment, and that it is the selected runs and version.

    A nightly selection names only its package run: its class needs no source evidence.
    """
    try:
        verdict = evidence.verify(release_class, directory, selection.candidate, context.tree, context.clock())
    except (ContractError, OSError, ValueError) as error:
        refusals.add("evidence/unjudged", f"the evidence could not be judged: {error}")
        return None
    for item in verdict["refusals"]:
        refusals.add(item["code"], item["message"])
    runs = {kind: (verdict["source_evidence"].get(kind), getattr(selection, f"{kind}_run"))
            for kind in ("regression", "soak") if kind in verdict["source_evidence"]}
    runs["packages"] = (verdict["archive_evidence"], selection.package_run)
    for name, (judged, selected) in runs.items():
        if judged is not None and judged["run_id"] != selected:
            refusals.add("selection/run", f"the selected {name} run is {selected}, but the evidence is from run "
                         f"{judged['run_id']}")
    packages = verdict["archive_evidence"] or {}
    for target, archive in packages.get("archives", {}).items():
        if archive["version"] != selection.version:
            refusals.add("selection/version", f"{target}: the package is version {archive['version']}, not "
                         f"the selected {selection.version}")
    return verdict


def judge_signer(signer, verifier, refusals, release_class="stable"):
    """The signing key is a root the verifier pins for this release's class, and for no
    other: a stable promotion refuses the nightly identity, and a nightly the stable one."""
    pinned = {root["fingerprint"] for root in build.trust_roots(Path(verifier) / "trust")
              if root["class"] == release_class}
    found = signer.fingerprint()
    if found not in pinned:
        refusals.add("signer/unpinned", f"the signing key {found} is not a {release_class} root the verifier pins")


# ---- the promotion ---------------------------------------------------------------------------


def stage(directory, archives, work):
    """Copies of the tested archives, each hashed again against the verdict, and their records."""
    staged, records = {}, {}
    for target in build.TARGETS:
        selected = archives[target]
        name = selected["archive"]
        copy = work / name
        shutil.copyfile(Path(directory) / "packages" / selected["artifact_name"] / name, copy)
        digest = build.sha256(copy)
        if digest != selected["sha256"]:
            raise ContractError(f"{name} changed after the evidence was verified")
        staged[name] = copy
        records[target] = (copy.stat().st_size, digest)
    return staged, records


def prerelease_refusal(tag, prerelease):
    """Require a JSON boolean for the class of the selected version, even on a retry."""
    release_class = build.release_class(tag.removeprefix("v"))
    expected = release_class == "nightly"
    if prerelease is not expected:
        return (f"release {tag} has prerelease={json.dumps(prerelease)}. A {release_class} release requires "
                f"prerelease={json.dumps(expected)}. Have the release owner resolve the mismatch before retrying.")
    return None


def judge_collision(selection, destination, local, work, refusals):
    """What the destination already holds for this tag: None, a matching partial or complete
    publication, or a collision."""
    tag = selection.tag
    existing = destination.tag(tag)
    if existing is not None and existing != selection.candidate:
        refusals.add("collision/tag", f"tag {tag} already names {existing}, not the candidate {selection.candidate}: "
                     "a published tag is never retargeted")
        return None
    release = destination.release(tag)
    if release is None:
        return None
    refused = prerelease_refusal(tag, release["prerelease"])
    if refused:
        refusals.add("collision/prerelease", refused)
        return release
    if existing is None:
        refusals.add("collision/release", f"release {tag} exists without its tag")
        return release
    held = work / "held"
    held.mkdir()
    for name in release["assets"]:
        if name not in ASSETS:
            refusals.add("collision/release", f"release {tag} holds {name}, which is not a file of this publication")
            continue
        if name not in local:
            continue  # the signature: compared once it is made
        destination.download(tag, name, held / name)
        if (held / name).read_bytes() != local[name].read_bytes():
            refusals.add("collision/release", f"release {tag} already holds {name} with other bytes: it is not this "
                         "candidate's publication")
    if not release["draft"] and release["assets"] != ASSETS:
        refusals.add("collision/release", f"release {tag} is exposed but incomplete: resolve it by hand")
    return release


def report(selection, mode, refusals, steps, **fields):
    return {"format": FORMAT, "kind": KIND, "mode": mode, "candidate": selection.candidate,
            "version": selection.version, "tag": selection.tag, "promoted": False, "already_published": False,
            "refusals": refusals.items, "steps": steps, "verified": [], "evidence_checked_at": [], **fields}


def promote(selection, directory, destination, signer, verifier, context, mode):
    """Revalidate, then sign, tag, upload, verify and expose one complete release.

    `verifier` is a directory holding `bootstrap-verify.sh` and the `trust/` it reads.
    """
    refusals = evidence.Refusals()
    steps = []
    judge_selection(selection, refusals)
    judge_identity(context.tree, refusals)
    judge_address(destination, refusals)
    judge_version(selection, destination, refusals)
    judge_blockers(selection, context, refusals)
    verdict = judge_evidence(selection, directory, context, refusals)
    judge_signer(signer, verifier, refusals)
    if refusals.items:
        return report(selection, mode, refusals, steps)
    written = write_release(selection, directory, destination, signer, verifier, staged_evidence(verdict),
                            lambda found: judge_evidence(selection, directory, context, found), refusals, steps)
    return report(selection, mode, refusals, steps, **written)


def staged_evidence(verdict):
    """Keep the package identity and completed checks even if a newer snapshot stops the write."""
    return {"evidence_checked_at": [verdict["checked_at"]], "archive_evidence": verdict["archive_evidence"]}


def write_release(selection, directory, destination, signer, verifier, evidence_fields, recheck, refusals, steps,
                  before_exposing=None):
    """Sign, tag, upload, verify and expose one complete release of the verified bytes.

    The one write path of the stable promotion and the nightly publication; the class
    comes from `selection.version`. `recheck(refusals)` judges the evidence once more
    immediately before signing and returns its verdict. `before_exposing(refusals)`, when
    given, is the caller's last check before the draft is exposed. Any refusal stops the
    write and leaves whatever was written unexposed. Returns the report fields.
    """
    packages = evidence_fields["archive_evidence"]
    with tempfile.TemporaryDirectory() as scratch:
        work = Path(scratch)
        staged, records = stage(directory, packages["archives"], work)
        # The files to publish live apart from the destination's copies under `held/`.
        local = dict(staged)
        local[MANIFEST] = work / MANIFEST
        local[MANIFEST].write_text(build.release_manifest(selection.version, selection.candidate, records))

        # A collision is refused before anything is signed: the tag, and every file but
        # the signature, which is compared once it exists.
        existing = judge_collision(selection, destination, local, work, refusals)
        if refusals.items:
            return evidence_fields
        # The evidence once more, immediately before signing: it may have expired meanwhile.
        again = recheck(refusals)
        if again is not None:
            evidence_fields["evidence_checked_at"].append(again["checked_at"])
        if refusals.items:
            return evidence_fields
        if again["archive_evidence"] != packages:
            refusals.add("selection/changed", "the package evidence changed after staging. Fetch the complete "
                         "attempt again and restart promotion")
            return evidence_fields
        local[SIGNATURE] = signer.sign(local[MANIFEST])
        steps.append("signed")
        for target in build.TARGETS:
            refused = bootstrap_verify(verifier, selection.version, target, local[MANIFEST], local[SIGNATURE],
                                       staged[build.archive_name(target)])
            if refused:
                refusals.add("publish/verify", f"{target}: the signed release does not verify before upload: {refused}")
        if existing is not None and SIGNATURE in existing["assets"]:
            destination.download(selection.tag, SIGNATURE, work / "held" / SIGNATURE)
            if (work / "held" / SIGNATURE).read_bytes() != local[SIGNATURE].read_bytes():
                refusals.add("collision/release", f"release {selection.tag} already holds {SIGNATURE} with other "
                             "bytes: it is not this candidate's publication")
        if refusals.items:
            return evidence_fields
        if existing is not None and not existing["draft"]:
            steps.append("already published")
            return {**evidence_fields, "promoted": True, "already_published": True,
                    "verified": ASSETS}

        if destination.tag(selection.tag) is None:
            destination.create_tag(selection.tag, selection.candidate)
            steps.append(f"tagged {selection.tag} at {selection.candidate}")
        else:
            steps.append(f"tag {selection.tag} already names the candidate")
        if existing is None:
            destination.create_draft(selection.tag, build.release_class(selection.version) == "nightly")
            steps.append(f"created draft {selection.tag}")
        held = set(existing["assets"]) if existing else set()
        for name in ASSETS:
            if name not in held:
                destination.upload(selection.tag, name, local[name])
                steps.append(f"uploaded {name}")

        evidence_fields["verified"] = verify_published(selection, destination, local, verifier, work, refusals)
        if not refusals.items and before_exposing is not None:
            before_exposing(refusals)
        if refusals.items:
            return evidence_fields
        refused = destination.publish(selection.tag)
        if refused:
            refusals.add("collision/prerelease", refused)
            return evidence_fields
        steps.append(f"published {selection.tag}")
        return {**evidence_fields, "promoted": True}


def verify_published(selection, destination, local, verifier, work, refusals):
    """Every file the draft holds, downloaded again: the uploaded bytes, and a release the
    bootstrap verifier accepts for every target. Returns the names that verified."""
    release = destination.release(selection.tag)
    if release is None:
        refusals.add("publish/incomplete", f"release {selection.tag} is missing after upload")
        return []
    refused = prerelease_refusal(selection.tag, release["prerelease"])
    if refused:
        refusals.add("collision/prerelease", refused)
        return []
    if release["assets"] != ASSETS:
        refusals.add("publish/incomplete", f"release {selection.tag} holds {release['assets']}, not "
                     f"{', '.join(ASSETS)}: the release stays a draft")
        return []
    downloaded = work / "downloaded"
    downloaded.mkdir()
    verified = []
    for name in ASSETS:
        destination.download(selection.tag, name, downloaded / name)
        if (downloaded / name).read_bytes() != local[name].read_bytes():
            refusals.add("publish/verify", f"{name} on the destination is not the bytes that were uploaded: the "
                         "release stays a draft")
        else:
            verified.append(name)
    if refusals.items:
        return verified
    for target in build.TARGETS:
        refused = bootstrap_verify(verifier, selection.version, target, downloaded / MANIFEST,
                                   downloaded / SIGNATURE, downloaded / build.archive_name(target))
        if refused:
            refusals.add("publish/verify", f"{target}: the uploaded release does not verify: {refused}")
    return verified if not refusals.items else []


def rehearse(selection, directory, destination, context):
    """The promotion into a simulated destination, signed with its disposable identities."""
    identities = build.Disposable(destination.signing_directory())
    with tempfile.TemporaryDirectory() as scratch:
        verifier = Path(scratch)
        shutil.copy2(Path(context.root) / "scripts" / "release" / "bootstrap-verify.sh", verifier)
        identities.trust_directory(verifier / "trust")
        return promote(selection, directory, destination, KeySigner(identities.keys["stable"][0]), verifier,
                       context, "rehearsal")


def publish(selection, directory, signing_key, context):
    """The production promotion. It stops at the tree's publication lock before it reaches
    the production destination or signer."""
    locked = lock_refusal(context.root)
    if locked is not None:
        refusals = evidence.Refusals()
        refusals.add("lock/held", locked)
        return report(selection, "publish", refusals, [])
    # Reached only after a Graduation change opens the lock in the tree.
    return promote(selection, directory, GitHubDestination(), production_signer(signing_key),
                   Path(context.root) / "scripts" / "release", context, "publish")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("lock", help="print whether this tree opens stable publication; exit 0 only when open")
    for name, text in (("rehearse", "promote into a simulated destination with disposable identities"),
                       ("publish", "the production promotion; refused while the tree's lock holds")):
        command = commands.add_parser(name, help=text)
        command.add_argument("--evidence", required=True, type=Path, help="directory of downloaded evidence")
        if name == "rehearse":
            command.add_argument("--destination", required=True, type=Path,
                                 help="simulated destination directory, created when absent")
        else:
            command.add_argument("--signing-key", required=True, type=Path, help="the stable signing key file")
        command.add_argument("--candidate", required=True, help="the full source commit SHA")
        command.add_argument("--version", required=True, help="the stable version, MAJOR.MINOR.PATCH")
        command.add_argument("--regression-run", required=True, type=int, help="the regression.yml run ID")
        command.add_argument("--soak-run", required=True, type=int, help="the serve-soak.yml run ID")
        command.add_argument("--package-run", required=True, type=int, help="the package.yml run ID")
        command.add_argument("--blockers", required=True, type=Path, help="the release blocker record")
    args = parser.parse_args(argv)
    if args.command == "lock":
        locked = lock_refusal(build.ROOT)
        print(json.dumps({"format": FORMAT, "kind": LOCK_KIND, "stable": "locked" if locked else "open",
                          "reason": locked}))
        if locked:
            print(f"promotion: {locked}", file=sys.stderr)
        return 1 if locked else 0
    selection = Selection(args.candidate, args.version, args.regression_run, args.soak_run, args.package_run,
                          args.blockers)
    context = Context(tree=evidence.this_tree())
    try:
        if args.command == "rehearse":
            if not (args.destination / "destination.json").exists():
                SimulatedDestination.create(args.destination)
            result = rehearse(selection, args.evidence, SimulatedDestination(args.destination), context)
        else:
            result = publish(selection, args.evidence, args.signing_key, context)
    except (ContractError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(json.dumps({"format": FORMAT, "kind": KIND, "mode": args.command, "error": str(error)}))
        print(f"promotion: {error}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2))
    for refusal in result["refusals"]:
        print(f"refused [{refusal['code']}]: {refusal['message']}", file=sys.stderr)
    return 0 if result["promoted"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
