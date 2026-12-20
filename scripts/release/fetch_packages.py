"""Fetch a package run's latest attempt into a fresh evidence directory by immutable artifact ID."""

import argparse
from datetime import datetime, timezone
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile

import build
import evidence


def download(api, artifact, directory, target):
    """Copy only the three expected files. ZIP members never supply destination paths."""
    name = artifact["name"]
    with tempfile.TemporaryFile(dir=directory) as output:
        subprocess.run(["gh", "api", f"{api}/artifacts/{artifact['id']}/zip"], stdout=output, check=True)
        with zipfile.ZipFile(output) as zipped:
            files = [build.archive_name(target), "package-receipt.json", "receipt.json"]
            if sorted(zipped.namelist()) != sorted(files):
                raise build.ContractError(f"{name} must hold just the archive and both receipts")
            (directory / name).mkdir()
            for file in files:
                with zipped.open(file) as source, (directory / name / file).open("xb") as dest:
                    shutil.copyfileobj(source, dest)


def fetch(directory, repository, run_id, candidate):
    directory.mkdir(parents=True)
    api = f"repos/{repository}/actions"
    run_api = f"{api}/runs/{run_id}"

    def metadata(url, file):
        with (directory / file).open("xb") as output:
            subprocess.run(["gh", "api", url], stdout=output, check=True)

    metadata(run_api, "run.json")
    run = evidence.read_json(directory / "run.json")
    attempt = run.get("run_attempt")
    if not evidence.matches_identity(run, id=run_id) or not evidence.positive_id(attempt):
        raise build.ContractError(f"expected package run {run_id} with a positive attempt")
    metadata(f"{run_api}/attempts/{attempt}/jobs?per_page=100", "jobs.json")
    metadata(f"{run_api}/artifacts?per_page=100", "artifacts.json")

    refusals = evidence.Refusals()
    judged = evidence.judge_run(directory, evidence.PACKAGES, candidate, {"repository_id": build.REPOSITORY_ID},
                                datetime.now(timezone.utc), refusals)
    selected = {target: evidence.listed_artifact(judged, name, refusals)
                for target, name in evidence.package_names(attempt).items()}
    # A completed failure may have stopped before some jobs wrote receipts.
    # Keep every identity and listing check in force, even for diagnostics.
    diagnostic = (run.get("status"), run.get("conclusion")) == ("completed", "failure") and set(
        refusals.codes()) <= {"packages/unsuccessful", "packages/failed-job", "packages/skipped-step",
                             "packages/failed-step", "packages/missing-artifact"}
    if not refusals.items or diagnostic:
        for target, artifact in selected.items():
            if artifact is not None:
                download(api, artifact, directory, target)
    if refusals.items:
        reasons = [f"[{r['code']}] {r['message']}" for r in refusals.items]
        if diagnostic:
            reasons.append("Fetched available diagnostics only. Run evidence.py on the evidence directory.")
        raise build.ContractError("\n".join(reasons))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new packages/ subdirectory of the evidence directory")
    parser.add_argument("--repo", required=True, help="GitHub OWNER/REPO")
    parser.add_argument("--run", required=True, type=int, help="package.yml run ID")
    parser.add_argument("--candidate", required=True, help="full candidate commit SHA")
    args = parser.parse_args()
    if args.run <= 0 or not evidence.SHA.fullmatch(args.candidate):
        parser.error("expected a positive run ID and full candidate SHA")
    try:
        fetch(args.directory, args.repo, args.run, args.candidate)
    except (build.ContractError, OSError, ValueError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        print(f"package evidence: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
