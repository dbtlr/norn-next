# Release builds

A release candidate is a `norn` binary built for the live channel from a clean commit,
with a receipt that binds its bytes to its version, source commit, target and channel.
This page covers build identity, packages, publication evidence and authentication.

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

`scripts/release/evidence.py stable` and `evidence.py nightly` decide both, from
downloaded evidence and trusted run metadata. See
[verify a release candidate](ci.md#verify-a-release-candidate).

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

The inspection needs Python 3.11 or newer. On Linux it also needs user and network
namespaces, `unshare` and `ip`. macOS has no network namespace, so there the check runs on
the machine's own network, which must be disposable, such as a hosted runner. The driver
runs it there only when the command is given `--disposable-host`; without the flag it
refuses before it builds or starts a host. Where a network namespace is available the flag
changes nothing. On macOS the check also refuses to start while anything holds the live
default port.

A build for a `*-linux-musl` target compiles bundled SQLite with `musl-gcc` (Debian and
Ubuntu's `musl-tools`), named for that target alone, so the receipt's environment records
`CC_<target>=musl-gcc` beside `CC=cc`.

## Packages

A package is one target's release archive, `norn-<target>.tar.xz`, with a package receipt
and the evidence of a check that ran the archive on its own CPU and OS. One command builds
the candidate, packages it, checks it and writes the receipts:

```sh
cargo build --locked -p norn --features norn-client/test-roots
cp target/debug/norn .scratch/norn-harness
python3 scripts/release/build.py package --version 0.49.0 --target x86_64-unknown-linux-musl \
  --out .scratch/package-0.49.0 --harness .scratch/norn-harness
```

The first two lines build the fixture harness the check needs (see
[the three claims](#the-three-claims)). Build it from the same commit, and keep it outside
the tracked tree, because the driver refuses a work tree with untracked files.
`--target` must be the machine's own target: the check refuses an archive that does not
run natively here, and on macOS it asks the hardware, so an Intel build under Rosetta does
not count. On macOS, add `--disposable-host` to `package` and `check` on a disposable
machine only (see [the inspection's isolation](#what-the-driver-checks-on-the-binary)). The output directory then holds `norn`, `receipt.json`, the archive and
`package-receipt.json`.

To run the check again on an archive and its receipt:

```sh
python3 scripts/release/build.py check --receipt .scratch/package-0.49.0/package-receipt.json \
  --archive .scratch/package-0.49.0/norn-x86_64-unknown-linux-musl.tar.xz --harness .scratch/norn-harness
```

It refuses an archive whose name or digest is not the receipt's before anything runs.

The hosted `package` workflow runs `package` for all four targets, each on its own runner:
macOS 15 on Apple Silicon and on Intel, and Ubuntu 24.04 on x86-64 and on ARM64. It runs
on a pull request that changes the packaging path and by hand with a chosen version. Its
jobs hold `contents: read` only, no release, tag or package write and no signing secret.
See [the package workflow](ci.md#release-packages).

### The archive

The archive holds every [allowed entry](#archive-contents), in that order: the receipt's
`norn` with mode 0755, the source's `LICENSE`, and `norn.1` and the three completion files,
which the packaged binary prints from its own command graph (`norn manpage` and
`norn completions bash|zsh|fish`). Entries carry the source commit's time, owner 0 and no
user or group names, so the same binary gives the same archive bytes. An archive is at most
64 MiB, and an entry at most 128 MiB.

### The package check

The check reads the archive before it writes or runs anything from it. It refuses a link,
any name but the allowed ones (so any traversal), a duplicate, a missing entry and an
archive over its bound. Then it unpacks the archive into a private directory and refuses:

- a `norn` that is not the build receipt's binary (an unrelated binary);
- a `LICENSE` that is not the source's;
- stale generated help: a manual page or completion file that differs from what the
  unpacked `norn` prints;
- a target that is not this machine's, an archive not named for its target, or a binary
  that reports another target;
- a recorded feature graph that carries a test feature or a test-only crate.

Under private XDG and home directories, with the live default port isolated, the unpacked
`norn`:

1. reports its build identity, and serves its live hello on the live default port, in the
   live directories, without the debug counters route, as `build` checks;
2. registers a fixture vault of three documents and answers a known query (`find --type
   note`: `alpha.md` and `beta.md`);
3. runs `vault rebuild --dry-run` and `vault rebuild`, then answers the known query again;
4. creates a document with `norn new`, which publishes through the exclusive rename the
   filesystem must offer;
5. reports `service status` for the platform's manager (systemd's `norn.service`, launchd's
   `norn`) with this build's host verified. It installs no service: a service entry is the
   user's step;
6. is installed by the harness's `norn install` and runs from the destination;
7. refuses, as `norn install` under its compiled-in production roots, a release of its own
   archive signed by a fixture key (exit 10, `install/untrusted`), and leaves the installed
   copy and its configuration unchanged. The check sets every test build variable
   (`NORN_TEST_TRUST_ROOTS`, `NORN_TEST_RELEASE_SOURCE`, `NORN_TEST_BUILD_IDENTITY`,
   `NORN_TEST_CURRENT_EXE`) for this step and the next, and the refusal proves only
   `NORN_TEST_TRUST_ROOTS` ignored: the other three would leave these results the same
   whether honored or not. All four are read only behind the `test-roots` feature, which
   the driver's feature-graph refusal keeps out of a shipped build;
8. runs `self-update --check` toward the production origin through a proxy that never
   answers, so no request leaves the machine, and stops with
   `self-update/origin-unreachable`, changing nothing;
9. replaces a managed copy of an older fixture release through the harness's
   `self-update`, which selects the packaged release from a listing and verifies it
   under the disposable keys (see [the three claims](#the-three-claims)).

It also records the zone database the system offers and, on macOS, the executable's code
signature. It refuses a Developer ID signature, and on Apple Silicon a binary with no ad hoc
signature. The check is a separate external driver, Python over the system's own tools, so
it runs the same on musl and macOS. The measuring launcher in `norn-testkit` is glibc-only
and is never used on a package.

### The three claims

The package check makes three claims, which the receipt keeps apart:

- **Production.** The packaged binary keeps the production verification policy. With the
  production root lists empty, it refuses every release, a fixture-signed one included.
  This is a claim about the packaged bytes.
- **Fixture replacement.** A release of the exact packaged archive, signed with two
  disposable Ed25519 identities that `ssh-keygen` generates when the check runs, is
  accepted by the bootstrap verifier under those keys, and installed by the fixture harness:
  a dev-channel build of the same commit with `norn-client/test-roots`, identified by its
  own build identity and digest. The installed copy has the packaged executable's bytes and
  reports the release's identity. The harness also refuses each malformed archive, signed
  under the same keys, with exit 10 and the destination unchanged: an extra entry, a
  traversal, a duplicate, a missing executable, a symbolic link and a hard link.
- **Updater selection.** The harness installs an older stable fixture release, signed
  under the same disposable keys, whose `norn` is a script that runs the harness as that
  release's build from the script's own path. A `file:` listing then names the packaged
  release as the newest and the older one after it. The copy's `self-update` (with
  `--channel nightly` for a nightly version) selects the packaged release, authenticates
  its manifest, verifies its archive and replaces the copy. The check requires the
  outcome `updated` from the older release to the packaged one, the packaged executable's
  bytes in the copy, and the packaged build's identity when the copy runs. The packaged
  binary's own `self-update --check` stays in the production claim: it holds no
  disposable key, so it cannot select a fixture release.

The disposable keys exist only inside the check's temporary directory. They are never
compiled into a package and no setting can name them to one. Successful signed self-update
between separately identified test builds is covered by `norn`'s `self_update_cli` suite,
over disposable releases whose executables run a test build; the package check's updater
selection is the one case whose new release is a packaged archive. The actual signed upgrade under
production authority can be shown only after the first publication.

### The package receipt, format 1

`package-receipt.json` is JSON with `"format": 1` and `"kind": "norn-package-receipt"`. It
holds:

| Field | Value |
|---|---|
| `product`, `release_origin`, `repository_id` | `norn`, `https://github.com/dbtlr/norn/releases` and `1314137500`. |
| `target`, `version`, `commit` | The package's target, release version and full source commit. |
| `archive` | The archive's name, byte length and SHA-256, and each entry's name, length, SHA-256 and mode. |
| `executable` | The binary's name, SHA-256 and length, as the build receipt records them. |
| `build_receipt` | The whole build receipt: the build inputs, toolchain, selected feature graph, trust pins and inspected facts. |
| `trust` | Every pinned public key with its class, principal, namespaces and SHA-256 fingerprint. |
| `qualification` | Whether the pinned roots can qualify a candidate, and each refusal. |
| `native` | Where the check ran: system, CPU, kernel, OS version, the runner's name, OS, architecture and image, the port isolation, the zone database and, on macOS, the code signature. |
| `check` | The inspected facts and the exercise results: the known query, the rebuild, the create and the service status. |
| `claims` | `production`, `fixture_replacement` and `updater_selection`, as described above. |
| `suite` | The package check as a suite run on the installed archive: its name and version, the reference it ran against, the filter, the cases with each outcome, and the installed copy's digest, identity and version. See [the package suite](#the-package-suite-and-its-reference). |

A reader refuses a format it does not know. A later format adds fields; it does not change
what an existing field means.

### The package suite and its reference

The package check is the suite each installed archive runs. Its reference is the
fixture vault, the known query and its answer, and the release version they were
last checked against. The suite version and the reference move together in
`scripts/release/build.py` (`PACKAGE_SUITE_VERSION`, `PACKAGE_REFERENCE_VERSION`
and `PACKAGE_CASES`). A change to a case or an expected answer raises the suite
version in the same change.

The [release evidence verifier](ci.md#verify-a-release-candidate) judges the
suite result of each package against the candidate's own tree, with three
separate findings:

- **Version skew.** The installed binary's version is ahead of the reference
  version, by SemVer precedence. The verifier records both versions and refuses
  the candidate. A case that failed under skew is not reported as a product
  regression, and skew is never positive release evidence. Refresh the
  reference: check the known answers against the new version, set
  `PACKAGE_REFERENCE_VERSION` to it, and package again. A release of the next
  version, nightlies included, first needs that refresh.
- **Identity failure.** The installed copy's digest is not the candidate
  executable's, or it reports another build identity. This is reported whether
  or not the version is skewed.
- **Incomplete run.** A missing suite result, a required case that did not run or
  was skipped, a filter that matched zero cases, or a suite version or reference
  that is not the tree's (a moved suite). Each is its own refusal.

### Qualification

A package that is not qualified still records its evidence, marked `"qualified": false`.
Qualification refuses:

- a missing production root: a class with no pinned root;
- a shared root: a key pinned for both classes;
- an unapproved root: a pin that does not name its class's principal (`norn-stable` or
  `norn-nightly`), is not limited to the `norn-release-manifest` namespace, or is not
  compiled into `norn-trust` under the same fingerprint, and a compiled-in root that the
  bootstrap verifier does not pin;
- a fixture root: a key the check generated, or one whose comment marks it a fixture or
  test key;
- a revoked root: a pinned key that `revoked_keys` or `norn-trust`'s compiled revocation
  list names, which both verifiers refuse even while a root list still names it.

Until the release owner provisions the production identities, every package refuses with
the missing production root for both classes. That is the expected result of a rehearsal.

### Platform floors

The package check runs on these documented environments, and Norn supports these and newer:

| Platform | Target | Checked on |
|---|---|---|
| Apple Silicon | `aarch64-apple-darwin` | macOS 15, hosted runner |
| Intel Mac | `x86_64-apple-darwin` | macOS 15, hosted runner |
| Linux x86-64 | `x86_64-unknown-linux-musl` | Ubuntu 24.04, hosted runner |
| Linux ARM64 | `aarch64-unknown-linux-musl` | Ubuntu 24.04, hosted runner |

The Linux binaries link musl statically and need no system C library. Older systems are
untested. Every system needs:

- **Filesystem operations.** A vault's filesystem must rename without replacing a name
  (`renameat2` with `RENAME_NOREPLACE` on Linux, from kernel 3.15 and on filesystems that
  support it, such as ext4, XFS, Btrfs and tmpfs; `renameatx_np` with `RENAME_EXCL` on
  APFS and HFS+). Norn refuses to create a document on a filesystem without it, and does not
  fall back. A sync is `fsync`, and `F_FULLFSYNC` on macOS. The configuration directory needs
  an atomic rename within a directory and a directory `fsync`, which Norn's own files are
  replaced with.
- **Zone data.** Local times, such as a creation rule's `{{date}}`, are read in the system
  time zone from the IANA zone database: `TZDIR`, `/usr/share/zoneinfo` or
  `/etc/zoneinfo`. A system without it, or a zone the database does not hold, reads as UTC.
  Install the system's time zone data (`tzdata` on Debian and Ubuntu; minimal containers
  often lack it). macOS ships it.

The instrumented Linux evidence, the serving soak and the performance records, runs on
glibc builds. It does not establish the performance of the musl archives.

### macOS Gatekeeper

The macOS binaries have no Apple Developer ID signature and are not notarized. On Apple
Silicon the linker signs every executable ad hoc, which is all the platform needs to run
it; the Intel binary may be unsigned. Gatekeeper checks a file only when it carries the
quarantine attribute, which a browser or another quarantining download adds, and then may
refuse to open it with a warning that the developer cannot be verified. The one-time
installer downloads with `curl`, which adds no quarantine attribute.

Gatekeeper's warning says nothing about where the file came from. Verify provenance
instead: check the release with the [bootstrap verifier](#bootstrap-verification) from an
independently trusted checkout, and install it with the one-time installer. If you
downloaded an archive with a browser and verified it, remove the attribute from that one
file only: `xattr -d com.apple.quarantine norn`. Do not disable Gatekeeper or other
platform protections.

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
[Qualification](#qualification) refuses a missing, shared, unapproved or fixture root and
records the refusal in each package receipt. A build stops only on a shared or
non-Ed25519 pin.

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
