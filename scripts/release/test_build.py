"""The release driver's contract checks, each with the refusal it must give."""

import json
import re
import tempfile
from types import SimpleNamespace
from unittest.mock import patch
import unittest
from pathlib import Path

import build
from build import ContractError

COMMIT = "0123abcd" * 5
ROOT = Path(__file__).resolve().parents[2]
CRATES = "/repo/crates"


def tree(*extra, live=True):
    """A `cargo tree -f '{p}|{f}'` reading of the shipped graph."""
    channel = "channel-live" if live else ""
    lines = [
        f"norn v0.0.0 ({CRATES}/norn)|{channel}",
        f"norn-serve v0.0.0 ({CRATES}/norn-serve)|{channel}",
        f"norn-config v0.0.0 ({CRATES}/norn-config)|{channel}",
        f"norn-host v0.0.0 ({CRATES}/norn-host)|",
        "serde v1.0.228|default,derive,serde_derive,std",
        "notify v8.2.0 (/repo/vendor/notify)|default,macos_fsevent",
        "serde_yaml v0.9.34+deprecated (/repo/vendor/serde_yaml)|",
    ]
    return "\n".join(lines + list(extra)) + "\n"


def report(**changes):
    value = {
        "name": "norn",
        "version": "0.49.0",
        "commit": COMMIT,
        "dirty": False,
        "target": "x86_64-unknown-linux-gnu",
        "channel": "live",
        "app_directory": "norn",
        "default_port": build.LIVE.port,
        "identity": f"0.49.0+{COMMIT[:8]}",
    }
    value.update(changes)
    return value


def facts(**changes):
    value = {
        "version": report(),
        "config_root": "/private/config",
        "doctor": {
            "installation": {
                "config_directory": {"path": "/private/config/norn", "state": "present"},
                "endpoint": {
                    "state": "verified",
                    "address": f"127.0.0.1:{build.LIVE.port}",
                    "build": f"0.49.0+{COMMIT[:8]}",
                    "launch": "explicit",
                },
            }
        },
        "debug_counters_status": 404,
        "serve_exit": 0,
    }
    value.update(changes)
    return value


EXPECTED = build.Expected(version="0.49.0", commit=COMMIT, target="x86_64-unknown-linux-gnu")


class VersionTests(unittest.TestCase):
    def test_a_release_version_is_semver_and_never_the_development_sentinel(self):
        for good in ["0.49.0", "1.0.0", "0.49.0-rc.1"]:
            build.check_version(good)
        for bad in ["0.0.0", "0.0.0-rc.1", "v0.49.0", "0.49", "01.2.3", "0.49.0-", "0.49.0-rc.01", "1.0.2٣", ""]:
            with self.assertRaises(ContractError, msg=bad):
                build.check_version(bad)


class SourceTests(unittest.TestCase):
    def test_a_clean_tree_at_a_full_commit_passes(self):
        build.check_source(COMMIT, "")

    def test_an_unknown_or_short_commit_is_refused(self):
        for commit in ["unknown", COMMIT[:8], ""]:
            with self.assertRaises(ContractError):
                build.check_source(commit, "")

    def test_a_dirty_or_untracked_tree_is_refused(self):
        for status in [" M crates/norn/build.rs\n", "?? stray.txt\n"]:
            with self.assertRaisesRegex(ContractError, "clean"):
                build.check_source(COMMIT, status)


class EnvironmentTests(unittest.TestCase):
    def test_build_affecting_overrides_are_refused(self):
        build.check_environment({"PATH": "/bin", "CARGO_BUILD_JOBS": "3"})
        for key in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS",
                    "CARGO_FEATURE_COUNTERS", "NORN_CLIENT_COUNTERS", "RUSTC_WORKSPACE_WRAPPER",
                    "CARGO_BUILD_RUSTFLAGS", "CARGO_BUILD_RUSTDOCFLAGS", "CARGO_BUILD_RUSTC",
                    "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
                    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", "CARGO_UNSTABLE_BUILD_STD",
                    "RUSTC_WRAPPER", "RUSTUP_TOOLCHAIN", "CARGO_RESOLVER_LOCKFILE_PATH"]:
            with self.assertRaisesRegex(ContractError, key):
                build.check_environment({key: "x"})

    def test_bundled_sqlite_and_native_build_settings_cannot_be_overridden(self):
        for key in ("LIBSQLITE3_SYS_USE_PKG_CONFIG", "LIBSQLITE3_FLAGS", "SQLITE_MAX_VARIABLE_NUMBER",
                    "SQLITE_MAX_COLUMN", "SQLITE_MAX_EXPR_DEPTH", "CFLAGS", "CXXFLAGS",
                    "CC_x86_64_unknown_linux_gnu", "CFLAGS_aarch64-unknown-linux-musl",
                    "TARGET_CC", "HOST_CXXFLAGS", "TARGET_AR", "RUSTC_BOOTSTRAP",
                    "CARGO_INCREMENTAL"):
            with self.subTest(key=key), self.assertRaisesRegex(ContractError, key):
                build.check_environment({key: "1"})

    def test_cargo_config_cannot_redirect_the_lockfile_or_substitute_local_crates(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict("os.environ", {"CARGO_HOME": tmp}):
            root = Path(tmp)
            config = root / ".cargo/config.toml"
            config.parent.mkdir()
            for setting, value in [("resolver.lockfile-path", '"other/Cargo.lock"'),
                                   ("paths", '["../local-crate"]'),
                                   ("patch", '{ crates-io = { notify = { path = "../notify" } } }')]:
                config.write_text(f"{setting} = {value}\n")
                with self.subTest(setting=setting), self.assertRaisesRegex(ContractError, setting):
                    build.build_inputs(root, "compiler", root / "target")

    def test_release_inputs_neutralize_local_compiler_settings_and_track_config_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / ".cargo/config.toml"
            config.parent.mkdir()
            config.write_text('[build]\nrustc-wrapper = "local"\n')
            with patch.dict("os.environ", {"CARGO_HOME": tmp, "CARGO_REGISTRY_TOKEN": "private"}, clear=True):
                inputs = build.build_inputs(root, "compiler", root / "target")
                env = inputs["environment"]
                for key in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "CARGO_ENCODED_RUSTFLAGS"):
                    self.assertEqual(env[key], "")
                self.assertEqual(env["RUSTC"], "compiler")
                self.assertNotIn("private", json.dumps(inputs))
                self.assertIn(build.sha256(config), [item["sha256"] for item in inputs["cargo_configs"]])
                config.write_text('[build]\nrustflags = ["-C", "debuginfo=1"]\n')
                self.assertNotEqual(inputs, build.build_inputs(root, "compiler", root / "target"))
                config.write_text("[profile.release]\ndebug = true\n")
                with self.assertRaisesRegex(ContractError, "profile"):
                    build.build_inputs(root, "compiler", root / "target")


class FeatureGraphTests(unittest.TestCase):
    def test_the_live_graph_with_only_the_channel_feature_passes(self):
        graph = build.check_features(tree(), CRATES)
        self.assertEqual(graph["norn-config"], ["channel-live"])

    def test_a_graph_without_the_live_channel_is_refused(self):
        with self.assertRaisesRegex(ContractError, "channel-live"):
            build.check_features(tree(live=False), CRATES)

    def test_development_features_are_refused(self):
        for line in [
            f"norn-host v0.0.0 ({CRATES}/norn-host)|evidence",
            f"norn-serve v0.0.0 ({CRATES}/norn-serve)|channel-live,counters",
            f"norn-fs v0.0.0 ({CRATES}/norn-fs)|induced-failure",
            f"norn-config v0.0.0 ({CRATES}/norn-config)|channel-live,test-support",
            f"norn-client v0.0.0 ({CRATES}/norn-client)|counters",
            f"norn-trust v0.0.0 ({CRATES}/norn-trust)|test-roots",
            f"norn-client v0.0.0 ({CRATES}/norn-client)|test-roots",
        ]:
            with self.assertRaises(ContractError, msg=line):
                build.check_features(tree(line), CRATES)

    def test_test_only_crates_are_refused_in_the_shipped_graph(self):
        for name in ["norn-testkit", "norn-fixtures", "norn-workspace-hack"]:
            with self.assertRaisesRegex(ContractError, name):
                build.check_features(tree(f"{name} v0.0.0 ({CRATES}/{name})|"), CRATES)


class TrustTests(unittest.TestCase):
    """The release-signing roots a build is pinned to, and what may not replace them."""

    def pins(self, **files):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        for name in build.TRUST_FILES:
            Path(tmp.name, name).write_text(files.get(name.replace(".", "_"), "# none\n"))
        return tmp.name

    def test_the_test_roots_feature_never_ships(self):
        line = f"norn-trust v0.0.0 ({CRATES}/norn-trust)|test-roots"
        with self.assertRaisesRegex(ContractError, "norn-trust carries development features"):
            build.check_features(tree(line), CRATES)

    def test_no_environment_setting_can_substitute_a_signing_root(self):
        for key in ("NORN_TRUST_ROOT", "NORN_STABLE_ROOT", "CARGO_FEATURE_TEST_ROOTS"):
            with self.subTest(key=key), self.assertRaisesRegex(ContractError, key):
                build.check_environment({key: "ssh-ed25519 AAAA fixture"})

    def test_the_committed_pins_are_recorded_and_unshared(self):
        pins = build.trust_pins(build.TRUST)
        self.assertEqual(sorted(pins), sorted(build.TRUST_FILES))
        self.assertFalse(set(pins["stable.allowed_signers"]) & set(pins["nightly.allowed_signers"]))
        compiled = build.compiled_fingerprints(build.POLICY.read_text())
        for label, name in (("stable", "stable.allowed_signers"), ("nightly", "nightly.allowed_signers"),
                            ("revoked", "revoked_keys")):
            self.assertCountEqual(compiled[label], [build.fingerprint(key) for key in pins[name]], msg=label)

    def test_pinned_keys_are_read_without_comments(self):
        key = 'norn-stable namespaces="norn-release-manifest" ssh-ed25519 AAAAstable owner\n'
        pins = build.trust_pins(self.pins(stable_allowed_signers=f"# comment\n\n{key}"))
        self.assertEqual(pins["stable.allowed_signers"], ["AAAAstable"])
        self.assertEqual(pins["nightly.allowed_signers"], [])

    def test_a_root_shared_by_both_classes_is_refused(self):
        line = 'norn-{0} namespaces="norn-release-manifest" ssh-ed25519 AAAAshared owner\n'
        directory = self.pins(stable_allowed_signers=line.format("stable"),
                              nightly_allowed_signers=line.format("nightly"))
        with self.assertRaisesRegex(ContractError, "both stable and nightly"):
            build.trust_pins(directory)

    def test_a_pin_that_is_not_ed25519_is_refused(self):
        directory = self.pins(revoked_keys="ssh-rsa AAAArsa owner\n")
        with self.assertRaisesRegex(ContractError, "not ssh-ed25519"):
            build.trust_pins(directory)


class ObservationTests(unittest.TestCase):
    def test_the_live_candidate_passes(self):
        build.check_facts(facts(), EXPECTED)

    def test_a_dev_channel_binary_is_refused(self):
        dev = report(channel="dev", app_directory="norn-dev", default_port=build.DEV.port)
        with self.assertRaisesRegex(ContractError, "channel"):
            build.check_facts(facts(version=dev), EXPECTED)

    def test_the_development_version_is_refused(self):
        with self.assertRaisesRegex(ContractError, "version"):
            build.check_facts(facts(version=report(version="0.0.0", identity=f"0.0.0+{COMMIT[:8]}")),
                              EXPECTED)

    def test_an_unknown_or_dirty_commit_is_refused(self):
        for changes in [{"commit": "unknown", "identity": "0.49.0+unknown"},
                        {"dirty": True, "identity": f"0.49.0+{COMMIT[:8]}-dirty"},
                        {"commit": "f" * 40, "identity": "0.49.0+ffffffff"}]:
            with self.assertRaises(ContractError, msg=str(changes)):
                build.check_facts(facts(version=report(**changes)), EXPECTED)

    def test_a_wrong_target_is_refused(self):
        with self.assertRaisesRegex(ContractError, "target"):
            build.check_facts(facts(version=report(target="aarch64-apple-darwin")), EXPECTED)

    def test_the_host_must_verify_on_the_live_default_port_with_this_build(self):
        doctor = facts()["doctor"]
        doctor["installation"]["endpoint"]["address"] = f"127.0.0.1:{build.DEV.port}"
        with self.assertRaisesRegex(ContractError, "endpoint"):
            build.check_facts(facts(doctor=doctor), EXPECTED)
        doctor["installation"]["endpoint"] = {"state": "unavailable", "address": "x", "reason": "y"}
        with self.assertRaisesRegex(ContractError, "endpoint"):
            build.check_facts(facts(doctor=doctor), EXPECTED)

    def test_the_config_directory_must_be_the_live_one_under_the_private_root(self):
        doctor = facts()["doctor"]
        doctor["installation"]["config_directory"]["path"] = "/private/config/norn-dev"
        with self.assertRaisesRegex(ContractError, "directory"):
            build.check_facts(facts(doctor=doctor), EXPECTED)

    def test_a_served_debug_route_is_refused(self):
        with self.assertRaisesRegex(ContractError, "debug"):
            build.check_facts(facts(debug_counters_status=200), EXPECTED)

    def test_a_receipt_bound_to_other_bytes_is_refused(self):
        receipt = {"binary": {"sha256": "a" * 64}, "facts": facts(), "expected": EXPECTED._asdict()}
        with self.assertRaisesRegex(ContractError, "sha256"):
            build.check_receipt(receipt, "b" * 64, facts())
        build.check_receipt(receipt, "a" * 64, facts())


    def test_a_digest_mismatch_is_rejected_before_executing_the_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / "norn"
            binary.write_bytes(b"other build")
            receipt = root / "receipt.json"
            receipt.write_text(json.dumps({
                "format": build.FORMAT, "product": "norn", "expected": EXPECTED._asdict(),
                "binary": {"sha256": "a" * 64, "bytes": binary.stat().st_size, "name": "norn"},
            }))
            with patch.object(build, "inspect_isolated", return_value=facts()) as inspect:
                with self.assertRaisesRegex(ContractError, "sha256"):
                    build.verify(SimpleNamespace(receipt=receipt, binary=binary))
                inspect.assert_not_called()

    def test_an_invalid_hello_stops_the_debug_check_before_the_authenticated_request(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / "norn"
            directory.mkdir()
            (directory / "tokens.toml").write_text('[tokens.default]\nsecret = "' + "ab" * 32 + '"')
            with patch("http.client.HTTPConnection") as connection:
                peer = connection.return_value
                peer.sock.getsockname.return_value = ("127.0.0.1", 44444)
                peer.getresponse.return_value.status = 200
                peer.getresponse.return_value.read.return_value = b'{"version":1}'
                with self.assertRaisesRegex(ValueError, "hello"):
                    build.debug_status(tmp, "norn", build.LIVE.port)
                self.assertEqual(peer.request.call_count, 1)
                self.assertEqual(peer.request.call_args.args[:2], ("POST", "/v1/hello"))


TARGET = "x86_64-unknown-linux-musl"
HELP = {name: f"help for {name}\n".encode() for name in build.GENERATED_HELP}
LICENSE = b"license text\n"
EXECUTABLE = b"\x7fELF packaged norn"


def archive_files(**changes):
    """The packaged files, with `changes` replacing one entry's bytes by name."""
    generated = dict(HELP)
    files = []
    for name in build.ARCHIVE_ENTRIES:
        if name == "norn":
            files.append((name, changes.get(name, EXECUTABLE), 0o755))
        elif name == "LICENSE":
            files.append((name, changes.get(name, LICENSE), 0o644))
        elif name.endswith("/"):
            files.append((name, None, 0o755))
        else:
            files.append((name, changes.get(name, generated[name]), 0o644))
    return files


class ArchiveTests(unittest.TestCase):
    """The archive a target ships: only the allowed entries, each once, no links."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def write(self, files, name="a.tar.xz"):
        path = self.dir / name
        build.write_archive(path, files, 1700000000)
        return path

    def test_an_archive_is_named_for_its_target_and_only_release_targets_are_named(self):
        self.assertEqual(build.archive_name(TARGET), "norn-x86_64-unknown-linux-musl.tar.xz")
        for target in ("x86_64-unknown-linux-gnu", "aarch64-pc-windows-msvc", ""):
            with self.subTest(target=target), self.assertRaisesRegex(ContractError, "not a release target"):
                build.archive_name(target)

    def test_the_packaged_files_round_trip_with_their_modes_and_identical_bytes(self):
        first = self.write(archive_files(), "first.tar.xz")
        second = self.write(archive_files(), "second.tar.xz")
        self.assertEqual(first.read_bytes(), second.read_bytes())
        entries = build.read_archive(first)
        self.assertEqual(list(entries), list(build.ARCHIVE_ENTRIES))
        self.assertEqual(entries["norn"], (EXECUTABLE, 0o755))
        self.assertIsNone(entries["completions/"][0])

    def test_an_extra_entry_or_a_traversal_is_refused(self):
        for extra in ("notes.txt", "../norn", "/norn", "completions/norn.ps1", "./norn"):
            path = self.write(archive_files() + [(extra, b"x", 0o644)])
            with self.subTest(entry=extra), self.assertRaisesRegex(ContractError, "an entry a release may not"):
                build.read_archive(path)

    def test_a_duplicate_entry_is_refused(self):
        path = self.write(archive_files() + [("norn", EXECUTABLE, 0o755)])
        with self.assertRaisesRegex(ContractError, "holds norn twice"):
            build.read_archive(path)

    def test_a_missing_entry_is_refused(self):
        for missing in ("norn", "norn.1", "completions/_norn"):
            files = [entry for entry in archive_files() if entry[0] != missing]
            with self.subTest(missing=missing), self.assertRaisesRegex(ContractError, f"missing {missing}"):
                build.read_archive(self.write(files))

    def test_a_symbolic_or_hard_link_is_refused(self):
        entries = build.read_archive(self.write(archive_files()))
        for hard in (False, True):
            path = self.dir / f"link-{hard}.tar.xz"
            build.write_link_archive(path, entries, 0, hard=hard)
            with self.subTest(hard=hard), self.assertRaisesRegex(ContractError, "holds a link"):
                build.read_archive(path)

    def test_a_directory_where_a_file_belongs_is_refused(self):
        files = [entry if entry[0] != "norn.1" else ("norn.1/", None, 0o755) for entry in archive_files()]
        with self.assertRaisesRegex(ContractError, "may not"):
            build.read_archive(self.write(files))

    def test_an_oversized_archive_is_refused_before_it_is_read(self):
        path = self.write(archive_files())
        with patch.object(build, "ARCHIVE_MAX_BYTES", 16), patch("tarfile.open") as opened:
            with self.assertRaisesRegex(ContractError, "bound"):
                build.read_archive(path)
            opened.assert_not_called()

    def test_the_package_mutations_cover_every_refusal_the_installers_hold(self):
        entries = build.read_archive(self.write(archive_files()))
        labels = [label for label, _ in build.mutations(entries)]
        self.assertEqual(labels, ["extra entry", "traversal", "duplicate", "missing executable"])
        for label, files in build.mutations(entries):
            with self.subTest(case=label), self.assertRaises(ContractError):
                build.read_archive(self.write(files, f"{labels.index(label)}.tar.xz"))

    def test_the_driver_and_both_installers_allow_the_same_entries(self):
        rust = (ROOT / "crates/norn-client/src/install.rs").read_text()
        listed = re.search(r"const ARCHIVE_ENTRIES: \[&str; \d+\] = \[(.*?)\];", rust, re.S).group(1)
        self.assertEqual(tuple(re.findall(r'"([^"]+)"', listed)), build.ARCHIVE_ENTRIES)
        shell = (ROOT / "scripts/release/install.sh").read_text()
        self.assertIn('split("' + " ".join(build.ARCHIVE_ENTRIES) + '"', shell)


class ContentsTests(unittest.TestCase):
    """The archive holds the receipt's binary, the license and the binary's own help."""

    def entries(self, **changes):
        return {name: (data, mode) for name, data, mode in archive_files(**changes)}

    def digest(self):
        return build.hashlib.sha256(EXECUTABLE).hexdigest()

    def test_the_packaged_files_match(self):
        build.check_contents(self.entries(), self.digest(), LICENSE, HELP)

    def test_an_unrelated_binary_is_refused(self):
        with self.assertRaisesRegex(ContractError, "is not the build receipt's binary"):
            build.check_contents(self.entries(norn=b"another program"), self.digest(), LICENSE, HELP)

    def test_stale_generated_help_is_refused_for_each_file(self):
        for name in build.GENERATED_HELP:
            with self.subTest(file=name), self.assertRaisesRegex(ContractError, f"stale generated help: {name}"):
                build.check_contents(self.entries(**{name: b"an older graph\n"}), self.digest(), LICENSE, HELP)

    def test_another_license_is_refused(self):
        with self.assertRaisesRegex(ContractError, "LICENSE is not the source's"):
            build.check_contents(self.entries(LICENSE=b"other\n"), self.digest(), LICENSE, HELP)

    def test_a_non_executable_norn_is_refused(self):
        entries = self.entries()
        entries["norn"] = (EXECUTABLE, 0o644)
        with self.assertRaisesRegex(ContractError, "not executable"):
            build.check_contents(entries, self.digest(), LICENSE, HELP)

    def test_generated_help_is_what_the_binary_itself_prints(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake = Path(tmp) / "norn"
            fake.write_text('#!/bin/sh\nprintf "%s:%s\\n" "$1" "$2"\n')
            fake.chmod(0o755)
            generated = build.generate_help(str(fake))
        self.assertEqual(generated["norn.1"], b"manpage:\n")
        self.assertEqual(generated["completions/_norn"], b"completions:zsh\n")
        self.assertEqual(generated["completions/norn.fish"], b"completions:fish\n")

    def test_a_binary_that_cannot_print_its_help_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake = Path(tmp) / "norn"
            fake.write_text("#!/bin/sh\nexit 3\n")
            fake.chmod(0o755)
            with self.assertRaisesRegex(ContractError, "manpage exited 3"):
                build.generate_help(str(fake))


class TargetTests(unittest.TestCase):
    """Each archive runs on its own CPU and OS, and says which target it is."""

    def test_each_target_runs_only_natively(self):
        build.check_native("aarch64-apple-darwin", ("Darwin", "aarch64"))
        build.check_native(TARGET, ("Linux", "x86_64"))
        for target, here in [("x86_64-apple-darwin", ("Darwin", "aarch64")),
                             ("aarch64-unknown-linux-musl", ("Linux", "x86_64")),
                             ("x86_64-unknown-linux-musl", ("Darwin", "x86_64"))]:
            with self.subTest(target=target), self.assertRaisesRegex(ContractError, "does not run natively"):
                build.check_native(target, here)

    def test_a_wrong_target_archive_or_binary_is_refused(self):
        build.check_target(TARGET, build.archive_name(TARGET), report(target=TARGET))
        with self.assertRaisesRegex(ContractError, "not named for target"):
            build.check_target(TARGET, "norn-aarch64-unknown-linux-musl.tar.xz", report(target=TARGET))
        with self.assertRaisesRegex(ContractError, "reports target"):
            build.check_target(TARGET, build.archive_name(TARGET), report(target="aarch64-unknown-linux-musl"))

    def test_a_musl_target_builds_its_c_with_musl_and_the_host_keeps_cc(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict("os.environ", {"CARGO_HOME": tmp}, clear=True):
            env = build.build_inputs(Path(tmp), "compiler", Path(tmp) / "target", TARGET)["environment"]
            self.assertEqual(env["CC_x86_64_unknown_linux_musl"], "musl-gcc")
            self.assertEqual(env["CC"], "cc")
            darwin = build.build_inputs(Path(tmp), "compiler", Path(tmp) / "target",
                                        "aarch64-apple-darwin")["environment"]
            self.assertNotIn("musl-gcc", darwin.values())

    def test_every_release_target_is_one_the_installers_name(self):
        shell = (ROOT / "scripts/release/install.sh").read_text()
        for target, (system, cpu) in build.TARGETS.items():
            self.assertIn(target.removeprefix(f"{cpu}-"), shell)
        self.assertEqual(sorted(build.TARGETS), sorted(build.TARGETS_BY_HOST.values()))


class QualificationTests(unittest.TestCase):
    """Only reviewed production roots qualify a candidate; packaging records the refusal."""

    STABLE = "AAAAC3NzaC1lZDI1NTE5AAAAIHN0YWJsZS1rZXktZm9yLXRoZS10ZXN0cy0wMDAw"
    NIGHTLY = "AAAAC3NzaC1lZDI1NTE5AAAAIG5pZ2h0bHkta2V5LWZvci10aGUtdGVzdHMtMDAw"

    def roots(self, stable=STABLE, nightly=NIGHTLY, comment="owner", revoked=()):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        for name, key, label in [("stable.allowed_signers", stable, "stable"),
                                 ("nightly.allowed_signers", nightly, "nightly")]:
            line = f'norn-{label} namespaces="norn-release-manifest" ssh-ed25519 {key} {comment}\n' if key else ""
            Path(tmp.name, name).write_text(line)
        Path(tmp.name, "revoked_keys").write_text("".join(f"ssh-ed25519 {key} revoked\n" for key in revoked))
        return build.trust_roots(tmp.name)

    def compiled(self, *keys):
        return {"stable": [build.fingerprint(self.STABLE)] if self.STABLE in keys else [],
                "nightly": [build.fingerprint(self.NIGHTLY)] if self.NIGHTLY in keys else [], "revoked": []}

    def test_empty_production_roots_refuse_qualification_for_both_classes(self):
        verdict = build.qualification(self.roots(stable=None, nightly=None), self.compiled())
        self.assertFalse(verdict["qualified"])
        self.assertEqual(verdict["refusals"], [
            "missing production root: no stable signing root is pinned",
            "missing production root: no nightly signing root is pinned"])

    def test_reviewed_production_roots_qualify(self):
        verdict = build.qualification(self.roots(), self.compiled(self.STABLE, self.NIGHTLY))
        self.assertEqual(verdict, {"qualified": True, "refusals": []})

    def test_a_shared_root_is_refused(self):
        verdict = build.qualification(self.roots(nightly=self.STABLE), self.compiled(self.STABLE))
        self.assertIn(f"shared root: {build.fingerprint(self.STABLE)} is pinned for both stable and nightly",
                      verdict["refusals"])

    def test_a_root_not_compiled_into_the_verifier_is_unapproved(self):
        verdict = build.qualification(self.roots(), self.compiled(self.STABLE))
        self.assertIn(f"unapproved root: nightly root {build.fingerprint(self.NIGHTLY)} is not a reviewed "
                      "production pin", verdict["refusals"])

    def test_a_compiled_root_the_bootstrap_verifier_lacks_is_unapproved(self):
        verdict = build.qualification(self.roots(nightly=None), self.compiled(self.STABLE, self.NIGHTLY))
        self.assertIn(f"unapproved root: nightly root {build.fingerprint(self.NIGHTLY)} is compiled in but not "
                      "pinned for the bootstrap verifier", verdict["refusals"])

    def test_a_pinned_root_that_is_revoked_is_refused(self):
        compiled = self.compiled(self.STABLE, self.NIGHTLY)
        refusal = f"revoked root: stable root {build.fingerprint(self.STABLE)} is revoked"
        listed = build.qualification(self.roots(revoked=[self.STABLE]), compiled)
        self.assertFalse(listed["qualified"])
        self.assertIn(refusal, listed["refusals"])
        compiled_revoked = build.qualification(self.roots(), dict(compiled, revoked=[build.fingerprint(self.STABLE)]))
        self.assertFalse(compiled_revoked["qualified"])
        self.assertIn(refusal, compiled_revoked["refusals"])

    def test_a_fixture_root_is_refused_by_its_marking_or_as_a_disposable_identity(self):
        compiled = self.compiled(self.STABLE, self.NIGHTLY)
        marked = build.qualification(self.roots(comment="fixture-stable"), compiled)
        self.assertIn(f"fixture root: stable root {build.fingerprint(self.STABLE)} is a test identity",
                      marked["refusals"])
        generated = build.qualification(self.roots(), compiled, [build.fingerprint(self.NIGHTLY)])
        self.assertIn(f"fixture root: nightly root {build.fingerprint(self.NIGHTLY)} is a test identity",
                      generated["refusals"])

    def test_fingerprints_are_the_ones_ssh_keygen_prints(self):
        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "k"
            build.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(key)])
            printed = build.run(["ssh-keygen", "-l", "-E", "sha256", "-f", f"{key}.pub"]).split()[1]
            self.assertEqual(build.fingerprint(key.with_suffix(".pub").read_text().split()[1]), printed)

    def test_the_compiled_pins_are_read_from_the_verifier_source(self):
        source = ('pub const STABLE_ROOTS: &[Pin<\'static>] = &[Pin { key: "ssh-ed25519 AAAA", '
                  'fingerprint: "SHA256:abc+/1" }];\npub const NIGHTLY_ROOTS: &[Pin<\'static>] = &[];\n'
                  'pub const REVOKED: &[Pin<\'static>] = &[];\n')
        self.assertEqual(build.compiled_fingerprints(source),
                         {"stable": ["SHA256:abc+/1"], "nightly": [], "revoked": []})
        with self.assertRaisesRegex(ContractError, "declares no NIGHTLY_ROOTS"):
            build.compiled_fingerprints(source.replace("NIGHTLY_ROOTS", "OTHER"))


class OverrideTests(unittest.TestCase):
    """No test root or override reaches a package."""

    def test_every_test_build_variable_is_one_the_package_check_sets(self):
        names = set()
        for path in (ROOT / "crates/norn-client/src").rglob("*.rs"):
            names |= set(re.findall(r'"(NORN_TEST_[A-Z_]+)"', path.read_text()))
        self.assertTrue(names)
        self.assertEqual(names, set(build.TEST_OVERRIDES))

    def test_no_test_build_variable_can_reach_a_release_build(self):
        for key in build.TEST_OVERRIDES:
            with self.subTest(key=key), self.assertRaisesRegex(ContractError, key):
                build.check_environment({key: "x"})

    def test_a_recorded_graph_with_a_test_feature_is_refused_before_the_check(self):
        graph = {"norn": ["channel-live"], "norn-serve": ["channel-live"], "norn-config": ["channel-live"]}
        build.check_recorded_features(graph)
        with self.assertRaisesRegex(ContractError, "norn-trust carries development features"):
            build.check_recorded_features(dict(graph, **{"norn-trust": ["test-roots"]}))
        with self.assertRaisesRegex(ContractError, "test-only crate norn-testkit"):
            build.check_recorded_features(dict(graph, **{"norn-testkit": []}))


class PackageReceiptTests(unittest.TestCase):
    """The package receipt keeps an archive, its build and its evidence together."""

    def evidence(self):
        return {"native": {"system": "Linux", "cpu": "x86_64"}, "facts": facts(), "exercise": {"x": 1},
                "cases": [{"name": case, "outcome": "passed"} for case in build.PACKAGE_CASES],
                "production": {"fixture_manifest": {"exit": 10}},
                "fixture_replacement": {"disposable_roots": ["SHA256:fixture"], "installed_sha256": "e" * 64,
                                        "installed_identity": "0.49.0+0123abcd"},
                "updater_selection": {"outcome": "updated"}}

    def test_a_completed_receipt_requires_every_case_to_have_passed(self):
        for cases in ([], [{"name": "identity", "outcome": "passed"}],
                      [{"name": case, "outcome": "failed" if case == "rebuild" else "passed"}
                       for case in build.PACKAGE_CASES]):
            with self.subTest(cases=cases), self.assertRaises(ContractError):
                build.suite_record(dict(self.evidence(), cases=cases))

    def test_only_a_hosted_package_records_the_producing_run_and_attempt(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / build.archive_name(TARGET)
            build.write_archive(path, archive_files(), 0)
            receipt = {"expected": dict(EXPECTED._asdict(), target=TARGET), "binary": {}}
            inputs = (path, build.read_archive(path), receipt, [], self.evidence(), {})
            local = build.package_record(*inputs, environment={})
            self.assertNotIn("workflow_run", local)
            build.receipt_names(local, path)
            hosted = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY_ID": "1314137500",
                      "GITHUB_RUN_ID": "902", "GITHUB_RUN_ATTEMPT": "2", "GITHUB_SHA": COMMIT}
            record = build.package_record(*inputs, environment=hosted)
            self.assertEqual(record["workflow_run"], {"repository_id": 1314137500, "id": 902,
                                                       "run_attempt": 2, "head_sha": COMMIT})
            for change in ({"GITHUB_RUN_ATTEMPT": ""}, {"GITHUB_RUN_ID": "0"}, {"GITHUB_SHA": "d" * 40}):
                with self.subTest(change=change), self.assertRaises(ContractError):
                    build.package_record(*inputs, environment=dict(hosted, **change))

    def test_the_receipt_binds_the_archive_the_build_the_pins_and_the_separate_claims(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / build.archive_name(TARGET)
            build.write_archive(path, archive_files(), 0)
            receipt = {"expected": dict(EXPECTED._asdict(), target=TARGET),
                       "binary": {"name": "norn", "sha256": "e" * 64, "bytes": 3}, "features": {}}
            verdict = {"qualified": False, "refusals": ["missing production root: no stable signing root is pinned"]}
            record = build.package_record(path, build.read_archive(path), receipt, [], self.evidence(), verdict,
                                          environment={})
            data = path.read_bytes()
        self.assertEqual((record["format"], record["kind"], record["product"]), (1, "norn-package-receipt", "norn"))
        self.assertEqual(record["release_origin"], "https://github.com/dbtlr/norn/releases")
        self.assertEqual(record["repository_id"], 1314137500)
        self.assertEqual(record["archive"]["sha256"], build.hashlib.sha256(data).hexdigest())
        self.assertEqual(record["archive"]["bytes"], len(data))
        self.assertEqual(record["executable"]["sha256"], "e" * 64)
        self.assertIs(record["build_receipt"], receipt)
        self.assertFalse(record["qualification"]["qualified"])
        self.assertEqual(sorted(record["claims"]), ["fixture_replacement", "production", "updater_selection"])
        self.assertEqual(record["claims"]["updater_selection"], {"outcome": "updated"})
        self.assertEqual(record["native"], {"system": "Linux", "cpu": "x86_64"})
        self.assertEqual((record["suite"]["name"], record["suite"]["installed"]["sha256"]), ("package-check", "e" * 64))

    def test_a_check_of_another_archive_is_refused_before_anything_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / build.archive_name(TARGET)
            archive.write_bytes(b"other bytes")
            receipt = Path(tmp) / "package-receipt.json"
            receipt.write_text(json.dumps({"format": 1, "kind": "norn-package-receipt",
                                           "archive": {"name": archive.name, "sha256": "a" * 64}}))
            with patch.object(build, "isolated") as isolated:
                with self.assertRaisesRegex(ContractError, "not the one its package receipt names"):
                    build.check(SimpleNamespace(receipt=receipt, archive=archive, harness=archive))
                isolated.assert_not_called()

    def test_the_copy_an_update_replaces_is_an_older_stable_release(self):
        for version, older in [("0.49.0", "0.48.0"), ("0.49.3", "0.49.2"), ("2.0.0", "1.0.0"), ("0.0.1", "0.0.0"),
                               ("0.49.0-nightly.20261219.1", "0.48.0"), ("0.49.1-nightly.20261219.1", "0.49.0")]:
            with self.subTest(version=version):
                self.assertEqual(build.older_release(version), older)
                self.assertEqual(build.release_class(older), "stable")

    def test_a_listing_names_each_release_s_assets_newest_first(self):
        listing = build.release_listing([("0.49.0", {"norn-release-manifest": Path("/r/new/m")}),
                                         ("0.48.0", {"b": Path("/r/old/b"), "a": Path("/r/old/a")}),
                                         ("0.50.0-nightly.20261219.1", {})])
        self.assertEqual([entry["tag_name"] for entry in listing], ["v0.49.0", "v0.48.0", "v0.50.0-nightly.20261219.1"])
        self.assertEqual([entry["prerelease"] for entry in listing], [False, False, True])
        self.assertFalse(any(entry["draft"] for entry in listing))
        self.assertEqual(listing[0]["assets"], [{"name": "norn-release-manifest",
                                                 "browser_download_url": "file:///r/new/m"}])
        self.assertEqual([asset["name"] for asset in listing[1]["assets"]], ["a", "b"])

    def test_a_refusal_is_read_from_its_json_envelope(self):
        result = SimpleNamespace(returncode=10, stdout="",
                                 stderr='{"error":{"code":"install/untrusted","message":"Not verified."}}')
        self.assertEqual(build.refusal(result), {"exit": 10, "code": "install/untrusted", "message": "Not verified."})
        self.assertEqual(build.refusal(SimpleNamespace(returncode=1, stdout="x", stderr="")),
                         {"exit": 1, "code": None, "message": None})

    def test_a_fixture_manifest_names_this_target_s_archive_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / build.archive_name(TARGET)
            path.write_bytes(b"archive bytes")
            manifest = build.fixture_manifest("0.49.0", COMMIT, TARGET, path).splitlines()
        self.assertEqual(manifest[:9], ["norn-release-manifest 1", "product norn",
                                        "origin https://github.com/dbtlr/norn/releases", "repository-id 1314137500",
                                        "class stable", "version 0.49.0", "tag v0.49.0", f"source {COMMIT}",
                                        f"build 0.49.0+{COMMIT[:8]}"])
        self.assertIn(f"archive {build.archive_name(TARGET)} 13 {build.hashlib.sha256(b'archive bytes').hexdigest()}",
                      manifest)
        self.assertEqual([line.split()[1] for line in manifest[9:]], [build.archive_name(t) for t in build.TARGETS])


class HeldRefusalTests(unittest.TestCase):
    """A rebuild refused while the host's own work on the vault winds down is asked again, within a bound."""

    def answer(self, code, stdout="", stderr=""):
        return SimpleNamespace(returncode=code, stdout=stdout, stderr=stderr)

    def held(self):
        return self.answer(24, stderr='{"code": "host/entry-held", "message": "work on `fixture` is in flight"}')

    def test_a_held_rebuild_is_asked_again_until_it_starts(self):
        answers = [self.held(), self.held(), self.answer(0, stdout='{"started": true}')]
        with patch("time.sleep") as slept:
            self.assertEqual(build.past_held(lambda: answers.pop(0), "vault rebuild"), {"started": True})
        self.assertEqual(answers, [])
        self.assertEqual(slept.call_count, 2)

    def test_another_refusal_with_the_same_exit_is_not_asked_again(self):
        asked = []

        def run():
            asked.append(1)
            return self.answer(24, stderr='{"code": "host/entry-withdrawn", "message": "another refusal"}')

        with patch("time.sleep"), self.assertRaisesRegex(ContractError, "vault rebuild exited 24"):
            build.past_held(run, "vault rebuild")
        self.assertEqual(len(asked), 1)

    def test_a_rebuild_held_past_the_bound_fails_with_the_refusal(self):
        with patch("time.sleep"), patch("time.monotonic", side_effect=[0, 0, build.WAIT_SECONDS + 1]), \
                self.assertRaisesRegex(ContractError, "host/entry-held"):
            build.past_held(self.held, "vault rebuild")


class PlatformTests(unittest.TestCase):
    """What a documented environment must offer, and how the check isolates the port."""

    def test_zone_data_is_found_through_tzdir_or_the_system_database(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "Europe").mkdir()
            (Path(tmp) / "UTC").write_text("")
            (Path(tmp) / "Europe" / "Berlin").write_text("")
            self.assertEqual(build.zone_data({"TZDIR": tmp}, ()), {"directory": tmp})
            self.assertEqual(build.zone_data({}, ("/nonexistent", tmp)), {"directory": tmp})
        with self.assertRaisesRegex(ContractError, "no IANA zone database"):
            build.zone_data({}, ("/nonexistent",))

    def test_only_macos_checks_without_a_network_namespace(self):
        with patch("platform.system", return_value="Linux"):
            with self.assertRaisesRegex(ContractError, "only macOS"):
                build.enter_isolation(build.HOST_NETWORK)

    def test_without_a_network_namespace_the_check_needs_the_disposable_host_acknowledgment(self):
        with patch("platform.system", return_value="Darwin"), patch("subprocess.run") as started:
            with self.assertRaisesRegex(ContractError, "no private network namespace.*--disposable-host"):
                build.isolated(["exercise"], 1)
            started.assert_not_called()
            started.return_value = SimpleNamespace(returncode=0, stdout="{}", stderr="")
            self.assertEqual(build.isolated(["exercise"], 1, disposable_host=True), {})
            self.assertEqual(started.call_args.args[0][-2:], ["--parent-net", build.HOST_NETWORK])

    def test_with_a_network_namespace_the_acknowledgment_changes_nothing(self):
        commands = []
        with patch("platform.system", return_value="Linux"), patch("shutil.which", return_value="/usr/bin/unshare"), \
                patch("os.readlink", return_value="net:[1]"), patch("subprocess.run") as started:
            started.return_value = SimpleNamespace(returncode=0, stdout="{}", stderr="")
            for acknowledged in (False, True):
                build.isolated(["exercise"], 1, disposable_host=acknowledged)
                commands.append(started.call_args.args[0])
        self.assertEqual(commands[0], commands[1])
        self.assertEqual(commands[0][:4], ["unshare", "--user", "--map-root-user", "--net"])

    def test_package_and_check_refuse_before_building_or_starting_a_host(self):
        with patch("platform.system", return_value="Darwin"), patch("subprocess.run") as started, \
                patch.object(build, "source") as source, \
                patch.dict("os.environ", {}, clear=True):
            with self.assertRaisesRegex(ContractError, "--disposable-host"):
                build.build_release(SimpleNamespace(version="0.49.0", out="/nonexistent-out", target=None,
                                                    disposable_host=False))
            source.assert_not_called()
            started.assert_not_called()
            with self.assertRaisesRegex(ContractError, "--disposable-host"):
                build.check_package(Path("a"), {"expected": {}, "binary": {"sha256": "e"},
                                                "features": {name: ["channel-live"] for name in build.LIVE_PATH}},
                                    Path("h"), False)
            started.assert_not_called()

    def test_the_package_commands_take_the_acknowledgment(self):
        for command in ("package", "check"):
            with self.subTest(command=command):
                with patch("sys.argv", ["build.py", command, "--help"]), \
                        patch("sys.stdout.write") as written, self.assertRaises(SystemExit):
                    build.main()
                self.assertIn("--disposable-host", "".join(c.args[0] for c in written.call_args_list))

    def test_macos_refuses_to_check_while_the_live_port_is_held(self):
        import socket
        holder = socket.socket()
        holder.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            holder.bind(("127.0.0.1", 0))
            port = holder.getsockname()[1]
            holder.listen()
            with patch("platform.system", return_value="Darwin"), \
                    patch.object(build, "LIVE", build.Channel("norn", port)):
                with self.assertRaisesRegex(ContractError, f"live default port {port} is in use"):
                    build.enter_isolation(build.HOST_NETWORK)
        finally:
            holder.close()

    def test_the_glibc_measuring_launcher_is_not_the_package_driver(self):
        source = Path(build.__file__).read_text()
        self.assertNotIn("norn-run", source)
        self.assertNotIn("measured", source)


class WorkflowTests(unittest.TestCase):
    """The hosted package jobs: one native runner per target and no publishing rights."""

    WORKFLOW = ROOT / ".github/workflows/package.yml"

    def test_every_target_has_a_job_on_its_own_hosted_runner(self):
        text = self.WORKFLOW.read_text()
        rows = re.findall(r"- target: (\S+)\n\s+runner: (\S+)\n\s+machine: (\S+)", text)
        self.assertEqual({target: (runner, machine) for target, runner, machine in rows}, {
            "aarch64-apple-darwin": ("macos-15", "arm64"),
            "x86_64-apple-darwin": ("macos-15-intel", "x86_64"),
            "x86_64-unknown-linux-musl": ("ubuntu-24.04", "x86_64"),
            "aarch64-unknown-linux-musl": ("ubuntu-24.04-arm", "aarch64"),
        })
        self.assertEqual(sorted(target for target, _, _ in rows), sorted(build.TARGETS))

    def test_only_the_macos_jobs_acknowledge_a_disposable_host_network(self):
        text = self.WORKFLOW.read_text()
        rows = re.findall(r"- target: (\S+)\n\s+runner: \S+\n\s+machine: \S+\n(?:\s+host_network: (\S+)\n)?", text)
        self.assertEqual({target: flag for target, flag in rows}, {
            "aarch64-apple-darwin": "--disposable-host", "x86_64-apple-darwin": "--disposable-host",
            "x86_64-unknown-linux-musl": "", "aarch64-unknown-linux-musl": ""})
        self.assertIn('${HOST_NETWORK:+"$HOST_NETWORK"}', text)

    def test_the_jobs_hold_no_publishing_rights_or_secrets(self):
        text = self.WORKFLOW.read_text()
        grants = re.findall(r"^\s+([a-z-]+): (read|write|none)$", text, re.M)
        self.assertEqual(set(grants), {("contents", "read")})
        self.assertNotIn("secrets.", text)
        self.assertNotIn("GITHUB_TOKEN", text)
        self.assertIn("persist-credentials: false", text)
        for publishing in ("gh release", "git tag", "git push", "ssh-keygen -Y sign"):
            self.assertNotIn(publishing, text)


class ChannelConstantTests(unittest.TestCase):
    def test_the_driver_expects_the_channels_norn_config_compiles(self):
        machine = (ROOT / "crates/norn-config/src/machine.rs").read_text()
        ports = dict(re.findall(r"const (LIVE|DEV)_ENDPOINT_PORT: u16 = (\d+);", machine))
        self.assertEqual(int(ports["LIVE"]), build.LIVE.port)
        self.assertEqual(int(ports["DEV"]), build.DEV.port)
        lib = (ROOT / "crates/norn-config/src/lib.rs").read_text()
        self.assertIn(f'Channel::Live => "{build.LIVE.directory}"', lib)
        self.assertIn(f'Channel::Dev => "{build.DEV.directory}"', lib)


if __name__ == "__main__":
    unittest.main()
