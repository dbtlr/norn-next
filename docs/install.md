# Installing Norn

The one-time installer puts a verified release of `norn` in a directory you
choose and records a receipt for that copy. It changes no shell file, creates
no service and starts no host. This page covers installation, reinstallation,
updates, downgrades, recovery, GitHub Actions and the transition from the
legacy line.

## Install for your user

Get the installer from an independently trusted, version-pinned path, such as
a tagged checkout of this repository. The installer is
`scripts/release/install.sh`. It needs `bootstrap-verify.sh` and the `trust/`
pins beside it. A copy downloaded beside the release it installs proves
nothing.

```sh
sh scripts/release/install.sh
sh scripts/release/install.sh --version 0.51.0
sh scripts/release/install.sh --bin-dir "$HOME/tools/bin"
```

| Option | Effect |
|---|---|
| `--version VERSION` | Install exactly this release. Without it, the installer resolves the latest stable release at the release origin. A nightly version starts its prerelease with the identifier `nightly` followed by at least one more identifier, as in `0.50.0-nightly.20261219.1`. |
| `--bin-dir DIR` | Install `norn` into `DIR`. The default is `~/.local/bin`. A missing directory is created. |
| `--github-actions` | Append `DIR` to the file `GITHUB_PATH` names, so later workflow steps find this copy. |
| `--replace-unmanaged` | Replace a `norn` at the destination that has no matching receipt. |
| `--confirm-downgrade VERSION` | Confirm a return to this older latest stable release. |
| `--allow-offline` | Approve marking vaults whose roots are unavailable, on a downgrade or a change from an unknown build. |
| `--approve-regeneration NAME` | Approve the embeddings discard the check names for this vault. Give it once per vault. |

Prerequisites are those of the [bootstrap verifier](release.md#bootstrap-verification),
plus `curl`, `tar` with xz support, `uname` and `mktemp`. See the
[platform floors](release.md#platform-floors) for supported systems, filesystems and zone
data. The macOS binaries are not notarized; see [macOS Gatekeeper](release.md#macos-gatekeeper).

### What the installer does

1. It selects the release: the exact `--version`, or the version that the
   origin's latest stable release names. The version, class and target are
   fixed before anything is downloaded.
2. It downloads `norn-release-manifest`, `norn-release-manifest.sig` and
   `norn-<target>.tar.xz` from that release.
3. It runs `bootstrap-verify.sh`, which checks the signature under the pinned
   roots, every manifest line and the archive's length and digest. A refusal
   exits 10, and nothing is extracted or run.
4. It lists the archive. Only the [allowed entries](release.md#archive-contents)
   pass. It extracts only `norn` into a private temporary directory.
5. It runs that executable as `norn install`. The executable authenticates
   the release again under its own compiled-in roots and installs the archive's
   executable, as the next section describes.

The installer exits with the status of `norn install`. It exits 10 when the
release does not verify or its archive cannot be listed (a `tar` without xz
support included), 64 on a usage error and 1 when a download or another tool
fails.

### `norn install`

`norn install` takes the release files as `--manifest`, `--signature` and
`--archive`, the selected version as `--release`, the archive's `--target`,
and the installer options above. The installer adds `--latest` when it
resolved the latest stable release. You can run `norn install` yourself from an
unpacked release.

`--latest` is a claim, not a consent. The installer resolves the latest
release through an unsigned redirect, so before `norn install` lets a
downgrade through as a return to the latest stable release, it asks the
origin itself, through the same [verified lookup](#how-a-release-is-found)
as `norn self-update`, and refuses unless the release is the newest stable
one whose manifest authenticates. A different latest stable refuses with
exit 22, and an origin that cannot be asked refuses with exit 10. An upgrade
or a reinstall asks nothing.

Whichever `norn` runs the command, the release it installs does the judging.
After the release authenticates, `norn install` stages the archive's
executable beside the destination and runs that staged executable for the
installation check and the preparation. So a bare `norn install` that `PATH`
resolves to the copy already installed checks the installation with the new
release's readers, and the receipt and the prepared transition name the same
build: the one the release's manifest names.

Under the channel's installation lock, it does the following:

1. It resolves an [interrupted replacement](#recover-an-interrupted-installation).
2. It judges the destination: `norn` in the bin directory's canonical path,
   so a directory reached through a link names the same copy and receipt. A
   destination that is itself a link, a directory or any other non-file
   refuses with exit 25. The installer never follows a redirected
   destination or replaces a package manager's link.
3. The staged release runs its own [installation check](cli.md#check-compatibility-before-a-version-change),
   `serve --check`, over the installation it inherits. A blocked check exits
   9 and carries the report. A check that cannot run or gives no report also
   exits 9. A release whose executable reports another build than its
   manifest names exits 10.
4. It compares the requested version with the destination's receipt and with
   the build that last opened each vault, as the check reports it. Neither a
   new destination nor a version pin bypasses a [downgrade](#downgrades).
5. The staged release [prepares the version change](cli.md#prepare-a-version-change)
   for its own build, with `serve --prepare`, through the host that serves the
   channel, or by itself when none does. It receives the report its check
   gave and only the approvals given to `norn install`.
6. It records the replacement, renames the staged executable into place and
   writes the receipt.

Every refusal before step 6 leaves the installed executable and its receipt
as they were. With `--format json`, the report on stdout names the outcome
(`installed`, `enrolled` or `unchanged`), the destination, release, build,
target and digest, the replaced copy, the prepared transition, PATH advice,
any `GITHUB_PATH` entry and a host still serving.

| Exit | Meaning |
|---|---|
| 0 | Installed, enrolled or unchanged. |
| 1 | The preparation could neither take the channel lock nor reach a running host. |
| 2 | Usage error. |
| 7 | An outcome is unknown. Either the executable may be in place without its receipt: run the installer again with the same release. Or the preparation's outcome is unknown and nothing was replaced: check `norn vault status --vault NAME` before running it again. |
| 9 | The release's installation check blocks, or it cannot run. |
| 10 | The release is not authenticated, its archive cannot be read (`tar` failing included), its executable is not the build its manifest names, or a claimed latest stable release cannot be verified at the origin. |
| 22 | A consent, confirmation or approval is missing, or a prepared report went stale. |
| 25 | The destination or the installation state needs attention. |

### PATH

When the directory is not on `PATH`, the report prints the line to add to
your shell's startup file, quoted for a POSIX shell:

```sh
export PATH='/home/me/my tools':"$PATH"
```

For Fish, run `fish_add_path '/home/me/my tools'`. The report also names the
executable that `PATH` runs first when it is not the installed copy.

### GitHub Actions

`--github-actions` appends the destination directory to `GITHUB_PATH`, once.
An install without it leaves `GITHUB_PATH` alone. Pin the version so the job
reproduces:

```yaml
- name: Install norn
  run: sh scripts/release/install.sh --version 0.51.0 --bin-dir "$RUNNER_TOOL_CACHE/norn" --github-actions
- name: Use norn
  run: norn --version
```

## Receipts and managed copies

A receipt binds one copy to its owner, exact path, target, release and
installed digest. Receipts live in `installations.toml` in the channel's config
directory, beside the registry. The same table holds the copy's
[update preference](#update-a-managed-copy), which a reinstallation keeps,
except that a verified return to the latest stable release records stable
with the receipt it writes. The host's installation check reads the file
only to classify its format, no serving decision reads it, and a receipt
grants nothing to any vault. `norn serve --check` reports the file. A file a
later build wrote blocks the check, so a downgrade cannot strand it.

A copy is managed only when the file at its path is a regular file with the
receipt's owner and digest. A copied, moved or changed executable is
unmanaged. The installer replaces an unmanaged copy only with
`--replace-unmanaged`, and it never runs the copy to identify it. When the
copy is unmanaged and no build is recorded for a registered vault's state, the
installer refuses with exit 25. Install beside it with private directories
instead, as [described below](#run-the-candidate-beside-legacy-norn).

Running the installer again for the release already installed changes
nothing. A manually unpacked copy with the same bytes is enrolled, and it
gains a receipt without replacement, after the same
[downgrade](#downgrades) judgment a replacement gets. Another digest under a
release a receipt already names is refused.

## Update a managed copy

`norn self-update` replaces the copy it runs from with the newest verified
release that the copy's update preference takes:

```sh
norn self-update --check
norn self-update
norn self-update --channel nightly
norn self-update --channel stable --confirm-downgrade 0.51.0
```

| Option | Effect |
|---|---|
| `--check` | Report the copy, its preference and the release an update would install. Change nothing, `--channel` included. |
| `--channel stable` or `--channel nightly` | Record the preference for this copy. Stable is the default. |
| `--confirm-downgrade VERSION` | Confirm the return to this latest stable release. |
| `--allow-offline` | Approve marking vaults whose roots are unavailable on that return. |
| `--approve-regeneration NAME` | Approve the embeddings discard the check names for this vault. Give it once per vault. |

Only a managed copy replaces itself. The receipt at the copy's exact path
must name this user, the file's digest, a released target and the build that
runs. A copied, moved, changed or unmanaged copy can still run `--check`. It
is told to install a managed copy with the one-time installer, and any other
run exits 25 without changing anything. A copy that is moved or removed while
the update runs also exits 25, and nothing is written at its path.

### What an update selects

- A stable preference takes stable releases only.
- A nightly preference takes nightlies and any stable release that is newer
  than them. Versions compare as semantic versions, so `0.52.0` is newer than
  `0.52.0-nightly.20261217.1`. The preference stays nightly after it takes a
  stable release.
- A newer release is an update. The release already installed is no change.
  A release of the installed version whose signed manifest names another
  build is refused with exit 22.
- An older release is never taken, with one exception: a copy on a nightly
  whose preference is stable is offered the latest stable release, even when
  it is older.

The update replaces the copy through the same procedure as `norn install`:
the archive authenticates, the staged release runs its own check and
preparation, and the replacement is recorded, renamed into place and
confirmed with the receipt. A user service runs the copy's path, which the
replacement keeps.

### Return to stable

For a managed copy, `--channel stable` records the preference at once, before
the release search, the check or the replacement can refuse. So when the return is declined, unavailable or blocked, the copy
stays on its nightly with its preference already stable, and a later
`norn self-update` offers the return again.

The return is a downgrade. Without `--confirm-downgrade`, the refusal exits
22 and shows the two versions, the affected vaults and their work, the
restart advice, and the command that confirms exactly that version. There
is no prompt and no flag that forces a switch. The same run asks the origin
again whether the release is still its latest stable release, so a
confirmation for a release that the origin has since replaced is refused,
and the refusal names the new one to review.

### How a release is found

The release origin lists its releases through the GitHub API by the
rewrite's immutable repository ID. The listing is unsigned and grants
nothing. Candidates are tried newest first, and the first whose signed
manifest authenticates under this binary's roots, for the class and version
its tag names and with the fixed product, origin and repository ID, is
taken. A release that does not authenticate is reported as ignored, with
its reason. Downloads use the system `curl` over HTTPS only. The signature,
not the transport, establishes trust.

A compromised origin can withhold a newer release, so an update can find
nothing new. It cannot deliver unsigned bytes, another product's release or
a release of another repository.

| Exit | Meaning |
|---|---|
| 0 | Updated, unchanged or checked. |
| 1 | The release origin cannot be reached, or the preparation could neither take the channel lock nor reach a running host. |
| 7 | An outcome is unknown, as for `norn install`. |
| 9 | The release's installation check blocks, or it cannot run. |
| 10 | No release the preference takes authenticates, the selected release is not the build its manifest names, or the selected latest stable release cannot be verified at the origin. |
| 22 | A confirmation or approval is missing, or the release conflicts with the receipt. |
| 25 | The copy is not managed, or the installation state needs attention. |

## Downgrades

The installer refuses a release older than the destination's receipt or the
build that last opened a vault. A default install over a newer nightly is also
a downgrade. The one exception is a return to the latest stable release, which
needs these approvals:

- `--confirm-downgrade VERSION` names that exact release. Without it, the
  refusal shows the two versions, the affected vaults and their work, and the
  command to run.
- `--allow-offline` marks vaults whose roots are unavailable. Each one is
  judged again when its root returns.
- `--approve-regeneration NAME` approves an embeddings discard for one vault.

No other flag gives these approvals. A version pin never approves a
downgrade, and `--latest` is verified at the origin before it allows one.
Restart a running host or service after the replacement. `norn self-update`
returns to stable the [same way](#return-to-stable).

## Recover an interrupted installation

The installer records each replacement before the rename and confirms it
after the receipt is written. It keeps the previous copy as `.norn.previous`
beside the destination until then. When an installation stops partway, run
the installer again. It compares the file at the destination with both
recorded digests:

- The new copy completes the receipt.
- The old copy, or no file at all, abandons the replacement. The next
  judgment treats an empty destination as a fresh install.
- Any other file is reported with exit 25, and nothing changes. Inspect the
  file, restore it from `.norn.previous` or remove it, then run the installer
  again.

## A host that is still running

`norn install` does not restart anything. A host that is already serving
keeps serving its build, and the report says the change is pending its
activation. Restart an explicitly started host or its service. To replace
an automatically started host, run a command such as `norn vault list`
without `--port` or `--config`.

`norn self-update` takes over an automatically started host of the old
build: it asks the host to drain on a verified connection, waits for it
within the usual bound, then starts the new copy from its path and verifies
that the new build answers. With `--port` or `--config` the update only
connects and cannot start the new copy, so the change stays pending, and the
next command run without those options replaces the host. It never displaces
an explicitly started host.
The report says the change is pending, and tells you to run
`norn service restart` for the user service or to restart the foreground
`norn serve`.

Restart any [`norn mcp` bridge](mcp.md#bridge-a-stdio-client-with-norn-mcp)
after replacing the executable, usually by restarting its MCP client.
A new bridge can take over an on-demand host at startup. A running bridge
keeps its original build and can still launch the new copy after an idle
exit. With `--port` or `--config`, either bridge only connects. When a
bridge reconnects to a different build, it leaves that host running and
reports the message as unsent, even if the version number stayed the same.

The new build judges each vault again at
[its first use](cli.md#the-first-use-after-a-version-change).

## The transition from legacy Norn

Use one installer run for the transition. The old updater is not part of the
supported transition.

- When the destination holds the legacy executable, the installer refuses
  until you pass `--replace-unmanaged`, and it never runs the old binary.
- With another `--bin-dir`, the legacy installation stays where it is.
- The installer never touches legacy caches, data or service units.

**The installer moves the program, not your rules.** This Norn does not read
`.norn/config.yaml`, and it ignores `NORN_ROOT`. The installation check does not
look for either one, so it can report a vault as compatible while none of its
legacy rules apply. Before you register a vault or connect an agent,
[move the vault on a disposable copy](migration.md).

### Run the candidate beside legacy Norn

Keep the two installations apart until the candidate works for you:

1. Install into its own directory, such as `--bin-dir "$HOME/norn-next/bin"`.
2. Put the candidate first on `PATH`, and give every command private directories,
   so it shares no settings, tokens, registrations or derived state with legacy
   Norn:

   ```sh
   export PATH="$HOME/norn-next/bin:$PATH"
   export XDG_CONFIG_HOME="$HOME/norn-next/config" XDG_DATA_HOME="$HOME/norn-next/data"
   export XDG_STATE_HOME="$HOME/norn-next/state" XDG_CACHE_HOME="$HOME/norn-next/cache"
   ```

   Run these lines in every shell you use for the candidate. A new shell without
   them runs legacy Norn. `command -v norn` must print the path in
   `norn-next/bin`.

3. Choose a port that legacy Norn does not use, in
   `$XDG_CONFIG_HOME/norn/config.toml`:

   ```toml
   [endpoint]
   port = 28481
   ```

4. Register a disposable copy of a vault, not the vault you work in.
   [Move a vault from legacy Norn](migration.md) continues from here.

### Clean up legacy files by hand

Norn never deletes legacy caches, and it never treats a directory as
abandoned because of its name. When you no longer need legacy Norn:

1. Identify its paths from its own configuration and documentation: the
   executable, its cache and index directories, its settings and any service
   unit.
2. Confirm that the old host is not running and that no service starts it.
3. Back up anything you might need again.
4. Remove the files yourself.

If legacy Norn and this build use the same directory name, `norn serve --check`
refuses a file in a format it does not recognize. It does not read or rewrite
the file. Move such a file aside after you back it up.
