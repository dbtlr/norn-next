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
