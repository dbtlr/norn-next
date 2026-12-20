#!/usr/bin/env python3
"""Publish changed main as a signed nightly prerelease, and keep the latest 14 nightlies.

    python3 scripts/release/nightly.py lock-state
    python3 scripts/release/nightly.py lock
    python3 scripts/release/nightly.py select --candidate SHA [--destination DIR]
    python3 scripts/release/nightly.py rehearse --evidence DIR --destination DIR SELECTION
    python3 scripts/release/nightly.py publish --evidence DIR --signing-key FILE SELECTION

SELECTION is `--candidate SHA --version VERSION --package-run ID`: the main snapshot, the
nightly version `select` chose for it, and the `package.yml` run that built and checked
its four packages at that version. EVIDENCE is the directory `evidence.py nightly` reads
(docs/ci.md, "Verify a release candidate").

`select` decides whether the snapshot publishes and at which version. It skips a
snapshot that is no longer the head of main, one already published as the latest stable
or as a nightly, and every snapshot before the first stable release. A version is
`<next minor above the latest stable>-nightly.<UTC date>.<n>`, with `n` one above every
tag of that date, so it is unique and newer than every nightly before it.

`publish` checks the selection, the pinned identity and release address, the nightly
verdict of `evidence.py` (the four packages, no regression or soak) and that the signer
is a pinned nightly root and not the stable one. It then writes through the stable
promotion's own path: collision check, evidence again, signature, tag, draft prerelease,
upload, download and verification, exposure. Immediately before signing and again
before exposing, it checks that the snapshot is still the head of main and that no newer
nightly exists; a stale run stops without exposing anything. After a successful
publication, and only then, retention deletes the workflow-owned nightlies beyond the 14
newest, each with its tag.

`rehearse` runs `publish` into a simulated destination (a directory) with disposable
identities kept beside it. `select --destination DIR` selects against one. Without a
destination, `select` and `publish` read and write the production destination; both
refuse at the nightly entry of the publication lock (`scripts/release/publication-lock.json`)
before they reach it or the signer. No option, input or environment variable lifts the
lock. `lock-state` prints one word, open or locked, and fails if it cannot tell.
`lock` enforces that decision and exits 0 only when open.

Reports are JSON on stdout, `"format": 1`: `norn-nightly-selection` from `select` and
`norn-nightly-publication` from `rehearse` and `publish`. Exit 0 means a decision was
made (selected, published, or skipped with its reason), 1 a refusal with every reason
listed, and 2 that the command stopped on an error: input it could not judge at all, or
a destination call that failed, which can be after the tag, the draft or some uploads
exist.
"""

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build  # noqa: E402
from build import ContractError  # noqa: E402
import evidence  # noqa: E402
import promote  # noqa: E402

FORMAT = 1
KIND = "norn-nightly-publication"
SELECTION_KIND = "norn-nightly-selection"
CHANNEL = "nightly"
BRANCH = "main"
KEEP = 14
# The target whose archive proves a listed release's signature: one verification per release.
OWNERSHIP_TARGET = "x86_64-unknown-linux-musl"
NIGHTLY_VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.0-nightly\.([0-9]{8})\.([1-9][0-9]*)")


class Skip(Exception):
    """Nothing is published, and correctly so: the snapshot is unchanged, already
    published, superseded, or there is no stable release yet."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code, self.message = code, message


@dataclass(frozen=True)
class Selection:
    """One main snapshot, the nightly version chosen for it and the package run that built it."""
    candidate: str
    version: str
    package_run: int

    @property
    def tag(self):
        return f"v{self.version}"


def lock_refusal(root):
    """None when the tree at `root` opens nightly publication: the lock's `nightly` entry."""
    return promote.lock_refusal(root, CHANNEL)


def precedence(version):
    return evidence.precedence(version)


def base_version(stable_version):
    """The version every nightly after `stable_version` builds toward: its next minor."""
    major, minor, _ = (int(part) for part in stable_version.split("."))
    return f"{major}.{minor + 1}.0"


# ---- what the destination holds ----------------------------------------------------------------


def latest_stable(destination):
    """The newest exposed stable release as {"version", "source"}, or None before the first."""
    versions = [release["tag"][1:] for release in destination.releases()
                if not release["draft"] and release["prerelease"] is False and release["tag"].startswith("v")]
    versions = promote.stable(versions)
    if not versions:
        return None
    version = max(versions, key=precedence)
    return {"version": version, "source": destination.tag(f"v{version}")}


def manifest_source(path):
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        key, _, value = line.partition(" ")
        if key == "source":
            return value
    return None


def owned_nightlies(destination, verifier, work, verified=None):
    """Every nightly this workflow published, newest first, as {"tag", "version", "source"}.

    A release is a workflow-owned nightly only when every one of these holds:

    - it is exposed and marked a prerelease, and its tag has the nightly version form;
    - a workflow token created it (GitHub records `github-actions[bot]`, the author every
      workflow's token has, so this rules out a person's release, not another workflow's);
    - it holds exactly the six release files;
    - its manifest and signature verify under the pinned nightly root, for its own version,
      with one target's archive: the check that tells this workflow's releases apart;
    - its tag names the commit its signed manifest gives as its source.

    A tag name alone, a hand-made release, a draft, a partial release or a release
    another identity signed never counts, so retention never deletes one. `verified`, a dict
    kept for one run, remembers each (tag, source) signature verdict so a run downloads
    and verifies each listed release once.
    """
    verified = {} if verified is None else verified
    owned = []
    for release in destination.releases():
        tag = release["tag"]
        if not NIGHTLY_VERSION.fullmatch(tag.removeprefix("v")) or not tag.startswith("v"):
            continue
        if release["draft"] or release["prerelease"] is not True or release["author"] != promote.WORKFLOW_AUTHOR \
                or release["assets"] != promote.ASSETS:
            continue
        source = destination.tag(tag)
        if source is None:
            continue
        if (tag, source) not in verified:
            verified[(tag, source)] = signed_by_nightly(destination, verifier, Path(work) / tag, tag, source)
        if not verified[(tag, source)]:
            continue
        owned.append({"tag": tag, "version": tag[1:], "source": source})
    return sorted(owned, key=lambda item: precedence(item["version"]), reverse=True)


def signed_by_nightly(destination, verifier, held, tag, source):
    """Whether the release at `tag` verifies under the pinned nightly root and names `source`."""
    held.mkdir(parents=True)
    archive = build.archive_name(OWNERSHIP_TARGET)
    for name in (promote.MANIFEST, promote.SIGNATURE, archive):
        destination.download(tag, name, held / name)
    if promote.bootstrap_verify(verifier, tag[1:], OWNERSHIP_TARGET, held / promote.MANIFEST,
                                held / promote.SIGNATURE, held / archive) is not None:
        return False
    return manifest_source(held / promote.MANIFEST) == source


def judge_snapshot(candidate, destination, owned, stable, version=None):
    """Raises Skip when this snapshot must not publish now; returns None when it may."""
    head = destination.head(BRANCH)
    if head != candidate:
        raise Skip("stale/snapshot", f"{BRANCH} is now {head}, not {candidate}: a newer snapshot supersedes this "
                   "run, which publishes nothing")
    if stable is None:
        raise Skip("skip/no-stable", "no stable release is published yet: nightlies publish only after the first "
                   "stable release")
    if stable["source"] == candidate:
        raise Skip("skip/latest-stable", f"{candidate} is already published as the latest stable "
                   f"{stable['version']}")
    if owned and owned[0]["source"] == candidate:
        raise Skip("skip/unchanged", f"{BRANCH} has not changed since nightly {owned[0]['version']}")
    for nightly in owned:
        if nightly["source"] == candidate:
            raise Skip("skip/published-nightly", f"{candidate} is already published as nightly {nightly['version']}")
    if version is not None:
        if base_version(stable["version"]) != version.partition("-")[0]:
            raise Skip("stale/stable-released", f"stable {stable['version']} was released after {version} was "
                       f"selected: a nightly now builds toward {base_version(stable['version'])}")
        newer = [nightly["version"] for nightly in owned if precedence(nightly["version"]) >= precedence(version)]
        if newer:
            raise Skip("stale/newer-nightly", f"nightly {newer[0]} is already published: {version} cannot follow "
                       "it")
    return None


# ---- selection --------------------------------------------------------------------------------


def next_version(destination, stable, clock):
    """The next unique nightly version: one above every tag of today's date toward the next minor."""
    base = base_version(stable["version"])
    prefix = f"v{base}-nightly.{clock().strftime('%Y%m%d')}."
    taken = [int(name[len(prefix):]) for name in destination.tags(prefix) if name[len(prefix):].isdigit()]
    return f"{prefix[1:]}{max(taken, default=0) + 1}"


def select(candidate, destination, verifier, context):
    """Whether the snapshot publishes, and at which version: the `select` report."""
    result = {"format": FORMAT, "kind": SELECTION_KIND, "candidate": candidate, "publish": False,
              "version": None, "skipped": None, "refusals": []}
    if not evidence.SHA.fullmatch(candidate or ""):
        result["refusals"].append({"code": "selection/candidate",
                                   "message": f"the candidate {candidate!r} is not a full lowercase commit"})
        return result
    with tempfile.TemporaryDirectory() as work:
        stable = latest_stable(destination)
        owned = owned_nightlies(destination, verifier, work)
    try:
        judge_snapshot(candidate, destination, owned, stable)
    except Skip as skip:
        result["skipped"] = {"code": skip.code, "message": skip.message}
        return result
    result.update(publish=True, version=next_version(destination, stable, context.clock))
    return result


# ---- publication ------------------------------------------------------------------------------


def judge_selection(selection, refusals):
    if not evidence.SHA.fullmatch(selection.candidate or ""):
        refusals.add("selection/candidate", f"the candidate {selection.candidate!r} is not a full lowercase commit")
    try:
        build.check_version(selection.version)
        nightly = NIGHTLY_VERSION.fullmatch(selection.version) is not None
    except ContractError:
        nightly = False
    if not nightly:
        refusals.add("selection/version", f"version {selection.version} is not a nightly "
                     "MAJOR.MINOR.0-nightly.YYYYMMDD.N version")
    if type(selection.package_run) is not int or selection.package_run <= 0:
        refusals.add("selection/run", f"the selected package run {selection.package_run!r} is not a run ID")


def report(selection, mode, refusals, steps, **fields):
    return {"format": FORMAT, "kind": KIND, "mode": mode, "candidate": selection.candidate,
            "version": selection.version, "tag": selection.tag, "published": False, "already_published": False,
            "skipped": None, "refusals": refusals.items, "steps": steps, "verified": [], "evidence_checked_at": [],
            "pruned": [], "kept": [], **fields}


def publish_nightly(selection, directory, destination, signer, verifier, context, mode):
    """Check, write one complete nightly prerelease, and then apply retention.

    `verifier` is a directory holding `bootstrap-verify.sh` and the `trust/` it reads.
    """
    refusals = evidence.Refusals()
    steps = []
    judge_selection(selection, refusals)
    promote.judge_identity(context.tree, refusals)
    promote.judge_address(destination, refusals)
    if refusals.items:
        return report(selection, mode, refusals, steps)
    with tempfile.TemporaryDirectory() as scratch:
        work = Path(scratch)
        verified = {}

        def snapshot_still_current(_refusals=None):
            """The snapshot is still the head of main and nothing newer is published: raises Skip."""
            judge_snapshot(selection.candidate, destination,
                           owned_nightlies(destination, verifier, tempfile.mkdtemp(dir=work), verified),
                           latest_stable(destination), selection.version)

        try:
            snapshot_still_current()
        except Skip as skip:
            return report(selection, mode, refusals, steps, skipped={"code": skip.code, "message": skip.message})
        verdict = promote.judge_evidence(selection, directory, context, refusals, CHANNEL)
        promote.judge_signer(signer, verifier, refusals, CHANNEL)
        if refusals.items:
            return report(selection, mode, refusals, steps)

        def recheck(found):
            snapshot_still_current()
            return promote.judge_evidence(selection, directory, context, found, CHANNEL)

        staged = promote.staged_evidence(verdict)
        try:
            written = promote.write_release(selection, directory, destination, signer, verifier, staged, recheck,
                                            refusals, steps, before_exposing=snapshot_still_current)
        except Skip as skip:
            # Whatever this run wrote stays an unexposed draft, which retention never counts.
            return report(selection, mode, refusals, steps, skipped={"code": skip.code, "message": skip.message},
                          **staged)
        written["published"] = written.pop("promoted", False)
        result = report(selection, mode, refusals, steps, **written)
        if result["published"] and not result["already_published"]:
            result.update(retain(selection, destination, verifier, tempfile.mkdtemp(dir=work), verified,
                                 refusals, steps))
        return result


# ---- retention --------------------------------------------------------------------------------


def retention_plan(owned, published_tag):
    """The tags to keep and the tags to delete: every owned nightly beyond the KEEP newest.

    Refuses (ContractError) unless the publication just made is among the owned nightlies.
    """
    tags = [nightly["tag"] for nightly in owned]
    if published_tag not in tags:
        raise ContractError(f"nightly {published_tag} is not a verified workflow-owned publication: nothing is "
                            "pruned")
    return tags[:KEEP], tags[KEEP:]


def prune(destination, plan, owned, published_tag):
    """Delete exactly the releases and tags `plan` names, after checking every one.

    The whole list is refused, and nothing is deleted, if any entry is not a
    workflow-owned nightly outside the KEEP newest, or is the publication just made.
    """
    tags = [nightly["tag"] for nightly in owned]
    eligible = set(tags[KEEP:]) - {published_tag}
    strays = [tag for tag in plan if tag not in eligible]
    if strays or len(set(plan)) != len(plan):
        raise ContractError(f"the prune list holds {', '.join(strays) or 'a repeated tag'}, which is not an "
                            "eligible workflow-owned nightly: nothing is deleted")
    for tag in plan:
        destination.delete_release(tag)
        destination.delete_tag(tag)
    return list(plan)


def retain(selection, destination, verifier, work, verified, refusals, steps):
    """After a successful publication: keep the KEEP newest owned nightlies, delete the rest."""
    try:
        owned = owned_nightlies(destination, verifier, work, verified)
        keep, plan = retention_plan(owned, selection.tag)
        pruned = prune(destination, plan, owned, selection.tag)
    except ContractError as error:
        refusals.add("retention/refused", str(error))
        return {"pruned": [], "kept": []}
    steps.extend(f"pruned {tag}" for tag in pruned)
    return {"pruned": pruned, "kept": keep}


# ---- modes ------------------------------------------------------------------------------------


def rehearsal_verifier(destination, context, directory):
    """A verifier directory that pins the simulated destination's disposable identities."""
    identities = build.Disposable(destination.signing_directory())
    shutil.copy2(Path(context.root) / "scripts" / "release" / "bootstrap-verify.sh", directory)
    identities.trust_directory(Path(directory) / "trust")
    return identities


def rehearse(selection, directory, destination, context):
    """The publication into a simulated destination, signed with its disposable nightly identity."""
    with tempfile.TemporaryDirectory() as scratch:
        identities = rehearsal_verifier(destination, context, scratch)
        return publish_nightly(selection, directory, destination,
                               promote.KeySigner(identities.keys[CHANNEL][0]), Path(scratch), context, "rehearsal")


def rehearse_select(candidate, destination, context):
    with tempfile.TemporaryDirectory() as scratch:
        rehearsal_verifier(destination, context, scratch)
        return select(candidate, destination, Path(scratch), context)


def production_signer(key):
    """The nightly signing identity's key, reached only by `publish` once the nightly lock is open.

    Dormant carrier. Its consuming layer is Graduation, which lifts the nightly entry of
    the lock; until then `publish` refuses at the lock before it calls this.
    """
    return promote.KeySigner(key)


def publish(selection, directory, signing_key, context):
    """The production publication. It stops at the nightly lock before it reaches the
    production destination or signer."""
    locked = lock_refusal(context.root)
    if locked is not None:
        refusals = evidence.Refusals()
        refusals.add("lock/held", locked)
        return report(selection, "publish", refusals, [])
    # Dormant carrier: reached only after a Graduation change opens the nightly lock.
    return publish_nightly(selection, directory, promote.GitHubDestination(), production_signer(signing_key),
                           Path(context.root) / "scripts" / "release", context, "publish")


def select_production(candidate, context):
    """The production selection: it stops at the nightly lock before it reads the destination."""
    locked = lock_refusal(context.root)
    if locked is not None:
        return {"format": FORMAT, "kind": SELECTION_KIND, "candidate": candidate, "publish": False,
                "version": None, "skipped": None, "refusals": [{"code": "lock/held", "message": locked}]}
    # Dormant carrier: reached only after a Graduation change opens the nightly lock.
    return select(candidate, promote.GitHubDestination(), Path(context.root) / "scripts" / "release", context)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("lock-state", help="print open or locked for the workflow, or fail the check")
    commands.add_parser("lock", help="print whether this tree opens nightly publication; exit 0 only when open")
    chooser = commands.add_parser("select", help="decide whether a main snapshot publishes, and its version")
    chooser.add_argument("--candidate", required=True, help="the full commit SHA of the main snapshot")
    chooser.add_argument("--destination", type=Path, help="a simulated destination directory to select against")
    for name, text in (("rehearse", "publish into a simulated destination with disposable identities"),
                       ("publish", "the production publication; refused while the tree's nightly lock holds")):
        command = commands.add_parser(name, help=text)
        command.add_argument("--evidence", required=True, type=Path, help="directory of downloaded evidence")
        if name == "rehearse":
            command.add_argument("--destination", required=True, type=Path,
                                 help="simulated destination directory, created when absent")
        else:
            command.add_argument("--signing-key", required=True, type=Path, help="the nightly signing key file")
        command.add_argument("--candidate", required=True, help="the full commit SHA of the main snapshot")
        command.add_argument("--version", required=True, help="the nightly version that select chose")
        command.add_argument("--package-run", required=True, type=int, help="the package.yml run ID")
    args = parser.parse_args(argv)
    if args.command in ("lock-state", "lock"):
        try:
            locked = promote.check_lock(build.ROOT, CHANNEL)
        except ContractError as error:
            print(f"nightly: {error}", file=sys.stderr)
            return 2
        state = "locked" if locked else "open"
        if args.command == "lock-state":
            print(state)
            return 0
        print(json.dumps({"format": FORMAT, "kind": promote.LOCK_KIND, CHANNEL: state, "reason": locked}))
        if locked:
            print(f"nightly: {locked}", file=sys.stderr)
        return 1 if locked else 0
    context = promote.Context(tree=evidence.this_tree())
    try:
        if args.command == "select":
            if args.destination is None:
                result = select_production(args.candidate, context)
            else:
                result = rehearse_select(args.candidate, promote.SimulatedDestination(args.destination), context)
        else:
            selection = Selection(args.candidate, args.version, args.package_run)
            if args.command == "rehearse":
                if not (args.destination / "destination.json").exists():
                    promote.SimulatedDestination.create(args.destination)
                result = rehearse(selection, args.evidence, promote.SimulatedDestination(args.destination), context)
            else:
                result = publish(selection, args.evidence, args.signing_key, context)
    except (ContractError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(json.dumps({"format": FORMAT, "kind": KIND, "mode": args.command, "error": str(error)}))
        print(f"nightly: {error}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2))
    for refusal in result["refusals"]:
        print(f"refused [{refusal['code']}]: {refusal['message']}", file=sys.stderr)
    if result.get("skipped"):
        print(f"skipped [{result['skipped']['code']}]: {result['skipped']['message']}", file=sys.stderr)
    return 1 if result["refusals"] else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
