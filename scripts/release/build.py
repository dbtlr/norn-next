#!/usr/bin/env python3
"""Build a live `norn` from a clean commit and write the receipt that binds its bytes.

One command enforces the release-build contract (docs/release.md):

    python3 scripts/release/build.py build --version 0.49.0 --out DIR [--target TRIPLE]

It refuses a dirty or unknown source, the development version `0.0.0`, build-affecting
environment overrides, and any shipped feature graph that is not the live channel alone.
It builds the locked package with `norn/channel-live`, then inspects the binary inside a
private network namespace under private XDG roots: its `--version` report, a foreground
`serve` on the live default port, `doctor` verifying that host's hello, and the absence of
the debug route. It writes `DIR/norn` and `DIR/receipt.json` only when every check passes.

    python3 scripts/release/build.py verify --receipt DIR/receipt.json --binary PATH

re-inspects a binary and checks it against a receipt: the same bytes, the same facts.
`inspect` is the step both run inside the namespace; it is not a public entry point.
"""

import argparse
import hashlib
import http.client
import json
import os
import re
import shutil
import signal
import secrets
import subprocess
import sys
import tempfile
import time
import tomllib
from pathlib import Path
from typing import NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "performance"))
from provenance import cargo_configs  # noqa: E402
from serve import socket_address, verify_hello  # noqa: E402

FORMAT = 1
ROOT = Path(__file__).resolve().parents[2]
SEMVER = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?"
)
COMMIT = re.compile(r"[0-9a-f]{40}")
WAIT_SECONDS = 30


class Channel(NamedTuple):
    directory: str
    port: int


# Mirrors norn-config's compiled channels; test_build.py checks them against its source.
LIVE = Channel("norn", 28471)
DEV = Channel("norn-dev", 28472)

# The one feature a shipped workspace crate may carry, and the crates that carry it.
LIVE_FEATURE = "channel-live"
LIVE_PATH = ("norn", "norn-serve", "norn-config")
# Development crates that must never link into the shipped binary.
TEST_ONLY = ("norn-testkit", "norn-fixtures", "norn-workspace-hack")
# The bootstrap verifier's pinned release-signing roots (docs/release.md). norn-trust
# compiles the same keys in; the receipt records what this build was pinned to.
TRUST = ROOT / "scripts" / "release" / "trust"
TRUST_FILES = ("stable.allowed_signers", "nightly.allowed_signers", "revoked_keys")
# Environment that would change what the locked build compiles or which code it runs.
REFUSED_ENV = re.compile(
    r"RUSTFLAGS|CARGO_ENCODED_RUSTFLAGS|RUSTDOCFLAGS|RUSTC|RUSTC_(?:WORKSPACE_)?WRAPPER"
    r"|RUSTUP_TOOLCHAIN|CARGO_BUILD_(?!JOBS$).*|CARGO_TARGET_(?!DIR$).*|CARGO_UNSTABLE_.*"
    r"|CARGO_RESOLVER_LOCKFILE_PATH"
    r"|CARGO_PROFILE_.*|CARGO_FEATURE_.*|CARGO_INCREMENTAL|RUSTC_BOOTSTRAP|NORN_(?!RELEASE_VERSION$).*"
    # Native build scripts can change the SQLite implementation, its limits,
    # or the compiler without changing a single Cargo feature.
    r"|LIBSQLITE3_.*|SQLITE_.*|CRATE_CC_NO_DEFAULTS"
    r"|(?:HOST_|TARGET_)?(?:CC|CXX|CFLAGS|CXXFLAGS|AR|ARFLAGS)(?:_.*)?"
)


class ContractError(Exception):
    """A release-build contract violation; the message names the failed check."""


class Expected(NamedTuple):
    version: str
    commit: str
    target: str


def check_version(version):
    if not SEMVER.fullmatch(version or ""):
        raise ContractError(f"version {version!r} is not MAJOR.MINOR.PATCH[-PRE]")
    core, _, pre = version.partition("-")
    if any(len(p) > 1 and p.isdigit() and p.startswith("0") for p in pre.split(".")):
        raise ContractError("numeric prerelease identifiers cannot have leading zeroes")
    if core == "0.0.0":
        raise ContractError("version 0.0.0 is the development version, not a release")


def check_source(commit, status):
    if not COMMIT.fullmatch(commit or ""):
        raise ContractError(f"source commit {commit!r} is not a full commit")
    if status.strip():
        raise ContractError(f"the work tree must be clean:\n{status.rstrip()}")


def check_environment(environment):
    refused = sorted(key for key in environment if REFUSED_ENV.fullmatch(key))
    if refused:
        raise ContractError(f"build-affecting environment is set: {', '.join(refused)}")


def build_inputs(root, compiler, target_dir):
    """Track Cargo's config search and override local compiler tuning for release."""
    configs = cargo_configs(root)
    for config in configs:
        path = Path(config["path"])
        settings = tomllib.loads(path.read_text())
        if "lockfile-path" in settings.get("resolver", {}):
            raise ContractError(f"resolver.lockfile-path overrides the workspace lockfile in {path}")
        # A config patch can replace the vendored notify patch without changing Cargo.lock.
        for key in ("paths", "patch"):
            if key in settings:
                raise ContractError(f"dependency override via {key} in {path}")
        if "profile" in settings or "include" in settings:
            raise ContractError(f"uncontrolled profile or include in {path}")
        if any("linker" in table for table in settings.get("target", {}).values()):
            raise ContractError(f"target linker override in {path}")
        # Cargo can also inject flags through [env], including forced overrides.
        for key, setting in settings.get("env", {}).items():
            if key not in ("CC", "CXX") or (isinstance(setting, dict) and setting.get("force")):
                raise ContractError(f"environment override {key} in {path}")
    # Only these public build inputs belong in the receipt. Other CARGO_ names
    # can hold registry credentials.
    environment = {
        "RUSTC": compiler,
        "RUSTC_WRAPPER": "",
        "RUSTC_WORKSPACE_WRAPPER": "",
        "CARGO_ENCODED_RUSTFLAGS": "",
        "CARGO_TARGET_DIR": str(target_dir),
        "CC": "cc",
        "CXX": "c++",
    }
    if "CARGO_BUILD_JOBS" in os.environ:
        environment["CARGO_BUILD_JOBS"] = os.environ["CARGO_BUILD_JOBS"]
    return {"cargo_configs": configs, "environment": environment}


def check_features(tree_text, crates):
    """The shipped graph's workspace crates and their features, or a refusal."""
    crates = str(crates).rstrip("/") + "/"
    graph = {}
    for line in tree_text.splitlines():
        if not line.strip():
            continue
        package, _, features = line.partition("|")
        name = package.split(" ", 1)[0]
        if name in TEST_ONLY:
            raise ContractError(f"test-only crate {name} is in the shipped graph")
        if f"({crates}" not in package:
            continue
        enabled = sorted(f for f in features.split(",") if f)
        allowed = [LIVE_FEATURE] if name in LIVE_PATH else []
        extra = [f for f in enabled if f not in allowed]
        if extra:
            raise ContractError(f"{name} carries development features {extra}")
        graph[name] = enabled
    for name in LIVE_PATH:
        if graph.get(name) != [LIVE_FEATURE]:
            raise ContractError(f"{name} does not carry {LIVE_FEATURE}")
    return graph


def trust_pins(directory):
    """The pinned signing keys by file, or a refusal for a root both classes share.

    A build is never refused for an empty pin list: rehearsal builds precede the
    owner's provisioning, and verification refuses a missing root on its own.
    """
    pins = {}
    for name in TRUST_FILES:
        keys = []
        for line in (Path(directory) / name).read_text().splitlines():
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            fields = line.split()
            if "ssh-ed25519" not in fields[:-1]:
                raise ContractError(f"{name} pins a key that is not ssh-ed25519: {line!r}")
            keys.append(fields[fields.index("ssh-ed25519") + 1])
        pins[name] = sorted(keys)
    shared = set(pins["stable.allowed_signers"]) & set(pins["nightly.allowed_signers"])
    if shared:
        raise ContractError("a release-signing root is pinned for both stable and nightly")
    return pins


def check_facts(facts, expected):
    """The inspected binary is the expected live release; raise on the first mismatch."""
    expected = Expected(**expected) if isinstance(expected, dict) else expected
    report = facts["version"]
    identity = f"{expected.version}+{expected.commit[:8]}"
    wanted = {
        "name": "norn",
        "version": expected.version,
        "commit": expected.commit,
        "dirty": False,
        "target": expected.target,
        "channel": "live",
        "app_directory": LIVE.directory,
        "default_port": LIVE.port,
        "identity": identity,
    }
    for key, value in wanted.items():
        if report.get(key) != value:
            raise ContractError(f"--version {key} is {report.get(key)!r}, expected {value!r}")
    check_version(report["version"])
    check_source(expected.commit, "")
    installation = facts["doctor"]["installation"]
    directory = str(Path(facts["config_root"]) / LIVE.directory)
    if installation["config_directory"]["path"] != directory:
        raise ContractError(
            f"config directory is {installation['config_directory']['path']!r}, expected {directory!r}"
        )
    endpoint = installation["endpoint"]
    if (endpoint.get("state"), endpoint.get("address"), endpoint.get("build")) != (
        "verified",
        f"127.0.0.1:{LIVE.port}",
        identity,
    ):
        raise ContractError(f"endpoint is not this build verified on the live port: {endpoint}")
    if facts["debug_counters_status"] != 404:
        raise ContractError(f"the debug counters route answered {facts['debug_counters_status']}")
    if facts["serve_exit"] != 0:
        raise ContractError(f"the foreground host exited {facts['serve_exit']}")


def check_receipt(receipt, sha256, facts):
    if receipt["binary"]["sha256"] != sha256:
        raise ContractError(f"binary sha256 {sha256} is not the receipt's {receipt['binary']['sha256']}")
    check_facts(facts, receipt["expected"])


# ---- the build ----------------------------------------------------------------------------


def run(args, **kwargs):
    return subprocess.run(args, check=True, text=True, capture_output=True, **kwargs).stdout


def git(*args):
    return run(["git", "-C", str(ROOT), *args]).strip()


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def host_target(rustc):
    for line in rustc.splitlines():
        if line.startswith("host: "):
            return line.removeprefix("host: ")
    raise ContractError("rustc -vV names no host target")


def source():
    if Path(git("rev-parse", "--show-toplevel")).resolve() != ROOT:
        raise ContractError("the workspace must be the root of its own git checkout")
    commit = git("rev-parse", "--verify", "HEAD")
    check_source(commit, git("--no-optional-locks", "status", "--porcelain", "--untracked-files=all"))
    return commit


def build(arguments):
    check_version(arguments.version)
    check_environment(os.environ)
    out = Path(arguments.out).resolve()
    if out.exists() and any(out.iterdir()):
        raise ContractError(f"{out} is not empty")
    commit = source()
    toolchain = (ROOT / "rust-toolchain.toml").read_text()
    channel = tomllib.loads(toolchain)["toolchain"]["channel"]
    compiler = run(["rustup", "which", "--toolchain", channel, "rustc"], cwd=ROOT).strip()
    cargo = run(["rustup", "which", "--toolchain", channel, "cargo"], cwd=ROOT).strip()
    target_dir = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    inputs = build_inputs(ROOT, compiler, target_dir)
    environment = dict(os.environ, **inputs["environment"], NORN_RELEASE_VERSION=arguments.version)
    rustc = run([compiler, "-vV"], cwd=ROOT, env=environment)
    target = arguments.target or host_target(rustc)
    features = ["--features", f"norn/{LIVE_FEATURE}"]
    tree = run(
        [cargo, "tree", "--locked", "-p", "norn", "-e", "normal", "--target", target, *features,
         "-f", "{p}|{f}", "--prefix", "none", "--no-dedupe"],
        cwd=ROOT, env=environment,
    )
    graph = check_features(tree, ROOT / "crates")
    trust = trust_pins(TRUST)
    command = [cargo, "build", "--locked", "--release", "-p", "norn", "--target", target, *features]
    subprocess.run(command, check=True, cwd=ROOT, env=environment)
    if source() != commit:
        raise ContractError("the commit moved during the build")
    if inputs != build_inputs(ROOT, compiler, target_dir):
        raise ContractError("Cargo configuration changed during the build")
    if trust != trust_pins(TRUST):
        raise ContractError("the release-signing pins changed during the build")
    binary = target_dir / target / "release" / "norn"
    expected = Expected(arguments.version, commit, target)
    # Inspect a private copy, independent of later builds into the same Cargo target.
    with tempfile.TemporaryDirectory(prefix="norn-candidate-") as stage:
        staged = Path(stage) / "norn"
        shutil.copy2(binary, staged)
        digest = sha256(staged)
        facts = inspect_isolated(staged)
        check_facts(facts, expected)
        if source() != commit or sha256(staged) != digest:
            raise ContractError("source or binary changed during inspection")
        out.mkdir(parents=True, exist_ok=True)
        shutil.copy2(staged, out / "norn")
    receipt = {
        "format": FORMAT,
        "product": "norn",
        "expected": expected._asdict(),
        "binary": {"name": "norn", "sha256": sha256(out / "norn"), "bytes": (out / "norn").stat().st_size},
        "inputs": {
            "command": command,
            "release_version_env": "NORN_RELEASE_VERSION",
            "cargo_lock_sha256": sha256(ROOT / "Cargo.lock"),
            "rust_toolchain": toolchain,
            "rustc": rustc,
            "cargo": run([cargo, "-V"], cwd=ROOT, env=environment).strip(),
            **inputs,
        },
        "features": graph,
        "trust_pins": trust,
        "facts": facts,
    }
    if receipt["binary"]["sha256"] != digest:
        raise ContractError("the output differs from the inspected binary")
    (out / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps({"ok": True, "binary": str(out / "norn"), "receipt": str(out / "receipt.json"),
                      "identity": facts["version"]["identity"], "sha256": receipt["binary"]["sha256"]}))


def verify(arguments):
    receipt = json.loads(Path(arguments.receipt).read_text())
    if receipt.get("format") != FORMAT or receipt.get("product") != "norn":
        raise ContractError("not a norn release receipt of a known format")
    binary = Path(arguments.binary).resolve()
    with tempfile.TemporaryDirectory(prefix="norn-verify-") as stage:
        staged = Path(stage) / "norn"
        shutil.copy2(binary, staged)
        if receipt["binary"]["sha256"] != sha256(staged):
            raise ContractError("binary sha256 does not match the receipt")
        if receipt["binary"]["bytes"] != staged.stat().st_size:
            raise ContractError("binary size does not match the receipt")
        facts = inspect_isolated(staged)
        check_receipt(receipt, sha256(staged), facts)
    print(json.dumps({"ok": True, "identity": facts["version"]["identity"]}))


# ---- the inspection, inside a private network namespace ----------------------------------


def inspect_isolated(binary):
    """Run `inspect` in a fresh user and network namespace, so the default port is private."""
    if shutil.which("unshare") is None:
        raise ContractError("unshare is required to check the default port in isolation")
    result = subprocess.run(
        ["unshare", "--user", "--map-root-user", "--net", sys.executable, "-I", __file__,
         "inspect", "--parent-net", os.readlink("/proc/self/ns/net"),
         "--binary", str(Path(binary).resolve())],
        text=True, capture_output=True, timeout=WAIT_SECONDS * 3,
    )
    if result.returncode != 0:
        raise ContractError(f"inspection failed:\n{result.stderr}{result.stdout}")
    return json.loads(result.stdout)


def inspect(arguments):
    if os.readlink("/proc/self/ns/net") == arguments.parent_net:
        raise ContractError("inspection requires a private network namespace")
    run(["ip", "link", "set", "lo", "up"])
    binary = arguments.binary
    with tempfile.TemporaryDirectory(prefix="norn-release-") as root:
        roots = {key: os.path.join(root, key.lower()) for key in
                 ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "HOME")}
        for path in roots.values():
            os.makedirs(path, mode=0o700)
        environment = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), **roots}
        def norn(*args):
            return subprocess.run([binary, *args], env=environment, text=True,
                                  capture_output=True, timeout=WAIT_SECONDS)

        version = norn("--version", "--format", "json")
        if version.returncode != 0:
            raise ContractError(f"--version exited {version.returncode}: {version.stderr}")
        report = json.loads(version.stdout)
        host = subprocess.Popen([binary, "serve"], env=environment, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, text=True)
        try:
            doctor = wait_for_verified(norn)
            status = debug_status(roots["XDG_CONFIG_HOME"], report["app_directory"], report["default_port"])
        finally:
            host.send_signal(signal.SIGTERM)
            try:
                exit_code = host.wait(timeout=WAIT_SECONDS)
            except subprocess.TimeoutExpired:
                host.kill()
                exit_code = host.wait()
        print(json.dumps({
            "version": report,
            "config_root": roots["XDG_CONFIG_HOME"],
            "doctor": doctor,
            "debug_counters_status": status,
            "serve_exit": exit_code,
        }))


def wait_for_verified(norn):
    deadline = time.monotonic() + WAIT_SECONDS
    while True:
        doctor = norn("doctor", "--format", "json")
        report = json.loads(doctor.stdout) if doctor.stdout.strip() else {}
        endpoint = report.get("installation", {}).get("endpoint", {})
        if endpoint.get("state") == "verified" or time.monotonic() > deadline:
            return report
        time.sleep(0.2)


def debug_status(config_home, directory, port):
    """The status `GET /v1/debug/counters` answers under the default bearer."""
    channel = {LIVE: "live", DEV: "dev"}.get(Channel(directory, port))
    if channel is None:
        raise ContractError("unexpected compiled channel defaults")
    tokens = tomllib.loads(Path(config_home, directory, "tokens.toml").read_text())
    secret = tokens["tokens"]["default"]["secret"]
    host = "127.0.0.1"
    connection = http.client.HTTPConnection(host, port, timeout=WAIT_SECONDS)
    connection.auto_open = 0
    try:
        connection.connect()
        client = socket_address(*connection.sock.getsockname()[:2])
        nonce = secrets.token_bytes(32)
        connection.request("POST", "/v1/hello", json.dumps({"label": "default", "nonce": nonce.hex()}),
                           {"Content-Type": "application/json"})
        response = connection.getresponse()
        verify_hello(response.status, json.loads(response.read()), nonce=nonce,
                     secret=bytes.fromhex(secret), channel=channel,
                     host=socket_address(host, port), client=client)
        connection.request("GET", "/v1/debug/counters", headers={"Authorization": f"Bearer {secret}"})
        return connection.getresponse().status
    finally:
        connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    commands = parser.add_subparsers(dest="command", required=True)
    build_command = commands.add_parser("build", help="build, inspect and write the receipt")
    build_command.add_argument("--version", required=True)
    build_command.add_argument("--out", required=True)
    build_command.add_argument("--target")
    verify_command = commands.add_parser("verify", help="check a binary against a receipt")
    verify_command.add_argument("--receipt", required=True)
    verify_command.add_argument("--binary", required=True)
    inspect_command = commands.add_parser("inspect", help=argparse.SUPPRESS)
    inspect_command.add_argument("--parent-net", required=True)
    inspect_command.add_argument("--binary", required=True)
    arguments = parser.parse_args()
    try:
        {"build": build, "verify": verify, "inspect": inspect}[arguments.command](arguments)
    except (ContractError, ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        print(f"release contract: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
