<!-- Managed by loom init 0.23.0. sha256:b6c9f353f4c486005c0d1eabeb040dbeb2f837b4d1c8fb882c7b1fb52f9f90fe -->

# The loom toolchain

This reference covers the `loom` toolchain in a Rust package: how to run it, when to run each command, what it reads, which files `loom init` owns, and what it leaves to you and to cargo.

## Run loom beside cargo

- **Use the Cargo launcher.** Once the launcher ships, `cargo install loomcli` provides `loom` and `cargo loom`. Keep an existing `loom` with `cargo install loomcli --bin cargo-loom` and use `cargo loom` throughout. Remove a Cargo alias named `loom` if it intercepts the command. Keep the launcher out of application dependencies. Until publication, use the [standalone binary](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/install.md#the-loom-binary).
- **Check the CLI version in the checkout.** Both launcher commands run the same verified binary. Run `cargo loom --version` online once to fill the cache before offline use. The first download needs `curl`. Commit the exact `cli-version` that a full `loom init`, one without `--only`, writes from CLI 0.23.0 on, in `[package.metadata.loom]` or, for a workspace, the root's `[workspace.metadata.loom]`. Move a package pin there when creating a workspace. To upgrade the tool, change the pin, then run `loom init`, which keeps a pin it finds. Without a pin, the launcher runs the version it was built for.
- **It needs cargo, not Bun.** The Rust adapter runs `cargo build`, `cargo add`, and the reader crate of `loom docs` and `loom skills export` through cargo on the `PATH`.
- **Keep the Loom crates at one version.** A Rust release publishes `loomcli-core`, `loomcli-plugins`, `loomcli-validators`, `loomcli-prompts`, `loomcli-testing`, and the crates they depend on together, at one version. `loom init` adds `loomcli-core` and the development dependency `loomcli-testing` with `cargo add`; add the others you use at the same version, `loomcli-plugins` with the feature of each plugin the application installs. The library version is independent of the CLI pin.
- **`loom changelog write`**, and `loom changelog notes` for a prerelease, order entries by git history, so run them in a clone with full history, not a shallow CI checkout.
- **There is no `loom check`.** The checks are cargo's: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, which reads the `clippy.toml` init manages, and `cargo test`, which runs the assembly test init writes. Keep that test, because it is what fails CI when the assembled application has a fault.
- **The bin has hidden commands.** `loom pr` and `loom release cut`, `plan`, and `record` are the Loom repository's own release tooling, so never run them or copy them into a workflow. `loom release formula` is the one hidden command that is yours to run, under [shipping](shipping.md).

## Choose the command

- `loom init --language rust`: to start an application in an empty directory. In a directory with a `Cargo.toml`, `loom init` adds the pieces the package lacks.
- `loom init` again: after you upgrade `loom` or change `loom.config.json` or the `Cargo.toml` `repository`, so the managed files follow.
- `loom init --only <piece>`: to write only some pieces, such as `--only install` after you set `repository`, or `--only skill` to refresh the skills. The pieces are `application`, `entry`, `test`, `lint`, `package`, `changes`, `skill`, and `install`.
- `loom build`: to build the host's binary with `cargo build --release` into `dist/<name>`.
- `loom build --release --target <triple>`: to build a release binary for one platform, under [shipping](shipping.md).
- `loom build --facts`: to print the release facts a build would bake. It builds nothing.
- `loom changelog check`: after you write a change fragment, and in CI on every change.
- `loom changelog write`: to cut a version or a prerelease from the pending fragments into `CHANGELOG.md` and `Cargo.toml`.
- `loom changelog notes <version>`: to print a version's release notes for its release page.
- `loom docs <directory>`: to write a Markdown command reference for the whole application, one file per Command that is not hidden, plus `index.md`, under [loom docs](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/docs.md).
- `loom skills export <directory>`: to write a copy of the skills the application's skills plugin installs, generated Command references included, for committing to the repository, under [loom skills export](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/skills.md). A test with [`assert_skills_match`](testing.md#check-a-committed-copy-of-the-skills) fails when the copy goes stale.
- `loom release formula --checksums <file> --output <file>`: to write a Homebrew formula for a published release, under [shipping](shipping.md).

Across the commands:

- Follow the loom-changelog skill, at `.agents/skills/loom-changelog/SKILL.md` under the skill root, for fragments and cuts. The [changelog reference](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/changelog.md) holds every rule.
- Run `cargo check` after a cut. The cut sets versions and writes no `Cargo.lock`.
- Exit code 1 is a failed build, check, or cut, and 2 is a command or option error, such as a TypeScript-only option like `--watch` in a Rust package.

## What the bin reads

- **One package.** Every command acts on the [package directory](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/build.md#one-package-directory), the nearest directory at or above the working directory that holds a `Cargo.toml` or a `package.json`. A `Cargo.toml` that depends on `loomcli-core` makes it a Rust package. It never acts on a Cargo workspace as a set of packages: run the command in each package. It finds the workspace root as cargo does when the package inherits its version or repository from `[workspace.package]`.
- **Where a value comes from.** A command option beats `loom.config.json`, and the file beats the convention. The rest comes from `Cargo.toml`: the version and the repository from `[package]`, or from `[workspace.package]` in the workspace root when the package inherits them, and the name from the package's binary target.
- **One binary target.** The application's name is `--name`, then the `name` key of `loom.config.json`, then the name of the package's one binary target, which cargo takes from `[[bin]]` or from the package name for `src/main.rs`. A package with several binary targets fails `loom build` before it builds. Keep the binary's name equal to the Application's name, under [keep one name](shipping.md#keep-one-name).
- **The library target.** `loom docs` and `loom skills export` build a throwaway reader crate under the package's Cargo target directory that depends on the library target and calls its `application()`. They need a library target that exports it, and a dependency on `loomcli-plugins`. They run no action, but building the graph runs the code in `application()`.
- **The configuration file.** `loom.config.json` sits beside `Cargo.toml` and is optional. Its keys are `paths` (`out`, `changes`, `changelog`, `installer`, `skillRoot`), `name`, `tagPrefix`, `sharedVersion`, `language`, and `postInstall`, as [the configuration file](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/build.md#the-configuration-file) states. `paths.source`, `paths.application`, `paths.entry`, and `npm` apply to a TypeScript package alone. Every path resolves against the package directory, wherever the file sits, except the value `"<repository>"` of `paths.skillRoot`.
- **A wrong file fails the run.** A value the file's schema rejects, such as an empty path, fails every command that reads the file with exit code 2, and the failure names the key, the file, and what to do. So does a file that does not parse or does not hold a JSON object. `--no-config` reads no file, so CI can check that the package also builds on conventions.

## Scaffold files and managed files

`loom init` writes two sorts of files, under [a Rust package](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/init.md#a-rust-package).

- **Scaffold files are yours.** `src/application.rs`, `src/lib.rs`, `src/main.rs`, `tests/application.rs`, and the dependencies `cargo add` declares are written only when missing, and never overwritten or tracked. In a package `cargo new` made, init keeps the one file cargo wrote and writes the other: it keeps a binary package's `src/main.rs`, so make that file run `application()` yourself, and it keeps a library package's `src/lib.rs`, so make that file export `application()` yourself.
- **Init never changes a declared dependency.** A re-run does not upgrade the Loom crates. Upgrade them together with cargo, then run `loom init` to refresh the managed files.
- **Managed files are Loom's.** `clippy.toml`, the fragment guide `.changes/README.md`, the changelog skill, this skill at `.agents/skills/loom-rust/`, and `install.sh` carry a header with a checksum. A re-run re-renders each file whose checksum still matches, so an unedited file follows the running `loom`. Commit them.
- **Do not edit a managed file.** An edited file has drifted: each init run that writes its piece warns about it and leaves it alone, and `--force` restores it. To keep your own version, such as a `clippy.toml` with settings of your own, delete its header, and init never writes it again. Put project-specific agent instructions in a file of your own instead, so this skill keeps refreshing.
- **Stale skill files go.** A file under `.agents/skills/loom-rust/` that carries the header, matches its checksum, and is no longer rendered by the running `loom` is removed by the next run that writes the skills. An edited one stays, with a warning, until `--force`.
- **The skills live at the skill root.** `loom init` writes each skill at `.agents/skills/<name>/` under the skill root, `paths.skillRoot`, and links it at `.claude/skills/<name>` for Claude Code. In a repository where the package is not at the root, init asks at a terminal whether to use the repository root and writes the answer as the key; off a terminal the skills stay in the package directory and init names the key. Set the key to `"<repository>"` rather than a path such as `"../.."`: init then finds the repository root, or else the workspace root, on each run, so the package can move. A `loom` older than 0.23.0 reads that value as a folder name, so upgrade it first. A skill folder a newer `loom` wrote is left alone, so upgrade `loom` in each package that shares the root. See [the skill root](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/init.md#the-skill-root).
- **`--force` never touches a scaffold file.**

## What the toolchain leaves to you

- **Your project layout.** Beyond the paths `loom.config.json` names, the toolchain does not adapt to how a project is laid out. It reads cargo's targets: one binary target, and a library target that exports `application()`.
- **Release orchestration.** PR guards, publishing to GitHub or crates.io, tags, release workflows, and acting on several packages stay with your repository. Init writes no workflow. [Shipping](shipping.md) states what a release workflow must publish.
- **The lockfile and the toolchains.** A cut writes no `Cargo.lock`, so run cargo after it. A cross-compiling toolchain or linker for another target is yours to install; `loom` adds none.
- **Windows.** A release build supports the six Linux and macOS triples alone, and `install.sh` does not run on Windows.
