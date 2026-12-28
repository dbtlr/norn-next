---
name: loom-rust
description: Use when writing, changing, testing, building, or shipping a Rust command-line application built with Loom (the loomcli-core crate). Teaches how a Rust Loom application fits together, which the crates and their rustdoc do not show, and links the reference for each rule.
metadata:
  version: "0.23.0"
---

<!-- Managed by loom init 0.23.0. sha256:b79da84d849cfc5727a6bb4dbf8aa7601ffe4fc853b1507510bbdcb1fe0c4a9d -->

# Author a Loom application in Rust

Loom is a toolkit for typed command-line applications. One immutable command graph serves the terminal, `--format`, MCP tool calls, and code that invokes a Command by name, so a Command declared once reaches people and agents alike. The author writes the Application, its Commands, and their actions. The crates do the parsing, routing, validation, rendering, and projections, and the `loom` toolchain scaffolds, versions, builds, and ships the package.

Read the rustdoc of every item you use. It states the item's contract and links its reference page. The [Rust guides](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md) show each part of the crates with compiled examples. This skill covers what neither shows: how the parts fit and which one to choose.

## Rules to apply first

- **Declare in the library, run in the binary.** `src/application.rs` holds a public `application()` that returns the Application, `src/lib.rs` exports it, and `src/main.rs` calls `application().main()` and holds nothing else. Never run the Application from the library: tests and `loom` call `application()` through the library target.
- **One Command, one module, by convention.** Put each Command in `src/commands/<name>.rs` as a function that returns it, and attach it with `command()`. Nothing in Loom reads the file layout. A Command module never calls `application()`, because `application()` calls it.
- **Choose the mechanism by its reach.** The work of one Command is its action. A step several actions repeat is a plain function. A typed value an action reads is a provider. Code around every invocation is a middleware, which belongs to a plugin.
- **Derive the inputs.** Declare a Command's arguments and options as a struct with `#[derive(Inputs)]`, apply it with `inputs::<I>()`, and read `context.inputs`, so the compiler checks every read. The reads by name, such as `context.option::<T>(name)`, are for plugins that read inputs they did not declare.
- **Data is a result.** A Command whose output a script, `--format`, or an agent reads declares `result()` or `rows()` and emits it once through `context.out.results(...)`. Messages go to stderr through `info`, `warn`, and the other lanes.
- **Fail by returning an `Err`.** A failure is a struct with `#[derive(Failure)]`, or the `FatalError` that `context.out.fatal(message)` makes, and its class sets the exit code. Never call `std::process::exit`, and never panic on something an operator can cause, because core does not catch a panic.
- **Read the machine through the host.** Read the environment, the working directory, the home folder, and the platform from `context.host`, and start child programs with `context.host.spawn`, so a test can state them. The `clippy.toml` that `loom init` manages makes `cargo clippy` refuse the `std` calls that go around the host. It does not refuse `std::fs`, so take a path the operator supplies through an input validated by `path()`, or through a content input, which resolve it against the run's working directory.
- **Test in the test's process.** Keep the assembly test `loom init` writes, `tests/application.rs`. Run the whole application on a `mock_process` handle from `loomcli-testing`, and unit-test an action written as a named `async fn` with `action_context`.
- **Turn on each plugin's feature.** `loomcli-plugins` has no default features, so list the feature of every plugin the application installs, such as `features = ["help", "format"]`.
- **Paths have conventions.** This skill names each path by its convention, such as `src/application.rs`, `.changes/`, `CHANGELOG.md`, and `dist/`. Cargo decides where the crate's targets are, and a `loom.config.json` beside `Cargo.toml` moves the paths `loom` owns, so read its `paths` before you use one.

## References

Read the reference for the work at hand.

- [Structure](references/structure.md): read it when you lay out files, add a Command or declare its inputs, install a plugin, or share an option, a view, or a failure class.
- [Middleware and actions](references/middleware-and-actions.md): read it when you decide where work goes, write an action's messages, progress lines, or questions, or write a middleware.
- [Results and failures](references/results-and-failures.md): read it when you declare what a Command produces, return or translate a failure, or write a failure message.
- [Testing](references/testing.md): read it when you write or change a test.
- [Toolchain](references/toolchain.md): read it when you run `loom init`, `loom build`, `loom changelog`, `loom docs`, or `loom skills export`, or change `loom.config.json`.
- [Shipping](references/shipping.md): read it when you build a release, publish it, ship through Homebrew, or set up installation, self-update, or a service.

The `loom-changelog` skill beside this one teaches the change fragments and version cuts.

For a rule this skill does not cover, start at the Rust guides: [declaring an application](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md), [the first-party plugins](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md), [writing a plugin](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/writing-a-plugin.md), [agents](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/agents.md), and [shipping](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/shipping.md). The reference maps, [core](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/core/README.md), [plugins](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/plugins/README.md), [libraries](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/libs/README.md), and [the toolchain](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/README.md), state the behavior both languages share. Their examples are TypeScript: [coming from TypeScript](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/from-typescript.md) maps each name to its Rust form, and [the deviations](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/deviations.md) list where Rust behaves differently. The [glossary](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/glossary.md) defines each term this skill uses.
