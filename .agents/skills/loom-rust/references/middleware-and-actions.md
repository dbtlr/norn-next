<!-- Managed by loom init 0.23.0. sha256:946de77369bfc79277ae5aac3efc294fe0c2eb159b1ee0cb483700109ccf6404 -->

# Middleware and actions

This reference covers when work belongs in a Command's action and when it belongs in a plugin's middleware, how the middleware chain runs around an action, and what each one may read and write.

## Choose the mechanism

An action does one Command's work. A middleware wraps every invocation that activates it, whichever Command was routed. Most work an application adds is an action. Choose by the job:

- The work of one Command: that Command's action.
- A step several actions repeat, such as reading a document: a plain function each action calls.
- A value the operator supplies that every action reads: a global option, `.globals::<G>()`.
- A typed value an action reads, such as a pool, a session, or data derived from global options: a [provider](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#providers) the Command opts in to with `.uses([...])`.
- Code around every invocation, such as an audit line or a state restore: a middleware with `Activation::Always`.
- Code around an invocation when the operator asks for it, such as `--timing`: a middleware activated by its own option, `Activation::options(["timing"])`.
- Ending an invocation in place of the action, as `--help` and `--version` do: a middleware activated by its own option that takes over by returning without running `next`. Mark that option `control`, as any option that controls the run rather than feeding the Command's work, so the MCP tool listing leaves it out.
- A different default view in a pipe than at a terminal, such as records for a person and JSON for a script: a piped view on the result, `.piped_view("json")`, not a middleware. A middleware that selects the view also selects the failure form of a failed run.
- Choosing the view a result renders through for the whole run, as `--format` does: a middleware that calls `context.select_view(name)`.
- Adding an option or a fact to every Command at graph build: an `on_command_attach` hook. It runs once per Command per build, so it reads only the declaration it receives, never the host or the run. Work that depends on the run goes in a middleware.
- Adding hints to a failure, observing log events, or adding environment variables: `on_failure`, `on_log`, or `on_environment`, under [hooks](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/writing-a-plugin.md#hooks). An added variable is text, so an `on_environment` hook that builds one from a path reads the path with `context.env_os(name)` and fails when its `to_str()` is `None`.
- Keeping a record of runs, as JSON Lines files, a console stream, or OpenTelemetry: install [`logging()`](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#logging) with its destinations, not an `on_log` hook of your own. Operators then get `<APP>_LOG_LEVEL` and `<APP>_LOG_FILE`, and a failure names the run's log file. With no path set, a user's runs log under the home the run is given, or on Linux under an absolute `XDG_STATE_HOME`, and a system service logs in [a folder of its account's own](shipping.md#update-in-place). A file or folder that a run as root creates belongs to the owner of the folder around it, so a run under `sudo` leaves a user's log usable. When another account must own or read the file, set `.user(id)` or `.group(id)`, numeric IDs for what root creates, or `.mode(bits)`. When the file or its protection must differ between a user's runs and the system service, decide them in [`.place(callback)`](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#choose-a-file-for-each-place).
- Running one of the application's Commands when a coding agent reaches an event of its own, such as the start of a session: install [`agent_hooks([...])`](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#agent-hooks), with the feature `agent-hooks`, not a lifecycle hook, which runs inside a run of your application. The operator runs `hooks install` to add the entries to Claude Code's and Codex's own files. Print what a `SessionStart` hook should tell the agent to stdout, with `out.print` on a Command that declares no result, because both agents add it to the session's context.

An Application has no middleware of its own. Middleware belongs to a plugin, so an application that needs one writes a plugin and installs it with `.plugins((...))`, under the same contract as a first-party plugin. [Structure](structure.md) says where that plugin's module goes.

## What an action reads and writes

An action is a function of `Context<I, R>` that returns `Outcome`, `Result<(), Error>`. It receives the validated invocation, so declare a validator on the input instead of checking the value again in the action.

- **It reads** `context.inputs`, the typed arguments and local options, and `context.globals::<G>()` for global options, `context.provided(&provider)`, `host`, `signal`, `stdin`, `supplied`, `interactive`, `graph`, `command`, `style`, and `passthrough` on a Command that declares the mode. It reads the machine only through `host`: `host.env`, `host.cwd`, `host.home`, `host.platform`, `host.release`, and `host.spawn(...)`, which a test states. `cargo clippy` refuses the `std` calls that go around it, under the `clippy.toml` that `loom init` manages. Read a path from a variable with `host.env_os`, because `host.env` replaces bytes outside UTF-8 and can then name another file. `host.program` replaces them too, so before you write the command that starts the application into a file, check each word of `host.program_os()` with `to_str()` and fail when one is `None`, under [native paths](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#native-paths).
- **It waits through the host.** Pause between two polls or retries with `context.host.wait(duration, Some(&context.signal)).await?`, not a Tokio sleep, so a cancelled run ends the wait and a test on `mock_process` spends no time in it. A time limit on other work is a deadline, not a wait, so keep it on a real timer.
- **Its result is data for a consumer.** Declare `result()` or `rows()` on a Command whose output a script, `--format`, or an MCP tool call reads, and emit it once through `context.out.results(...)` before the action returns. On such a Command stdout carries the result alone, and `out.print` and `out.render` move to stderr. [Results and failures](results-and-failures.md) says when to declare one.
- **Its messages are about the work.** Progress, notes, and summaries go to `out.info`, `out.success`, and `out.warn` on stderr. Detail goes to `context.log.debug` and `log.trace`. The verbose plugin's `-v` and `-vv` show the log, and its `-q` hides `info` and `success`. Write a log message as a constant template and pass each value as a field, `context.log.debug("Read {file}.", LogFields::new().field("file", &name))`. The line fills and escapes the field, and the record keeps the template searchable. `log.with(fields)` binds fields that every event of one piece of work repeats, and `.log_redact(&["credentials.token"])` on the Application hides a field everywhere, under [logging](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/application.md#logging).
- **Its text is marked text.** A message may carry style from `context.style`, and core resolves it for the destination. Pass every text that came from outside the program, such as a file name or a child's output, through `context.style.escape(text)`, so a stray markup character prints as written. `Message::new(text).view(&step())` gives a message another look at its level, as a stage of the work, under [other output operations](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#other-output-operations). Core appends the line break a message lacks, so a text that ends with one prints no blank line after it.
- **Progress lines and questions adapt to the screen.** `loomcli_prompts::progress(&context, ProgressSettings::new(label))` opens a line that redraws in place on a terminal that redraws, and prints plain start and end lines elsewhere. A question from `loomcli-prompts` asks at a terminal, asks line by line under `ACCESSIBLE` or `--plain`, and off a terminal or under CI does not ask at all: it answers from its linked input or fails for it. So do not test for a terminal yourself. A Command whose action works only at a terminal, such as a full-screen view, declares `.needs_terminal()`; without a terminal it fails before the action with `TerminalUnavailableError`, exit 1, and it always fails under `invoke`.
- **A progress line ends as the work did.** Await `end()` for a success, `fail()` for a failure, `skip()` when the work had nothing to do, `warn()` when it finished with a problem the operator should see, and `clear()` when the line leaves nothing worth keeping; each but `clear()` has a `_with(message)` form that replaces the label on the end line. `track(work, TrackMessages::new())` ends with `end` or `fail` from the work's `Result`. A long counted line shows its rate and time left with `.total(n).estimate().unit("files")` and `update(ProgressUpdate::new().completed(n))`. A child's output goes to `line.log_output()`, one for each stream, and the parts of one piece of work are tasks opened with `line.task(settings)`, under [progress lines](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#progress-lines).
- **A child program that draws on the terminal borrows it.** Run an editor, a pager, or `git commit` inside `out.lend_terminal(work)`, so the drawn lines hold still while it runs.
- **A question answers an input.** Link each question to the option or argument it answers, with `.option(name)` or `.argument(name)` on its settings: a supplied value then prefills it, or with `.skip_if_supplied()` answers it, and a run that cannot ask takes the supplied value or fails for it. Choose the kind by the answer: `text`, `secret`, or `confirm` for one value, `select` for one of a set, `multiselect` for several, and `editor` for text longer than a line.
- **A message can stream.** Text that arrives over time, such as a model's answer, goes to the same methods as a `StreamedMessage::new(stream)` of `Result<String, Error>` chunks. Core reads each chunk as marked text and escapes nothing, so pass raw text through `loomcli_core::escape` before you yield it. Unlike every other write, a streamed message starts at the call and runs to its end even when its future is dropped, so put a timeout on the stream, not around the call, under [streamed messages](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/design/core-api.md#streamed-messages).
- **Its `Ok(())` is a success unless something else failed.** The run still fails when the action emitted no declared result, a write to a destination failed, or a provided value's close returned an `Err`, and a cancelled run resolves its cancellation code, such as 130 for Ctrl-C. A failure is an `Err`: `return Err(context.out.fatal(message))`, or a failure class, whose class decides the exit code. Never call `std::process::exit`.
- **Its handled error is final.** An action that matches an `Err` and returns `Ok(())` ends the run with what it produced.
- **It restores what it changes.** Restore raw mode or a child program before it returns, and register a synchronous `context.on_shutdown(handler)` so a shutdown that runs out of time restores it too. Read `context.signal` in long work, or pass `context.signal.token()` to `SpawnOptions::signal` so a cancelled run ends the child. Never install a signal handler of your own.
- **It alone runs other Commands.** `context.invoke(path, values, options)` is on the action context, not the middleware context.

```rust
use loomcli_core::{Application, Context, Inputs, LogFields, Outcome, RunOptions};
use loomcli_prompts::{ProgressSettings, TextSettings, progress, text};
use loomcli_testing::{MockFields, mock_process};
use loomcli_validators::text as any_text;

/// What `notes publish` reads.
#[derive(Inputs)]
struct PublishInputs {
    /// The release title. A terminal asks for it when it is omitted.
    #[option(non_interactive)]
    title: Option<String>,
}

async fn publish(context: Context<PublishInputs>) -> Outcome {
    // A supplied --title answers the question, so only a terminal without one asks.
    let settings = TextSettings::new("Release title")
        .option("title")
        .skip_if_supplied();
    let title = text(&context, settings, any_text()).await?;
    context
        .log
        .debug("Publishing {title}.", LogFields::new().field("title", &title));
    let upload = progress(&context, ProgressSettings::new("Uploading the notes"));
    // The upload goes here.
    upload.end().await?;
    let title = context.style.escape(&title);
    context.out.success(&format!("Published {title}.")).await
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let notes = Application::new("notes")
        .description("Keep short notes.")
        .inputs::<PublishInputs>()
        .action(publish);

    // The mock's streams are pipes, so the run cannot ask.
    let process = mock_process(MockFields::new().argv(["--title", "Spring"]));
    let code = notes.run(RunOptions::new().process(process.clone())).await;
    assert_eq!(code.get(), 0);
    assert!(process.stderr_text().ends_with("✔ Published Spring.\n"));

    let process = mock_process(MockFields::new());
    let code = notes.run(RunOptions::new().process(process.clone())).await;
    assert_eq!(code.get(), 2);
}
```

## What a middleware reads and writes

A middleware is a function of `MiddlewareContext<O>` and `Next` that returns `Outcome`. It reads the routed invocation after parsing and validation.

- **It reads** `options`, its plugin's own global options typed as `O`, or `None` while core holds a fault on a global option; `own_options`, its validated options even under a held fault on an option, and empty when routing held an unknown command; `spellings`, the spelling the operator typed for each of its options; `request`, the routed Command's arguments and local options by name; `graph`, `command`, `host`, `signal`, `unknown_command`, and `invoked_by`. `invoked_by` is `InvokedBy::Name` under `invoke` and MCP, so a middleware that serves only a command-line operator reads it. A takeover reads `context.media_type()` to choose its encoding.
- **`request` is untyped and may be `None`.** It is `None` while core holds a fault and on a group. Read a value with `request.values.option::<T>(name)`, and handle the `Err` of a name or a type the Command does not declare.
- **It writes** the view with `select_view(name)`, the media type with `set_media_type(...)` on a Command that declares no result, a result transform with `set_transform(...)`, as `--fields` does, and the exit code of a takeover with `set_exit_code(...)`, each before `next.run()`, because a selection after the dispatch boundary changes nothing. It writes output through `context.out`, whose `print` reaches stdout even on a Command that declares a result, and `log`, and registers `on_shutdown` handlers.
- **It cannot hand the action anything.** It cannot replace the request, `Next::run` takes no argument, and the action context has no member a middleware fills. A value the action needs comes from a provider.
- **It continues or takes over.** `next.run().await` runs the rest of the chain and resolves `ChainOutcome::Dispatched`, `TakenOver`, or `Cancelled`, or the failure the rest raised. `run` consumes `next`, so a second call does not compile. Returning without running `next` takes over: the action never runs, a held input fault is never raised, and the exit code is the one `set_exit_code` states, 0 when none.
- **A dropped `next` future still finishes.** The rest of the chain runs on its own task, so a timeout or a `select!` branch that drops `next.run()` does not cancel the action. Cancel through the run's signal instead.

## Order and activation

- **Installation order.** The chain runs each activated middleware in the order of `.plugins((...))`, and the action ends the chain. Code after `next.run().await` unwinds in reverse order. A plugin listed earlier wraps the plugins after it and can take over before they run.
- **Activation.** `Activation::Always`, or `Activation::options([...])` with the names of the plugin's own global options. A listed option activates the middleware when a token, a variable, or the configuration file supplies it, never when only its default applies. A name the plugin does not declare panics at the `middleware` call with `@loomcli/core/plugin-option-name`, so an option a hook declares cannot activate a middleware, and a middleware that reads one declares `Always`.
- **No loading.** A middleware is a function registered with the plugin. Activation decides whether it joins the chain, and an invocation that does not activate it pays nothing for it.
- **Before the chain.** An unknown command is held too, but only `Always` middleware run on it: each reads the unknown word under `unknown_command`, its `next.run()` fails with the held `UnknownCommandError`, and it may take the run over, as the [external commands plugin](https://github.com/dbtlr/loomcli/blob/rust/v0.23.0/rust/docs/guide/plugins.md#external-commands) does. Every other input fault is held and raised at the dispatch boundary, where it fails the innermost `next.run()` and travels outward through every awaiting middleware. Validators run before the chain, even on an invocation a middleware then takes over. A declared default or implied value that its validator rejects fails the run before the chain starts, so not even `--help` can take over.
- **At the dispatch boundary.** Core builds the routed Command's providers after the last middleware continues, and closes them when the action settles, so code after `next.run().await` runs after every provided value has closed.
- **Invocation by name.** Each `invoke` call runs the chain again for the Command it names, so an `Always` middleware also wraps every MCP tool call. What it writes there lands in that call's captured output.

## A middleware of the application's own

This plugin reports how long a dispatched Command took when the operator supplies `--timing`. The action knows nothing about it.

```rust
use std::time::Instant;

use loomcli_core::{
    Activation, Application, ChainOutcome, Context, Inputs, MiddlewareContext, Next, Outcome,
    Plugin,
};

/// The timing plugin's options.
#[derive(Inputs)]
pub struct TimingOptions {
    /// Report how long the command took.
    #[option(control)]
    pub timing: bool,
}

async fn report_time(context: MiddlewareContext<TimingOptions>, next: Next) -> Outcome {
    let started = Instant::now();
    // The ? passes a failure of the rest of the chain on, so nothing is printed for it.
    if next.run().await? == ChainOutcome::Dispatched {
        let elapsed = started.elapsed().as_millis();
        context.out.info(&format!("Finished in {elapsed} ms.")).await?;
    }
    Ok(())
}

/// In an application, this factory sits in `src/plugins/timing.rs`.
pub fn timing() -> Plugin<TimingOptions> {
    Plugin::new("notes/timing")
        .options::<TimingOptions>()
        .middleware(Activation::options(["timing"]), report_time)
}

let notes = Application::new("notes")
    .plugins((timing(),))
    .description("Keep short notes.")
    .action(|context: Context| async move { context.out.print("No notes yet.").await });
loomcli_testing::assert_assembles(&notes);
```

## Common mistakes

- **Per-command work in a middleware.** A middleware that branches on `context.command.path` to do one Command's job belongs in that Command's action.
- **A cross-cutting concern copied into every action.** An audit line, timing, or a state restore repeated in each action belongs in one middleware. A shared step that produces the action's data stays a function the actions call, and a shared typed value is a provider.
- **Setup in a middleware for the action.** A connection opened in a middleware cannot reach the action, and it opens even when a later middleware takes over or a held fault fails the run. A provider builds only at the dispatch boundary, and only for a Command that opts in.
- **Swallowing a failure.** A middleware that matches the `Err` of `next.run()` to log it and then returns `Ok(())` ends the run as a success. Return the error after you log it.
- **Spawning `next.run()` and returning.** A `Next` first polled after its middleware returned continues nothing and fails the run with the `next-misuse` defect.
- **Writing stdout from a middleware on a result Command.** The bytes mix with the result a script reads. Write messages through `out.info` or `out.warn` on stderr, and detail through `log.debug`.
- **Expecting a default to activate.** A declared default never activates a middleware. Supply the option, or declare `Always` and read the value.
- **Validating or normalizing input in a middleware.** A middleware cannot change what the action receives. Put the rule in the input's validator.
