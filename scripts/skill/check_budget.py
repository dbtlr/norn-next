"""Check a Norn skill installation with tiktoken 0.14.0."""

import argparse
from pathlib import Path
import re
import sys

import tiktoken

ENTRY = "SKILL.md"
ENTRY_LIMIT = 600
GUIDE_LIMIT = 1_000
TASK_LIMIT = 1_500

# Entry-only and single-guide jobs are automatic. Name every common job
# needing several guides here, including any intermediate or recovery steps.
WORKFLOWS = {
    "find then edit": ["read.md", "edit.md", "change.md", "validate.md"],
    "read a whole file then edit": ["source.md", "edit.md", "change.md", "validate.md"],
    "bulk edit": ["filters.md", "set.md", "change.md", "validate.md"],
    "guard a field edit by its matches": ["guard.md", "change.md"],
    "apply hand-written operations": ["operations.md", "change.md", "validate.md"],
    "find then move": ["read.md", "files.md"],
    "search then read": ["discover.md", "read.md"],
    "inspect schema then create": ["discover.md", "create.md", "validate.md"],
    "check linked note types": ["link-types.md", "validate.md"],
    "write a creation rule": ["templates.md", "create.md"],
    "route misplaced notes": ["templates.md", "repair.md"],
    "filter then validate": ["filters.md", "validate.md"],
    "validate and repair": ["validate.md", "repair.md"],
    "repair one field or link": ["subject.md", "repair.md", "validate.md"],
    "page through a filtered selection": ["filters.md", "read.md"],
    "interrupted edit": ["read.md", "edit.md", "change.md", "recover.md", "validate.md"],
    "interrupted field edit": ["read.md", "set.md", "change.md", "recover.md", "validate.md"],
    "interrupted bulk edit": ["filters.md", "set.md", "change.md", "recover.md", "validate.md"],
    "interrupted creation": ["discover.md", "create.md", "recover.md", "validate.md"],
    "interrupted repair": ["read.md", "repair.md", "recover.md", "validate.md"],
    "interrupted move": ["read.md", "files.md", "recover.md"],
    "diagnose a failed write": ["output.md", "exits.md", "recover.md"],
    "diagnose a host failure": ["operator.md", "exits.md"],
    "version change": ["install.md", "transition.md"],
    "connect to a managed host": ["operator.md", "connection.md"],
    "vault setup": ["registration.md", "vault.md"],
}


def check(root: Path, workflows=None) -> int:
    """Check an installed skill directory. Only linked task guides count."""
    if tiktoken.__version__ != "0.14.0":
        raise SystemExit("Install scripts/skill/requirements.txt for tiktoken 0.14.0")
    encoder = tiktoken.get_encoding("o200k_base")
    root = root.resolve()
    errors = []
    sizes = {}
    direct = set()
    guides = sorted(
        path.relative_to(root).as_posix()
        for path in (root / "references").rglob("*.md")
    )
    if not guides:
        errors.append("expected Markdown guides in references/")

    for name in [ENTRY, *guides]:
        path = root / name
        if not path.is_file() or path.resolve() != path:
            errors.append(f"{name}: missing or outside installation")
            continue
        # read_text() would normalize line endings before counting.
        text = path.read_bytes().decode("utf-8")
        sizes[name] = len(encoder.encode_ordinary(text))
        limit = ENTRY_LIMIT if name == ENTRY else GUIDE_LIMIT
        report = f"{name}: {sizes[name]}/{limit} tokens"
        print(report)
        if sizes[name] > limit:
            errors.append(report)
        for href in re.findall(r"\]\(([^)\n]*)\)", text):
            target = path.parent / href
            if Path(href).is_absolute() or target.relative_to(root).as_posix() not in guides:
                errors.append(f"{name}: broken link or uncounted target {href}")
            if name == ENTRY:
                direct.add(href)

    for guide in sorted(set(guides) - direct):
        errors.append(f"{guide}: unlinked from {ENTRY}")

    routes = {guide: [guide] for guide in guides}
    if workflows is None:
        workflows = WORKFLOWS
    for job, files in workflows.items():
        routes[job] = [f"references/{file}" for file in files]

    for job, files in routes.items():
        paths = dict.fromkeys([ENTRY, *files])
        missing = paths.keys() - sizes.keys()
        if missing:
            errors.append(f"{job}: missing {', '.join(sorted(missing))}")
            continue
        total = sum(sizes[path] for path in paths)
        report = f"{job}: {total}/{TASK_LIMIT} tokens ({' + '.join(paths)})"
        print(report)
        if total > TASK_LIMIT:
            errors.append(report)

    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("skill", type=Path, help="directory containing SKILL.md")
    sys.exit(check(parser.parse_args().skill))
