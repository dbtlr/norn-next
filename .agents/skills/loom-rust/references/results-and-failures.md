<!-- Managed by loom init 0.23.0. sha256:62cb10451d0dfb5d24140a2c7e52a34b6aac50dd99ff5e33b5f08ea6dd6b10d9 -->

# Results and failures

This reference covers what a Command hands its consumer: a declared result when it succeeds, and a failure class when it does not.

## Declare a result when the output is data

Declare `.result(ResultViews::new()...)` for one value or `.rows(RowViews::new()...)` for a sequence of rows when a script or an agent reads what the Command produces, such as a list, a record, or a computed value. The value or row type is `Serialize`. Write through the lanes (`out.info`, `out.success`, `out.warn`) when the Command reports on its work. A Command that only changes something, such as a deploy, declares no result and ends with `out.success`.

A result is one declaration that every projection reads, so declaring it is what makes the Command usable by machines:

- The [formatter](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#formatter) adds `--format` to every Command that declares a result, and the `json` and `jsonl` views to a result that lacks them. Under `rows()` its `jsonl` is a row view that writes each row as it arrives. It adds `--fields` only where it appended one of those views, and `--fields` selects top-level keys of that output. A field the output lacks is a warning on stderr with exit code 0, because the action has already run, under [formatter options](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#formatter-options).
- A Command whose readers differ by destination names a piped view beside its default. `.piped_view("json")` renders the default view at a terminal and `json` when stdout is not a terminal, which includes a pipe, a file, a captured `invoke` call, and an MCP tool call. A view that `--format` or an `invoke` call selects still wins in every destination. A failed run keeps the declared default's failure form, so a run that prints JSON in a pipe only through its piped view writes the failure's text on stderr.
- The [manifest](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/agents.md#the-manifest) publishes the view names, the piped view, and the media type of each view.
- An [MCP tool](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/agents.md#mcp) call renders what the Command prints off a terminal, its piped view, or the view `McpCommandFacts::new().view(..)` names. It answers that output as structured content only when the view declares `application/json`; otherwise the agent receives plain text. To give agents JSON, name `.view("json")` on the facts or a JSON piped view, and shape it with `json_mapped(map)`. Without the formatter installed, list `json::<D>()` from `loomcli_plugins::format::views` yourself, with the feature `format-views`.
- `invoke` captures the rendered result as the outcome's `output`.

Keep these invariants:

- Emit the result once, through `context.out.results(...)`, before the action returns. A return without the call, or a second call, fails the run with `ResultError`, exit 1. The type follows the declaration: `Context<I, ValueResult<V>>` takes a `V`, and `Context<I, RowsResult<Row>>` takes rows.
- On a Command that declares a result, stdout carries the result and nothing else. The action's `out.print` and `out.render` write to stderr.
- Under `rows()`, pass a `Vec`, any iterator, an iterator of `Result` rows through `RowSource::try_iter`, or a `Stream` through `RowSource::stream`, where an `Err` stops the sequence. A row view writes each row as it arrives; a whole view, `json` included, waits for every row. So `--format jsonl` leaves the earlier rows on stdout when a run fails partway. A Command whose JSON Lines must be all or nothing declares its own whole view, `.view("jsonl", jsonl::<[Row]>())` from `format::views`, which also opts that view out of `--fields`.
- Write through `context.out`, never `println!`, `print!`, or `std::io::stdout()`. The managed `clippy.toml` refuses `std::io::stdout()` and `std::io::stderr()` alone, so `cargo clippy` passes a `println!`: search for the macros yourself. Under `invoke` and an MCP tool call the run's streams are capture sinks, so a direct write misses the capture, and in the MCP server over stdio it corrupts the protocol stream.

## Fail by returning a failure class

Reporting an error does not fail the run: `out.error` writes its message and the run goes on. To fail, return an `Err`. Core reads the exit code from the failure's class. An action that returns `Ok(())` still fails when it emitted no declared result, when a write to a destination fails, or when a provided value's close returns an `Err`, and a cancelled run resolves its cancellation code, such as 130 for Ctrl-C.

Choose the base by who must act:

- **`FatalError`**: the application could not do what was asked. It exits 1 unless the class declares another code, and core's default text is the message, then each hint, with no application name. `context.out.fatal(message)` makes a plain one: `return Err(context.out.fatal("..."))`.
- **A class over `UsageError`**: the invocation is wrong in a way no validator could see. Its `#[failure(base)]` field holds a `UsageError::new(message)`. It exits 2, and core opens each line with the application name.
- **A validator**: a rule over one input's value belongs in `validate`, not in the action. Its issues report as an `InputError`, exit 2, before the action runs, beside every other problem. For an input a question could not fill, return `missing_input_error(&context, &link)`, which builds core's own failure.

Declare one class for each failure a reader must tell apart, with `#[derive(Debug, Failure)]` on a struct that holds its parent in a `#[failure(base)]` field:

- `code = "..."` is the failure code a machine reader branches on. It is kebab-case, and a code outside the grammar is a compile error. The failure form, `invoke`'s outcome, the failure encoder, and an MCP tool error all carry it.
- `exit_code = ...` is its declared exit code, from 1 through 125. Use the `EX_*` constants `loomcli_core` exports, such as `EX_DATAERR`. A subclass inherits both from the nearest ancestor that declares one.
- A constructor, such as `new(id: u32) -> Self`, builds the message, so every site that returns the failure says it the same way. Facts a view or a script reads are fields on the struct, not text to parse.
- List the classes each Command can return in its manifest facts, `MANIFEST_COMMAND.value(ManifestCommandFacts::new().failures([DeclaredFailure::of::<InvalidJsonError>("The document is not valid JSON.")]))`, with a one-line meaning each, so an agent reads what each code means before it runs the Command.

A `FatalError`'s message is marked text that core does not escape. Pass each raw value you interpolate, such as a path the operator supplied, through `escape(&escape_control_characters(value))`, both from `loomcli_core`, so no control character reaches the terminal and its markup displays as written. Escape each value where you build the failure, never the whole message in a view: a first-party plugin's message wraps a path in a `nowrap` frame, and a view that escapes the message prints that frame's delimiters as text.

```rust
use loomcli_core::{
    Application, Command, Context, EX_DATAERR, Error, Failure, FatalError, GroupApplication,
    Inputs, Outcome, RowViews, RowsResult, RunOptions, Translation, translate,
};
use loomcli_plugins::format::format;
use loomcli_plugins::table::{Column, TableConfig, table};
use loomcli_testing::{MockFields, mock_process};
use serde::Serialize;

/// A document that is not valid JSON.
#[derive(Debug, Failure)]
#[failure(code = "invalid-json", exit_code = EX_DATAERR)]
pub struct InvalidJsonError {
    #[failure(base)]
    base: FatalError,
}

impl InvalidJsonError {
    /// The failure, keeping the parse error as its cause.
    pub fn new(cause: Error) -> Self {
        Self {
            base: FatalError::with_cause("The document is not valid JSON. Correct its syntax.", cause),
        }
    }
}

/// serde_json returns a parse error for a malformed document, wherever an action reads one.
pub fn invalid_json() -> Translation {
    translate(|_: &serde_json::Error, cause| Some(InvalidJsonError::new(cause)))
}

/// One top-level key.
#[derive(Serialize)]
struct Entry {
    key: String,
    kind: &'static str,
}

/// What `doc keys` reads.
#[derive(Inputs)]
struct KeysInputs {
    /// The JSON text.
    #[argument]
    document: String,
}

fn kind_of(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Object(_) => "object",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Null => "null",
    }
}

async fn list_keys(context: Context<KeysInputs, RowsResult<Entry>>) -> Outcome {
    // A malformed document returns the parse error here, and the translator answers it.
    let document: serde_json::Value = serde_json::from_str(&context.inputs.document)?;
    context.out.info("Read the document.").await?;
    let entries: Vec<Entry> = document
        .as_object()
        .map(|members| {
            members
                .iter()
                .map(|(key, value)| Entry { key: key.clone(), kind: kind_of(value) })
                .collect()
        })
        .unwrap_or_default();
    context.out.results(entries).await
}

fn keys() -> Command<KeysInputs, RowsResult<Entry>> {
    Command::new("keys")
        .description("List the top-level keys of a JSON document.")
        .inputs::<KeysInputs>()
        .rows(RowViews::new().view(
            "table",
            table(TableConfig::new().columns(vec![Column::new("key"), Column::new("kind")])),
        ))
        .action(list_keys)
}

// format() adds --format json and jsonl, and writes a failed run as JSON under either.
fn doc() -> GroupApplication {
    Application::new("doc")
        .plugins((format(),))
        .description("Read JSON documents.")
        .translators([invalid_json()])
        .command(keys())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let process = mock_process(MockFields::new().argv(["keys", "{", "--format", "json"]));
    let code = doc().run(RunOptions::new().process(process.clone())).await;
    assert_eq!(code.get(), 65);
    assert_eq!(
        process.stderr_text(),
        "{\"error\":{\"code\":\"invalid-json\",\"exitCode\":65,\"message\":\"The document is not valid JSON. Correct its syntax.\",\"hints\":[]}}\n"
    );
}
```

## Translate a foreign error, and let a defect stay a defect

A translator turns an error a library or the standard library returns into one of your failure classes, so the action uses `?` freely and no action repeats the match. Register it in the Application's `.translators([...])`; a plugin that wraps a client ships its own.

- `translate(|error: &E, cause| ...)` matches a foreign error of exactly the type `E`. It borrows the error and receives `cause`, a handle on it: pass `cause` to the failure's `with_cause` constructor to keep the original, or write `_` to drop it. It returns `Some(failure)`, or `None` to pass the error on.
- `std::io::Error` covers every system error, so key the translation on it and read `error.kind()`, such as `ErrorKind::NotFound`, returning `None` for the kinds the operator cannot act on.
- The Application's list is consulted before every plugin's, and the first failure wins.
- A translator sees the error alone. When the sentence must name something only the call site knows, such as which of several files failed, match at the call site and return your class there.
- A foreign error that an action, a middleware, or a row source returns reaches the translators. A failure class never does. An error type that `?` cannot convert, such as `anyhow::Error`, converts through `Error::from_foreign(error.into())`.

Every foreign error no translator answers is a [defect](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/glossary.md#failures): the `foreign-throw` `InternalError`, which exits 1. A development build, such as `cargo run` or a run on a default `mock_process`, shows the author its Developer Diagnostic with the error chain and, when `RUST_BACKTRACE` is set, the backtrace. A distributed build shows the operator `<application>: Something went wrong.` with no reason. Do not wrap every error in a `FatalError` that quotes its `to_string()`: the defect then reads as something the operator can fix, prints a library's text, and loses its diagnostic. Translate only what the operator can act on.

A panic is not a failure. Core does not catch it, so it prints Rust's panic report and exits 101 in every build. Reserve `unwrap`, `expect`, and indexing that can panic for invariants the code proves, and return a failure for anything an operator can cause.

## Restyle a failure with a failure view

`override_view(failure::<F>(), FailureView::new(|failure, context| ...))` in the Application's `.overrides([...])` replaces how a class renders, and the view receives the failure typed as `F`. These are the points an author gets wrong:

- An override for a base class covers every subclass at once, and the Application's overrides win over every plugin's. So `failure::<UsageError>()` restyles every exit-2 failure core returns, and it also replaces the suggestions plugin's views for an unknown command and an unknown option, which then lose their `Did you mean` sentence.
- An option that the routed Command does not take is a `MisplacedOptionError`, not an `UnknownOptionError`, when core can name a Command that takes it, under [the rule](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/core/commands.md#an-option-the-routed-command-does-not-take). Its sentence names those Commands, so add no hint that does. A view or an `on_failure` hook that must cover every option a Command rejects handles both classes. `command()` tells the two forms of the sentence apart: it holds the routed Command's path when that Command does not take an option declared above it, and `None` otherwise.
- The view owns its trailing line break, and it prints `context.hints` itself. An override that ignores them drops the lines plugins add, such as a pointer to `--help`.
- Read `context.invoked_by` before pointing at a command line: under `invoke` and an MCP tool call there is none.
- Print `context.message`, the failure's sentence in the run's language. In a view for any class but `FatalError` and its subclasses, pass it through `escape`, because only a `FatalError`'s message is marked text.
- A view cannot change the exit code, which is a fact of the class.
- A defect never reaches an override in a development build. In a distributed build, `failure::<InternalError>()` replaces the generic message for a defect, and `failure::<DeclarationError>()` the message for a declaration fault that reaches a run.
- When the view a failed run reads declares a media type that a failure encoder answers, such as the formatter's `application/json`, the encoder writes the failure form on stderr and no view renders. A failed run reads the view a middleware selected, as `--format json` does, else the declared default, never the piped view.

## Print Loom's text in a view that replaces its own

When you replace a view of a plugin or a prompt, some of its data is a sentence of Loom's: the `notes` of `ServiceInstall`, `ServiceStatus`, `SkillStatus`, and `AgentHookStatus`, and the `answer` of a confirm question's `AnsweredLine`. The data is English, so its JSON is the same in every locale. Pass each string through `localized_text(data, text, context)`, which answers the run's language. A view that prints the string directly stays in English, with no warning.

```rust
use loomcli_core::{
    View, ViewContext, ViewOverride, escape_control_characters, localized_text, override_view,
};
use loomcli_plugins::service::views::{ServiceStatusResult, service_status};

pub fn brief_status() -> ViewOverride {
    override_view(
        service_status(),
        View::new(|result: &ServiceStatusResult, context: &ViewContext| {
            let status = &result.status;
            let shown = |text: &str| context.style.escape(&escape_control_characters(text));
            let mut lines = format!("{}: {}\n", shown(&status.label), shown(&status.state));
            for note in &status.notes {
                lines += &format!("{}\n", shown(&localized_text(status, note, context)));
            }
            lines
        }),
    )
}
```

- A clone keeps its translations, and so does a list you filter or reorder in it, because each string finds its phrase by its text. So to pass changed data on to Loom's own view, change a clone of what your view received. A view a hook attaches reads JSON, which holds none.
- An `AnsweredLine` you build with `AnsweredLine::new` holds no translation, so `answered_line()` prints its `yes` or `no` as written. To draw such a line in the run's language, set its `answer` to `Some(context.localize(&phrase))` in a view of your own, with a phrase of your own message module.
- The `issue` of a question's frame, `QuestionLine::Issue`, and the hint of `QuestionLine::Refine` are already in the run's language, so print them as they are.
- Test it with a whole run: install `localization()` with a phrasebook and set the mock's `LANG`.
- A plugin of your own keeps a `TextPhrases` in its data and implements `PhrasedData`, under [Localization](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#14-localization).

## Write the message in the failure voice

Every operator message says what went wrong and what to do instead. [Failure message voice](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/docs/core/failures.md#failure-message-voice) states the rules Loom's own messages follow; Loom cannot check yours, so apply them yourself:

- Name the specific thing in the first part, such as the path, the file, or the key, and give an action or the accepted form in the second: `Path not found: "user.nme". Run doc keys to list the keys at the root.`
- Repeat an input's value only when you know it is not a secret, and escape what you repeat.
- Quote no text you did not write, such as a cause's message, a library's error, or a backtrace. It can leak a path or a value, it changes between versions, and it gives the operator no step to take.
- Give a defect no operator message of your own. The operator cannot fix it, so let core report it.
