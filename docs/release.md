# Release builds

A release candidate is a `norn` binary built for the live channel from a clean commit,
with a receipt that binds its bytes to its version, source commit, target and channel.
This page covers build identity, publication evidence and authentication.

## Publication evidence

A stable release needs [regression and serving evidence](ci.md#release-verification-and-reuse)
for the exact source commit. Install and exercise each final archive.
Verify its digest, version, target and compiled channel, then publish those
checked bytes unchanged. Immediately before signing and publication, recheck
the evidence and the disposition of any release-blocking failures.

Nightlies require all supported packages, their verification and a manifest
signed under the nightly identity. The scheduled regression and serving
checks give early warning and do not gate nightly publication. Publishing
a nightly confers no stable qualification.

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
  The graph must hold no `counters`, `evidence`, `induced-failure`, `test-support`,
  `test-roots` or other development feature, and no `norn-testkit`, `norn-fixtures` or
  `norn-workspace-hack`;
- a release-signing key is pinned for both stable and nightly, or a pin in
  `scripts/release/trust/` is not an `ssh-ed25519` key.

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
the `Cargo.lock` digest, the toolchain, the selected feature graph, the release-signing
keys pinned in `scripts/release/trust/` and the observed facts.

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

## Release authentication

A published release is believed only through one signed manifest. The manifest names
the release and the four archives; an OpenSSH signature over its exact bytes, made by
the signing identity of the release's class, authenticates it. `crates/norn-trust`
implements the verification for the installer and `norn self-update`.
`scripts/release/bootstrap-verify.sh` implements it independently for the first install.
Both read the same format and the same pins, and one test suite holds them to the same
verdict.

### The manifest, format 1

The manifest is ASCII text with a line feed after every line, the last included. Each
line is a key, one space and a value. The manifest has exactly these 13 lines, in this
order:

```text
norn-release-manifest 1
product norn
origin https://github.com/dbtlr/norn/releases
repository-id 1314137500
class stable
version 0.49.0
tag v0.49.0
source 0123456789abcdef0123456789abcdef01234567
build 0.49.0+01234567
archive norn-aarch64-apple-darwin.tar.xz 4718592 <sha256>
archive norn-x86_64-apple-darwin.tar.xz 4915200 <sha256>
archive norn-x86_64-unknown-linux-musl.tar.xz 5242880 <sha256>
archive norn-aarch64-unknown-linux-musl.tar.xz 5046272 <sha256>
```

| Line | Value |
|---|---|
| `norn-release-manifest` | The format version. A verifier refuses a version it does not know. |
| `product` | Always `norn`. |
| `origin` | Always `https://github.com/dbtlr/norn/releases`. |
| `repository-id` | The immutable GitHub repository ID of the rewrite, `1314137500`. It is pinned apart from the repository name, which changes when the rewrite takes over the release address. The legacy repository's ID, `1242282804`, is always refused. |
| `class` | `stable` or `nightly`. The class decides which signing identity is valid. A stable version has no prerelease; a nightly version is a `-nightly.` prerelease. |
| `version` | `MAJOR.MINOR.PATCH[-PRE]`, without build metadata. |
| `tag` | The immutable tag, `v<version>`. |
| `source` | The full 40-digit source commit. |
| `build` | The build identity, `<version>+<first 8 digits of source>`, as `norn --version` reports it. |
| `archive` | One record for each target, in the order above: the file name, the byte length in decimal and the lowercase SHA-256 digest. |

A verifier refuses any other spelling: a carriage return, a missing final line feed, an
unknown, missing or repeated field, a second header, two spaces, fields out of order, an
archive for an unknown target, two records for one target, or a missing target.

### Release files and archive contents

A release publishes the manifest as `norn-release-manifest`, its signature as
`norn-release-manifest.sig`, and one `norn-<target>.tar.xz` per target, under
`https://github.com/dbtlr/norn/releases/download/v<version>/`.

#### Archive contents

An archive holds the executable `norn` at its root and, optionally, only these
other entries, each once: `LICENSE`, `norn.1`, the directory `completions/`, and
`completions/norn.bash`, `completions/_norn` and `completions/norn.fish`. Every entry
but the directory is a regular file. The installer and `norn install` each refuse
an archive with any other name, a link, a duplicate or no `norn`, before anything
from it runs.

### The signature

The manifest's signature is an armored SSH signature (`ssh-keygen -Y sign` output,
`SSHSIG`), published beside the manifest as `<manifest>.sig`. It must be:

- an Ed25519 signature with the SHA-512 message hash;
- made under the namespace `norn-release-manifest`, so a signature the same key made for
  anything else cannot be replayed as a manifest signature;
- made by a key pinned for the release's class, and not revoked.

To sign a manifest with an identity (on the signing machine only):

```sh
ssh-keygen -Y sign -n norn-release-manifest -f <private key> manifest
```

### Verification order

The caller decides what it expects before it downloads anything: the class (from the
channel preference), the exact version and tag it selected, its own target, and the lowest
version it accepts, so that an unexpected regression is refused. Then it checks, in this
order:

1. The signature over the exact manifest bytes, under the roots pinned for the expected
   class. A key that arrives with the release confers no trust.
2. The manifest's fields against the format, the fixed product, origin and repository ID,
   and the expected class, version and tag.
3. The expected target's archive: its byte length, then its SHA-256 digest.

Nothing is extracted, executed or replaced until all three pass, and a refusal at any step
leaves the installed executable untouched.

### Release discovery

`norn self-update`, and `norn install --latest` before a downgrade, find releases without
any signed pointer to the latest one. They list the releases through the GitHub API by the
rewrite's immutable repository ID, `https://api.github.com/repositories/1314137500/releases`,
never by the repository's name. The listing is unsigned. Each candidate's class and version
come from its tag, and the candidate counts only when its manifest and signature pass steps
1 and 2 for that class and version. Candidates are tried newest first, by semantic version,
and the first that authenticates is taken, so a search usually fetches the listing and one
manifest and signature. The archive is fetched only for the selected release, and step 3
checks it.

The listing and the files are fetched with the system `curl`, over HTTPS only. No HTTP or
TLS library is linked for this. The signature, not the transport, establishes trust.
`curl` runs without reading the user's `.curlrc`, so a setting there cannot change the
bytes it returns; proxies set in the environment still apply.

The origin's operator, or someone who compromised the origin, can withhold a newer release.
An update then finds nothing new, or a `--latest` claim is checked against an older release.
They cannot deliver unsigned bytes, a release of another product or a release of another
repository.

### Trust roots

Stable and nightly releases are signed by two separate Ed25519 identities. The public
keys are pinned in two places that a test holds equal:

- `crates/norn-trust/src/policy.rs`: `STABLE_ROOTS`, `NIGHTLY_ROOTS` and `REVOKED`,
  compiled into the verifier.
- `scripts/release/trust/`: `stable.allowed_signers`, `nightly.allowed_signers` and
  `revoked_keys`, read by the bootstrap verifier.

No workflow input, release attachment, environment variable or command option can add a
root. Verification refuses:

- a class with no pinned root (the missing production root);
- a key pinned for both classes;
- a signature by the other class's key;
- a revoked key, even if a root list still names it.

The production root lists are empty until the release owner provisions the identities.
Until then, every production verification refuses with a missing production root.
Candidate qualification, a later step, must refuse a missing, shared or test root; today
a build stops only on a shared or non-Ed25519 pin.

#### Provision the production identities

The release owner does these steps on a machine outside the build and test
infrastructure.

1. Generate each identity on its own signing machine or hardware token:
   `ssh-keygen -t ed25519 -C norn-stable -f norn-stable` for stable, and the same with
   `norn-nightly` for nightly. Never generate both on one machine with one credential.
2. Keep each private key with its signing authority. A private key is never committed,
   never stored as a build or test secret, and never available to a pull-request job.
3. Record each public key's fingerprint: `ssh-keygen -l -E sha256 -f norn-stable.pub`.
4. Supply each public key line and fingerprint to the repository through a reviewed
   pull request, by a channel separate from the one the key file came through. The pull
   request adds the key and its fingerprint to the class's list in `policy.rs` and the
   key to the class's `allowed_signers` file, as
   `norn-stable namespaces="norn-release-manifest" ssh-ed25519 <key> <comment>`.
5. The reviewer compares the fingerprint in the pull request with the one supplied
   out of band. The verifier refuses a pin whose fingerprint does not match its key.

The stable signing authority is isolated from the automatic workflow and its
credentials: only the manual stable promotion signs a stable manifest. The nightly key
may sign from the scheduled publication workflow, in a protected environment that no
build or test job can reach. Build and test jobs never hold either production credential.

#### Rotate a root

Rotate through an already-trusted update with an overlap period:

1. Provision the new identity as above.
2. Release a version that pins both the old and the new key for the class. Sign it with
   the old key, so every installation can verify it.
3. Keep both keys pinned through an overlap period long enough for installations to take
   that update. Sign new releases with the new key.
4. Release a version that removes the old key. To withdraw a key at once, as after a
   compromise, add it to the revocation lists. A revoked key is refused for both classes.

#### Recover when trust cannot be established

When an installation cannot verify any available release (its pins were all rotated
away or revoked, or its copy is damaged), it stops and does not replace anything. It
prints reinstall instructions: download the bootstrap verifier from its independently
trusted, version-pinned location, verify the current release with it, and install that
release. An installation never runs an untrusted binary to recover.

### Bootstrap verification

`scripts/release/bootstrap-verify.sh` verifies a downloaded release before anything in it
is extracted or run:

```sh
sh bootstrap-verify.sh --class stable --version 0.49.0 --target x86_64-unknown-linux-musl \
  --manifest manifest --signature manifest.sig --archive norn-x86_64-unknown-linux-musl.tar.xz
```

It uses only the keys in the `trust/` directory beside it, checks the signature with
`ssh-keygen -Y verify`, then every manifest line, then the archive's length and digest.
It exits 0 when the release is verified, 2 when it refuses, and 64 on a usage error. It
reads the archive's bytes and does nothing else with them. The one-time installer,
`scripts/release/install.sh`, runs it before it extracts anything; see
[installing Norn](install.md).

The verifier must come from an independently trusted, version-pinned path, such as a
tagged checkout of this repository. A copy downloaded beside the release it checks
proves nothing.

Prerequisites:

| Platform | Requirements |
|---|---|
| Linux | POSIX `sh`, `awk`, `od`, `tail`, `wc`, `sha256sum` (GNU coreutils or BusyBox), and OpenSSH 8.1 or newer for `ssh-keygen -Y verify`. |
| macOS | The system `sh`, `awk`, `od`, `tail`, `wc`, `shasum` and `ssh-keygen`. Every supported macOS release ships OpenSSH 8.1 or newer. |

### Test identities

Tests use disposable Ed25519 identities, generated from fresh randomness when the test
runs. No private key is committed. The test policy is built with
`TrustPolicy::for_tests`, which compiles only with `norn-trust`'s `test-roots` feature.
Only test builds enable that feature: the crate's own tests, and `norn-client`'s
`test-roots` feature, through which the installer suite's build of `norn install` reads
disposable roots from `NORN_TEST_TRUST_ROOTS`, and runs as the build
`NORN_TEST_BUILD_IDENTITY` names, so each disposable release's small script can
run the check and the preparation as its manifest's build. The same feature makes the
release listing the `file:` URL that `NORN_TEST_RELEASE_SOURCE` names, fetched with `curl`
limited to `file:` URLs, and without it such a build has no release source, so no test
reaches the network. `norn self-update` then runs from the path `NORN_TEST_CURRENT_EXE`
names, the script that started it. The release driver refuses a shipped
graph that carries either. `cargo test -p norn-trust` runs every refusal through both
verifiers and an archive whose executable leaves a marker when it runs. A refused
release is never extracted or run, and the destination keeps its bytes. CI runs this
suite on Linux and macOS.
