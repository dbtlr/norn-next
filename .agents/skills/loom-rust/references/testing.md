<!-- Managed by loom init 0.23.0. sha256:52c2d95113cec0c44e6e04945011e6132b64b43fd9d3bc19bed34bd4c3deb01d -->

# Testing

This reference covers how to test a Rust Loom application: the assembly check, a committed copy of its skills, a whole run in the test's own process, one function with a built context, and the few cases that need the built binary.

`loomcli-testing` is a development dependency, which `loom init` adds. Every run is `async`, so a test that runs the application is a `#[tokio::test]` function. `loom init` does not add `tokio`, so add it to the development dependencies with the `macros` and `rt` features, such as `cargo add --dev tokio --features macros,rt`. The examples below sit in `main` so they compile as doctests: in a test file, each body sits in a `#[tokio::test]` function.

## Keep the assembly check

`loom init` writes `tests/application.rs`, which passes `application()` to `assert_assembles` from `loomcli-testing`. Keep it. It builds a fresh graph, as `Application::check()` does: every build rule and every plugin's `on_graph_built` hook, such as the MCP plugin's tool checks. A fault there fails CI with its Developer Diagnostic instead of failing an operator's run.

- Call `application()` through the library, as the scaffold's test does. The binary in `src/main.rs` runs the real process, and a test never calls it.
- Add `assert_described(&application())` beside it. It fails for each Command, option, argument, and stdin with no description, which help, the manifest, and MCP tools all read.
- The check does not run a declared default or an implied value through its validator. A whole run of each Command does, so write at least one.

## Check a committed copy of the skills

A package that commits the files `loom skills export` writes keeps a test that calls `assert_skills_match(&application(), "committed-skills", None).await`, with the `skills` feature of `loomcli-testing`. It installs the skills the application declares, generated Command references included, and panics at the first file whose bytes or executable bit differ from the copy, or that the copy lacks or holds in excess.

- **Refresh, then commit.** When it fails, run `loom skills export` with the same directory and commit the result. Never edit the copy by hand.
- **Paths.** The directory resolves against the test's working directory, which cargo sets to the package directory.
- **Some skills.** `Some(&["notes"])` checks only the skills it names, as `loom skills export --skill notes` exports them.

## Run the whole application in the test's process

Most tests run the Application through `run` on a mock process: `application().run(RunOptions::new().process(process.clone())).await`. The run parses, validates, applies defaults, translates, renders, and resolves the exit code exactly as it does for an operator, and it reads no process fact from the machine. Read `process.stdout_text()`, `process.stderr_text()`, and the returned `ExitCode`'s `get()`. The rustdoc of `MockFields` states every field.

- **Sealed defaults.** A field the test omits holds a fixed value, not the machine's: argv and env are empty, `cwd` is `/loom-test`, which does not exist, home is `/loom-test/home`, `platform` is `linux`, the time zone is `UTC`, stdin is empty, no stream is a terminal, so a Command that names a piped view renders it, and no child program can start. The release facts are a `source` build, a development build, so a defect writes its Developer Diagnostic; state `.release(ReleaseFacts::new(Build::Distributed))` to see what an operator sees.
- **The environment.** `.env(name, value)` adds one variable to an empty environment. For a path outside UTF-8, `.env_os(name, value)` and `.program_os(words)` take native strings. Never copy the machine's environment into the mock: the result then depends on the machine, and on CI, `CI=true` turns interaction off.
- **Files.** Give `.cwd(path)` an absolute path to a fixture folder, or to a folder the test makes and removes, such as a subfolder named for the test under `env!("CARGO_TARGET_TMPDIR")`, which cargo sets for integration tests. The default home and temporary folders do not exist, so a run that writes there fails. With the configuration plugin installed, its project lookup looks only in `cwd`, because the mock's ceiling is its `cwd`, so write the test's configuration file there, or set `.ceiling(path)` to a parent inside the test's folder.
- **Child programs.** `.script("git", |call| async move { ... })` answers each spawn of exactly that command with a `ProgramAnswer`, with no `PATH` lookup, so `git` and `/usr/bin/git` are two scripts. A spawn with no script panics the test with a sentence that names the command. Assert the arguments from `process.calls()`.
- **The terminal.** `.terminal(MockTerminal::new(columns, rows))` puts the output streams on a terminal of that size, and `.keys([...])` on it answers questions.
- **Waits and the clock.** `host.wait` ends at once whatever its length, and `process.waited()` lists the durations each wait asked for, so assert them there. Pass `.waits(Waits::Real)` only for a test that needs the time to pass. `.now(time)` sets what `host.now()` reads, which also decides whether self-update's last check for a newer version is still fresh.
- **What stays real.** Every timer but `host.wait`, randomness, the network, and the file system. Mask a timestamp or an elapsed time before comparing.
- **One mock per run.** A mock records every run given it, so a second run on it reads both runs' writes.
- **Calls by name.** `application().invoke(&["list"], values, InvokeOptions::new(), Some(process))` runs one Command by name on the mock's facts and returns an `InvocationOutcome`: `Completed` with `output` and `messages` as text, or `Failed` with its `form` and `exit_code`. It writes nothing to the mock's streams. Values are JSON, `InvocationValues::new().arg("path", "a.b").option("depth", 2)`, and the compiler does not check them against the Command. Select a view with `InvokeOptions::new().view("json")`.

```rust
use std::sync::Arc;

use loomcli_core::{
    Application, ChildExit, Context, Failure, FatalError, InvocationOutcome, InvocationValues,
    InvokeOptions, Outcome, ProcessHandle, RunOptions, SpawnOptions,
};
use loomcli_testing::{MockFields, ProgramAnswer, mock_process};

const SENTENCE: &str = "The folder is not a git repository. Run revision inside one.";

/// A folder git does not know.
#[derive(Debug, Failure)]
#[failure(code = "not-a-repository")]
struct NotARepositoryError {
    #[failure(base)]
    base: FatalError,
}

async fn print_revision(context: Context) -> Outcome {
    let options = SpawnOptions::new().signal(context.signal.token());
    let git = context.host.spawn("git", ["rev-parse", "HEAD"], options);
    match git.exited().await {
        ChildExit::Exited { code: 0, stdout, .. } => {
            let revision = context.style.escape(stdout.text.trim());
            context.out.print(&revision).await
        }
        _ => Err(NotARepositoryError { base: FatalError::new(SENTENCE) }.into()),
    }
}

// A real test calls application() from the library instead.
fn revision() -> Application {
    Application::new("revision")
        .description("Print the commit the folder is at.")
        .action(print_revision)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // revision prints the commit git reports, with no git run.
    let process = mock_process(MockFields::new().script("git", |_| async {
        Ok(ProgramAnswer::new().stdout("3f2a9c1\n"))
    }));
    let code = revision().run(RunOptions::new().process(process.clone())).await;
    assert_eq!(code.get(), 0);
    assert_eq!(process.calls()[0].args, ["rev-parse", "HEAD"]);
    assert_eq!(process.stdout_text(), "3f2a9c1\n");
    assert_eq!(process.stderr_text(), "");

    // Outside a repository, revision fails with its own code.
    let outside = || {
        mock_process(MockFields::new().script("git", |_| async {
            Ok(ProgramAnswer::new().code(128))
        }))
    };
    let process = outside();
    let code = revision().run(RunOptions::new().process(process.clone())).await;
    assert_eq!(code.get(), 1);
    assert_eq!(process.stderr_text(), format!("{SENTENCE}\n"));

    let handle: Arc<dyn ProcessHandle> = outside();
    let outcome = revision()
        .invoke(&[], InvocationValues::new(), InvokeOptions::new(), Some(handle))
        .await;
    let InvocationOutcome::Failed { form, .. } = outcome else {
        panic!("revision did not fail");
    };
    assert_eq!(form.code, "not-a-repository");
}
```

## Assert what the application promises

- **Exact bytes where the operator reads them.** Compare stdout and your own failure sentences whole, and compare the exit code. For a failure a script or an agent branches on, assert its failure code from `invoke`'s outcome rather than parsing the text.
- **State every fact the behavior reads, and write the expected value literally.** Never derive an expected value from `std::env`, `cfg!(target_os = ...)`, or the machine's time zone. The run reads the mock, not the machine, so such an expectation agrees with the run only by accident. To test the macOS branch, state `.platform("darwin")` and expect the macOS answer.
- **Your behavior, not Loom's.** Assert that a declaration reaches the operator: the option binds, the default applies, the result renders through your view, the failure exits with your code. Loom tests its own layouts and catalog sentences.
- **The final effect of a live region,** not each frame. A question or a progress line redraws on stderr, so assert the answer's effect, the exit code, and the final text. With `.env("ACCESSIBLE", "1")`, or `--plain` in argv under the plain plugin, nothing redraws: a progress line writes its start and end lines and a question asks line by line, so `process.stderr_text()` holds plain lines you may compare whole.

## Test one function with a built context

When an action, a middleware, a hook, or a view holds logic worth testing alone, call it with the context its builder makes: `action_context`, `middleware_context`, `failure_hook_context`, `provider_context`, `environment_context`, `view_context`, or `completer_context`. No Application runs.

- **Name the action.** `action_context::<I, R>(ActionValues::new(inputs))` builds the context for a named action. A closure has no name a test can reach. [Structure](structure.md) shows where a named action lives.
- **State the inputs whole.** `ActionValues::new(inputs)` takes the inputs struct itself, exactly as the action reads it, and `.globals(g)`, `.provide(&provider, value)`, and `.passthrough(&words)` state the rest. No default, validator, or input source runs.
- **Give it a mock process.** `.process(process.clone())` sends what the action writes to the mock's streams, and the context's host holds the mock's facts. `out.results` writes a value result as one line of JSON, and rows as one JSON line each.
- **A linked `select` or `multiselect` needs the real graph.** It passes its answer through the input's own validator, which core finds through the graph, so state `.graph(application().inspect()?)` and `.command(&["path"])`, or run the whole application with `MockTerminal::keys`.
- **No core machinery runs.** An `Err` reaches the test as the function returned it: no translator answers it and no failure view renders it. Test translation, failure text, and exit codes through a whole run.
- **Hooks.** Test an `on_command_attach` or `on_graph_built` hook by installing its plugin on a small Application and reading `inspect()`, or with `assert_assembles`. An Application keeps its built graph, so a later `run`, `invoke`, or `inspect()` on it runs neither hook again; a test that counts hook calls builds a new Application or calls `check()`. `log_event`, `log_destination`, and `progress_event` build the values an `on_log` hook or a progress observer reads.

```rust
use loomcli_core::{Context, Inputs, Outcome, RowsResult};
use loomcli_testing::{ActionValues, MockFields, action_context, mock_process};
use serde::Serialize;

/// One top-level key.
#[derive(Serialize)]
struct Entry {
    key: String,
    kind: &'static str,
}

/// What `keys` reads.
#[derive(Inputs)]
struct KeysInputs {
    /// The JSON text.
    #[argument]
    document: String,
}

// In an application, this action sits in a module of its own beside KeysInputs.
async fn list_keys(context: Context<KeysInputs, RowsResult<Entry>>) -> Outcome {
    let document: serde_json::Value = serde_json::from_str(&context.inputs.document)?;
    let entries: Vec<Entry> = document
        .as_object()
        .map(|members| {
            members
                .keys()
                .map(|key| Entry { key: key.clone(), kind: "member" })
                .collect()
        })
        .unwrap_or_default();
    context.out.results(entries).await
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // keys emits one row for each top-level key.
    let process = mock_process(MockFields::new());
    let context = action_context::<KeysInputs, RowsResult<Entry>>(
        ActionValues::new(KeysInputs { document: "{\"a\":1}".to_owned() })
            .process(process.clone()),
    );
    list_keys(context).await.unwrap();
    assert_eq!(process.stdout_text(), "{\"key\":\"a\",\"kind\":\"member\"}\n");

    // A malformed document returns the raw serde_json error: no translator runs.
    let context = action_context::<KeysInputs, RowsResult<Entry>>(ActionValues::new(
        KeysInputs { document: "{".to_owned() },
    ));
    let error = list_keys(context).await.unwrap_err();
    assert!(error.foreign().is_some());
}
```

## Run the built binary only when the behavior needs it

A process test starts the application's binary as a child process. In an integration test under `tests/`, cargo builds the package's binary first and gives its path as `env!("CARGO_BIN_EXE_<name>")`. Write one only for behavior that only a process has: a signal the operating system delivers and the exit status the shell sees, a pseudo-terminal, a real shell, the framing of real stdio, or what the release build bakes. Everything else runs on a mock.

A signal does not need a process. `process.raise(ProcessSignal::Int)` reaches the runs that hold that mock, and such a run resolves 130. A run takes its place in the mock's signal lane when `run` is called, so call `run`, keep its future, raise, then await it; a raise before any run listens ends the mock instead. A top-level `invoke` never listens on the mock's signals, so cancel it through `InvokeOptions::new().signal(token)` and cancel the token.
