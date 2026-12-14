#![forbid(unsafe_code)]
//! The shipped command grammar, typed requests and verified loopback client.

use std::ffi::OsStr;
use std::io;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use loomcli_core::{
    Activation, Application, Command, Context, Error, FatalError, InputError, InputSchema, Inputs,
    Issue, MiddlewareContext, Next, NoOptions, Plugin, ValidationContext, Validator,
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
mod connect;
mod count;
mod describe;
mod dispatch;
mod doctor;
mod edit;
mod find;
mod get;
mod grammar;
pub mod hello;
mod init;
mod links;
mod mcp;
mod new;
mod plan;
mod reads;
mod repair;
mod search;
mod select;
mod set;
mod token;
mod validate;
mod vault;
mod wait;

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

#[derive(Inputs)]
pub(crate) struct Globals {
    /// Read host settings from this file instead of the channel default.
    #[option(validate = NativePath::FromProcess)]
    config: Option<PathBuf>,
    /// Override the loopback port for this invocation (1–65535).
    #[option(validate = port())]
    port: Option<u16>,
    /// Select a registered vault by name.
    #[option]
    vault: Option<String>,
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
}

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
    See norn --help for global options.";

fn serve_command(result: Arc<OnceLock<ServeArgs>>) -> Command<HostOptions> {
    Command::new("serve")
        .description("Run this channel's host in the foreground.")
        .extend([HELP_COMMAND.value(
            HelpCommandFacts::new()
                .details(SERVE_HELP)
                .examples([CommandExample::new("serve --port 4100")]),
        )])
        .inputs::<HostOptions>()
        .action(move |context: Context<HostOptions>| {
            let result = result.clone();
            async move {
                let globals = context.globals::<Globals>()?;
                if globals.vault.is_some() {
                    return Err(usage(
                        "The host serves all registrations. Remove --vault from serve.",
                    ));
                }
                if context.inputs.auto_launched && globals.port.is_some() {
                    return Err(usage(
                        "An automatically launched host cannot override --port.",
                    ));
                }
                let _ = result.set(ServeArgs {
                    config: globals.config,
                    port: globals.port.and_then(NonZeroU16::new),
                    auto_launched: context.inputs.auto_launched,
                });
                Ok(())
            }
        })
}

/// Return the host arguments after dropping the CLI runtime, or the finished
/// client's exit code. No worker or signal listener runs before routing.
pub fn run(
    build: &'static str,
    restore: impl Fn() -> io::Result<()> + Send + Sync + 'static,
) -> Result<ServeArgs, ExitCode> {
    let status = Arc::new(OnceLock::new());
    let host = Arc::new(OnceLock::new());
    let counters = Arc::default();
    let routing = Plugin::new("norn/routing").middleware(
        Activation::Always,
        move |ctx: MiddlewareContext<NoOptions>, next: Next| {
            let is_host = ctx.command.name.as_deref() == Some("serve")
                && ctx.request.is_some()
                && !matches!(ctx.option::<Option<bool>>("help"), Ok(Some(true)));
            let restored = if is_host { Ok(()) } else { restore() };
            async move {
                restored.map_err(|e| {
                    Error::from_failure(FatalError::new(format!(
                        "Cannot prepare the client process: {e}"
                    )))
                })?;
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
            A vault command uses --vault NAME, or the registered vault containing the \
            working directory; -C DIR resolves DIR instead. \
            An alias from [client.aliases] in the channel config.toml runs the command it names, \
            including any --yes it holds. \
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
            expansion.plugin(),
            routing,
            norn_console::help(),
            norn_console::format(),
            norn_console::interaction(),
            norn_console::refusals(),
        ))
        .description("Query and maintain Markdown vaults.")
        .extend([HELP_COMMAND.value(root_help)])
        .globals::<Globals>()
        .command(find::command(client()))
        .command(search::command(client()))
        .command(get::command(client()))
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
        .command(serve_command(host.clone()))
        .command(mcp::command(client()))
        .command(token::command(client()));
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
