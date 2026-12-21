# Install or update a managed copy

## Enroll a copy with `install`

The one-time installer invokes `norn install` after bootstrap verification. For a verified release bundle, use its actual version, platform and destination in place of these example values.

```sh
norn install --manifest norn-release-manifest --signature norn-release-manifest.sig --archive norn-x86_64-unknown-linux-musl.tar.xz --release 0.51.0 --bin-dir ~/bin
```

The command authenticates the bundle again. The staged executable checks and prepares the installation before a single rename replaces the destination. The installer records a receipt. The default directory is `~/.local/bin`. Shell files and services stay unchanged.

## Check with `self-update`

```sh
norn self-update --check
```

The check reports the newest verified release for this copy without changing it. Updating requires a receipt matching this exact path and executable. If the copy was moved or changed, follow the enrollment guidance instead (exit 25).

Use `norn self-update` to update the current copy. Stable is the default. Only after approval to opt into nightly releases, run the following command.

```sh
norn self-update --channel nightly
```

A change of channel persists. Returning to stable requires approval for the specific latest stable version. Read the refusal (22), then follow its command with `--confirm-downgrade VERSION`. An installer downgrade also requires `--latest`.

Obtain explicit approval before replacing an unmanaged copy, allowing an offline vault or discarding embeddings. If the release check blocks (9) or authentication fails (10), stop.

After replacement, restart a managed host with `norn service restart` when authorized. An explicit foreground host needs its operator to restart it. An on-demand host is normally replaced automatically. A connect-only update leaves replacement to the next command allowed to launch.

If replacement was interrupted, inspect the outcome first. When the installer reports no replacement, check vault status. To finish an interrupted replacement, rerun the installer with the same verified release.
