# Release builds

A release candidate is a `norn` binary built for the live channel from a clean commit,
with a receipt that binds its bytes to its version, source commit, target and channel.
This page describes how to build one and what the build checks. Packaging, signing and
publication are later steps and are not described here.

## Build a candidate

Run the release driver from a clean checkout of the commit to release:

```sh
python3 scripts/release/build.py build --version 0.49.0 --out .scratch/release-0.49.0
```

`--target TRIPLE` selects a target that can run on the build machine. The driver writes `norn` and
`receipt.json` into the output directory, which must be empty or absent. A failed write can leave an incomplete directory. Use the result only after
the command succeeds and the receipt verifies.

To check a binary against a receipt later:

```sh
python3 scripts/release/build.py verify --receipt .scratch/release-0.49.0/receipt.json --binary .scratch/release-0.49.0/norn
```

## What the driver refuses

The driver stops before it builds when:

- the version is not `MAJOR.MINOR.PATCH[-PRE]`, or is the development version `0.0.0`;
- the work tree has changes or untracked files, or `HEAD` is not a full commit;
- the environment sets a build-affecting override, such as `RUSTFLAGS`, a
  `CARGO_PROFILE_*` or `CARGO_FEATURE_*` variable, a native compiler or flags override,
  a `LIBSQLITE3_*` or `SQLITE_*` setting, or a `NORN_*` variable other than
  `NORN_RELEASE_VERSION`;
- the shipped feature graph is not the live channel alone. The only workspace feature a
  shipped crate may carry is `channel-live`, on `norn`, `norn-serve` and `norn-config`.
  The graph must hold no `counters`, `evidence`, `induced-failure`, `test-support` or other
  development feature, and no `norn-testkit`, `norn-fixtures` or `norn-workspace-hack`.

It builds with `cargo build --locked --release -p norn --target <triple> --features norn/channel-live`,
with `NORN_RELEASE_VERSION` set to the version. The tracked workspace version stays
`0.0.0`. After the build it checks that the commit has not moved.

## What the driver checks on the binary

The driver runs the built binary in a new user and network namespace (`unshare`), with
private XDG and home directories. The network namespace isolates the ports.
Run this only on a trusted build and receipt. The digest is checked before
executing a copy of the binary. The receipt alone cannot authenticate the publisher.

The driver checks the following conditions.

- `norn --version --format json` reports the release version, the full source commit,
  `dirty: false`, the target, channel `live`, app directory `norn`, the live default port
  and the identity `<version>+<first 8 hex digits of the commit>`;
- `norn serve` starts on the live default port, and `norn doctor` verifies that host's
  hello with the same build identity and reports the config directory under the private
  root;
- `GET /v1/debug/counters` answers 404 on a new connection after its own verified hello;
- the host stops cleanly on SIGTERM.

The receipt records the expected facts, the binary's SHA-256 and size, the build command,
the `Cargo.lock` digest, the toolchain, the selected feature graph and the observed facts.

The driver resolves Cargo and rustc with rustup using the repository pin. Both the
graph and the build use the same explicit target directory and compiler, empty
encoded Rust flags and disabled compiler wrappers. Local Cargo configuration
files are recorded by path and digest and checked again after compilation.
The receipt hashes the workspace `Cargo.lock`, so the driver refuses both
`CARGO_RESOLVER_LOCKFILE_PATH` and Cargo's `resolver.lockfile-path` setting.
The driver also refuses `paths` and `[patch]` in Cargo configuration files.
Either can substitute local crates without changing the lockfile, including
the copy of `notify` selected by the workspace manifest.
Remove profile, include, linker and environment overrides before building.
Unforced CC and CXX defaults are allowed because the driver supplies cc and c++
explicitly. The build accepts `CARGO_BUILD_JOBS` and `CARGO_TARGET_DIR` but
rejects other `CARGO_BUILD_*` and `CARGO_TARGET_*` settings.

The inspection needs Python 3.11 or newer, Linux user and network namespaces, `unshare` and `ip`. Checks on macOS belong to the packaging work.

## Version reports

`norn -V` and `norn --version` print the same facts from the binary alone. They read no
settings, state or host, so a broken installation still reports what it is. `--format json`
gives the fields the receipt checks.

A development build reports version `0.0.0`, channel `dev`, app directory `norn-dev` and
the dev default port. A build from a tree with changes reports `dirty: true`, and its
identity ends in `-dirty`. A build without git reports commit `unknown`. A plain
`cargo build --release` is still a development build: only `norn/channel-live` selects the
live channel.
