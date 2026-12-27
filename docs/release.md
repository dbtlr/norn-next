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
[verify a release candidate](ci.md#verify-a-release-candidate). A stable release
is published only by the [stable promotion](#stable-promotion), and a nightly only by
the [nightly publication](#nightly-publication). Both are locked until Graduation.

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
the patched copies under `vendor/` selected by the workspace manifest.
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
mkdir -p .scratch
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
user or group names, so the same binary gives the same archive bytes.

The package check, the one-time installer, `norn install` and `norn self-update` accept
at most **64 MiB compressed** and **128 MiB per uncompressed entry**. The installers
and updater refuse a larger declared archive before opening or downloading it. They
bound the bytes they read, verify the signature, length and digest, and check every
entry before extracting or running `norn`. The same entry limit applies to the license,
manual page and completions, even though installation extracts only the executable.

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
3. runs `vault rebuild --dry-run` and `vault rebuild`, then answers the known query again.
   A rebuild refused `host/entry-held`, because the host's own work on the vault is still
   in flight, is asked again for up to 30 seconds; any other refusal fails the check;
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
| `workflow_run` | On GitHub Actions, the producing repository ID (`repository_id`), run ID (`id`), attempt (`run_attempt`) and candidate commit (`head_sha`). Both IDs and the attempt are positive integers. |
| `archive` | The archive's name, byte length and SHA-256, and each entry's name, length, SHA-256 and mode. |
| `executable` | The binary's name, SHA-256 and length, as the build receipt records them. |
| `build_receipt` | The whole build receipt: the build inputs, toolchain, selected feature graph, trust pins and inspected facts. |
| `trust` | Every pinned public key with its class, principal, namespaces and SHA-256 fingerprint. |
| `qualification` | Whether the pinned roots can qualify a candidate, and each refusal. |
| `native` | Where the check ran: system, CPU, kernel, OS version, the runner's name, OS, architecture and image, the port isolation, the zone database and, on macOS, the code signature. |
| `check` | The inspected facts and the exercise results: the known query, the rebuild, the create and the service status. |
| `claims` | `production`, `fixture_replacement` and `updater_selection`, as described above. |
| `suite` | The package check as a suite run on the installed archive: its name and version, the reference it ran against, the filter, the cases with each outcome, and the installed copy's digest, identity and version. See [the package suite](#the-package-suite-and-its-reference). |

A reader refuses a format it does not know. The optional `workflow_run` field is
additive within format 1. Local packaging needs no Actions credentials, and
`build.py check` still reads local and older receipts. Release qualification needs
the hosted identity. A missing identity cannot be reconstructed from archive
bytes, even when a later attempt produces identical bytes.

For either release class, [fetch the package evidence](ci.md#verify-a-release-candidate)
from one dispatch at the candidate. The latest attempt must have built and checked
all four targets. Each `package-<target>-<attempt>` must have one artifact ID,
and its `receipt.json` must match the build receipt inside `package-receipt.json`.
If a retry ran only some jobs, use **Re-run all jobs**. For older, ambiguous or
expired evidence, dispatch `package.yml` again with the current workflow. Fetch
into a fresh directory and verify before promotion. Never copy an earlier receipt
or archive into a later attempt.

### The package suite and its reference

The package check is the suite each installed archive runs. Its reference is the
fixture vault, the known query and its answer, and the release version they were
last checked against. The suite version and the reference move together in
`scripts/release/build.py` (`PACKAGE_SUITE_VERSION`, `PACKAGE_REFERENCE_VERSION`
and `PACKAGE_CASES`). A change to a case or an expected answer raises the suite
version in the same change.

If the native check fails, `build.py package` exits nonzero and writes a
diagnostic `package-receipt.json` with `"format": 1` and
`"kind": "norn-package-failure"`. It retains the target, build receipt,
archive and executable digests, hosted run identity and suite reference.
The suite records the unpacked executable's digest and its own `--version`
observations as they become available. An `installed.identity_error` records
a failed identity check, including a mismatch in an installed or updated copy.
The driver never fills a missing observation from the requested version.
A failed check makes no trust or installation claims and cannot qualify,
even if the workflow metadata says success.
The completed receipt and suite versions are unchanged. To replace old
evidence that lacks diagnostics, dispatch the current workflow again.

The suite stops at the first failure. Earlier cases are `passed`, the case
that stopped the check is `failed`, and later cases are `unrun`. If the
check stops before the first case, all cases are `unrun`. A missing case
has no record at all. A repeat `build.py check` against a completed receipt
prints the new suite on failure and leaves the original receipt intact.

The [release evidence verifier](ci.md#verify-a-release-candidate) judges the
suite result of each package against the candidate's own tree, with three
separate findings:

- **Version skew.** The installed binary's version is ahead of the reference
  version, by SemVer precedence. The verifier records both versions and refuses
  the candidate. A case that failed under skew is not reported as a product
  regression, and skew is never positive release evidence. Refresh the
  reference: check the known answers against the new version, set
  `PACKAGE_REFERENCE_VERSION` to it, and package again. A release of the next
  version first needs that refresh. For nightlies the reference is the base of
  the minor they lead to, `X.(Y+1).0` after stable `X.Y.Z`, never a dated nightly
  version: a `-nightly.` prerelease sorts below its base, so every nightly of
  that minor is at or behind the reference, while a reference set to one
  night's version would make the next night's build skew. A maintainer raises
  it on main after each stable release that starts a new minor, and before the
  nightly lock opens ([the nightly lock](#the-nightly-lock)); until then every
  nightly is refused with `suite/skew`.
- **Identity failure.** The installed copy's digest is not the candidate
  executable's, or it reports another build identity. This is reported whether
  or not the version is skewed. If the version was never observed, the
  verifier reports the gap and makes no skew or regression judgment.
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
- **Locale.** A format such as `{{date:MMMM}}` is written in the schema's `locale`, else in
  the locale the server's environment names: `LC_ALL`, `LC_TIME` or `LANG`. A macOS
  LaunchAgent has none of them, so the system's language and region setting decides there.
  The locale words are built in; no system locale data is needed.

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
| `class` | `stable` or `nightly`. The class decides which signing identity is valid. A stable version has no prerelease. A nightly prerelease starts with the identifier `nightly` followed by at least one more identifier. The package driver and verifier reject other prereleases, including `-nightly` alone and `-rc-nightly.1`. |
| `version` | `MAJOR.MINOR.PATCH[-PRE]`, without build metadata. Prerelease identifiers are nonempty ASCII letters, digits or hyphens separated by dots. Numeric components and numeric identifiers fit in unsigned 64 bits and have no leading zeros. |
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

In `publish` mode, the release workflows sign the manifest with the production
key for its release class. Rehearsals use disposable keys. Here, `signing_key`
is the path to the private key.

```sh
ssh-keygen -Y sign -n norn-release-manifest -f "$signing_key" manifest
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

As release owner, you can generate both keys on one trusted personal computer,
such as a Mac, outside the build and test infrastructure. A compromise of that
computer during provisioning could expose both keys. Use separate machines if
you want to isolate that risk.

1. In a new private directory outside any checkout or synced folder, generate
   two independent Ed25519 keypairs. Choose a different strong passphrase for
   each key. Keep these keys exclusively for signing Norn releases.

   ```sh
   umask 077
   ssh-keygen -t ed25519 -C norn-stable -f norn-stable
   ssh-keygen -t ed25519 -C norn-nightly -f norn-nightly
   ```

2. Back up the encrypted private files `norn-stable` and `norn-nightly` in
   separate entries in your password manager. Verify that you can recover
   each key. Keep private keys and passphrases out of the repository, build
   and test jobs, and pull requests.
3. Record the two public fingerprints. Stop if they match.

   ```sh
   ssh-keygen -l -E sha256 -f norn-stable.pub
   ssh-keygen -l -E sha256 -f norn-nightly.pub
   ```

4. Submit only the public key lines from the two `.pub` files and their
   `SHA256:…` fingerprints in a reviewed pull request. Add each pair to
   `STABLE_ROOTS` or `NIGHTLY_ROOTS` in `policy.rs`. Prefix the public key
   line in each matching `allowed_signers` file as shown below.

   ```text
   norn-stable namespaces="norn-release-manifest" ssh-ed25519 <stable-base64> norn-stable
   norn-nightly namespaces="norn-release-manifest" ssh-ed25519 <nightly-base64> norn-nightly
   ```

5. Send the reviewer each fingerprint and its release class through a trusted
   channel separate from the public key handoff. The reviewer compares those
   fingerprints with the pins in the pull request. The verifier also checks
   each fingerprint against its key.

Provisioning ends with the public pins. Leave both publication locks in place.
At Graduation, give each protected GitHub environment access to its own key only.
The [manual stable promotion](#provision-the-promotion-environment) requires
approval. The [scheduled nightly workflow](#provision-the-nightly-environment)
must never have access to the stable key.

Both workflows run `ssh-keygen` without a passphrase prompt. At Graduation,
each environment secret needs a separate copy of its OpenSSH private key
without a passphrase. Keep the backups encrypted.

#### Rotate a root

Rotate through an already-trusted update with an overlap period:

1. Generate one new keypair for the class you are rotating. Follow
   [steps 1–5](#provision-the-production-identities) for that class alone.
   Check that the new fingerprint differs from all existing roots in both classes.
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

## Stable promotion

A stable release is the candidate's tested archives, published unchanged. A maintainer
selects one verified candidate by its commit, version and evidence runs and dispatches
`promote-stable.yml`, which runs `scripts/release/promote.py` from a checkout of that
candidate. The driver has no build step: every archive it publishes is the file the
[package check](#the-package-check) tested, taken from the package run's artifact.

### The publication lock

`scripts/release/publication-lock.json` (format 1, kind `norn-publication-lock`) holds
stable publication `locked` until Graduation. Its `nightly` entry locks the
[nightly publication](#the-nightly-lock) in the same way. `promote.py publish` refuses at the lock
(`lock/held`) before it reaches the production destination or the signing key, and the
workflow's `publish` mode runs `promote.py lock` first, which exits 1 while the lock holds.
Only a lock file of a known format that says `"stable": "open"` opens publication. A
missing, unreadable or newer lock keeps it locked. No workflow input, environment variable
or option opens it.

The lock is read from the tree the workflow is dispatched on, like every other step of the
promotion. It stops a promotion made by accident. Against someone with push rights, what
binds is the `stable-release` environment: its deployment policy admits only reviewed refs,
and its reviewers approve each run
([provision the promotion environment](#provision-the-promotion-environment)).

The Graduation change that lifts the lock, in one reviewed pull request:

1. Sets `"stable": "open"` in the lock file and updates the test that holds it locked
   (`test_the_tree_holds_stable_publication_locked`).
2. Grants the promotion job `contents: write`, which it needs to create the tag and the
   release, and updates the workflow test that holds it to read permissions.
3. Is merged only after the release address resolves to the rewrite repository and both
   production signing identities are provisioned and pinned. A candidate that qualifies
   is then built from a tree that holds the open lock.

### What the promotion checks

Before it writes anything, the driver checks, and lists every refusal it finds:

1. **The selection.** A full lowercase commit, a stable `MAJOR.MINOR.PATCH` version and
   three run IDs.
2. **The pinned identity.** The tree compiles the product `norn`, the release origin
   `https://github.com/dbtlr/norn/releases` and the rewrite repository ID `1314137500`.
3. **The release address.** The repository at the release origin has the rewrite's ID.
   The legacy ID `1242282804` is refused while it holds the address, and any other ID is
   refused, before any tag.
4. **The version.** The legacy line's releases are read from the legacy repository by its
   ID. The first stable must be the next minor above the latest of them, at promotion
   time. A later stable must be newer than every published stable.
5. **The blockers.** The [blocker record](#the-blocker-record-format-1) gives every known
   release blocker an explicit disposition. A fix must be in the candidate's history.
6. **The evidence.** The full stable verdict of `evidence.py`, every refusal included:
   provenance from trusted run metadata, the exact commit, receipts, digests, expiry, and
   the trust pins against the tree's own pins. The verdict's runs must be the selected
   runs, and each package's version the selected version.
7. **The signer.** The signing key's fingerprint is a stable root that the verifier pins.

Then it refuses a collision: a tag of that version naming another commit, or a release of
that tag holding a file that is not one of the six or has other bytes. It checks the
evidence again, signs the manifest for the tested bytes, and verifies the signed release
for each target with the bootstrap verifier. Only then does it write:

1. The tag `v<version>` at the candidate. A tag that already names the candidate is kept.
   A tag is never moved.
2. A draft release of that tag.
3. Each of the six files the draft does not hold yet: the four archives,
   `norn-release-manifest` and `norn-release-manifest.sig`.
4. Every file is downloaded again and compared with what was uploaded, and the downloaded
   release is verified for each target.
5. The driver checks the draft's `prerelease` flag again and publishes only if it is
   `false` and all six files verified.

The manifest is written by the same writer as every other manifest and verifies under the
bootstrap verifier and `norn-trust` unchanged.

### Retry an interrupted promotion

Dispatch the same selection again. The retry checks everything again, and then completes
what the stopped attempt left: a tag at the candidate and a draft whose files have the
same bytes. The signature is deterministic for one key, so a retry with the same key
reproduces it. A release that is already complete and published is reported as
`already_published` and left alone. Anything else at the tag is a collision.

Both drivers check GitHub's `prerelease` flag before signing on a retry, even when the
release is already public. Stable requires `false` and nightly requires `true`. They
check the draft again after upload and on the final read before publication. A mismatch
stops the run with `collision/prerelease`. The driver leaves the flag and files as it
found them at that check. A draft stays private and nightly retention does not run.

Have the release owner compare the tag, commit and uploaded files with the selected
evidence. For a matching draft, correct the flag while keeping it a draft, then retry
the same selection. If the release is public or its origin is uncertain, leave it for
the owner to investigate. Never move the tag or replace files to resolve a flag
mismatch. Keep both publication locks in place and use a simulated destination for
rehearsals.

### The blocker record, format 1

The maintainer records every known release-blocking failure that affects the candidate,
in JSON:

```json
{"format": 1, "kind": "norn-release-blockers", "candidate": "<full commit>",
 "blockers": [
   {"id": "soak-descriptor-growth", "summary": "descriptor growth under churn",
    "disposition": "fixed", "fixed_by": "<full commit>"},
   {"id": "macos-flake", "summary": "a flake on another platform", "disposition": "not-affected"}]}
```

`disposition` is `fixed`, `not-affected` or `accepted`. A `fixed` blocker names the fixing
commit, which must be an ancestor of the candidate. A candidate with no known blockers
records an empty list. A missing record, a record of another candidate, a newer format, a
repeated id or any other disposition is refused.

### The promotion report, format 1

The report is JSON on stdout, `"format": 1` and `"kind": "norn-stable-promotion"`, with
the mode, candidate, version and tag, `promoted`, `already_published`, the `refusals`
(each a `code` and a `message`, also printed on stderr), the `steps` taken, the files
`verified` after upload and the times the evidence was checked. Once staging begins,
`archive_evidence` records the selected run and attempt and each target's artifact
name, ID, native check environment, version and receipt, archive and executable
digests. The driver checks that selection again before signing. The command exits 0 when
the release is complete and exposed, 1 when it refuses, and 2 when it stops on an error:
input it cannot judge, an unreadable legacy release listing, or a destination call that
failed. An error can come after the tag, the draft or some uploads exist, and its report
holds only the error, not the steps taken: inspect the destination, then retry, which
reconciles what is there. A later format adds fields; it does not change what an existing
field means.

### Rehearse a promotion

A rehearsal runs the whole promotion into a simulated destination, a directory whose
`destination.json` (format 1, kind `norn-simulated-destination`) records what the release
address resolves to, the legacy line's releases, the tags and the releases, with their
files under `assets/`. It signs with disposable identities that it generates under
`signing/` in that directory, so a retried rehearsal signs with the same key. It writes no
production tag, release or signature. A new simulated destination resolves to the rewrite
repository and records the legacy release 0.48.3.

The complete rehearsal, with qualifying evidence under disposable production roots and
each interruption, collision and refusal, is the test suite:

```sh
python3 -m unittest discover -s scripts/release -p test_promote.py -v
```

To rehearse a real candidate, fetch its evidence as
[verify a release candidate](ci.md#verify-a-release-candidate) shows, into `$evidence`
outside the checkout, write the blocker record there too, and run from a clean checkout of
the candidate. A file left untracked in the checkout, the evidence or the blocker record
included, makes the verifier refuse with `tree/dirty`; `.scratch/` is ignored, so the
destination may live there:

```sh
python3 scripts/release/promote.py rehearse --evidence "$evidence" --destination .scratch/destination \
  --candidate <full commit> --version 0.49.0 --regression-run <id> --soak-run <id> \
  --package-run <id> --blockers "$evidence/blockers.json"
```

or dispatch the workflow in `rehearsal` mode:

```sh
gh workflow run promote-stable.yml --ref <branch at the candidate> -f mode=rehearsal \
  -f candidate=<full commit> -f version=0.49.0 -f regression-run=<id> -f soak-run=<id> \
  -f package-run=<id> -f blockers='{"format": 1, "kind": "norn-release-blockers", "candidate": "<full commit>", "blockers": []}'
```

Until the production roots are provisioned, a rehearsal of a real candidate refuses at the
evidence with the missing production root, which is the expected result.

### Provision the promotion environment

The release owner sets these up in the rewrite repository's settings. The workflow refuses
while they are absent.

1. An environment named `stable-release`, with required reviewers, and deployments limited
   to `main` and to release branches that a ruleset protects: pull-request review
   required, direct and force pushes blocked. Allow no tag pattern: the `v*` ruleset below
   blocks update and deletion, not creation, so anyone with push rights could create a
   matching tag. Where a second reviewer exists, turn on "prevent self-review". Every step
   of the promotion runs from the dispatched ref's own tree, the lock check, the trust
   pins and the workflow itself included, and a reviewer approves a job, not a diff. So
   the lock and the pins protect the stable key only as far as this policy admits
   reviewed refs alone. GitHub creates an unprotected environment the first time a job
   names an unknown one, so the job also requires:
2. The environment variable `NORN_PROMOTION_ENVIRONMENT` set to `stable-release`, in that
   environment only. Without it the job stops at "Check the protected environment".
3. At Graduation, set the secret `NORN_STABLE_SIGNING_KEY` only in `stable-release`.
   Use a separate OpenSSH copy of the [stable private key](#provision-the-production-identities)
   without a passphrase. Without the secret, `publish` stops before it runs
   the driver. The driver refuses a key that does not match a pinned stable
   root (`signer/unpinned`).
4. A tag ruleset that protects `v*` tags, excluding `v*-nightly.*`, from update and
   deletion, so a published stable tag stays immutable outside the driver as well. Nightly
   tags have [their own ruleset](#provision-the-nightly-environment), which allows the
   deletion that retention needs.

No other workflow names the environment or the secret; a test over the workflows holds
this. The nightly identity goes to a separate environment, `nightly-release`
([provision the nightly environment](#provision-the-nightly-environment)).

### The first stable handoff

The candidate's own tree supplies the trust pins and the lock, so the candidate is cut
after both are in place.

| Step | Who | What | Check |
|---|---|---|---|
| 1 | Release owner | Provision both production identities, and pin them through a reviewed pull request. | The reviewer compares the fingerprints with ones supplied out of band. |
| 2 | Release owner | Provision the promotion environment. | A `rehearsal` dispatch passes "Check the protected environment". |
| 3 | Maintainer | Tell legacy users how to make the transition with the one-time installer (below). | The notice is published before the address moves. |
| 4 | Release owner | Move the release address: rename the legacy repository away, then rename the rewrite to `dbtlr/norn`. | `gh api repos/dbtlr/norn --jq .id` prints `1314137500`. |
| 5 | Maintainer | Merge the Graduation change that lifts the lock. | Review updates the lock and workflow tests. |
| 6 | Maintainer | Choose the candidate commit, at the next minor above legacy, at the head of `main` or of a protected release branch. | `promote.py` checks the version again at promotion. |
| 7 | Maintainer | Dispatch `regression.yml`, `serve-soak.yml` and `package.yml` at the candidate. | Each run completes in one attempt. |
| 8 | Maintainer | Fetch the evidence and run `evidence.py stable`. Write the blocker record. | The candidate qualifies, and every known blocker has a disposition. |
| 9 | Maintainer | Dispatch `promote-stable.yml` in `rehearsal` mode. | The report says `promoted` into the simulated destination. |
| 10 | Maintainer | Dispatch it in `publish` mode with the same selection, and approve the environment's review. | The report says `promoted`. Each file verifies with the bootstrap verifier from a tagged checkout. |
| 11 | Maintainer | Install the release with the one-time installer. | The installed copy reports the release's build identity. |
| 12 | Maintainer | Raise the package suite's reference on main to the next minor's base, before the nightly lock opens. | Dispatch `package.yml` at main with a nightly version of that minor, fetch its evidence and run `evidence.py nightly`: it lists no `suite/skew`. |
| 13 | Maintainer | Once a second production-signed release exists, the first nightly or the next stable, update an installed copy of the first stable to it with `norn self-update` (`--channel nightly` for a nightly). | The copy reports the newer release's build identity. This is the signed upgrade under production authority; no step can check it while only one production-signed release exists. |

### Respond to a refusal

| Refusal | Response |
|---|---|
| `lock/held` | Publication is locked until Graduation. Rehearse instead. |
| `selection/candidate`, `selection/version`, `selection/run` | The selection is malformed, or the evidence is not of the selected runs or version. Select the runs and version of one candidate. |
| `selection/changed` | The package evidence changed after staging. Fetch the complete attempt into a fresh directory and restart promotion. |
| `identity/pins` | The tree does not compile the pinned identity. The candidate cannot be promoted. |
| `address/legacy` | The legacy repository still holds the release address. Complete the address move first. |
| `address/repository` | The address resolves to another repository. Never promote there: a different destination needs new candidate bytes and evidence. |
| `version/not-next-minor`, `version/regression` | The version is no longer the next stable. Cut a new candidate at the right version and gather its evidence. Never rename or patch tested archives. |
| `version/legacy-unknown` | The legacy line's release listing holds no stable version, so the next minor cannot be worked out. Check the legacy repository's releases. A listing that cannot be read at all is an error (exit 2): retry when it is available. |
| `blockers/missing`, `blockers/format`, `blockers/stale-sha` | Write the blocker record for this candidate in format 1. |
| `blockers/undisposed`, `blockers/not-fixed` | Resolve the blocker, or record its disposition. A fix outside the candidate needs a new candidate. |
| `evidence/unjudged` and every `evidence.py` code | See [respond to a refusal](ci.md#respond-to-a-refusal). An expired or newly refused verdict at the second check needs a new run. |
| `signer/unpinned` | The signing key is not the pinned stable root. Provision the environment secret with the pinned identity. |
| `collision/tag` | The tag names another commit. Never move it. After the first stable, promote a new version from a new candidate. For the first stable no other version passes: it must be exactly the next minor above legacy, so a tag left at an abandoned candidate blocks it until the release owner decides what becomes of that tag. |
| `collision/release` | The release holds files that are not this candidate's. Do not overwrite them. Inspect the release; a draft with no tag of the candidate can be deleted by the release owner before a retry. |
| `collision/prerelease` | Stable requires `prerelease=false`. Follow [the draft recovery steps](#retry-an-interrupted-promotion) before retrying. |
| `publish/verify`, `publish/incomplete` | A file on the destination is not what was uploaded, or the release is not complete. The release stays a draft. Delete the mismatched file from the draft and retry. |

### The legacy updater and the moved address

Legacy Norn, through 0.48.3, updates by the repository's name. `norn self-update` fetches
`https://github.com/dbtlr/norn/releases/latest/download/dist-manifest.json`, or
`download/v<version>/dist-manifest.json` for a pinned version, and trusts the SHA-256 that
manifest gives for its `norn-run-<target>.tar.xz` archive, with no signature. Its refusal
message points at `releases/latest/download/norn-run-installer.sh`.

- While the legacy repository holds the address, legacy clients see only legacy releases.
- Between the two renames, GitHub redirects the old name to the renamed legacy repository,
  and legacy updates still work.
- Once the rewrite holds the address, `latest` is the rewrite's newest stable release
  (nightlies are prereleases and never `latest`). It has no `dist-manifest.json` and no
  `norn-run-installer.sh`, so legacy `self-update` stops with a failed download and leaves
  its installation unchanged, and the old installer command downloads nothing.
- A rewrite release must never carry `dist-manifest.json` or a `norn-run-*` file: the
  legacy updater would install whatever such a manifest names, unsigned. The promotion
  publishes only its six files and refuses a release that holds any other.

Before the address moves, tell legacy users to make the transition once, with the one-time
installer from a tagged checkout of the rewrite (see
[the transition from legacy Norn](install.md#the-transition-from-legacy-norn)). The command
works only once the first stable is published (handoff step 10): until then the address
holds the legacy repository or the tag does not exist, so the notice says to run it after
that release appears:

```sh
git clone --branch v0.49.0 https://github.com/dbtlr/norn norn-release
sh norn-release/scripts/release/install.sh --replace-unmanaged
```

The installer verifies the release under its pinned roots before it extracts anything, and
it never runs the legacy binary. Without `--replace-unmanaged` it refuses to replace the
legacy executable; with another `--bin-dir` it leaves the legacy installation in place.

## Nightly publication

A nightly is a GitHub prerelease of one changed main snapshot, published automatically.
`.github/workflows/nightly.yml` runs at 04:17 UTC daily, and on a manual dispatch with no
inputs, and runs `scripts/release/nightly.py` from a checkout of the snapshot. Like the
stable promotion, the driver has no build step: it publishes the four archives that the
snapshot's `package.yml` run built and checked natively, signed once under the nightly
identity, through the same destination, manifest writer and write path.

### The nightly lock

The `nightly` entry of `scripts/release/publication-lock.json` stays `"locked"` until
Graduation. The workflow's first job runs `python3 scripts/release/nightly.py lock-state`.
It expects a format 1 `norn-publication-lock` record with an explicit nightly state.

| Check result | Workflow outcome |
| --- | --- |
| `locked` | The job succeeds with `open=false`. The summary records the intentional skip. |
| `open` | The job succeeds with `open=true` and the publication job can start. |
| Driver failure, missing or invalid output, or a missing, unreadable, malformed or unsupported record | The job fails with `open=false` and reports the failed check in the summary. |

On a skip or failure the job that names the signing secret never starts. Nothing is
selected, built, signed, published or deleted. To diagnose a failure, run the same
`lock-state` command from the failed checkout. Check the driver imports and the record,
including a missing or unknown `nightly` value. Repair the check before retrying.

The publication job checks again with `nightly.py lock`, which exits zero only when
open. `nightly.py select` and `nightly.py publish` also refuse at the lock (`lock/held`)
before they reach the production destination or signing key. Opening one entry never
opens the other. No workflow input, environment variable or option opens it.

The Graduation change that lifts the lock, in one reviewed pull request:

1. Sets `"nightly": "open"` in the lock file and updates the test that holds it locked
   (`test_the_tree_holds_nightly_publication_locked`).
2. Grants the `publish` job `contents: write`, for tags, releases and retention deletion,
   and `actions: write`, to dispatch the package run, and updates the workflow test that
   holds it to read permissions.
3. Is merged after the first stable release is published, the
   [nightly environment](#provision-the-nightly-environment) is provisioned and the
   nightly root is pinned. Until the first stable exists, every selection skips anyway.
4. Raises the package suite's reference to the next minor's base, in the same change or
   before it: after the first stable `0.49.0`, `PACKAGE_REFERENCE_VERSION` becomes
   `0.50.0`, with the known answers checked against main's build
   ([the package suite and its reference](#the-package-suite-and-its-reference)).
   Without it every nightly is refused with `suite/skew`. The same refresh is a
   maintainer's step after each later stable release that starts a new minor.

### When a snapshot publishes

`nightly.py select` takes the head of main and decides:

- Before the first stable release, nothing publishes (`skip/no-stable`).
- A snapshot that is already the latest stable release publishes nothing
  (`skip/latest-stable`).
- A snapshot that the newest nightly already holds is unchanged main (`skip/unchanged`).
  One that an older nightly holds publishes nothing (`skip/published-nightly`).
- A snapshot that is no longer the head of main is stale (`stale/snapshot`).

Otherwise it selects a version: `<next minor above the latest stable>-nightly.<UTC
date>.<n>`, for example `0.50.0-nightly.20261219.1` after `0.49.0`. `n` is one more than
the highest number of any tag of that date and minor, owned or not, so each version and its
tag `v<version>` is unique. Versions compare as semantic versions, so each nightly is newer
than every one before it and older than the next stable. The manifest's `source` line and
the release's tag record the full commit, and `norn --version` reports
`<version>+<first 8 digits>`.

The workflow then dispatches `package.yml` on main at that version, waits for the run and
fetches its evidence as [verify a release candidate](ci.md#verify-a-release-candidate)
shows. If main moves before the package run checks out, the run's evidence is of another
commit and is refused.

### What the publication checks and writes

`nightly.py publish` checks, and lists every refusal it finds:

1. **The selection.** A full lowercase commit, a `MAJOR.MINOR.0-nightly.YYYYMMDD.N`
   version and a package run ID.
2. **The pinned identity and the release address**, as the stable promotion checks them.
3. **The snapshot.** It is still the head of main, it is not the latest stable's commit
   (`skip/latest-stable`), no stable released since the version was selected has moved the
   minor the nightly builds toward (`stale/stable-released`), and no nightly at or above
   the version is published (`stale/newer-nightly`). A patch release of the same minor
   does not stop the run: after `0.49.1`, a `0.50.0-nightly` still sorts above the latest
   stable. It is checked again immediately before signing and again immediately before the
   release is exposed.
4. **The evidence.** The full nightly verdict of `evidence.py nightly`: the four packages,
   their native checks, receipts and digests, under this tree's pins. It reads no
   regression or soak evidence. The verdict's package run must be the selected run, and
   each package's version the selected version.
5. **The signer.** The signing key's fingerprint is a nightly root that the verifier pins.
   The stable identity is refused (`signer/unpinned`), as the stable promotion refuses the
   nightly identity.

It then writes as the stable promotion does: a collision check, the evidence again, the
signature, the tag at the snapshot, a draft prerelease, the six files, every file
downloaded and verified for each target, and only then exposure. A run that finds itself
stale at a later check stops, and whatever it wrote stays an unexposed draft. Run again with
the same selection and evidence, `nightly.py publish` completes a matching partial upload
without moving the tag, and refuses a collision. A workflow rerun selects again instead: the
stopped run's tag keeps its number, its draft is never exposed or counted, and the new run
publishes under the next number.

Runs are serialized: the workflow's concurrency group `nightly-publication` runs one at a
time and never cancels a running one, and that group is what makes a snapshot publish
once. If two runs overlapped anyway, the snapshot checks before signing and before
exposing see the other's publication, and the destination's immutable tag and single
release per tag stop a writer on the same tag. They do not cover the window between a
run's last check and its exposure: a second run that selects inside it takes the next
number and both expose, the older number after the newer.

### Independent of the canary

The [serving soak canary](ci.md#the-serving-soak) is tracked apart. The nightly workflow
never reads, waits for or records a canary or regression result, so a failed, delayed,
cancelled or absent canary neither gates nor advances a nightly. A nightly is never a
canary pass and never stable evidence: its packages are nightly-class and
`evidence.py stable` refuses them. The successful-publication marker is the newest
exposed workflow-owned nightly. A failed package run, a refusal or a stale stop exposes
nothing, so the marker does not advance and the same snapshot stays due.

### Retention and ownership

After a successful publication, and only then, retention keeps the 14 newest
workflow-owned nightlies and deletes the older ones, each release with its tag. A release
is a workflow-owned nightly only when all of these hold:

- It is exposed and marked a prerelease, and its tag has the nightly version form.
- A workflow token created it: GitHub records `github-actions[bot]` as its author. Every
  workflow's token records that author, so this rules out a person's release, not another
  workflow's; the signature below is what tells this workflow's releases apart.
- It holds exactly the six release files.
- Its manifest and signature verify under the pinned nightly root for its own version,
  with one target's archive.
- Its tag names the commit that its signed manifest gives as the source.

Only the nightly signing identity can make the signature, so a tag, a release name or a
hand-made release cannot pass for one. Retention never touches a stable release, a draft,
a partial release, a tag without a workflow-owned release, a release that another identity
signed, or anything at all when the publication just attempted did not succeed.
Newest means highest version, so a nightly older than the oldest stable is pruned in its
turn like any other. The driver computes the list to delete, checks it again against the
owned nightlies immediately before deleting, and refuses the whole list
(`retention/refused`) if any entry is not an eligible owned nightly. A prune that did not
start, because the publication did not succeed or the list was refused, is caught up at
the next publication. A prune that stops partway is not: it deletes each release before
its tag, so a failure between the two leaves a tag with no release, which no later run can
prove it owns and so never deletes. The release owner deletes that tag by hand. After a
nightly root rotation, nightlies signed by the
retired root no longer verify, so retention leaves them; the release owner deletes them by
hand.

### Provision the nightly environment

The release owner sets these up in the rewrite repository's settings, apart from the
promotion environment:

1. An environment named `nightly-release`, with deployments limited to `main`. GitHub
   creates an unprotected environment the first time a job names an unknown one, so the
   job also requires:
2. The environment variable `NORN_NIGHTLY_ENVIRONMENT` set to `nightly-release`, in that
   environment only. Without it the job stops at "Check the protected environment".
3. At Graduation, set the secret `NORN_NIGHTLY_SIGNING_KEY` only in `nightly-release`.
   Use a separate OpenSSH copy of the [nightly private key](#provision-the-production-identities)
   without a passphrase. Its public key must match a pinned nightly root.
4. A tag ruleset that protects `v*-nightly.*` tags from update, so a published nightly tag
   is never moved. Deletion stays allowed for the workflow's retention, so the stable
   promotion's `v*` ruleset, which also blocks deletion, excludes `v*-nightly.*`.

No other workflow names the environment or the secret, and the nightly workflow never
names the stable secret, the `stable-release` environment or the promotion driver; tests
over the workflows hold this.

### The nightly reports, format 1

`select` prints `"kind": "norn-nightly-selection"` with the candidate, `publish`, the
selected `version`, `skipped` (a `code` and a `message`, or null) and `refusals`.
`rehearse` and `publish` print `"kind": "norn-nightly-publication"` with the mode,
candidate, version and tag, `published`, `already_published`, `skipped`, `refusals`,
`steps`, the files `verified`, the times the evidence was checked, and the tags `pruned`
and `kept`. Staged packages carry the same `archive_evidence` as the
[stable promotion report](#the-promotion-report-format-1). Each command exits 0 when
it made a decision (selected, published, or skipped with its reason), 1 when it
refuses, and 2 when it stops on an error: input it cannot
judge, or a destination call that failed. As for the
[stable promotion](#the-promotion-report-format-1), an error can come after the tag, the
draft or some uploads exist, and its report holds only the error. A later format adds
fields; it does not change what an existing field means.

### Rehearse a nightly

A rehearsal runs the whole publication and retention into a
[simulated destination](#rehearse-a-promotion), whose `destination.json` also records the
branch heads, and each release's prerelease mark and author. It signs with the disposable
identities under `signing/` in that directory and writes no production tag, release,
signature or deletion. The complete rehearsal, with each skip, stale run, overlap,
interruption, refusal and retention case, is the test suite:

```sh
python3 -m unittest discover -s scripts/release -p test_nightly.py -v
```

The command-line rehearsal of a real snapshot stops before the evidence on a new
destination. `rehearse` creates the simulated destination empty, with no stable release
and no `main` branch, so it skips at the snapshot checks (`stale/snapshot`, "main is now
None") and exits 0 without reading the evidence; `select` needs a destination that
already exists. No command seeds a stable release or a branch head into a simulated
destination, so a skip there says nothing about the snapshot's evidence.

To judge a real nightly snapshot's evidence, run the verifier on it, from a clean checkout
of the snapshot with the evidence fetched outside the checkout
([verify a release candidate](ci.md#verify-a-release-candidate)):

```sh
python3 scripts/release/evidence.py nightly "$evidence" --candidate <full commit>
```

It lists every refusal the publication would meet at the evidence: `suite/skew` while the
package suite's reference is behind the nightly's minor, and, until the production roots
are provisioned, the missing production roots, which is the expected result.

### Respond to a nightly refusal or skip

| Code | Response |
|---|---|
| `lock/held` | Nightly publication is locked until Graduation. Rehearse instead. |
| `skip/no-stable` | No stable release exists yet. Nightlies start after the first stable. |
| `skip/latest-stable`, `skip/unchanged`, `skip/published-nightly` | The snapshot is already published. Nothing to do. |
| `stale/snapshot`, `stale/newer-nightly`, `stale/stable-released` | A newer snapshot or release superseded the run. The next scheduled run publishes the current head. A draft the stopped run left is never exposed or counted; the release owner may delete it. |
| `selection/candidate`, `selection/version`, `selection/run` | The selection is malformed, or the evidence is not of the selected run or version. Rerun the workflow. |
| `selection/changed` | The package evidence changed after staging. Rerun the workflow to fetch a complete attempt. |
| `identity/pins`, `address/legacy`, `address/repository` | As for the [stable promotion](#respond-to-a-refusal). |
| `suite/skew` | The nightly's version is ahead of the package suite's reference. Raise `PACKAGE_REFERENCE_VERSION` on main to the base of the minor the nightlies lead to ([the package suite and its reference](#the-package-suite-and-its-reference)); the snapshot stays due. |
| every other `evidence.py` code | A package failed its build or checks, or its evidence is incomplete. See [respond to a refusal](ci.md#respond-to-a-refusal). Fix main; the snapshot stays due. |
| `signer/unpinned` | The signing key is not the pinned nightly root. Provision the environment secret with the nightly identity, never the stable one. |
| `collision/tag`, `collision/release` | The tag or release holds another snapshot's files. Never move the tag; the next run selects a new number. |
| `collision/prerelease` | Nightly requires `prerelease=true`. Follow [the draft recovery steps](#retry-an-interrupted-promotion). A fresh workflow run selects a new number. |
| `publish/verify`, `publish/incomplete` | The uploaded release did not verify and stays a draft. The next run publishes under a new number; the release owner may delete the draft and its tag. |
| `retention/refused` | The publication succeeded, but the prune stopped: the list did not check out and nothing was deleted, or a deletion failed partway and an earlier entry is already gone. The report's `pruned` list does not show a partial prune. Inspect the destination: delete by hand any nightly tag left with no release. |
