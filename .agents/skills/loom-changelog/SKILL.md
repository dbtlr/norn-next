---
name: loom-changelog
description: Use when finishing a consumer-visible change to a Loom package or cutting its version. Add a change fragment in the package's fragment folder for every consumer-visible change, validate it with loom changelog check, cut a version or a prerelease with loom changelog write, and print a version's release notes with loom changelog notes.
---

<!-- Managed by loom init 0.23.0. sha256:0d8ef4414d1052b64e54df77a75e309db832f3843b635ed3e33c6d401c5bcd0b -->

# Keep the changelog

Work in the package directory of the package you are changing: the directory that holds its `package.json` or its `Cargo.toml`. A Loom package cuts its version from change fragments in its fragment folder. Read the package's `loom.config.json` when it has one: `paths.changes` names the fragment folder and `paths.changelog` names the changelog, each relative to the package directory. Without them, the fragment folder is `.changes/` and the changelog is `CHANGELOG.md`. The fragment guide, `README.md` in the fragment folder, holds the naming rules, the body grammar, and the version table. Read it before writing a fragment.

Run `loom` from the package directory, such as `loom changelog check`. In a package with a `package.json`, the `loom` bin is installed in the package, so run it through the package manager, such as `pnpm loom changelog check` or `npx loom changelog check`, and the package's `check` script runs `tsc --noEmit`, the linter, and the test runner. In a package with a `Cargo.toml`, check the package with `cargo test` and `cargo clippy --all-targets`.

## Record a change

1. Decide whether a consumer can see the change: a new or removed option, command, or export, changed output or errors, or a changed runtime requirement. A refactor, a test, or a chore that changes no behavior needs no fragment.
2. Pick the kind. A change that makes a consumer change their code or requirements is breaking, a compatible addition is a feature, and anything else is a fix.
3. Name the fragment `breaking.<slug>.md`, `feature.<slug>.md`, or `<slug>.md` with a unique slug, directly in the fragment folder.
4. Write one Markdown bullet per result, starting with a verb. A breaking fragment adds one `### Migration` section with the five labels the guide shows.
5. When a later change alters what an earlier pending fragment says, edit or delete that fragment instead of adding a contradicting one.
6. Run `loom changelog check` and fix each fragment it names.

## Cut a version

1. Make sure the clone has full git history, because the cut orders entries by the commit that added each fragment.
2. Run `loom changelog write --dry-run` and read the section and the next version it prints.
3. Run `loom changelog write`, with `--date YYYY-MM-DD` or `--narrative FILE` when the release needs them. Add `--target VERSION` to cut a chosen version, such as `--target 0.11.0`; its release part must meet or exceed the minimum the pending fragments need (a target equal to the computed version is accepted, and `0.11.0-rc.1` ranks below `0.11.0`), and the cut fails and names the minimum otherwise.
4. Refresh the lockfile, because the cut refreshes none. In a package with a `package.json`, run the package manager's install. In a package with a `Cargo.toml`, run `cargo check`.
5. Commit the changelog, the package's manifest, each file `sharedVersion` lists in `loom.config.json`, the lockfile, and the deleted fragments together. In a package with a `package.json`, the manifest is `package.json`. In a package with a `Cargo.toml`, it is `Cargo.toml`, or the workspace root's `Cargo.toml` when the package inherits its version. A cut in a package with a `Cargo.toml` also sets the version requirement of each path dependency on a package it versions, in the package's `Cargo.toml`, the workspace root's, and each listed file, so commit every `Cargo.toml` that `git status` shows the cut changed.

## Cut a prerelease

1. Run `loom changelog write --target VERSION-PRERELEASE`, such as `--target 0.11.0-rc.1`. It sets the version, writes no changelog section, and keeps every fragment pending. A package at a stable version other than `0.0.0` needs that version's `## v<version> - <date>` section in the changelog first.
2. Run `loom changelog notes VERSION-PRERELEASE` to print the pending fragments as the candidate's release notes.
3. Cut the next candidate with a higher prerelease, such as `--target 0.11.0-rc.2`, or finalize with `loom changelog write`, which cuts the release part, `0.11.0`, writes its section, and consumes the fragments. When a fragment added since raises the minimum past that release part, the cut fails and asks for `--target`.
4. Refresh the lockfile after a cut that sets versions, as in a version cut.
5. Commit the changed manifests and the lockfile, as in a version cut. A prerelease changes no fragment and no changelog.

## Read a version's notes

Run `loom changelog notes VERSION`. A cut version prints the body of its section in the changelog, and the package's current prerelease prints its pending fragments. Any other version fails.
