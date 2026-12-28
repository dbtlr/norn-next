<!-- Managed by loom init 0.23.0. sha256:2f5f06086e6674ad2c9112cece7bd2f1dbf2da4e8ea8815678ea8753a221d143 -->

# Structure

This reference covers how to lay out a Rust Loom application across files: the library and the binary, the Command modules and the inputs they declare, and where plugins, shared options, views, and failure classes go.

## The library and the binary

`loom init` writes three files, and each holds one job:

- `src/application.rs` holds `pub fn application()`, which builds the Application and returns it.
- `src/lib.rs` declares the modules and re-exports `application`.
- `src/main.rs` runs it with `<crate>::application().main()` and holds nothing else.

Keep that split:

- **Build the Application in `application()`, and run it only in `src/main.rs`.** The assembly test in `tests/application.rs`, every other test, and `loom` call `application()` through the library target. `loom docs` and `loom skills export` build a throwaway crate that depends on the library and calls `application()`, so a package with no library target, or a library that does not export `application()`, cannot use them.
- **Name the return type the declaration ends in.** The scaffold's `application()` returns `Application`, which ends in `action()`. A root with children and no action is a `GroupApplication`, and a root that ends in `action()` after `inputs::<I>()` or a result is `Application<I, R>`, such as `Application<DocumentInputs, RowsResult<Member>>`. A Command function's type follows the same rule: `Command<I, R>`, or `GroupCommand` for a group.
- **Use `main()` unless the binary owns a tokio runtime.** `main()` builds a current-thread runtime and panics with the `@loomcli/core/entry-point` diagnostic on a thread that already drives one. A binary with `#[tokio::main]` awaits `application().main_async()` instead. Both call the process's exit listeners after the run, so an `on_shutdown` handler runs at a normal end. `run(RunOptions)` calls none, which is what a test wants.
- **Set the version from the manifest.** `.version(env!("CARGO_PKG_VERSION"))` makes `--version` print the version `loom changelog write` sets in `Cargo.toml`. Without it the Application reads `0.0.0`.

## The order of a declaration

Each authoring call consumes the builder and returns the next state, and the state decides which calls exist, under [the model](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#the-model). The compiler enforces three rules: `plugins()` is called once and never after `command()` or `action()`, a global option comes before the first `command()` or `action()`, and after `action()` only `extend()` and `views()` remain. Write the rest in this order by convention, because the compiler accepts other orders:

1. `Application::new(name)`, then `.plugins((...))`, once and first.
2. The facts: `.description()`, `.version()`, `.extend([...])`, `.overrides([...])`, `.translators([...])`, `.uses([...])`.
3. The global options, `.globals::<G>()` or `.global_option(name, opt)`, before the first `command()` or `action()`.
4. The root's own inputs, `.inputs::<I>()`, then each `.command(child)`.
5. For a root that runs, `.result()` or `.rows()`, then `.action(handler)`. After `action()` only `extend()` and `views()` remain.

```rust
use loomcli_core::{Application, Command, Context, GroupApplication, Inputs, Outcome};
use loomcli_plugins::help::help;
use loomcli_plugins::version::version;

/// The options every Command reads.
#[derive(Inputs)]
struct Globals {
    /// The notebook to use.
    #[option(env = "NOTES_BOOK")]
    book: Option<String>,
}

/// What `notes add` reads.
#[derive(Inputs)]
struct AddInputs {
    /// The text of the note.
    #[argument]
    text: String,
}

async fn add(context: Context<AddInputs>) -> Outcome {
    let Globals { book } = context.globals::<Globals>()?;
    let book = book.unwrap_or_else(|| "default".to_owned());
    context.out.success(&format!("Added a note to {book}.")).await
}

/// In an application, this function sits in `src/commands/add.rs`.
fn add_command() -> Command<AddInputs> {
    Command::new("add")
        .description("Add a note.")
        .inputs::<AddInputs>()
        .action(add)
}

/// In an application, this function is `application()` in `src/application.rs`.
fn application() -> GroupApplication {
    Application::new("notes")
        .plugins((help(), version()))
        .description("Keep short notes.")
        .version(env!("CARGO_PKG_VERSION"))
        .globals::<Globals>()
        .command(add_command())
}

loomcli_testing::assert_assembles(&application());
```

## Commands and files

Start from the scaffold: one application module with an inline root action. Split files when a second Command arrives or when an action grows.

- **One module per Command, by convention.** Put each Command in `src/commands/<name>.rs` as a function that returns it, and re-export the functions from `src/commands/mod.rs`. A Command module imports `loomcli_core`, its action, the extension descriptors it supplies values to, and shared declarations. It never calls `application()`.
- **A group calls its children.** A group's function attaches each child with `command()`. Mirror a deep path in folders, such as `src/commands/cache/clear.rs` for `cache clear`. A small subtree whose Commands exist only under one parent can stay in one module, such as a `stats.rs` that holds `stats` and its children `depth` and `max`. Nothing in Loom reads the file layout: the graph is the `command()` calls, and their order is the order every listing shows.
- **A function per placement.** `command()` consumes the Command, so a Command that belongs under two parents comes from a function called once for each.
- **A second name is an alias.** Keep a former or commonly guessed name working with `.alias(name)` on a Command or `aliases = [...]` on an option, which no listing shows. Declare a short form operators should learn, such as `ls` for `list`, with `.visible_alias(name)` or `visible_aliases = [...]`, which help, the man page, completion, and the manifest show beside the canonical name. Either kind routes to the one member.
- **Name the action.** Write a Command's action as a named `async fn` that takes `Context<I, R>`, in its own module once it grows, such as `src/actions/get_value.rs`, which holds `GetInputs` beside `get_value`. A test calls a named action with `action_context`. A closure has no name a test can reach. A closure that captures state clones it into the future it returns, because a handler is `Send + 'static`.
- **A root with arguments and children.** A Command with an action, the root included, may declare arguments and attach children in either order, so a root that takes arguments can still install plugin Commands such as `help().command(true)`, `completion()`, or `mcp()`. A plain word that is exactly a child's name or alias routes into that child. Any other word fills the first argument, and once a word fills an argument no later word routes. An operator passes a child's name as an argument after `--`. A group, a Command with children and no action, declares no arguments.
- **Share steps as functions.** A step that several actions repeat, such as reading and parsing a document, is a plain function in its own module, such as a `read_json`. Give it only the parts of the context it reads, such as `&Content` and `&Log`, so a test passes only those.

## A Command's inputs

Declare inputs with `#[derive(Inputs)]`. The field type decides the kind and the presence, as the [field types table](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#inputs-through-the-derive) shows, and the rustdoc of `loomcli_core::Inputs` holds the whole attribute grammar. The derive rejects at compile time what one field can show, and `inputs::<I>()` panics at your line with a Developer Diagnostic for a rule that reads several declarations, such as a spelling used twice. Choose among the settings by what the operator types:

- **Check a value with a validator.** Write `validate = v` on the field, and type the field as the validator's output, which the derive checks. Start from the catalog in `loomcli-validators`, such as `integer().min(1)`, `path()`, `bytes()`, `host()`, or `date()`, and add a rule with `pipe()` rather than writing its parse again, under [validators](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#validators). A file name the operator types is `validate = path()`, which reads a `PathBuf` resolved against the run's working directory and keeps the bytes of a Unix name that is not UTF-8.
- **An option given more than once.** A second occurrence of a scalar option fails as a repeat. Type the field `Vec<T>` to collect every occurrence, or mark it `last_wins` to keep the last, so a wrapper script or a shell alias puts a default first and the operator's later value replaces it.
- **Several words to one option.** Type the field `[T; N]` and mark it `arity`: `[i64; 2]` with `validate = integer()` reads `--point 3 4` as `[3, 4]`, under [option value arity](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#option-value-arity). No question answers an arity option.
- **Options that depend on each other.** `#[inputs(exclusive("json", "plain"))]`, `one_required(...)`, and `required_together(...)` on the struct constrain a group, and `requires("password", "user")` refuses `--password` without `--user` while it accepts `--user` alone. Each names the declared option name, such as `dry-run` for the field `dry_run`. A default never counts as supplied.
- **Words after `--`.** The first bare `--` ends option parsing, and the words after it fill the Command's arguments, so `rm -- -draft.txt` takes a file name that starts with a hyphen. A Command that forwards words to another program declares a `#[passthrough]` field, a `Vec<String>`, or `.passthrough(Passthrough::new().native())` when the words may be file names outside UTF-8, which the action reads as `context.passthrough`.
- **A list before a fixed argument.** Required arguments may follow a variadic one, as in `copy <src...> <dest>`. They fill from the end of the line, and the variadic takes the words between.
- **A file or piped text.** Type the field `Content` for one source, or `Vec<Content>`, and mark it `stdin` to accept `-` and piped text. Core checks each source before the action, and the action reads it with `text()` or `bytes()`, under [content and stdin](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#content-and-stdin).
- **What Tab offers for a value.** Write `extensions = [COMPLETION_INPUT.value(CompletionInputHint::extensions(["json"]))]` on an option field, or `COMPLETION_ARGUMENT` on an argument, with `Files`, `Directories`, `Nothing`, `Commands` for an argument, or `Values(name)`. For values your code knows, such as task ids, register a named completer with `completion().completer(name, handler)`. A closed-set validator, such as `one_of`, already completes its set, under [completion value hints](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#completion-value-hints). The descriptors need the feature `completion-extension`.
- **An input a question asks for.** Mark an `Option` or `Vec` field `non_interactive`, so a run that cannot ask fails before the action, and link the question to it, under [Middleware and actions](middleware-and-actions.md).

## Plugins

Install every plugin in `.plugins((...))`, the first call after `Application::new`, as a tuple of up to 32 values of mixed types. Turn on each plugin's feature of `loomcli-plugins`, which has no default features. The list order is the installation order, and it decides several things at once:

- The middleware chain runs in list order, so the plugin listed first wins a tie. List `help()` before `version()`, so `--help --version` prints help.
- A plugin's view overrides resolve after the Application's own and before later plugins'.
- Plugin Commands attach to the root ahead of the application's own Commands, and listings show them first.

A factory with settings returns a settings builder that the list converts, such as `help().command(true)` or `format().short('o')`. Some builders, such as `skills(...)`, `dotenv()`, and `self_update()`, convert with `.plugin()`, as [installing plugins](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#installing-plugins) lists.

An application that needs its own middleware or hook writes a plugin of its own: a module such as `src/plugins/<name>.rs` with a factory function that returns `Plugin<O>`, as [writing a plugin](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/writing-a-plugin.md) shows. Name its identity under the application's name, such as `notes/timing`. [Middleware and actions](middleware-and-actions.md) says when a plugin of your own is the right choice.

A Command supplies facts to a plugin through the plugin's extension descriptor and `.extend([...])`, such as `HELP_COMMAND.value(...)` for help's details and examples or `MCP_COMMAND.value(...)` to serve the Command as an MCP tool. The descriptors sit in each plugin's `extension` module behind a feature of its own, such as `help-extension`, so a crate that only supplies values turns on that feature alone.

## Options shared across Commands

- **A value every action reads** is a global option: `.globals::<G>()` on the Application before its first `command()`, read with `context.globals::<G>()` in any action. A global option has no presence rule, so its fields are `bool`, counts, `Option<T>`, `Vec<T>`, or a scalar that declares a `default`, and it cannot be a content option.
- **A content input several Commands declare** is one builder function that each inputs struct names with `builder = ...`, a fact only a content option takes. For example, a `document_input()` returns the `ContentOpt` for `--file`, and each document Command's struct declares `#[option(builder = document_input())] file: Content`. A Command that reads no document declares no `--file`.
- **Several inputs that Commands share together,** or a group over them, are one option set: a struct with `#[inputs(option_set)]` and its group attributes, which each inputs struct includes with an `#[inputs(flatten)]` field, as [Sharing options](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#sharing-local-options) shows. A set never inherits, so a parent that includes it gives its children nothing: include it in every Command that reads the options. An option set is also how Commands share one option of any other kind, such as a string or a validated option, because the derive refuses `builder` on those.
- **A typed value derived from global options,** such as a database pool or a session, is a provider, built by a factory function so every call names one provider, under [providers](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#providers). Commands that share providers each list them in `.uses([...])`, because a child inherits nothing from its parent.

The [configuration plugin](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#configuration) fills options from a file: `configuration::<T>(...)` returns the plugin, which `application()` installs, and a provider of the parsed file. Link an option to a key with `CONFIG_INPUT.value(ConfigInputFacts::path("key"))`. Under a supervisor, where nobody reads `-v`, pass `.strict(...)` so a broken setting fails the run with code 2 instead of being dropped.

## Views and failures

- **Views.** By convention, keep the views several Commands share in `src/views.rs`; nothing in Loom reads the file. A result's views belong in its Command's `result()` or `rows()` record. A replacement for a declared view or a failure class's view goes in `.overrides([override_view(key, view)])`, such as a `fatal_error()` view that replaces `FatalError`'s. The override reaches a declared view wherever it renders, through `out.render` or as a view a result names, which the result takes through `ResultViews::declared(name, view)` or `RowViews::view`. A bare view, `json` included, has no key to override.
- **Failure classes.** Declare an application's own failure class, a struct with `#[derive(Failure)]`, in the module of the code that returns it, such as a `PathNotFoundError` in the `resolve_path.rs` that resolves paths. Keep a translator beside the class it produces, such as `InvalidJsonError` and `invalid_json()` in one `translators.rs`, and list it in `.translators([...])`. [Results and failures](results-and-failures.md) covers the class.
- **Lists that several Commands repeat,** such as the manifest failure lists in a `failures.rs`, are functions that return them, because a Command's manifest failure list inherits nothing from its parent.

## The toolchain configuration file

A package that keeps the conventions needs no `loom.config.json`. Add one beside `Cargo.toml` only to move a path `loom` owns, such as `paths.changes`, `paths.changelog`, `paths.out`, or `paths.installer`, under [the configuration file](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/build.md#the-configuration-file). `loom init` writes one itself only to hold a confirmed `paths.skillRoot`.

- `paths.source`, `paths.application`, and `paths.entry` do not apply to a Rust package: `Cargo.toml` and Rust's module rules say where cargo finds the targets. Keep the library target exporting `application()` wherever it sits.
- Every path resolves against the package directory, wherever the file sits, except that `paths.skillRoot` also takes `"<repository>"`, the root `loom init` finds on each run.
- `Cargo.toml`, `Cargo.lock`, and `clippy.toml` stay where cargo and clippy look for them. The agent skills go under [the skill root](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/toolchain/init.md#the-skill-root), which `paths.skillRoot` names.
