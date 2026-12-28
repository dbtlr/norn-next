<!-- Managed by loom init 0.23.0. sha256:aa9606b9e3ddff8aa26936054929a8640abde6d4511352596e671417df28e7f6 -->

# Shipping a Loom application

This reference covers how to build, release, install, and update a Rust Loom application, and which of those steps the author's own repository keeps.

## Build through loom build

`loom build` runs `cargo build --release` for the package's one binary target and copies the binary into `dist/`, under [loom build in a Rust package](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/build.md#loom-build-in-a-rust-package).

- **Build releases with `--release --target <triple>`.** A release build names the binary by its asset, `<name>-<platform>`, such as `dist/notes-linux-arm64-musl` for `aarch64-unknown-linux-musl`, and accepts the six triples of [the platform table](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#loom-build-and-release-facts): glibc and musl Linux on x64 and arm64, and macOS on x64 and arm64. Without `--target`, a release builds for the host triple. One call builds one target, and each call writes its line in `dist/SHA256SUMS` and keeps the others.
- **Cross-compiling is yours.** Install the target with `rustup target add` and the linker it needs, or run each target on a runner of its own platform and gather the binaries and their `SHA256SUMS` lines into one release.
- **Ship a distributed build.** `--build distributed` is the default. A development build, such as `--build development`, and a source build, which is any plain `cargo build` or `cargo run`, show each defect's Developer Diagnostic, where a distributed one prints `<name>: Something went wrong.` instead. `service install` refuses any build that is not distributed.
- **Build through `loom build`, not cargo alone.** `loom` passes the release facts to cargo in the `LOOM_RELEASE` variable, and `loomcli-core`'s build script bakes them, so the application needs no build script of its own. A binary cargo built without them reads as a source build: it shows the author's detail to operators and carries no release facts, so self-update cannot replace it. It gets update notices only when Cargo installed it from crates.io.

## Bake the release facts

- **What a release bakes.** `--release` bakes `version` from `Cargo.toml`, `repository` as `owner/name` from its `repository` or `--repository`, the asset, and `tagPrefix` when `loom.config.json` sets it, such as `notes/` in a repository that releases several packages, so self-update reads only the releases tagged `notes/v<version>`. `[workspace.package]` supplies a value the package inherits. Update notices need a release build, except for an application Cargo installed from crates.io. Replacement through self-update also needs a release asset and a matching script installation record.
- **The release channel comes from the version.** Core reads the channel as the first prerelease identifier, so `1.5.0-next.2` is on `next`, and a version without one is on `stable`. Choose prerelease identifiers as the channel names operators follow with `self-update --channel <channel>`.
- **Tell operators a downgrade is not supported.** An application that installs skills keeps a record in a format a newer Loom may raise, and an older application cannot read a newer one. An operator who moves from `next` back to `stable` removes the skill folders the record lists, then the record, then runs `skills install` again.
- **Read the facts from the host.** An action reads `context.host.release`, and a test supplies facts with `MockFields::release(...)`, under [the release facts example](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#loom-build-and-release-facts). Never read `LOOM_RELEASE` or `CARGO_PKG_VERSION` for them yourself.
- **Make `--version` agree.** The version plugin prints the Application's declared version, which is `0.0.0` unless the Application sets one, while self-update and update notices compare `host.release`. Declare `.version(env!("CARGO_PKG_VERSION"))`, so both read the version the cut wrote into `Cargo.toml`.
- **Let a bug report say which copy ran.** `version().extended(true)` prints, under the version line, the release channel, the build, the asset, how the copy was installed, the runtime's target triple, and the platform.

## Keep one name

The application's name appears four times, and they must match:

- the Application's name, under which core reads the [installation record](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/core/installation-record.md);
- the binary target's name, which `loom build` names the binary and its asset after: the package name for `src/main.rs`, or a `[[bin]]` name;
- the asset prefix, which `install.sh` and self-update download;
- the name `loom init` renders into `install.sh`, under which the script writes `install.json`.

When the Application's name differs from the binary's, a binary that `install.sh` installed finds no installation, and self-update reports that it was installed some other way. `--name` or the `name` key of `loom.config.json` renames only the release, the asset and the formula; set the key rather than passing `--name` alone, and run `loom init --only install` after setting it, so `install.sh` requests the renamed asset.

## Cut the version from fragments

- Add a change fragment under `.changes/` for each consumer-visible change, and run `loom changelog check` in CI.
- Cut with `loom changelog write` before you build a release, because `--release` bakes the `Cargo.toml` version, then run `cargo check` to refresh `Cargo.lock` and commit both. The release tag is `<tagPrefix>v<version>`, which is `v<version>` for a package that sets no `tagPrefix`.
- Print the release page's body with `loom changelog notes <version>`.
- A prerelease cut, `loom changelog write --target 1.5.0-next.1`, sets the version and keeps the fragments pending until the stable cut.
- In a Cargo workspace, the cut sets the version where cargo reads it, in `[package]` or the root's `[workspace.package]`, and updates the requirements on the packages it versions. `sharedVersion` lists other `Cargo.toml` files that ship from the same tag.
- Follow the loom-changelog skill, at `.agents/skills/loom-changelog/SKILL.md` under the skill root, for the steps, and the [changelog reference](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/changelog.md) for the rules.

## Publish the release shape

`install.sh`, self-update, and the Homebrew formula read one [release shape](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/install.md#the-release-shape), which your release workflow publishes. Use the [same pinned CLI](toolchain.md#run-loom-beside-cargo) as the checkout. A workflow for version 1.4.0 of `notes`, run after the cut is committed, looks like this:

```sh
for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-gnu \
  aarch64-unknown-linux-gnu x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
  loom build --release --target "$target"
done
gh release create v1.4.0 dist/notes-* dist/SHA256SUMS --notes "$(loom changelog notes 1.4.0)"
```

- **Upload each binary under its asset name.** Self-update requests the name the binary baked, which is the file name `loom build --release` wrote.
- **List every asset in `SHA256SUMS`.** A release without the file, or without a line for an asset, installs nothing.
- **Mark what is not the latest stable.** Publish a prerelease version as a GitHub prerelease, and an older line's release with `--latest=false`, so `releases/latest` stays the highest stable version.
- **Publish the platforms you support.** An operator on a platform the release lacks, such as a musl Linux without a `-musl` asset, cannot install.
- **crates.io is another channel.** Self-update refuses a copy that Cargo installed and names `cargo install <crate>`. Its update notice looks for a newer version on crates.io and needs nothing from you.

## Publish a Homebrew formula

`loom release formula --checksums dist/SHA256SUMS --output <tap>/Formula/<name>.rb` writes a Homebrew formula for a published release, under [Publish a Homebrew formula](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/install.md#publish-a-homebrew-formula). Run it at the release's tag after the GitHub Release is published, then commit the formula to your tap repository.

- **It needs four assets.** The formula uses the macOS and glibc Linux binaries on arm64 and x64, so the release publishes those four with their `SHA256SUMS`.
- **It reads `Cargo.toml`.** The repository, version, description, homepage, and license come from `[package]`, or from `[workspace.package]` for each key the package inherits, and the name comes from where `loom build` reads it.
- **Its test runs `--version`.** `brew test` passes only for an application that installs the version plugin.

## Install with install.sh

- **It needs a GitHub repository.** `loom init` renders the [installer script](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/install.md) only when `Cargo.toml` names a GitHub `repository`. Set it, then run `loom init --only install`.
- **Commit it and serve it.** Give operators its raw URL to pipe into `sh`. A repository with several packages places it with `paths.installer`, such as at the repository root.
- **What it installs.** With no version argument, it installs the latest stable release into `$HOME/.local/bin`, never a prerelease. It verifies the asset against `SHA256SUMS` and then writes `install.json`, which is what lets self-update replace the binary later.
- **It is a managed file.** Do not edit it. A re-run of init re-renders it for the running `loom`.
- **A side copy.** `install.sh --unmanaged --dir <directory>` installs a verified binary and writes no `install.json`, so it leaves a live install's record and self-update as they were, under [a side copy](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/install.md#a-side-copy).

## Run after install

- **Declare it in `loom.config.json`.** `postInstall.command` is the argument words the script runs the installed binary with, such as `["setup"]`, and `postInstall.message` is the text it prints last, under [the post-install command](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/install.md#the-post-install-command). Init renders both into `install.sh` without building the application, so run `loom init` again after changing them.
- **Nothing checks the words.** Words that route to no Command fail on the operator's install, so run them against a built binary before you release.
- **It is not fatal.** A failing command prints how to run it again, and the install still succeeds. An operator can skip it with `--skip-post-install`.
- **Self-update never runs it.** Do work that must follow an update in `after_replace`.
- **Keep what it records in a file of your own.** Call `application_directory(ApplicationDirectory::Installation, name, &DirectoryFacts::from(&*context.host))`. It answers `DirectoryLookup::Path(directory)`, under which you write a file whose name no Loom writer uses, such as `<name>.json`, or `DirectoryLookup::Variable(name)`, when the directory cannot be found: fail and name that variable. Self-update leaves your file in place. Never write `install.json` or a plugin's file, such as `service.json`.

## Update in place

Feature `self-update`. `self_update()` adds the `self-update` Command and, unless `.notices(false)`, update notices, under [self-update](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#self-update).

- **It replaces only what `install.sh` placed.** The binary must be a release build, installed by the script, and unchanged since. For a Homebrew install or a Cargo install, which core finds from the binary's real path, the refusal names the upgrade command, such as `brew upgrade notes` or `cargo install notes`. The update notice names it too, with the exact version for a Cargo install from crates.io, such as `cargo install notes@1.5.1`.
- **Verify where the asset was built.** `self_update().attestation(".github/workflows/release.yml")`, with the feature `self-update-attestation`, refuses an asset without a GitHub artifact attestation from that workflow at the release's tag. Your release workflow adds the attestation job, under [attestation](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#attestation).
- **A root that declares arguments can install it.** The `self-update` Command is a child like any other, so a word that names it routes there, and `--` passes that word as an argument.
- **`after_replace` runs the old code.** The hook runs in the replaced process, so anything that needs the new version runs the binary at `context.path`. The completion, man page, and skills plugins each export a refresh that does this. Compose them in one hook:

```rust
use loomcli_core::{Application, Context};
use loomcli_plugins::completion::{completion, refresh_completion};
use loomcli_plugins::manpage::{manpage, refresh_manpages};
use loomcli_plugins::self_update::self_update;
use loomcli_plugins::version::version;

let notes = Application::new("notes")
    .plugins((
        version().extended(true),
        completion(),
        manpage(),
        self_update()
            .after_replace(|context| async move {
                refresh_completion(context.refresh()).await?;
                refresh_manpages(context.refresh()).await
            })
            .plugin(),
    ))
    .description("Keep notes.")
    .version(env!("CARGO_PKG_VERSION"))
    .action(|context: Context| async move { context.out.print("notes").await });
loomcli_testing::assert_assembles(&notes);
```

- **Restart a service unit after a replace.** A [service unit](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#the-service-plugin) keeps the replaced process running, so start `context.path` with `service restart` through `context.host.spawn` from `after_replace`. The unit runs the copy that installed it, so install the service from the installed binary.
- **Have the user install a user service, without `sudo`.** `service install` as root fails when the home belongs to another user, as under `sudo` on macOS, because that user could not manage a unit root owns. Leave `sudo` out of the instructions and scripts that run it. Call `.allow_root_install()` only when an installer must run as root: the user then needs root for every `service` Command.
- **Allow a system service when the application serves a computer rather than a user.** `.system()` adds `--system` to every `service` Command and `--account` to `service install`, so `sudo notes service install --system --account svc` installs one that starts at boot, runs as `svc`, and needs nobody logged in, under [A system service](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#a-system-service). Install the binary in a folder every account can open, such as `/usr/local/bin`.
- **Decide each system install with a callback.** Call `.system_with(callback)` when Loom's defaults do not fit. It receives the account, the install's options, the program, and the paths Loom chose before anything is written. Return `SystemChoices::new()` with `.output(path)`, `.working_directory(path)`, or `.program(path)` to replace a path, return it unchanged to keep them, or return a `FatalError` to refuse. `sudo` drops most environment variables, so read a value the service needs from an option in `.environment(callback)`, as `context.options.option::<Option<String>>("data")?`. The option is a global one, or one a plugin's `on_command_attach` hook adds to `service install`. Keep the output in a folder that only root can change, and keep secrets out of the environment, because every account can read a system unit's variables:

```rust
use loomcli_core::{Application, Command, Context, Env, FatalError, Opt};
use loomcli_plugins::service::{SystemChoices, service};

let notes = Application::new("notes")
    .plugins((service("com.acme.notes", ["serve"])
        .system_with(|system| {
            Box::pin(async move {
                if system.account.name == "root" && system.program.changeable.is_some() {
                    return Err(FatalError::new("notes runs as root only from a folder that root alone can change. Install it in /usr/local/bin, then run the command again.").into());
                }
                Ok(SystemChoices::new().output("/srv/notes/notes.log"))
            })
        })
        .environment(|_, context| {
            let Some(account) = context.account else {
                return Ok(Env::new());
            };
            let data = account.home.join("notes").display().to_string();
            Ok(Env::from([("NOTES_DATA".to_owned(), data)]))
        }),))
    .description("Keep notes.")
    .command(
        Command::new("serve")
            .option("data", Opt::string().env(["NOTES_DATA"]))
            .action(|context: Context| async move { context.out.print("serving").await }),
    );
loomcli_testing::assert_assembles(&notes);
```

- **Keep the system service's log apart from its output.** With [`logging()`](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#logging) installed, a system service logs in `/var/log/<app>/<account>/`, or `/Library/Logs/<app>/<account>/` on macOS. `service install --system` prepares that folder, and only the account and root can read the log. `.group(id)` on `logging()` lets one group read it too. When you choose another file with `.file(path)` or `.place(callback)`, put it in a folder that does not hold the service's output: the account cannot write there, so the install succeeds with a note and the service keeps no log, under [the system service's log](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#the-system-services-log).
- **Restart a system service as root after an update.** Only root can restart one, so an operator runs `sudo notes service restart --system` after replacing the binary. An `after_replace` hook can start `context.path` with `service restart --system` only when the update itself runs as root. When the output file is gone, `start` and `restart` fail and name the install to run again.
- **Report your own facts from the service.** `service(label, run).installed(callback)` and `.status(callback)` each return a JSON map whose members `service install` and `service status` add to their results. A name Loom's own result uses, such as `account` or `notes`, is dropped without a message, under [the service plugin](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md#the-service-plugin). Do not write a second status Command for them.
- **A failing hook fails the run after the update line.** The new binary and its record stay.

## What your repository keeps

Loom ships no release workflow, and init writes none. Your repository owns:

- when to cut, and the commit of the cut with the refreshed `Cargo.lock`;
- the build matrix and its cross-compiling toolchains, the attestation job, `SHA256SUMS`, the tag, and the GitHub Release;
- publishing to crates.io, if you do, and any PR guards;
- where operators fetch `install.sh` from.
