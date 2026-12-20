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
import io
import os
import platform
import re
import shutil
import signal
import secrets
import shlex
import socket
import subprocess
import sys
import tarfile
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


def parse_version(version):
    """The manifest readers' ASCII, unsigned 64-bit release grammar."""
    if not isinstance(version, str) or not SEMVER.fullmatch(version):
        raise ContractError(f"version {version!r} is not MAJOR.MINOR.PATCH[-PRE]")
    core, _, pre = version.partition("-")
    if any(len(p) > 1 and p.isdigit() and p.startswith("0") for p in pre.split(".")):
        raise ContractError("numeric prerelease identifiers cannot have leading zeroes")
    maximum = "18446744073709551615"
    for part in core.split(".") + pre.split("."):
        if part.isdigit() and (len(part), part) > (len(maximum), maximum):
            raise ContractError("numeric version identifiers must fit in 64 bits")
    return core, pre


def check_version(version):
    core, _ = parse_version(version)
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


def target_compilers(target):
    """The C compiler a musl target's bundled SQLite is built with, by cc's variable for it.

    A musl target needs a C compiler for musl: the host's `cc` builds against the
    host C library's headers. musl-tools provides `musl-gcc` on both Linux CPUs.
    It is named for the target alone, so a host build script still gets `cc`. The
    choice is fixed per target, never taken from the environment.
    """
    if target and target.endswith("-linux-musl"):
        return {f"CC_{target.replace('-', '_')}": "musl-gcc"}
    return {}


def build_inputs(root, compiler, target_dir, target=None):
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
        **target_compilers(target),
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
    check_identity(facts["version"], expected)
    check_hello(facts["doctor"], facts["config_root"], facts["version"]["identity"])
    if facts["debug_counters_status"] != 404:
        raise ContractError(f"the debug counters route answered {facts['debug_counters_status']}")
    if facts["serve_exit"] != 0:
        raise ContractError(f"the foreground host exited {facts['serve_exit']}")


def check_identity(report, expected):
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


def check_hello(doctor, config_root, identity):
    installation = doctor["installation"]
    directory = str(Path(config_root) / LIVE.directory)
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
    receipt, out = build_release(arguments)
    print(json.dumps({"ok": True, "binary": str(out / "norn"), "receipt": str(out / "receipt.json"),
                      "identity": receipt["facts"]["version"]["identity"],
                      "sha256": receipt["binary"]["sha256"]}))


def build_release(arguments):
    """Build, inspect and write `DIR/norn` and `DIR/receipt.json`; return the receipt and DIR."""
    check_version(arguments.version)
    check_environment(os.environ)
    # Refuse before the build, not only before the inspection's host.
    host_network(arguments.disposable_host)
    out = Path(arguments.out).resolve()
    if out.exists() and any(out.iterdir()):
        raise ContractError(f"{out} is not empty")
    commit = source()
    toolchain = (ROOT / "rust-toolchain.toml").read_text()
    channel = tomllib.loads(toolchain)["toolchain"]["channel"]
    compiler = run(["rustup", "which", "--toolchain", channel, "rustc"], cwd=ROOT).strip()
    cargo = run(["rustup", "which", "--toolchain", channel, "cargo"], cwd=ROOT).strip()
    target_dir = (ROOT / os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    rustc = run([compiler, "-vV"], cwd=ROOT)
    target = arguments.target or host_target(rustc)
    inputs = build_inputs(ROOT, compiler, target_dir, target)
    environment = dict(os.environ, **inputs["environment"], NORN_RELEASE_VERSION=arguments.version)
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
    if inputs != build_inputs(ROOT, compiler, target_dir, target):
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
        facts = inspect_isolated(staged, arguments.disposable_host)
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
    return receipt, out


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
        facts = inspect_isolated(staged, arguments.disposable_host)
        check_receipt(receipt, sha256(staged), facts)
    print(json.dumps({"ok": True, "identity": facts["version"]["identity"]}))


# ---- the inspection, inside a private network namespace ----------------------------------


def inspect_isolated(binary, disposable_host):
    """Run `inspect` where the live default port is private (see `isolated`)."""
    return isolated(["inspect", "--binary", str(Path(binary).resolve())], WAIT_SECONDS * 3, disposable_host)


def host_network(disposable_host):
    """Refuse a system without a network namespace unless the caller named the machine disposable."""
    if platform.system() == "Darwin" and not disposable_host:
        raise ContractError("macOS has no private network namespace, so the check would run its live "
                            "host on this machine's own network and default port; on a disposable "
                            "machine, such as a hosted runner, pass --disposable-host")


def isolated(step, timeout, disposable_host=False):
    """Run one of this script's internal steps where the live default port is private.

    On Linux that is a fresh user and network namespace, and `disposable_host`
    changes nothing. macOS has no network namespace: the step runs on the machine
    itself only when the caller passed `--disposable-host` to say the machine is
    disposable, such as a hosted runner, and `enter_isolation` refuses to start
    while anything holds the live default port.
    """
    system = platform.system()
    host_network(disposable_host)
    if system == "Linux":
        if shutil.which("unshare") is None:
            raise ContractError("unshare is required to check the default port in isolation")
        command = ["unshare", "--user", "--map-root-user", "--net", sys.executable, "-I", __file__,
                   *step, "--parent-net", os.readlink("/proc/self/ns/net")]
    elif system == "Darwin":
        command = [sys.executable, "-I", __file__, *step, "--parent-net", HOST_NETWORK]
    else:
        raise ContractError(f"no release is checked on {system}")
    result = subprocess.run(command, text=True, capture_output=True, timeout=timeout)
    if result.returncode != 0:
        raise ContractError(f"{step[0]} failed:\n{result.stderr}{result.stdout}")
    return json.loads(result.stdout)


# The `--parent-net` value that says a step runs on a disposable macOS machine.
HOST_NETWORK = "disposable-host"


def enter_isolation(parent_net):
    """Check the step's network isolation and name it, or refuse."""
    if parent_net == HOST_NETWORK:
        if platform.system() != "Darwin":
            raise ContractError("only macOS runs a check without a private network namespace")
        probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            probe.bind(("127.0.0.1", LIVE.port))
        except OSError as error:
            raise ContractError(f"the live default port {LIVE.port} is in use: {error}") from None
        finally:
            probe.close()
        return HOST_NETWORK
    if os.readlink("/proc/self/ns/net") == parent_net:
        raise ContractError("inspection requires a private network namespace")
    run(["ip", "link", "set", "lo", "up"])
    return "network-namespace"


def private_roots(root):
    """Private XDG and home directories under `root`, spelled canonically."""
    root = os.path.realpath(root)
    roots = {key: os.path.join(root, key.lower()) for key in
             ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "HOME")}
    for path in roots.values():
        os.makedirs(path, mode=0o700)
    return roots


class Host:
    """A foreground `norn serve` under `environment`, stopped with SIGTERM on exit."""

    def __init__(self, binary, environment):
        self.process = subprocess.Popen([binary, "serve"], env=environment, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL, text=True)
        self.exit_code = None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.send_signal(signal.SIGTERM)
        try:
            self.exit_code = self.process.wait(timeout=WAIT_SECONDS)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.exit_code = self.process.wait()


def runner(binary, environment):
    def norn(*args, extra=None):
        return subprocess.run([binary, *args], env=dict(environment, **(extra or {})), text=True,
                              capture_output=True, timeout=WAIT_SECONDS * 2)
    return norn


def inspect(arguments):
    enter_isolation(arguments.parent_net)
    binary = arguments.binary
    with tempfile.TemporaryDirectory(prefix="norn-release-") as root:
        roots = private_roots(root)
        environment = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), **roots}
        print(json.dumps(observe(binary, environment, roots)))


def observe(binary, environment, roots, while_serving=None, *, suite=None, expected=None):
    """The build's version report, its live host and debug route, and `while_serving`'s result."""
    norn = runner(binary, environment)
    version = norn("--version", "--format", "json")
    if version.returncode != 0:
        raise ContractError(f"--version exited {version.returncode}: {version.stderr}")
    report = json.loads(version.stdout)
    if suite:
        suite.save(version=report.get("version"), identity=report.get("identity"))
        try:
            check_identity(report, expected)
        except ContractError as error:
            # The short identity alone cannot reveal a wrong target or channel.
            suite.save(identity_error=str(error))
            raise
        suite.start("live-hello")
    extra = None
    with Host(binary, environment) as host:
        doctor = wait_for_verified(norn)
        if suite:
            check_hello(doctor, roots["XDG_CONFIG_HOME"], report["identity"])
            suite.start("debug-route-absent")
        status = debug_status(roots["XDG_CONFIG_HOME"], report["app_directory"], report["default_port"])
        if suite and status != 404:
            raise ContractError(f"the debug counters route answered {status}")
        if while_serving is not None:
            extra = while_serving(norn, report)
    facts = {
        "version": report,
        "config_root": roots["XDG_CONFIG_HOME"],
        "doctor": doctor,
        "debug_counters_status": status,
        "serve_exit": host.exit_code,
    }
    return facts if extra is None else (facts, extra)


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


# ---- the package: one archive per target, its receipt and its native check -----------------

PACKAGE_FORMAT = 1
PACKAGE_KIND = "norn-package-receipt"
PACKAGE_FAILURE_KIND = "norn-package-failure"
RELEASE_ORIGIN = "https://github.com/dbtlr/norn/releases"
REPOSITORY_ID = 1314137500
MANIFEST_NAMESPACE = "norn-release-manifest"
# Each release target and the (system, CPU) it runs natively on.
TARGETS = {
    "aarch64-apple-darwin": ("Darwin", "aarch64"),
    "x86_64-apple-darwin": ("Darwin", "x86_64"),
    "x86_64-unknown-linux-musl": ("Linux", "x86_64"),
    "aarch64-unknown-linux-musl": ("Linux", "aarch64"),
}
# The entries an archive holds, in archive order (docs/release.md "Archive contents").
# A package holds every one; the installers accept the optional ones missing.
ARCHIVE_ENTRIES = ("norn", "LICENSE", "norn.1", "completions/", "completions/norn.bash",
                   "completions/_norn", "completions/norn.fish")
# The help files and the packaged binary's command that prints each.
GENERATED_HELP = {
    "norn.1": ("manpage",),
    "completions/norn.bash": ("completions", "bash"),
    "completions/_norn": ("completions", "zsh"),
    "completions/norn.fish": ("completions", "fish"),
}
ARCHIVE_MAX_BYTES = 64 << 20
ENTRY_MAX_BYTES = 128 << 20
# A test build's variables, all read only behind the `test-roots` feature, which the
# feature-graph refusal keeps out of a shipped build. The package check sets all four and
# its refusal proves only `NORN_TEST_TRUST_ROOTS` ignored (docs/release.md).
TEST_OVERRIDES = ("NORN_TEST_TRUST_ROOTS", "NORN_TEST_RELEASE_SOURCE", "NORN_TEST_BUILD_IDENTITY",
                  "NORN_TEST_CURRENT_EXE")
POLICY = ROOT / "crates" / "norn-trust" / "src" / "policy.rs"
# `norn install`'s exit when a release is not authenticated or its archive is refused.
EXIT_UNTRUSTED = 10
# The exit of the unavailable fault class, which the `host/entry-held` refusal belongs to.
EXIT_HELD = 24


def archive_name(target):
    if target not in TARGETS:
        raise ContractError(f"{target!r} is not a release target")
    return f"norn-{target}.tar.xz"


def native_platform():
    """This machine's (system, CPU), as the hardware reports it.

    On macOS the CPU comes from `hw.optional.arm64`, which a process translated
    by Rosetta still reads as 1, so an Intel binary on Apple Silicon is not native.
    """
    system = platform.system()
    machine = platform.machine().lower()
    if system == "Darwin":
        arm = subprocess.run(["sysctl", "-n", "hw.optional.arm64"], text=True, capture_output=True)
        return system, "aarch64" if arm.stdout.strip() == "1" else "x86_64"
    return system, {"amd64": "x86_64", "arm64": "aarch64"}.get(machine, machine)


def check_native(target, here):
    """The archive's target runs natively on `here`, or a refusal."""
    if TARGETS.get(target) != tuple(here):
        raise ContractError(f"{target} does not run natively on {here[0]} {here[1]}: "
                            "a package check runs each target on its own CPU and OS")


def write_archive(path, files, mtime):
    """A deterministic xz tarball of `files`: (name, bytes or None for a directory, mode)."""
    with tarfile.open(path, "w:xz", format=tarfile.USTAR_FORMAT, preset=9) as archive:
        for name, data, mode in files:
            info = tarfile.TarInfo(name.rstrip("/"))
            info.mtime, info.mode, info.uid, info.gid, info.uname, info.gname = mtime, mode, 0, 0, "", ""
            if data is None:
                info.type = tarfile.DIRTYPE
                archive.addfile(info)
            else:
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))


def read_archive(path):
    """The archive's entries by name, as (bytes or None, mode), or a refusal.

    Refuses a link, a device, any name but the allowed ones (so any traversal), a
    duplicate, an oversized archive or entry and a missing entry, before anything
    from the archive is written or run.
    """
    size = Path(path).stat().st_size
    if size > ARCHIVE_MAX_BYTES:
        raise ContractError(f"the archive is {size} bytes, over the {ARCHIVE_MAX_BYTES}-byte bound")
    entries = {}
    with tarfile.open(path, "r:xz") as archive:
        for member in archive:
            name = member.name + ("/" if member.isdir() else "")
            if member.issym() or member.islnk():
                raise ContractError(f"the archive holds a link: {member.name}")
            if name not in ARCHIVE_ENTRIES:
                raise ContractError(f"the archive holds an entry a release may not: {member.name!r}")
            if member.isdir() != name.endswith("/") or not (member.isdir() or member.isfile()):
                raise ContractError(f"the archive's {name} is not the kind of entry a release holds")
            if name in entries:
                raise ContractError(f"the archive holds {name} twice")
            if member.size > ENTRY_MAX_BYTES:
                raise ContractError(f"the archive's {name} is over the {ENTRY_MAX_BYTES}-byte bound")
            data = None if member.isdir() else archive.extractfile(member).read()
            entries[name] = (data, member.mode)
    missing = [name for name in ARCHIVE_ENTRIES if name not in entries]
    if missing:
        raise ContractError(f"the archive is missing {', '.join(missing)}")
    return entries


def check_contents(entries, binary_sha256, license_bytes, generated):
    """The archive holds the receipt's binary, the license and current generated help."""
    executable, mode = entries["norn"]
    digest = hashlib.sha256(executable).hexdigest()
    if digest != binary_sha256:
        raise ContractError(f"the archive's norn ({digest}) is not the build receipt's binary "
                            f"({binary_sha256})")
    if mode & 0o111 != 0o111:
        raise ContractError("the archive's norn is not executable")
    if entries["LICENSE"][0] != license_bytes:
        raise ContractError("the archive's LICENSE is not the source's")
    for name in GENERATED_HELP:
        if entries[name][0] != generated[name]:
            raise ContractError(f"stale generated help: {name} is not what the packaged norn prints")


def check_target(target, name, report):
    """The archive's name, the build and the binary's own report all name `target`."""
    if name != archive_name(target):
        raise ContractError(f"archive {name} is not named for target {target}")
    if report.get("target") != target:
        raise ContractError(f"the packaged norn reports target {report.get('target')!r}, not {target}")


def generate_help(binary):
    """The help files `binary` prints from its own command graph, under private roots."""
    with tempfile.TemporaryDirectory(prefix="norn-help-") as root:
        environment = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), **private_roots(root)}
        generated = {}
        for name, args in GENERATED_HELP.items():
            result = subprocess.run([binary, *args], env=environment, capture_output=True,
                                    timeout=WAIT_SECONDS)
            if result.returncode != 0 or not result.stdout:
                raise ContractError(f"norn {' '.join(args)} exited {result.returncode}: "
                                    f"{result.stderr.decode(errors='replace')}")
            generated[name] = result.stdout
        return generated


def assemble(binary, generated, license_bytes):
    """The archive's files in archive order."""
    files = []
    for name in ARCHIVE_ENTRIES:
        if name == "norn":
            files.append((name, Path(binary).read_bytes(), 0o755))
        elif name == "LICENSE":
            files.append((name, license_bytes, 0o644))
        elif name.endswith("/"):
            files.append((name, None, 0o755))
        else:
            files.append((name, generated[name], 0o644))
    return files


# ---- trust roots and candidate qualification ----------------------------------------------


def fingerprint(key):
    """The OpenSSH SHA-256 fingerprint of a base64 public key blob, as `ssh-keygen -l` prints it."""
    import base64
    blob = base64.b64decode(key)
    return "SHA256:" + base64.b64encode(hashlib.sha256(blob).digest()).decode().rstrip("=")


def trust_roots(directory):
    """Every pinned key with its class, principal, namespaces and fingerprint."""
    roots = []
    for name in TRUST_FILES:
        for line in (Path(directory) / name).read_text().splitlines():
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            fields = line.split()
            at = fields.index("ssh-ed25519")
            options = " ".join(fields[1:at]) if name != "revoked_keys" else ""
            roots.append({
                "class": {"stable.allowed_signers": "stable", "nightly.allowed_signers": "nightly"}.get(name, "revoked"),
                "principal": fields[0] if name != "revoked_keys" else None,
                "namespaces": re.findall(r'namespaces="([^"]*)"', options)[0] if "namespaces=" in options else None,
                "key": fields[at + 1],
                "comment": " ".join(fields[at + 2:]),
                "fingerprint": fingerprint(fields[at + 1]),
            })
    return roots


def compiled_fingerprints(policy_source):
    """The fingerprints `norn-trust` compiles in for each class, read from its source."""
    pins = {}
    for constant, label in (("STABLE_ROOTS", "stable"), ("NIGHTLY_ROOTS", "nightly"), ("REVOKED", "revoked")):
        found = re.search(rf"pub const {constant}: &\[Pin<'static>\] = &\[(.*?)\];", policy_source, re.S)
        if found is None:
            raise ContractError(f"policy.rs declares no {constant}")
        pins[label] = re.findall(r'fingerprint:\s*"(SHA256:[A-Za-z0-9+/]+)"', found.group(1))
    return pins


def qualification(roots, compiled, disposable=()):
    """Whether the pinned roots can qualify a candidate, and every reason they cannot.

    A class with no root is the missing production root. A key pinned for both
    classes is shared. A root is approved only when it names its class's
    principal, is limited to the manifest namespace and is compiled into
    `norn-trust` under the same fingerprint. A key the package check generated,
    or one whose comment marks a fixture or test key, is a fixture root. A root
    whose key either revocation list names is a revoked root: both verifiers
    refuse it even while a root list still names it.
    """
    refusals = []
    live = [root for root in roots if root["class"] != "revoked"]
    revoked = {root["key"] for root in roots if root["class"] == "revoked"}
    for label in ("stable", "nightly"):
        if not [root for root in live if root["class"] == label]:
            refusals.append(f"missing production root: no {label} signing root is pinned")
    stable = {root["key"] for root in live if root["class"] == "stable"}
    for root in live:
        name = f"{root['class']} root {root['fingerprint']}"
        if root["class"] == "nightly" and root["key"] in stable:
            refusals.append(f"shared root: {root['fingerprint']} is pinned for both stable and nightly")
        if (root["principal"] != f"norn-{root['class']}" or root["namespaces"] != MANIFEST_NAMESPACE
                or root["fingerprint"] not in compiled.get(root["class"], [])):
            refusals.append(f"unapproved root: {name} is not a reviewed production pin")
        if root["key"] in revoked or root["fingerprint"] in compiled.get("revoked", []):
            refusals.append(f"revoked root: {name} is revoked")
        if root["fingerprint"] in disposable or re.search(r"fixture|test", root["comment"], re.I):
            refusals.append(f"fixture root: {name} is a test identity")
    for label in ("stable", "nightly"):
        pinned = {root["fingerprint"] for root in live if root["class"] == label}
        for extra in sorted(set(compiled.get(label, [])) - pinned):
            refusals.append(f"unapproved root: {label} root {extra} is compiled in but not pinned "
                            "for the bootstrap verifier")
    return {"qualified": not refusals, "refusals": refusals}


# ---- the fixture release: disposable identities outside the packaged executable -----------


class Disposable:
    """Two Ed25519 identities generated for one check, with ssh-keygen, in `directory`.

    Identities already generated in `directory` are reused, so a stable promotion
    rehearsal retried against the same simulated destination signs with the same key.
    """

    def __init__(self, directory):
        self.directory = Path(directory)
        self.keys = {}
        for label in ("stable", "nightly"):
            key = self.directory / f"fixture-{label}"
            if not key.exists():
                run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", f"fixture-{label}", "-f", str(key)])
            line = (key.with_suffix(".pub")).read_text().strip()
            self.keys[label] = (key, line, fingerprint(line.split()[1]))

    def fingerprints(self):
        return [entry[2] for entry in self.keys.values()]

    def test_roots(self):
        """The disposable roots as a test build's `NORN_TEST_TRUST_ROOTS` spells them."""
        return "".join(f"{label} {fp} {line}\n" for label, (_, line, fp) in self.keys.items())

    def trust_directory(self, directory):
        """A bootstrap verifier `trust/` directory that pins these identities."""
        directory.mkdir()
        for label, (_, line, _) in self.keys.items():
            (directory / f"{label}.allowed_signers").write_text(
                f'norn-{label} namespaces="{MANIFEST_NAMESPACE}" {line}\n')
        (directory / "revoked_keys").write_text("")

    def sign(self, label, manifest):
        run(["ssh-keygen", "-q", "-Y", "sign", "-n", MANIFEST_NAMESPACE, "-f",
             str(self.keys[label][0]), str(manifest)])
        return Path(f"{manifest}.sig")


def release_manifest(version, commit, archives):
    """The format-1 release manifest (docs/release.md): `archives` maps each target to
    its archive's (byte length, SHA-256). The one manifest writer: the package check's
    fixture releases and the stable promotion both write through it."""
    kind = release_class(version)
    if kind is None:
        raise ContractError(f"unsupported release version {version!r}")
    lines = ["norn-release-manifest 1", "product norn", f"origin {RELEASE_ORIGIN}",
             f"repository-id {REPOSITORY_ID}", f"class {kind}", f"version {version}",
             f"tag v{version}", f"source {commit}", f"build {version}+{commit[:8]}"]
    for target in TARGETS:
        length, digest = archives[target]
        lines.append(f"archive {archive_name(target)} {length} {digest}")
    return "".join(f"{line}\n" for line in lines)


def fixture_manifest(version, commit, target, archive):
    """A format-1 manifest naming `archive` for `target`.

    The other targets' records name placeholder bytes: only this target's archive
    is fetched and checked by a verifier on this machine.
    """
    data = Path(archive).read_bytes()
    return release_manifest(version, commit, {
        other: (len(data), hashlib.sha256(data).hexdigest()) if other == target
        else (1, hashlib.sha256(other.encode()).hexdigest()) for other in TARGETS})


def release_class(version):
    """A manifest class, or None for an unsupported version in a listing or receipt."""
    try:
        _, pre = parse_version(version)
    except ContractError:
        return None
    if not pre:
        return "stable"
    return "nightly" if pre.startswith("nightly.") else None


def older_release(version):
    """A stable version older than `version`: the release an update exercise replaces."""
    major, minor, patch = (int(part) for part in version.partition("-")[0].split("."))
    if patch:
        return f"{major}.{minor}.{patch - 1}"
    if minor:
        return f"{major}.{minor - 1}.0"
    return f"{major - 1}.0.0"


def release_listing(releases):
    """An origin listing in the GitHub API's shape: (version, {asset name: path}), newest first."""
    return [{"tag_name": f"v{version}", "draft": False, "prerelease": "-" in version,
             "assets": [{"name": name, "browser_download_url": Path(path).as_uri()}
                        for name, path in sorted(assets.items())]}
            for version, assets in releases]


# ---- the exercise, inside the private network ----------------------------------------------


FIXTURE_VAULT = {
    "alpha.md": "---\ntype: note\nstatus: open\n---\n# Alpha\n",
    "beta.md": "---\ntype: note\nstatus: done\n---\n# Beta\n",
    "gamma.md": "---\ntype: task\n---\n# Gamma\n",
}
CREATED_DOCUMENT = "---\ntype: task\n---\n# Delta\n"
# The known query and its answer over FIXTURE_VAULT.
KNOWN_QUERY = ("find", "--type", "note")
KNOWN_ANSWER = ["alpha.md", "beta.md"]

# The package check is the suite each installed archive runs. Its reference (the
# fixture vault and known answers above, and the release version they were last
# checked against) moves with the suite: a change to either raises the suite
# version, and a release ahead of the reference version reports version skew until
# the reference is refreshed and the check run again (docs/release.md, "The package suite
# and its reference").
PACKAGE_SUITE = "package-check"
PACKAGE_SUITE_VERSION = 1
PACKAGE_REFERENCE_VERSION = "0.49.0"
# Every case the suite runs, in order. A package receipt names each with its outcome.
PACKAGE_CASES = ("identity", "live-hello", "debug-route-absent", "known-query", "rebuild", "create",
                 "service-status", "fixture-install", "malformed-archives", "production-refusal",
                 "update-check", "updater-selection")


def suite_result(installed, cases):
    return {
        "name": PACKAGE_SUITE,
        "version": PACKAGE_SUITE_VERSION,
        "reference": {"suite_version": PACKAGE_SUITE_VERSION, "norn_version": PACKAGE_REFERENCE_VERSION},
        "filter": None,
        "matched": len(PACKAGE_CASES),
        "cases": cases,
        "installed": installed,
    }


class SuiteProgress:
    """Checkpoint the isolated child's observations so even a timeout leaves diagnostics."""

    def __init__(self, path):
        self.path = path
        self.installed = {}
        self.cases = [{"name": case, "outcome": "unrun"} for case in PACKAGE_CASES]
        self.index = -1

    def start(self, name):
        if self.index >= 0:
            self.cases[self.index]["outcome"] = "passed"
        self.index += 1
        if self.index >= len(self.cases) or self.cases[self.index]["name"] != name:
            raise ContractError(f"package case {name} ran out of order")
        # If the child stops here this is the failed case. Only advancing past
        # it proves it passed. A successful run must reach the last case.
        self.cases[self.index]["outcome"] = "failed"
        self.save()

    def save(self, **observations):
        self.installed.update(observations)
        pending = self.path.with_suffix(".new")
        pending.write_text(json.dumps(suite_result(self.installed, self.cases)))
        pending.replace(self.path)

    def finish(self):
        if self.index != len(self.cases) - 1:
            raise ContractError("the package suite did not finish")
        self.cases[self.index]["outcome"] = "passed"
        self.save()


def parsed(result, what):
    if result.returncode != 0:
        raise ContractError(f"{what} exited {result.returncode}: {result.stderr}{result.stdout}")
    return json.loads(result.stdout)


def wait_ready(norn, vault):
    deadline = time.monotonic() + WAIT_SECONDS
    while True:
        status = parsed(norn("vault", "status", "--vault", vault, "--format", "json"), "vault status")
        state = status["status"]["published"].get("state", {}).get("state")
        if state == "ready":
            return
        if time.monotonic() > deadline:
            raise ContractError(f"vault {vault} did not become ready: {state}")
        time.sleep(0.2)


def past_held(run, what):
    """The parsed answer of `run`, asked again while the host refuses it `host/entry-held`.

    A ready vault can still have the host's own work in flight, and a registration
    change such as a rebuild is then refused until that work winds down. Only that
    refusal is asked again, and only for `WAIT_SECONDS`: any other answer, and a
    refusal that outlasts the bound, is judged as it stands.
    """
    deadline = time.monotonic() + WAIT_SECONDS
    while True:
        result = run()
        held = result.returncode == EXIT_HELD and "host/entry-held" in result.stderr + result.stdout
        if not held or time.monotonic() > deadline:
            return parsed(result, what)
        time.sleep(0.2)


def known_query(norn):
    answer = parsed(norn("--vault", "fixture", *KNOWN_QUERY, "--format", "json"), "the known query")
    rows = sorted(row["path"] for row in answer["report"]["page"]["rows"])
    if rows != KNOWN_ANSWER:
        raise ContractError(f"the known query answered {rows}, expected {KNOWN_ANSWER}")
    return rows


def serving_exercise(vault_root, suite):
    """The commands run against the packaged binary's own live host."""
    def exercise(norn, report):
        suite.start("known-query")
        parsed(norn("vault", "register", str(vault_root), "--name", "fixture", "--format", "json"),
               "vault register")
        # A registered vault attaches on its first read; the answer counts once it is ready.
        parsed(norn("--vault", "fixture", *KNOWN_QUERY, "--format", "json"), "the first read")
        wait_ready(norn, "fixture")
        first = known_query(norn)
        suite.start("rebuild")
        dry = parsed(norn("vault", "rebuild", "--vault", "fixture", "--dry-run", "--format", "json"),
                     "vault rebuild --dry-run")
        rebuilt = past_held(lambda: norn("vault", "rebuild", "--vault", "fixture", "--format", "json"),
                            "vault rebuild")
        if dry.get("started") is not False or rebuilt.get("started") is not True:
            raise ContractError(f"vault rebuild did not start as asked: {dry.get('started')}, "
                                f"{rebuilt.get('started')}")
        wait_ready(norn, "fixture")
        after = known_query(norn)
        suite.start("create")
        # A create publishes with the exclusive rename the vault's filesystem must offer.
        parsed(norn("--vault", "fixture", "new", "delta.md", f"--content={CREATED_DOCUMENT}", "--yes",
                    "--format", "json"), "norn new")
        if Path(vault_root, "delta.md").read_text() != CREATED_DOCUMENT:
            raise ContractError("norn new did not write the document it was given")
        suite.start("service-status")
        service = parsed(norn("service", "status", "--format", "json"), "service status")["status"]
        expected = {"Linux": ("systemd", "norn.service"), "Darwin": ("launchd", "norn")}[platform.system()]
        if (service.get("manager"), service.get("service")) != expected:
            raise ContractError(f"service status names {service.get('manager')} {service.get('service')}, "
                                f"expected {expected}")
        if service.get("host", {}).get("build") != report["identity"]:
            raise ContractError(f"service status sees host {service.get('host')}, not this build")
        return {"known_query": {"query": list(KNOWN_QUERY), "rows": first, "after_rebuild": after},
                "create": {"path": "delta.md", "written": True},
                "rebuild": {"dry_run_work": [w["work"] for w in dry["work"]], "started": True},
                "service": {"manager": service["manager"], "service": service["service"],
                            "definition": service["definition"]["state"], "unit": service["unit"]["state"],
                            "host_build": service["host"]["build"]}}
    return exercise


def digest_tree(path):
    """Every file under `path` with its digest, so 'unchanged' compares whole state.

    A lock file is left out: taking the installation lock records nothing.
    """
    return {str(item.relative_to(path)): sha256(item) for item in sorted(Path(path).rglob("*"))
            if item.is_file() and not item.is_symlink() and item.suffix != ".lock"}


def changed(before, after):
    return sorted(name for name in set(before) | set(after) if before.get(name) != after.get(name))


def refusal(result):
    """The exit, error code and message a refusal reports in its JSON envelope."""
    for stream in (result.stdout, result.stderr):
        try:
            value = json.loads(stream)
        except (ValueError, TypeError):
            continue
        error = value.get("error") if isinstance(value, dict) else None
        if isinstance(error, dict):
            return {"exit": result.returncode, "code": error.get("code"), "message": error.get("message")}
    return {"exit": result.returncode, "code": None, "message": None}


def exercise(arguments):
    """The package check on this machine. Prints the native execution evidence."""
    suite = SuiteProgress(Path(arguments.expected).with_name("suite.json"))
    isolation = enter_isolation(arguments.parent_net)
    expected = json.loads(Path(arguments.expected).read_text())
    target, version, commit = expected["target"], expected["version"], expected["commit"]
    archive = Path(arguments.archive)
    here = native_platform()
    check_native(target, here)
    entries = read_archive(archive)
    with tempfile.TemporaryDirectory(prefix="norn-package-") as work:
        work = Path(os.path.realpath(work))
        unpacked = work / "unpacked"
        (unpacked / "completions").mkdir(parents=True)
        for name, (data, mode) in entries.items():
            if data is not None:
                (unpacked / name).write_bytes(data)
                (unpacked / name).chmod(mode)
        binary = str(unpacked / "norn")
        suite.save(sha256=sha256(binary))
        check_contents(entries, expected["binary_sha256"], (ROOT / "LICENSE").read_bytes(),
                       generate_help(binary))
        signing = code_signature(binary)
        roots = private_roots(work / "roots")
        environment = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), **roots}
        vault = work / "vault"
        vault.mkdir()
        for name, text in FIXTURE_VAULT.items():
            (vault / name).write_text(text)
        native = native_evidence(here, isolation, signing)
        suite.start("identity")
        facts, served = observe(binary, environment, roots, serving_exercise(vault, suite),
                                suite=suite, expected=Expected(version, commit, target))
        check_facts(facts, Expected(version, commit, target))
        check_target(target, archive.name, facts["version"])
        claims = release_claims(arguments, archive, expected, binary, environment, work, suite)
        suite.finish()
    print(json.dumps({
        "native": native,
        "cases": suite.cases,
        "facts": facts,
        "exercise": served,
        **claims,
    }))


def code_signature(binary):
    """The executable's code signature on macOS: ad hoc, required on Apple Silicon, never a Developer ID."""
    if platform.system() != "Darwin":
        return None
    shown = subprocess.run(["codesign", "-dv", "--verbose=4", binary], text=True, capture_output=True)
    details = shown.stderr
    if "TeamIdentifier=" in details and "TeamIdentifier=not set" not in details:
        raise ContractError("the packaged norn is signed with a Developer ID; releases carry none")
    signed = shown.returncode == 0 and "Signature=adhoc" in details
    if not signed and TARGETS_BY_HOST.get(native_platform()) == "aarch64-apple-darwin":
        raise ContractError("Apple Silicon runs only signed code: the packaged norn has no ad hoc signature")
    if signed:
        verified = subprocess.run(["codesign", "--verify", "--strict", binary], text=True, capture_output=True)
        if verified.returncode != 0:
            raise ContractError(f"the ad hoc signature does not verify: {verified.stderr}")
    return "adhoc" if signed else "unsigned"


TARGETS_BY_HOST = {host: target for target, host in TARGETS.items()}


def copy_digest(copy, label, suite):
    """Retain the identity failure separately from the unpacked executable's version."""
    try:
        return sha256(copy)
    except OSError as error:
        reason = f"cannot read the {label}: {error}"
        suite.save(identity_error=reason)
        raise ContractError(reason) from error


def check_copy(copy, label, environment, expected, suite):
    """Keep the unpacked version for skew even if a later copy has the wrong bytes."""
    digest = copy_digest(copy, f"{label} copy", suite)
    if digest != expected["binary_sha256"]:
        reason = f"the {label} copy is not the packaged executable's bytes (sha256 {digest})"
        suite.save(identity_error=reason)
        raise ContractError(reason)
    try:
        result = runner(str(copy), environment)("--version", "--format", "json")
    except (OSError, subprocess.SubprocessError) as error:
        reason = f"the {label} --version could not run: {error}"
        suite.save(identity_error=reason)
        raise ContractError(reason) from error
    try:
        report = parsed(result, f"the {label} --version")
        if not isinstance(report, dict):
            raise ContractError(f"the {label} --version did not return a JSON object")
    except ValueError as error:
        reason = f"the {label} --version returned invalid JSON: {error}"
        suite.save(identity_error=reason)
        raise ContractError(reason) from error
    except ContractError as error:
        suite.save(identity_error=str(error))
        raise
    if report.get("identity") != f"{expected['version']}+{expected['commit'][:8]}":
        reason = f"the {label} copy reports {report.get('identity')}"
        suite.save(identity_error=reason)
        raise ContractError(reason)
    return report["identity"]


def release_claims(arguments, archive, expected, binary, environment, work, suite):
    """The three separate trust claims over the packaged bytes.

    `production`: the packaged binary, with its compiled-in production policy,
    refuses a fixture-signed release of its own archive even when a test build's
    overrides are set, and leaves its installed copy unchanged.

    `fixture_replacement`: a separately identified test build installs the exact
    packaged bytes after authenticating them under disposable keys, which only the
    harness and the bootstrap verifier outside the executable hold.

    `updater_selection`: the harness's updater, running as a managed copy of an
    older fixture release, selects the packaged archive from a listing,
    authenticates its manifest under the disposable keys, verifies the archive and
    replaces itself with the packaged bytes.
    """
    target, version, commit = expected["target"], expected["version"], expected["commit"]
    suite.start("fixture-install")
    identities = Disposable(work)
    release = work / "release"
    release.mkdir()
    manifest = release / "norn-release-manifest"
    manifest.write_text(fixture_manifest(version, commit, target, archive))
    signature = identities.sign(release_class(version), manifest)
    files = ["--manifest", str(manifest), "--signature", str(signature), "--archive", str(archive),
             "--release", version, "--target", target]

    # The bootstrap verifier, outside the executable, under the disposable pins.
    verifier = work / "verifier"
    verifier.mkdir()
    shutil.copy2(ROOT / "scripts" / "release" / "bootstrap-verify.sh", verifier / "bootstrap-verify.sh")
    identities.trust_directory(verifier / "trust")
    bootstrap = subprocess.run(
        ["sh", str(verifier / "bootstrap-verify.sh"), "--class", release_class(version), "--version", version,
         "--target", target, "--manifest", str(manifest), "--signature", str(signature),
         "--archive", str(archive)], text=True, capture_output=True, timeout=WAIT_SECONDS)
    if bootstrap.returncode != 0:
        raise ContractError(f"the bootstrap verifier refused the fixture release: {bootstrap.stderr}")

    # The harness: a test build, never the packaged binary, from the same source.
    harness = str(Path(arguments.harness).resolve())
    report = parsed(subprocess.run([harness, "--version", "--format", "json"], env=environment, text=True,
                                   capture_output=True, timeout=WAIT_SECONDS), "the harness --version")
    if report.get("channel") != "dev" or report.get("commit") != commit or sha256(harness) == sha256(binary):
        raise ContractError(f"the harness is not a separately identified test build of {commit}: {report}")
    destination = work / "bin"
    destination.mkdir()
    installed = subprocess.run([harness, "install", *files, "--bin-dir", str(destination), "--format", "json"],
                               env=dict(environment, NORN_TEST_TRUST_ROOTS=identities.test_roots()),
                               text=True, capture_output=True, timeout=WAIT_SECONDS * 4)
    parsed(installed, "the harness's install of the packaged archive")
    copy = destination / "norn"
    installed_identity = check_copy(copy, "installed", environment, expected, suite)
    suite.start("malformed-archives")
    negatives = refused_archives(harness, identities, archive, expected, environment, work, destination)

    suite.start("production-refusal")
    # The packaged binary's own verifier: production roots, every test override set.
    overrides = {"NORN_TEST_TRUST_ROOTS": identities.test_roots(),
                 "NORN_TEST_RELEASE_SOURCE": (work / "release").as_uri(),
                 "NORN_TEST_BUILD_IDENTITY": f"{version}+{commit[:8]}",
                 "NORN_TEST_CURRENT_EXE": str(copy)}
    before = copy_digest(copy, "installed copy", suite)
    config = digest_tree(environment["XDG_CONFIG_HOME"])

    def check_unchanged(command):
        after = copy_digest(copy, f"installed copy after {command}", suite)
        if before != after:
            reason = f"{command} changed the installed copy (sha256 {after})"
            suite.save(identity_error=reason)
            raise ContractError(reason)
        differences = changed(config, digest_tree(environment["XDG_CONFIG_HOME"]))
        if differences:
            raise ContractError(f"{command} changed the configuration: {differences}")

    refused = runner(str(copy), environment)("install", *files, "--bin-dir", str(destination), "--format", "json",
                                             extra=overrides)
    if refused.returncode != EXIT_UNTRUSTED or refusal(refused)["code"] != "install/untrusted":
        raise ContractError(f"the packaged verifier did not refuse a fixture-signed manifest: "
                            f"exit {refused.returncode}: {refused.stderr}{refused.stdout}")
    check_unchanged("a refused install")
    suite.start("update-check")
    # The update path: the installed copy checks the origin through a proxy that
    # never answers, so no request leaves the machine, and replaces nothing.
    unreachable = "http://127.0.0.1:9"
    update = runner(str(copy), environment)(
        "self-update", "--check", "--format", "json",
        extra=dict(overrides, HTTPS_PROXY=unreachable, https_proxy=unreachable, ALL_PROXY=unreachable,
                   all_proxy=unreachable, NO_PROXY="", no_proxy=""))
    update_refusal = refusal(update)
    if update_refusal["code"] != "self-update/origin-unreachable":
        raise ContractError(f"self-update --check did not stop at the unreachable release origin: "
                            f"{update.stderr}{update.stdout}")
    check_unchanged("self-update --check")
    suite.start("updater-selection")
    updater = updater_selection(harness, identities, (manifest, signature, archive), expected, environment,
                                work, suite)
    return {
        "production": {
            "verifier": "packaged norn install, compiled-in production roots",
            "fixture_manifest": refusal(refused),
            # Set for the refusal and the update check; the refusal proves only the
            # trust-roots variable ignored. The field's name stays for format 1.
            "overrides_ignored": sorted(overrides),
            "update_check": dict(update_refusal, origin="through a proxy that never answers"),
            "installed_copy_unchanged": True,
        },
        "fixture_replacement": {
            "disposable_roots": identities.fingerprints(),
            "bootstrap_verifier": "accepted",
            "harness": {"identity": report["identity"], "channel": report["channel"], "sha256": sha256(harness)},
            "installed_sha256": copy_digest(copy, "installed copy", suite),
            "installed_identity": installed_identity,
            "refused_archives": negatives,
        },
        "updater_selection": updater,
    }


def updater_selection(harness, identities, packaged, expected, environment, work, suite):
    """A managed copy of an older fixture release updates itself to the packaged archive.

    The older release's `norn` is a script that runs the harness as that release's
    build, from the script's own path, as `norn`'s `self_update_cli` suite does. The
    listing names the packaged release as the newest, so the harness's updater must
    select it, authenticate its manifest under the disposable keys and verify its
    archive before the copy holds the packaged bytes.
    """
    version, commit, target = expected["version"], expected["commit"], expected["target"]
    manifest, signature, archive = packaged
    older = older_release(version)
    wrapper = (f'#!/bin/sh\nNORN_TEST_CURRENT_EXE="$0" NORN_TEST_BUILD_IDENTITY={shlex.quote(f"{older}+{commit[:8]}")} '
               f'exec {shlex.quote(harness)} "$@"\n').encode()
    previous = work / "previous"
    previous.mkdir()
    previous_archive = previous / archive.name
    write_archive(previous_archive, [(name, wrapper if name == "norn" else data, mode)
                                     for name, (data, mode) in read_archive(archive).items()], 0)
    previous_manifest = previous / manifest.name
    previous_manifest.write_text(fixture_manifest(older, commit, target, previous_archive))
    previous_signature = identities.sign(release_class(older), previous_manifest)
    trusted = dict(environment, NORN_TEST_TRUST_ROOTS=identities.test_roots())
    managed = work / "managed"
    managed.mkdir()
    parsed(subprocess.run([harness, "install", "--manifest", str(previous_manifest), "--signature",
                           str(previous_signature), "--archive", str(previous_archive), "--release", older,
                           "--target", target, "--bin-dir", str(managed), "--format", "json"],
                          env=trusted, text=True, capture_output=True, timeout=WAIT_SECONDS * 4),
           "the harness's install of the older fixture release")
    copy = managed / "norn"
    listing = work / "listing.json"
    listing.write_text(json.dumps(release_listing([
        (version, {path.name: path for path in (manifest, signature, archive)}),
        (older, {path.name: path for path in (previous_manifest, previous_signature, previous_archive)}),
    ])))
    # A nightly is taken only by a copy that follows nightlies.
    channel = ["--channel", "nightly"] if release_class(version) == "nightly" else []
    report = parsed(subprocess.run([str(copy), "self-update", *channel, "--format", "json"],
                                   env=dict(trusted, NORN_TEST_RELEASE_SOURCE=listing.as_uri()), text=True,
                                   capture_output=True, timeout=WAIT_SECONDS * 4),
                    "the managed copy's self-update")
    selected = report.get("available", {}).get("release")
    if report.get("outcome") != "updated" or selected != version or \
            (report.get("replaced") or {}).get("release") != older:
        raise ContractError(f"self-update did not replace {older} with the packaged {version}: {report}")
    identity = check_copy(copy, "updated", environment, expected, suite)
    return {"updater": "harness norn self-update, disposable roots",
            "listing": [version, older], "replaced": older, "selected": selected,
            "manifests_fetched": report.get("search", {}).get("manifests_fetched"),
            "updated_sha256": copy_digest(copy, "updated copy", suite), "updated_identity": identity}


def mutations(entries):
    """Archives a release may not be: (label, files) built from the packaged entries."""
    base = [(name, data, mode) for name, (data, mode) in entries.items()]
    executable = entries["norn"][0]
    return [
        ("extra entry", base + [("notes.txt", b"extra\n", 0o644)]),
        ("traversal", base + [("../norn", executable, 0o755)]),
        ("duplicate", base + [("norn", executable, 0o755)]),
        ("missing executable", [entry for entry in base if entry[0] != "norn"]),
    ]


def write_link_archive(path, entries, mtime, hard=False):
    """An archive whose `completions/norn.bash` is a link to `norn`."""
    with tarfile.open(path, "w:xz", format=tarfile.USTAR_FORMAT) as archive:
        for name, (data, mode) in entries.items():
            info = tarfile.TarInfo(name.rstrip("/"))
            info.mtime, info.mode = mtime, mode
            if name == "completions/norn.bash":
                info.type = tarfile.LNKTYPE if hard else tarfile.SYMTYPE
                info.linkname = "norn" if hard else "../norn"
                archive.addfile(info)
            elif data is None:
                info.type = tarfile.DIRTYPE
                archive.addfile(info)
            else:
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))


def refused_archives(harness, identities, archive, expected, environment, work, destination):
    """Each malformed archive, signed under the disposable keys, is refused by both checks."""
    entries = read_archive(archive)
    version, commit, target = expected["version"], expected["commit"], expected["target"]
    cases = []
    bad = work / "bad"
    bad.mkdir()
    for index, (label, files) in enumerate(mutations(entries) + [("symbolic link", None), ("hard link", None)]):
        directory = bad / str(index)
        directory.mkdir()
        path = directory / archive_name(target)
        if files is None:
            write_link_archive(path, entries, 0, hard=label == "hard link")
        else:
            write_archive(path, files, 0)
        try:
            read_archive(path)
        except ContractError as error:
            reason = str(error)
        else:
            raise ContractError(f"the package check accepted an archive with a {label}")
        manifest = directory / "norn-release-manifest"
        manifest.write_text(fixture_manifest(version, commit, target, path))
        signature = identities.sign(release_class(version), manifest)
        before = digest_tree(destination)
        result = subprocess.run(
            [harness, "install", "--manifest", str(manifest), "--signature", str(signature), "--archive", str(path),
             "--release", version, "--target", target, "--bin-dir", str(destination), "--format", "json"],
            env=dict(environment, NORN_TEST_TRUST_ROOTS=identities.test_roots()), text=True,
            capture_output=True, timeout=WAIT_SECONDS * 2)
        if result.returncode != EXIT_UNTRUSTED or digest_tree(destination) != before:
            raise ContractError(f"norn install did not refuse an archive with a {label}: exit {result.returncode}")
        cases.append({"case": label, "package_check": reason, "install_exit": result.returncode})
    return cases


def native_evidence(here, isolation, signing):
    """Where the check ran: the actual OS, CPU and runner."""
    system, cpu = here
    if system == "Darwin":
        os_version = platform.mac_ver()[0]
    else:
        release = Path("/etc/os-release")
        fields = dict(line.split("=", 1) for line in release.read_text().splitlines() if "=" in line) \
            if release.exists() else {}
        os_version = fields.get("PRETTY_NAME", "").strip('"')
    runner_facts = {key.lower(): os.environ[key] for key in
                    ("RUNNER_NAME", "RUNNER_OS", "RUNNER_ARCH", "RUNNER_ENVIRONMENT", "ImageOS", "ImageVersion")
                    if key in os.environ}
    return {"system": system, "cpu": cpu, "kernel": platform.release(), "os_version": os_version,
            "runner": runner_facts or None, "isolation": isolation, "code_signature": signing,
            "zone_data": zone_data()}


# Where the system zone database is read from, in the order the shipped build's
# zone reader (jiff's `tzdb-zoneinfo`) searches when `TZDIR` is unset.
ZONEINFO = ("/usr/share/zoneinfo", "/etc/zoneinfo")


def zone_data(environment=os.environ, candidates=ZONEINFO):
    """The zone database a local time is read from, or a refusal on an environment without one."""
    for directory in ([environment["TZDIR"]] if environment.get("TZDIR") else []) + list(candidates):
        if Path(directory, "UTC").is_file() and Path(directory, "Europe", "Berlin").is_file():
            return {"directory": directory}
    raise ContractError("no IANA zone database: install the system time zone data (tzdata)")


# ---- the package commands -----------------------------------------------------------------


def package(arguments):
    """Build the candidate, package it, check the package natively and write its receipt."""
    if release_class(arguments.version) is None:
        raise ContractError(f"unsupported release version {arguments.version!r}")
    harness = Path(arguments.harness).resolve()
    if not harness.is_file():
        raise ContractError(f"the harness {harness} is not a file")
    target = arguments.target
    archive_name(target)
    receipt, out = build_release(arguments)
    binary = out / "norn"
    generated = generate_help(binary)
    license_bytes = (ROOT / "LICENSE").read_bytes()
    commit = receipt["expected"]["commit"]
    mtime = int(git("show", "-s", "--format=%ct", commit))
    archive = out / archive_name(target)
    write_archive(archive, assemble(binary, generated, license_bytes), mtime)
    entries = read_archive(archive)
    check_contents(entries, receipt["binary"]["sha256"], license_bytes, generated)
    try:
        evidence = check_package(archive, receipt, harness, arguments.disposable_host)
    except PackageCheckError as error:
        failure = {**package_binding(archive, entries, receipt, os.environ),
                   "kind": PACKAGE_FAILURE_KIND, "suite": error.suite}
        (out / "package-receipt.json").write_text(json.dumps(failure, indent=2) + "\n")
        raise
    roots = trust_roots(TRUST)
    package_receipt = package_record(archive, entries, receipt, roots, evidence,
                                     qualification(roots, compiled_fingerprints(POLICY.read_text()),
                                                   evidence["fixture_replacement"]["disposable_roots"]))
    (out / "package-receipt.json").write_text(json.dumps(package_receipt, indent=2) + "\n")
    print(json.dumps({"ok": True, "archive": str(archive), "sha256": package_receipt["archive"]["sha256"],
                      "qualified": package_receipt["qualification"]["qualified"],
                      "refusals": package_receipt["qualification"]["refusals"]}))


def check(arguments):
    """Check an archive natively against its package receipt, again; print the new evidence."""
    record = json.loads(Path(arguments.receipt).read_text())
    archive = Path(arguments.archive).resolve()
    receipt_names(record, archive)
    try:
        evidence = check_package(archive, record["build_receipt"], Path(arguments.harness).resolve(),
                                 arguments.disposable_host)
    except PackageCheckError as error:
        print(json.dumps({"ok": False, "archive": archive.name, "suite": error.suite}))
        raise
    suite = suite_record(evidence)
    del evidence["cases"]
    print(json.dumps({"ok": True, "archive": archive.name, "evidence": evidence, "suite": suite}))


def receipt_names(record, archive, *, allow_failure=False):
    """`archive` is the file its package receipt names, by name and digest, or a refusal.

    Checked before anything from the archive is read or run; the release evidence
    verifier shares it.
    """
    kinds = (PACKAGE_KIND, PACKAGE_FAILURE_KIND) if allow_failure else (PACKAGE_KIND,)
    if record.get("format") != PACKAGE_FORMAT or record.get("kind") not in kinds:
        raise ContractError("not a norn package receipt of a known format")
    archive = Path(archive)
    if sha256(archive) != record["archive"]["sha256"] or archive.name != record["archive"]["name"]:
        raise ContractError("the archive is not the one its package receipt names")


def suite_record(evidence):
    """A completed check binds the observed version to the fixture install's verified copy."""
    if evidence.get("cases") != [{"name": case, "outcome": "passed"} for case in PACKAGE_CASES]:
        raise ContractError("the package check did not pass every required case")
    replacement = evidence["fixture_replacement"]
    return suite_result({"sha256": replacement["installed_sha256"], "identity": replacement["installed_identity"],
                         "version": evidence["facts"]["version"]["version"]},
                        evidence["cases"])


class PackageCheckError(ContractError):
    def __init__(self, error, suite):
        super().__init__(str(error))
        self.suite = suite


def check_package(archive, receipt, harness, disposable_host):
    expected = dict(receipt["expected"], binary_sha256=receipt["binary"]["sha256"])
    with tempfile.TemporaryDirectory(prefix="norn-package-check-") as stage:
        path = Path(stage) / "expected.json"
        path.write_text(json.dumps(expected))
        progress = SuiteProgress(Path(stage) / "suite.json")
        progress.save()
        try:
            check_recorded_features(receipt["features"])
            return isolated(["exercise", "--archive", str(archive), "--expected", str(path),
                             "--harness", str(harness)], WAIT_SECONDS * 20, disposable_host)
        except (ContractError, ValueError, OSError, subprocess.SubprocessError) as error:
            raise PackageCheckError(error, json.loads(progress.path.read_text())) from error


def check_recorded_features(graph):
    """A recorded feature graph is the live channel alone."""
    for name, features in graph.items():
        if name in TEST_ONLY:
            raise ContractError(f"test-only crate {name} is in the recorded graph")
        allowed = [LIVE_FEATURE] if name in LIVE_PATH else []
        if [f for f in features if f not in allowed]:
            raise ContractError(f"{name} carries development features {features}")
    for name in LIVE_PATH:
        if graph.get(name) != [LIVE_FEATURE]:
            raise ContractError(f"{name} does not carry {LIVE_FEATURE}")


def package_run(environment, commit):
    """Record the producing workflow separately from the product's pinned repository."""
    if environment.get("GITHUB_ACTIONS") != "true":
        return {}
    if environment.get("GITHUB_SHA") != commit:
        raise ContractError("the package checkout differs from GITHUB_SHA")
    run = {"head_sha": commit}
    for key, field in (("GITHUB_REPOSITORY_ID", "repository_id"), ("GITHUB_RUN_ID", "id"),
                       ("GITHUB_RUN_ATTEMPT", "run_attempt")):
        value = environment.get(key, "")
        if not re.fullmatch(r"[1-9][0-9]*", value):
            raise ContractError(f"the package workflow needs a positive {key}")
        run[field] = int(value)
    return {"workflow_run": run}


def package_binding(archive, entries, receipt, environment):
    """Bind completed checks and failure diagnostics to the same build and workflow attempt."""
    data = Path(archive).read_bytes()
    return {
        "format": PACKAGE_FORMAT,
        "product": "norn",
        "release_origin": RELEASE_ORIGIN,
        "repository_id": REPOSITORY_ID,
        **package_run(environment, receipt["expected"]["commit"]),
        "target": receipt["expected"]["target"],
        "version": receipt["expected"]["version"],
        "commit": receipt["expected"]["commit"],
        "archive": {
            "name": Path(archive).name,
            "bytes": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
            "entries": [{"name": name, "bytes": None if body is None else len(body),
                         "sha256": None if body is None else hashlib.sha256(body).hexdigest(),
                         "mode": oct(mode)} for name, (body, mode) in entries.items()],
        },
        "executable": dict(receipt["binary"]),
        "build_receipt": receipt,
    }


def package_record(archive, entries, receipt, roots, evidence, qualified, *, environment=os.environ):
    """The package receipt, format 1: everything that binds one archive to its evidence."""
    return {
        **package_binding(archive, entries, receipt, environment),
        "kind": PACKAGE_KIND,
        "trust": {"roots": roots, "manifest_namespace": MANIFEST_NAMESPACE},
        "qualification": qualified,
        "native": evidence["native"],
        "check": {"facts": evidence["facts"], "exercise": evidence["exercise"]},
        # Three separate claims; none stands for another (docs/release.md).
        "claims": {"production": evidence["production"],
                   "fixture_replacement": evidence["fixture_replacement"],
                   "updater_selection": evidence["updater_selection"]},
        # Added within format 1: the check as a suite, with its versioned reference.
        "suite": suite_record(evidence),
    }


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
    package_command = commands.add_parser("package", help="build, package, check natively and write receipts")
    package_command.add_argument("--version", required=True)
    package_command.add_argument("--out", required=True)
    package_command.add_argument("--target", required=True, choices=sorted(TARGETS))
    package_command.add_argument("--harness", required=True,
                                 help="a test build of norn with norn-client/test-roots, from the same commit")
    check_command = commands.add_parser("check", help="check an archive natively against its package receipt")
    check_command.add_argument("--receipt", required=True)
    check_command.add_argument("--archive", required=True)
    check_command.add_argument("--harness", required=True)
    for command in (build_command, verify_command, package_command, check_command):
        command.add_argument("--disposable-host", action="store_true",
                             help="where no network namespace is available (macOS), run the check's "
                                  "live host on this machine's own network: only on a disposable machine")
    inspect_command = commands.add_parser("inspect", help=argparse.SUPPRESS)
    inspect_command.add_argument("--parent-net", required=True)
    inspect_command.add_argument("--binary", required=True)
    exercise_command = commands.add_parser("exercise", help=argparse.SUPPRESS)
    exercise_command.add_argument("--parent-net", required=True)
    exercise_command.add_argument("--archive", required=True)
    exercise_command.add_argument("--expected", required=True)
    exercise_command.add_argument("--harness", required=True)
    arguments = parser.parse_args()
    try:
        {"build": build, "verify": verify, "inspect": inspect, "package": package, "check": check,
         "exercise": exercise}[arguments.command](arguments)
    except (ContractError, ValueError, KeyError, OSError, subprocess.SubprocessError) as error:
        print(f"release contract: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
