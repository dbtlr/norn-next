"""The real CLI's `count --by status` against a Ready host, with its connect clock.

One isolated run: a copy of a fixture vault, a private XDG tree, an explicit
`norn serve` on a free port named by the channel's default `config.toml`, the
vault pre-registered in the fixture and attached by the CLI, and the token file settled.
Then each sample runs

    norn --vault notes count --by status --format json

as a fresh process, timing the whole invocation, and pairs it with:

- the client's own counts, which a `counters` build appends as one JSON line
  to the file `NORN_CLIENT_COUNTERS` names: connection attempts, verified
  hellos, dispatches, request and answer bytes, `connect_to_verified_ns` (the
  first dial's start to its verified hello, launches included) and
  `verified_dial_ns` (the verified dial's own connect and hello);
- the host's counter deltas around the invocation, from `GET
  /v1/debug/counters`: `serve.dispatches`, `serve.token_lookups` (less the
  counters read itself), `serve.token_fingerprints` and `serve.report_bytes`.

A build without the client counters (current main) records them as null, so
its totals and host deltas still compare. Nothing here is a gate: the record
is evidence for a matched comparison.

    python3 scripts/performance/cli_connect.py --binary target/release/norn \\
        --vault FIXTURES/2000/vault --output .scratch/cli-connect-2000 --samples 50
"""

import argparse
import json
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

from serve import Serve

# The host's counter readings a sample pairs with the client's.
HOST_COUNTERS = ("serve.dispatches", "serve.token_lookups", "serve.token_fingerprints", "serve.report_bytes")
# The client's counts a sample keeps, as a counters build writes them.
CLIENT_COUNTERS = ("connect_to_verified_ns", "verified_dial_ns", "connection_attempts", "verified_hellos",
                   "dispatches", "bytes_sent", "bytes_received", "launches", "probes")
COMMAND = ["--vault", "notes", "count", "--by", "status", "--format", "json"]


def host_delta(before, after):
    """The host's counts for one invocation: the after-read's own lookup and
    fingerprint are the harness's, not the invocation's."""
    delta = {name: after.get(name, 0) - before.get(name, 0) for name in HOST_COUNTERS}
    delta["serve.token_lookups"] -= 1
    delta["serve.token_fingerprints"] -= 1
    return delta


def sample(total_ns, client_line, before, after):
    """One invocation's record."""
    client = (client_line or {}).get("client") or {}
    record = {"total_ns": total_ns}
    record.update({f"client.{name}": client.get(name) for name in CLIENT_COUNTERS})
    record.update({f"host.{name}": value for name, value in host_delta(before, after).items()})
    return record


def summary(samples):
    """Median and 95th percentile of every numeric field the samples share."""
    fields = {}
    for record in samples:
        for name, value in record.items():
            if isinstance(value, (int, float)):
                fields.setdefault(name, []).append(value)
    result = {}
    for name, values in sorted(fields.items()):
        ordered = sorted(values)
        result[name] = {"median": statistics.median(ordered),
                        "p95": ordered[min(len(ordered) - 1, round(0.95 * (len(ordered) - 1)))],
                        "min": ordered[0], "max": ordered[-1], "n": len(ordered)}
    return result


def run(args):
    root = args.output.expanduser().resolve()
    if root.exists() and any(root.iterdir()):
        raise ValueError(f"{root} must be a new or empty directory")
    shutil.copytree(args.vault, root / "vault", symlinks=False)
    documents = sum(1 for _ in (root / "vault").rglob("*.md"))
    binary = args.binary.resolve(strict=True)
    # Use the same registry and verified counters connection on both builds,
    # including revisions whose CLI predates vault register.
    host = Serve(binary, root, explicit=True)
    try:
        env = host.env.copy()

        def invoke():
            return subprocess.run([str(binary), *COMMAND], cwd=root, env=env,
                                  stdin=subprocess.DEVNULL, capture_output=True, timeout=300)

        deadline = time.monotonic() + 600
        while True:
            first = invoke()
            if first.returncode == 0 and json.loads(first.stdout)["reading"]["trust"]["state"] == "ready":
                break
            if first.returncode not in (0, 24) or time.monotonic() > deadline:
                raise RuntimeError(f"the vault did not reach Ready (exit {first.returncode}): {first.stderr.decode()}")
            time.sleep(0.2)
        for _ in range(args.warmups):
            invoke().check_returncode()
        counts = root / "client-counters.jsonl"
        env["NORN_CLIENT_COUNTERS"] = str(counts)
        samples = []
        for _ in range(args.samples):
            before = host.counters()
            offset = counts.stat().st_size if counts.exists() else 0
            began = time.perf_counter_ns()
            out = invoke()
            total = time.perf_counter_ns() - began
            after = host.counters()
            if out.returncode != 0 or json.loads(out.stdout)["reading"]["trust"]["state"] != "ready":
                raise RuntimeError(out.stderr.decode())
            line = None
            if counts.exists():
                with counts.open() as handle:
                    handle.seek(offset)
                    written = handle.read().strip()
                    line = json.loads(written) if written else None
            samples.append(sample(total, line, before, after))
    finally:
        host.close()
    record = {"command": COMMAND, "documents": documents, "samples": len(samples), "warmups": args.warmups,
              "binary": str(args.binary), "summary": summary(samples), "runs": samples}
    (root / "cli-connect.json").write_text(json.dumps(record, indent=2) + "\n")
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binary", type=Path, required=True, help="a norn built with --features counters")
    parser.add_argument("--vault", type=Path, required=True, help="a fixture vault, copied for the run")
    parser.add_argument("--output", type=Path, required=True, help="a new or empty run directory")
    parser.add_argument("--samples", type=int, default=50)
    parser.add_argument("--warmups", type=int, default=5)
    record = run(parser.parse_args())
    json.dump(record["summary"], sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
