#![forbid(unsafe_code)]
//! The shipped command grammar, typed requests and verified loopback client.

use std::ffi::OsStr;
use std::io;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use loomcli_core::{
    Activation, Application, Command, Content, Context, Error, FailureHookContext, FatalError,
    InputError, InputSchema, Inputs, Issue, MiddlewareContext, Next, NoOptions, OptionSetInputs,
    Plugin, UnknownOptionError, ValidationContext, Validator, ValueResult, ViewContext,
};
use loomcli_validators::{duration, path, port};
use norn_config::ConfigDirs;
use norn_config::machine::Endpoint;
use norn_config::machine::settings::{
    ServingSettings, SettingsError, SettingsSource, SettingsWarning,
};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts};

mod alias;
mod apply;
mod audit;
mod cat;
mod check;
mod completions;
mod connect;
mod count;
mod describe;
mod dispatch;
mod doctor;
mod edit;
mod find;
mod findable;
mod get;
mod grammar;
pub mod hello;
mod init;
mod install;
mod links;
mod manpage;
mod mcp;
mod new;
mod plan;
mod prepare;
mod reads;
mod release;
mod repair;
mod search;
mod select;
mod self_update;
mod service;
mod set;
mod token;
mod validate;
mod vault;
mod version;
mod wait;

pub use check::{CheckArgs, CheckEntry};
pub use prepare::{PrepareArgs, PrepareEntry, PrepareOutcome};
pub use version::Build;

/// The only arguments that cross from the client to the host entry.
#[derive(Clone)]
pub struct ServeArgs {
    pub port: Option<NonZeroU16>,
    pub config: Option<PathBuf>,
    pub auto_launched: bool,
}

/// Loom validates the native word, but its normalized path would collapse
/// `link/..` before the filesystem has followed `link`. Keep those components
/// for the settings reader, the host's resolution and any suggested command.
pub(crate) enum NativePath {
    FromProcess,
    AsWritten,
}

impl Validator for NativePath {
    type Output = PathBuf;

    fn validate(&self, input: &str, context: &ValidationContext) -> Result<PathBuf, Vec<Issue>> {
        self.validate_os(input.as_ref(), context)
    }

    fn validate_os(
        &self,
        input: &OsStr,
        context: &ValidationContext,
    ) -> Result<PathBuf, Vec<Issue>> {
        path().validate_os(input, context)?;
        Ok(match self {
            Self::FromProcess => context.host.cwd.join(input),
            Self::AsWritten => PathBuf::from(input),
        })
    }

    fn input_schema(&self) -> InputSchema {
        path().input_schema()
    }
}

/// The options every command accepts. `--vault` is not one: it is the
/// [`select::VaultOption`] set, declared by the commands that address one
/// registered vault and by the root, so help lists it only where it is
/// accepted.
#[derive(Inputs)]
pub(crate) struct Globals {
    /// Read host settings from this file instead of the channel default.
    #[option(validate = NativePath::FromProcess)]
    config: Option<PathBuf>,
    /// Override the loopback port for this invocation (1–65535).
    #[option(validate = port())]
    port: Option<u16>,
    /// Work from this directory instead of the current one.
    #[option(short = 'C', short_only, validate = NativePath::FromProcess)]
    directory: Option<PathBuf>,
    /// Stop waiting for the host after this long, starting it included (for
    /// example 30s).
    #[option(validate = duration().min("1ms"))]
    timeout: Option<std::time::Duration>,
}

#[derive(Inputs)]
struct HostOptions {
    #[option(name = "auto-launched", hidden)]
    auto_launched: bool,
    /// Check whether this binary can take over the installation, and exit
    /// without serving or changing anything.
    #[option]
    check: bool,
    /// Prepare the version change a reviewed --check report describes, for
    /// this binary, and exit without serving.
    #[option]
    prepare: bool,
    /// The reviewed --check report in JSON, or - for piped stdin.
    #[option(validate = NativePath::AsWritten)]
    report: Option<PathBuf>,
    /// A piped report when --report is -.
    #[stdin]
    input: Option<Content>,
    /// Approve marking unavailable roots for a downgrade or a change from an
    /// unknown build.
    #[option(name = "allow-offline")]
    allow_offline: bool,
    /// Approve the embeddings discard the report names for this vault; give
    /// it once per vault.
    #[option(name = "approve-regeneration")]
    approve_regeneration: Vec<String>,
}

/// What `serve` reports: the installation check's report, or the receipt
/// of a preparation. Each machine form is the value itself.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(untagged)]
enum Served {
    Checked(norn_wire::CompatibilityReport),
    Prepared(norn_wire::TransitionReceipt),
}

fn served_text(served: &Served, ctx: &ViewContext) -> Result<String, Error> {
    match served {
        Served::Checked(report) => check::checked(report, ctx),
        Served::Prepared(receipt) => prepare::prepared(receipt, ctx),
    }
}

/// Why the preparation flags are refused without `--prepare`.
const PREPARE_ONLY: &str =
    "--report, --allow-offline and --approve-regeneration apply only with --prepare.";

pub(crate) fn usage(message: impl Into<String>) -> Error {
    Error::from_failure(InputError::new(message.into(), vec![]))
}

/// The endpoint selected by the channel or an explicit settings file.
///
/// The process suite uses this seam to compare with a running host. The
/// client itself uses `resolve_endpoint`, which also collects warnings.
pub fn endpoint(dirs: &ConfigDirs, config: Option<&Path>) -> Result<Endpoint, SettingsError> {
    resolve_endpoint(dirs, config, None).map(|(endpoint, _)| endpoint)
}

fn resolve_endpoint(
    dirs: &ConfigDirs,
    config: Option<&Path>,
    port: Option<NonZeroU16>,
) -> Result<(Endpoint, Vec<SettingsWarning>), SettingsError> {
    let source = config.map_or(SettingsSource::ChannelDefault, SettingsSource::Explicit);
    ServingSettings::read(dirs, source, port)
        .map(|(settings, warnings)| (settings.endpoint, warnings))
}

const SERVE_HELP: &str = "Use --config and --port before or after serve. Attach an option-like \
    path with --config=-settings.toml. The host serves every registration, so serve takes no \
    --vault. Stop with Ctrl-C to drain active requests. \
    With --check, this binary judges the installation it would inherit with its own readers \
    and exits: it starts no host, asks no running host, and changes no file. It exits 0 when \
    every vault is compatible or needs only lossless work, 8 when a decision is needed \
    (embeddings to discard or an offline root) and 9 when anything blocks. \
    With --prepare --report FILE, the binary about to be installed records the version change \
    the reviewed report describes, through the host that serves this channel or, with none \
    running, by itself; it serves nothing. It refuses a report another build made or that no \
    longer describes the vaults, a blocked report, and an embeddings discard without \
    --approve-regeneration NAME for that vault. --allow-offline approves marking unavailable \
    roots on a downgrade or on a change from an unknown build. It exits 0 with a receipt, 7 \
    when the outcome is unknown, and 1 when no host could be reached; a refusal exits by its \
    class. \
    See norn --help for global options.";

/// Why each command that selects no registered vault declares no `--vault`:
/// the hint under Loom's unknown-option refusal, by command path.
const NO_VAULT: [(&str, &str); 20] = [
    ("serve", "The host serves every registration."),
    ("mcp", mcp::NO_VAULT),
    ("vault register", vault::REGISTER_NO_VAULT),
    ("vault list", vault::LIST_NO_VAULT),
    ("vault resolve", vault::RESOLVE_NO_VAULT),
    ("audit archives", audit::NO_VAULT),
    ("audit purge", audit::NO_VAULT),
    ("token add", token::NO_VAULT),
    ("token list", token::NO_VAULT),
    ("token revoke", token::NO_VAULT),
    ("service install", service::NO_VAULT),
    ("service uninstall", service::NO_VAULT),
    ("service start", service::NO_VAULT),
    ("service stop", service::NO_VAULT),
    ("service restart", service::NO_VAULT),
    ("service status", service::NO_VAULT),
    ("completions", completions::NO_VAULT),
    ("manpage", manpage::NO_VAULT),
    ("install", install::NO_VAULT),
    ("self-update", self_update::NO_VAULT),
];

/// Name the command that refused `--vault` and say why, in both the human
/// and the machine form of the refusal.
fn no_vault_hints() -> Plugin {
    Plugin::new("norn/no-vault").on_failure(|failure, context| {
        let unknown = failure
            .downcast_ref::<UnknownOptionError>()
            .is_some_and(|error| error.spelling() == "--vault");
        let path = context.path.join(" ");
        NO_VAULT
            .iter()
            .find(|(command, _)| unknown && *command == path)
            .map(|(command, why)| {
                format!(
                    "{command} takes no --vault. {why}{}",
                    siblings_taking_vault(context)
                )
            })
    })
}

/// For a command inside a group, a sentence naming the group's commands that
/// take `--vault`, read from the built graph; empty for a top-level command.
/// Loom's own sentence under this hint is its generic unknown-option advice
/// (a `./` path prefix, or `--`, depending on the command), which a hook can
/// only supplement, so this says it does not apply and names what does.
fn siblings_taking_vault(context: &FailureHookContext) -> String {
    let [group, ..] = context.path.as_slice() else {
        return String::new();
    };
    let Some(group_node) = context.graph.command(&[group.as_str()]) else {
        return String::new();
    };
    let children = group_node
        .children
        .iter()
        .filter(|child| child.options.iter().any(|o| o.name() == "vault"))
        .filter_map(|child| child.name.as_deref())
        .map(|name| format!("{group} {name}"));
    // A group that runs something of its own is one of them.
    let own = group_node.has_action.then(|| group.clone());
    let taking: Vec<String> = own.into_iter().chain(children).collect();
    if taking.is_empty() {
        String::new()
    } else {
        format!(
            " The advice above does not apply. The {group} commands that take --vault, after the group or the command name, are: {}.",
            taking.join(", ")
        )
    }
}

fn serve_command(
    check: CheckEntry,
    prepare: PrepareEntry,
    status: Arc<OnceLock<u8>>,
) -> Command<HostOptions, ValueResult<Served>> {
    Command::new("serve")
        .description("Run this channel's host in the foreground.")
        .extend([
            HELP_COMMAND.value(HelpCommandFacts::new().details(SERVE_HELP).examples([
                CommandExample::new("serve --port 4100"),
                CommandExample::new("serve --check --format json"),
                CommandExample::new("serve --prepare --report report.json"),
            ])),
        ])
        .inputs::<HostOptions>()
        .result(norn_console::report_views(served_text, Served::clone))
        // A start never reaches this action: the routing middleware takes it
        // first (`run`), because a host prints no result and `serve`
        // declares the check's and the preparation's.
        .action(move |context: Context<HostOptions, ValueResult<Served>>| {
            let check = Arc::clone(&check);
            let prepare = Arc::clone(&prepare);
            let status = Arc::clone(&status);
            async move {
                let globals = context.globals::<Globals>()?;
                let inputs = &context.inputs;
                if inputs.auto_launched {
                    return Err(usage(
                        "An automatically launched host cannot run --check or --prepare.",
                    ));
                }
                if inputs.check && inputs.prepare {
                    return Err(usage("Choose --check or --prepare, not both."));
                }
                let port = globals.port.and_then(NonZeroU16::new);
                if !inputs.prepare {
                    if inputs.report.is_some()
                        || inputs.allow_offline
                        || !inputs.approve_regeneration.is_empty()
                    {
                        return Err(usage(PREPARE_ONLY));
                    }
                    // The serving side's startup validation, in this process
                    // and stopped before a start: no host is started or asked.
                    let report = check(&CheckArgs {
                        config: globals.config,
                        port,
                    });
                    let _ = status.set(report.verdict.exit_status());
                    return context.out.results(Served::Checked(report)).await;
                }
                let report = reviewed_report(inputs).await?;
                let approve_regeneration = inputs
                    .approve_regeneration
                    .iter()
                    .map(|name| {
                        norn_wire::VaultName::new(name).map_err(|error| {
                            usage(norn_console::literal(&format!(
                                "--approve-regeneration {name}: {error}"
                            )))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                // The serving side's preparation, in this process: it writes
                // the ledger through the host that owns the channel.
                let outcome = prepare(&PrepareArgs {
                    config: globals.config,
                    port,
                    report,
                    allow_offline: inputs.allow_offline,
                    approve_regeneration,
                });
                let receipt = prepare::finished(outcome, &status)?;
                context.out.results(Served::Prepared(receipt)).await
            }
        })
}

/// The `--report` the operator reviewed, from its file or piped stdin. A
/// report that does not read is a usage error, as a plan that does not is.
async fn reviewed_report(inputs: &HostOptions) -> Result<norn_wire::CompatibilityReport, Error> {
    let bytes = match inputs.report.as_deref() {
        None => {
            return Err(usage(
                "--prepare needs --report FILE, the reviewed serve --check --format json report.",
            ));
        }
        Some(file) if file.as_os_str() != "-" => tokio::fs::read(file).await.map_err(|e| {
            usage(norn_console::literal(&format!(
                "Cannot read report {}: {e}",
                file.display()
            )))
        })?,
        Some(_) => {
            inputs
                .input
                .as_ref()
                .ok_or_else(|| usage("Pipe the report to stdin, or name its file in --report."))?
                .bytes()
                .await?
        }
    };
    serde_json::from_slice(&bytes).map_err(|e| {
        usage(norn_console::literal(&format!(
            "Expected the JSON report of serve --check --format json. {e}"
        )))
    })
}

/// A start, as `serve` without `--check` asks for one: the arguments that
/// cross to the host entry, or the usage refusal.
fn start_arguments(ctx: &MiddlewareContext<NoOptions>) -> Result<ServeArgs, Error> {
    let auto_launched = match &ctx.request {
        Some(request) => request.values.option::<bool>("auto-launched")?,
        None => false,
    };
    let port = ctx.option::<Option<u16>>("port")?;
    if auto_launched && port.is_some() {
        return Err(usage(
            "An automatically launched host cannot override --port.",
        ));
    }
    if ctx.spellings.get("format").is_some()
        || ctx.request.as_ref().is_some_and(|request| {
            matches!(
                request.values.option::<Option<String>>("format"),
                Ok(Some(_))
            )
        })
    {
        return Err(usage(
            "serve prints no report while it serves; --format applies with --check or --prepare.",
        ));
    }
    if ctx.request.as_ref().is_some_and(|request| {
        matches!(request.values.option::<bool>("allow-offline"), Ok(true))
            || matches!(
                request.values.option::<Option<PathBuf>>("report"),
                Ok(Some(_))
            )
            || matches!(
                request.values.option::<Vec<String>>("approve-regeneration"),
                Ok(names) if !names.is_empty()
            )
    }) {
        return Err(usage(PREPARE_ONLY));
    }
    Ok(ServeArgs {
        config: ctx.option::<Option<PathBuf>>("config")?,
        port: port.and_then(NonZeroU16::new),
        auto_launched,
    })
}

/// Return the host arguments after dropping the CLI runtime, or the finished
/// client's exit code. No worker or signal listener runs before routing.
pub fn run(
    release: Build,
    restore: impl Fn() -> io::Result<()> + Send + Sync + 'static,
    check: CheckEntry,
    prepare: PrepareEntry,
) -> Result<ServeArgs, ExitCode> {
    let build = release.identity;
    let status = Arc::new(OnceLock::new());
    let host = Arc::new(OnceLock::new());
    let host_slot = Arc::clone(&host);
    let counters = Arc::default();
    let routing = Plugin::new("norn/routing").middleware(
        Activation::Always,
        move |ctx: MiddlewareContext<NoOptions>, next: Next| {
            // A check and a preparation run as a client does: they serve
            // nothing.
            let is_host = ctx.command.name.as_deref() == Some("serve")
                && ctx.request.is_some()
                && !matches!(ctx.option::<Option<bool>>("help"), Ok(Some(true)))
                && !ctx.request.as_ref().is_some_and(|request| {
                    ["check", "prepare"]
                        .into_iter()
                        .any(|flag| matches!(request.values.option::<bool>(flag), Ok(true)))
                });
            let restored = if is_host { Ok(()) } else { restore() };
            // A start is taken here rather than by the `serve` action, which
            // owes the check's result: the arguments cross to the host entry
            // and the chain ends with nothing printed.
            let start = is_host.then(|| start_arguments(&ctx));
            let host = Arc::clone(&host_slot);
            async move {
                restored.map_err(|e| {
                    Error::from_failure(FatalError::new(format!(
                        "Cannot prepare the client process: {e}"
                    )))
                })?;
                if let Some(start) = start {
                    let _ = host.set(start?);
                    return Ok(());
                }
                next.run().await?;
                Ok(())
            }
        },
    );
    // Every host-bound command shares the exit slot and the dialing counters.
    let client = || dispatch::Client::new(build, status.clone(), Arc::clone(&counters));
    let root_help = HelpCommandFacts::new()
        .details(
            "Vault commands start this channel's host when none answers. The doctor command \
            never starts a host. With --config or --port the client only connects, \
            and when nothing listens there it says how to start a host with serve. \
            A command for one vault takes --vault NAME, before or after its name, or uses \
            the registered vault containing the working directory; -C DIR resolves DIR \
            instead. Commands that select no registered vault, such as serve, doctor and \
            vault list, refuse --vault. \
            The service commands run this channel's host as a user service at login. \
            An alias from [client.aliases] in the channel config.toml runs the command it names, \
            including any --yes it holds. \
            The completions and manpage commands print files generated from this command \
            graph; they read no settings and start no host. The install command puts a \
            verified release in place with a receipt and starts no host. The self-update \
            command replaces a managed copy with the newest verified release its preference \
            takes. \
            Use --help after a command for examples.",
        )
        .examples([
            CommandExample::new("serve"),
            CommandExample::new("find --vault notes --eq status:draft --col due"),
            CommandExample::new("search --vault notes 'release plan' --explain"),
            CommandExample::new("get --vault notes projects/plan"),
            CommandExample::new("count --vault notes --by status"),
            CommandExample::new("vault list"),
        ]);
    let expansion = Arc::new(alias::Expansion::default());
    let app = Application::new("norn")
        .plugins((
            norn_console::format(),
            // Before routing, so `--version` answers without a command.
            version::plugin(release),
            expansion.plugin(),
            routing,
            norn_console::help(),
            norn_console::interaction(),
            norn_console::refusals(),
            no_vault_hints(),
            grammar::field_flags(),
        ))
        .description("Query and maintain Markdown vaults.")
        .version(release.version)
        .extend([HELP_COMMAND.value(root_help)])
        .globals::<Globals>()
        // Held while routing and bound to the command it reaches, which
        // refuses it when it does not declare the set.
        .options(&select::VaultOption::option_set())
        .command(find::command(client()))
        .command(search::command(client()))
        .command(get::command(client()))
        .command(cat::command(client()))
        .command(count::command(client()))
        .command(validate::command(client()))
        .command(describe::command(client()))
        .command(new::command(client()))
        .command(set::command(client()))
        .command(edit::command(client()))
        .command(links::move_path(client()))
        .command(links::delete(client()))
        .command(links::rewrite_wikilink(client()))
        .command(repair::command(client()))
        .command(apply::command(client()))
        .command(init::command(client()))
        .command(doctor::command(client()))
        .command(vault::command(client()))
        .command(audit::command(client()))
        .command(serve_command(check, prepare, status.clone()))
        .command(service::command(client()))
        .command(mcp::command(client()))
        .command(token::command(client()))
        .command(completions::command())
        .command(manpage::command())
        .command(install::command(release, status.clone()))
        .command(self_update::command(release, status.clone()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ExitCode::FAILURE)?;
    // Expansion resolves the whole chain before handing Loom a built-in.
    let mut code = runtime.block_on(app.run(norn_console::options()));
    if let Some(argv) = expansion.next_run() {
        code = runtime.block_on(app.run(norn_console::options_with_argv(argv)));
    }
    let code = match code.get() {
        0 => status.get().copied().unwrap_or(0),
        error => error,
    };
    #[cfg(feature = "counters")]
    record_counters(&counters, code);
    #[cfg(not(feature = "counters"))]
    let _ = counters;
    if code != 0 {
        return Err(code.into());
    }
    host.get().cloned().ok_or(ExitCode::SUCCESS)
}

/// Where a counters build appends one JSON line of this invocation's dialing
/// counts (`connect.rs`), for the benchmark that pairs them with the host's.
#[cfg(feature = "counters")]
pub const COUNTERS_FILE: &str = "NORN_CLIENT_COUNTERS";

#[cfg(feature = "counters")]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Measurement output a counters build writes where its harness names.
fn record_counters(counters: &std::sync::Mutex<connect::Counters>, exit: u8) {
    use std::io::Write;
    let Some(path) = std::env::var_os(COUNTERS_FILE) else {
        return;
    };
    let counters = counters.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut line = serde_json::json!({"exit": exit, "client": counters}).to_string();
    line.push('\n');
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}
