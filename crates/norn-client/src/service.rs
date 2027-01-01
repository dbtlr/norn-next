//! `norn service …`: install, start, stop, restart, inspect and uninstall the
//! one user service that runs this channel's host at login — a systemd user
//! unit on Linux, a LaunchAgent on macOS.
//!
//! **The service is an explicit host.** Its definition (`norn-config`'s
//! `machine::service`) runs this executable's `norn serve`, the one host
//! entry, so the managed host starts, takes over an auto-launched host
//! through its bounded drain, and stops by draining, exactly as a foreground
//! `norn serve` does. No token is written here: the host mints its own at
//! first start.
//!
//! **Only the managed unit is operated on.** `start`, `stop`, `restart` and
//! `uninstall` act through the manager on this channel's unit alone
//! ([`manager`]). A foreground `norn serve` or an auto-launched host is never
//! signalled: a start that finds an explicit host outside the service
//! reports it and starts nothing, so the manager is never left restarting a
//! host that cannot get the channel; and an auto-launched host is taken over
//! by the managed host's own start. `stop` leaves on-demand startup as it
//! was: the next vault command launches a host as it would with no service.
//!
//! **`status` reads only.** It reads the definition, asks the manager what
//! it knows, and dials the endpoint connect-only: it never launches a host,
//! and its three facts — enabled at login, process running, verified host
//! answering — are reported apart, since each can hold without the others.
//!
//! **The service serves the channel's default settings.** Its unit names no
//! `--config` or `--port`, so the service commands refuse both: set the port
//! in the channel's `config.toml`. None of these addresses one vault, so none
//! takes `--vault`.

mod manager;
#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use loomcli_core::{
    Command, Context, Error, Failure, FatalError, GroupCommand, Inputs, NoInputs, ValueResult,
    ViewContext,
};
use norn_config::ConfigDirs;
use norn_config::machine::service::{
    self as definition, DefinitionError, Found, Manager, ServiceDirs, Written,
};
use norn_config::machine::settings::SettingsError;
use norn_config::machine::tokens;
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal, report_views};
use norn_wire::{HelloFailure, HelloLaunch, HelloState};
use serde::Serialize;

use self::manager::{Control, Process, ProcessRunner, Refusal, UnitState};
use super::dispatch::Client;
use super::{Globals, hello};

/// Why the service commands declare no `--vault`: the hint under Loom's
/// refusal of it (`lib.rs`).
pub(super) const NO_VAULT: &str =
    "The service runs the channel's one host, which serves every registration.";

const GLOBALS: &str = "See norn --help for global options.";

/// How long a start waits for the managed host to answer verified, when
/// `--timeout` does not say: past a takeover's whole wait on a draining
/// auto-launched host (80 s), plus a start.
const VERIFY_WITHIN: Duration = Duration::from_secs(90);

/// Between two checks of a starting host.
const VERIFY_POLL: Duration = Duration::from_millis(200);

/// One dial or knock of a host check.
const DIAL_BOUND: Duration = Duration::from_secs(2);

pub(super) fn command(client: Client) -> GroupCommand {
    Command::new("service")
        .description("Run this channel's host as a user service at login.")
        .extend([HELP_COMMAND.value(HelpCommandFacts::new().details(
            "The service is a systemd user unit on Linux and a LaunchAgent on macOS. It runs \
             this executable's norn serve with the channel's directories, so the managed host \
             is an explicit host: it takes over a background host, drains when stopped, \
             and mints the first token itself. The commands operate on the managed unit only \
             and never stop a foreground or background host. They take no --vault, and \
             refuse --config and --port: the service serves the channel's default settings. \
             See norn --help for global options.",
        ))])
        .command(install_command(client.clone()))
        .command(uninstall_command(client.clone()))
        .command(action_command(
            client.clone(),
            Action::Start,
            "Start the service now.",
            "Starts the managed host and waits for it to answer verified, up to --timeout \
             (90 seconds by default). A background host is taken over. An explicit host \
             already serving outside the service is reported and left running, and nothing \
             is started (exit 22).",
            &["service start"],
        ))
        .command(action_command(
            client.clone(),
            Action::Stop,
            "Stop the service; it starts again at login.",
            "Stops the managed host, which drains its requests first. The service stays \
             enabled at login, and the next vault command starts a background host as it \
             would with no service.",
            &["service stop"],
        ))
        .command(action_command(
            client.clone(),
            Action::Restart,
            "Restart the service, as after an update.",
            "Stops the managed host, which drains first, and starts it again from the \
             definition as it stands, then waits for it to answer verified. A stopped service \
             is started.",
            &["service restart"],
        ))
        .command(status_command(client))
}

fn help(details: &str, examples: &[&str]) -> HelpCommandFacts {
    HelpCommandFacts::new()
        .details(format!("{details} {GLOBALS}"))
        .examples(examples.iter().map(|example| CommandExample::new(*example)))
}

// ---- the report --------------------------------------------------------

/// What one service command did and where the service then stood.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Report {
    action: Action,
    /// What was changed, in order. Empty when the service already stood as
    /// asked.
    steps: Vec<Step>,
    /// What the operator should know: a change that waits for a restart, or
    /// the explicit host that kept the service from starting.
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
    status: Status,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Install,
    Uninstall,
    Start,
    Stop,
    Restart,
    Status,
}

impl Action {
    const fn name(self) -> &'static str {
        match self {
            Action::Install => "install",
            Action::Uninstall => "uninstall",
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
            Action::Status => "status",
        }
    }

    /// Whether the command may start a host, and so first asks whether an
    /// explicit host serves outside the service.
    const fn starts(self) -> bool {
        matches!(self, Action::Install | Action::Start | Action::Restart)
    }
}

/// One change a command made, in the order it made them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    Wrote,
    Reloaded,
    Enabled,
    Started,
    Restarted,
    Stopped,
    Disabled,
    Removed,
}

impl Step {
    const fn words(self) -> &'static str {
        match self {
            Step::Wrote => "wrote the definition",
            Step::Reloaded => "reloaded the manager",
            Step::Enabled => "enabled at login",
            Step::Started => "started",
            Step::Restarted => "restarted",
            Step::Stopped => "stopped",
            Step::Disabled => "disabled at login",
            Step::Removed => "removed the definition",
        }
    }
}

/// The service's three facts, and the definition they rest on.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Status {
    manager: &'static str,
    service: String,
    definition: DefinitionCheck,
    /// What the manager knows: login enablement and the process.
    unit: UnitCheck,
    host: HostCheck,
}

#[derive(Clone, Debug, Serialize)]
struct DefinitionCheck {
    path: String,
    #[serde(flatten)]
    state: DefinitionState,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DefinitionState {
    /// This build's definition for this executable.
    Current,
    /// A norn definition for this config base saying something else:
    /// another executable or other data or state directories. `install`
    /// replaces it.
    Stale,
    /// Another installation's: it pins another config base. Every command
    /// that changes something refuses it.
    OtherInstallation {
        config_home: String,
    },
    Absent,
    /// Not written by norn.
    Foreign,
    /// A newer build's definition.
    Newer {
        format: u32,
    },
    Unreadable {
        reason: String,
    },
}

impl From<&Found> for DefinitionState {
    fn from(found: &Found) -> Self {
        match found {
            Found::Current => DefinitionState::Current,
            Found::Stale { .. } => DefinitionState::Stale,
            Found::OtherInstallation { config_home } => DefinitionState::OtherInstallation {
                config_home: config_home.to_string_lossy().into_owned(),
            },
            Found::Absent => DefinitionState::Absent,
            Found::Foreign => DefinitionState::Foreign,
            Found::Newer { format } => DefinitionState::Newer { format: *format },
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum UnitCheck {
    Known {
        /// Whether it starts at login; absent where the manager cannot say.
        #[serde(skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
        process: ProcessCheck,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ProcessCheck {
    Running {
        #[serde(skip_serializing_if = "Option::is_none")]
        pid: Option<u32>,
    },
    Changing,
    Stopped,
    Failed,
}

impl From<Process> for ProcessCheck {
    fn from(process: Process) -> Self {
        match process {
            Process::Running { pid } => ProcessCheck::Running { pid },
            Process::Changing => ProcessCheck::Changing,
            Process::Stopped => ProcessCheck::Stopped,
            Process::Failed => ProcessCheck::Failed,
        }
    }
}

/// Whether a verified host answers at the channel's endpoint. A verified
/// host is reported whatever its build, since the managed host may be a
/// build other than this one.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum HostCheck {
    Verified {
        address: String,
        build: String,
        launch: HelloLaunch,
        draining: bool,
    },
    /// Nothing accepts a connection there.
    Absent { address: String },
    /// Something listens there that this installation cannot verify.
    Unverifiable { address: String, reason: String },
    /// The settings or the token file could not be read.
    Unresolved { reason: String },
}

impl HostCheck {
    fn serves_explicitly(&self) -> bool {
        matches!(
            self,
            HostCheck::Verified {
                launch: HelloLaunch::Explicit,
                draining: false,
                ..
            }
        )
    }
}

// ---- failures ----------------------------------------------------------

/// No supported service manager answers: nothing was changed through it.
#[derive(Debug, Failure)]
#[failure(code = "service-manager-unavailable", exit_code = 25)]
struct ManagerUnavailable {
    #[failure(base)]
    base: FatalError,
}

/// The file at the definition's name is not this build's to change.
#[derive(Debug, Failure)]
#[failure(code = "service-definition-not-owned", exit_code = 22)]
struct NotOwned {
    #[failure(base)]
    base: FatalError,
}

/// The file at the definition's name is a newer build's.
#[derive(Debug, Failure)]
#[failure(code = "service-definition-newer", exit_code = 25)]
struct DefinitionNewer {
    #[failure(base)]
    base: FatalError,
}

/// The service is not installed.
#[derive(Debug, Failure)]
#[failure(code = "service-not-installed", exit_code = 21)]
struct NotInstalled {
    #[failure(base)]
    base: FatalError,
}

/// A started service gave no verified host.
#[derive(Debug, Failure)]
#[failure(code = "service-host-unverified", exit_code = 24)]
struct HostUnverified {
    #[failure(base)]
    base: FatalError,
}

/// Why a command stopped short. Each maps to one failure and exit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Stop {
    Manager(Refusal),
    Unsupported,
    Foreign(String),
    Newer(String),
    NotInstalled(String),
    Unverified(String),
    Local(String),
}

impl Stop {
    fn into_error(self, done: &[Step]) -> Error {
        let text = |message: &str| {
            let message = if done.is_empty() {
                message.to_owned()
            } else {
                let steps: Vec<&str> = done.iter().map(|step| step.words()).collect();
                format!("{message} Done before it stopped: {}.", steps.join(", "))
            };
            FatalError::new(literal(&message))
        };
        match self {
            Stop::Manager(Refusal::Missing(message)) => Error::from_failure(ManagerUnavailable {
                base: text(&message),
            }),
            Stop::Unsupported => Error::from_failure(ManagerUnavailable {
                base: text(
                    "norn service manages a systemd user service on Linux and a LaunchAgent \
                     on macOS. On this system, run norn serve under your own supervisor.",
                ),
            }),
            Stop::Foreign(message) => Error::from_failure(NotOwned {
                base: text(&message),
            }),
            Stop::Newer(message) => Error::from_failure(DefinitionNewer {
                base: text(&message),
            }),
            Stop::NotInstalled(message) => Error::from_failure(NotInstalled {
                base: text(&message),
            }),
            Stop::Unverified(message) => Error::from_failure(HostUnverified {
                base: text(&message),
            }),
            Stop::Manager(Refusal::Failed(message)) | Stop::Local(message) => {
                Error::from_failure(text(&message))
            }
        }
    }
}

impl From<Refusal> for Stop {
    fn from(refusal: Refusal) -> Self {
        Stop::Manager(refusal)
    }
}

impl From<DefinitionError> for Stop {
    fn from(error: DefinitionError) -> Self {
        let message = error.to_string();
        match error {
            DefinitionError::Foreign { .. } => Stop::Foreign(format!(
                "{message}. Move it aside, or remove it, to let norn install its service."
            )),
            DefinitionError::Newer { .. } => Stop::Newer(format!(
                "{message}. Manage the service with the newer build."
            )),
            DefinitionError::OtherInstallation { .. } => Stop::Foreign(format!(
                "{message}. Manage it from that installation, and run norn service uninstall \
                 there before installing this one."
            )),
            DefinitionError::Config(_) => Stop::Local(message),
        }
    }
}

fn local(error: impl ToString) -> Error {
    Stop::Local(error.to_string()).into_error(&[])
}

// ---- the steps each command makes --------------------------------------

/// What a command found before it changed anything.
#[derive(Clone, Debug)]
pub(crate) struct Facts {
    pub(crate) found: Found,
    pub(crate) unit: UnitState,
    /// A verified explicit host serves the channel while the unit's process
    /// does not run: a foreground host outside the service.
    pub(crate) outside_host: bool,
}

/// What the steps did, and whether a started host is to be waited for.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Done {
    pub(crate) steps: Vec<Step>,
    pub(crate) notice: Option<String>,
    /// An explicit host outside the service kept the command from starting
    /// one: the report is printed with this notice, and the exit is 22.
    pub(crate) conflict: bool,
    /// A host was started or restarted, or already ran: wait for it.
    pub(crate) awaits_host: bool,
}

impl Done {
    fn conflict(&mut self, control: &Control) {
        self.conflict = true;
        self.notice = Some(format!(
            "An explicit host outside the service serves this channel, so {} was not \
             started. It was left running: stop that norn serve, then run norn service start.",
            control.name()
        ));
    }
}

/// `install`: write the definition, have the manager read it, enable it at
/// login and, unless `no_start`, start it. Repeating it changes nothing.
pub(crate) fn install(
    control: &mut Control,
    facts: &Facts,
    rendered: &str,
    no_start: bool,
    done: &mut Done,
) -> Result<(), Stop> {
    let written = definition::write(control.definition(), rendered)?;
    if written == Written::Replaced {
        done.steps.push(Step::Wrote);
    }
    let mut unit = facts.unit;
    // A manager still on an older read of the file, as after a reload that
    // failed once the file was rewritten, holds a rewritten definition too.
    let rewritten = written == Written::Replaced || unit.needs_reload;
    if control.manager() == Manager::Systemd && (rewritten || !unit.loaded) {
        control.reload()?;
        done.steps.push(Step::Reloaded);
        unit = control.state()?;
        if !unit.loaded {
            return Err(Stop::Manager(Refusal::Missing(format!(
                "The systemd user manager did not load {} from {}. Run systemd-analyze --user \
                 verify on that file to see why.",
                control.name(),
                control.definition().display()
            ))));
        }
    }
    if unit.enabled != Some(true) {
        control.enable()?;
        done.steps.push(Step::Enabled);
    }
    let running = unit.process.is_running();
    // A loaded agent keeps the definition it was loaded with, running or
    // not, so a replaced one needs a fresh load as a running unit does.
    let stale = rewritten && holds_a_process(control, unit);
    if no_start {
        if stale {
            done.notice = Some(format!(
                "{} still holds the previous definition: run norn service restart to use this \
                 one.",
                control.name()
            ));
        }
        return Ok(());
    }
    if !running && facts.outside_host {
        done.conflict(control);
        return Ok(());
    }
    if stale {
        control.restart(unit)?;
        done.steps.push(Step::Restarted);
    } else if !running {
        control.start(unit)?;
        done.steps.push(Step::Started);
    }
    done.awaits_host = true;
    Ok(())
}

/// `start`: start the installed service unless it runs.
pub(crate) fn start(control: &mut Control, facts: &Facts, done: &mut Done) -> Result<(), Stop> {
    installed(control, &facts.found)?;
    if !facts.unit.process.is_running() {
        if facts.outside_host {
            done.conflict(control);
            return Ok(());
        }
        control.start(facts.unit)?;
        done.steps.push(Step::Started);
    }
    done.awaits_host = true;
    Ok(())
}

/// `restart`: stop and start the installed service from its definition as
/// it stands, or start a stopped one. A loaded agent is loaded afresh even
/// when its process has ended, since it keeps the definition it was loaded
/// with.
pub(crate) fn restart(control: &mut Control, facts: &Facts, done: &mut Done) -> Result<(), Stop> {
    installed(control, &facts.found)?;
    if !facts.unit.process.is_running() && facts.outside_host {
        done.conflict(control);
        return Ok(());
    }
    if holds_a_process(control, facts.unit) {
        control.restart(facts.unit)?;
        done.steps.push(Step::Restarted);
    } else {
        control.start(facts.unit)?;
        done.steps.push(Step::Started);
    }
    done.awaits_host = true;
    Ok(())
}

/// Whether the manager holds something `stop` would end: a running process,
/// or a loaded agent, which launchd would otherwise start again on demand.
fn holds_a_process(control: &Control, unit: UnitState) -> bool {
    unit.process.is_running() || control.manager() == Manager::Launchd && unit.loaded
}

/// `stop`: stop the installed service's process if it runs. It stays
/// enabled at login.
pub(crate) fn stop(control: &mut Control, facts: &Facts, done: &mut Done) -> Result<(), Stop> {
    installed(control, &facts.found)?;
    if holds_a_process(control, facts.unit) {
        control.stop(facts.unit)?;
        done.steps.push(Step::Stopped);
    }
    Ok(())
}

/// `uninstall`: stop the service, stop starting it at login and remove its
/// definition. The executable, data, configuration and credentials stay.
pub(crate) fn uninstall(control: &mut Control, facts: &Facts, done: &mut Done) -> Result<(), Stop> {
    match &facts.found {
        Found::Absent => return Ok(()),
        // Refused before the manager is asked to change anything.
        Found::Foreign | Found::Newer { .. } | Found::OtherInstallation { .. } => {
            return installed(control, &facts.found);
        }
        Found::Current | Found::Stale { .. } => {}
    }
    if holds_a_process(control, facts.unit) {
        control.stop(facts.unit)?;
        done.steps.push(Step::Stopped);
    }
    if control.manager() == Manager::Systemd && facts.unit.enabled == Some(true) {
        control.disable()?;
        done.steps.push(Step::Disabled);
    }
    if definition::remove(control.definition())? {
        done.steps.push(Step::Removed);
    }
    if control.manager() == Manager::Systemd {
        control.reload()?;
        done.steps.push(Step::Reloaded);
    }
    Ok(())
}

fn installed(control: &Control, found: &Found) -> Result<(), Stop> {
    match found {
        Found::Current | Found::Stale { .. } => Ok(()),
        Found::Absent => Err(Stop::NotInstalled(format!(
            "The service is not installed: nothing at {}. Run norn service install.",
            control.definition().display()
        ))),
        Found::Foreign => Err(Stop::Foreign(format!(
            "{} was not written by norn service install, so norn does not operate on {}.",
            control.definition().display(),
            control.name()
        ))),
        Found::Newer { format } => Err(Stop::Newer(format!(
            "{} holds service format {format}, newer than this build's {}. Manage the service \
             with the newer build.",
            control.definition().display(),
            definition::FORMAT
        ))),
        Found::OtherInstallation { config_home } => Err(DefinitionError::OtherInstallation {
            path: control.definition().to_path_buf(),
            config_home: config_home.clone(),
        }
        .into()),
    }
}

// ---- the commands ------------------------------------------------------

#[derive(Inputs)]
struct InstallOptions {
    /// Install and enable at login without starting the service now.
    #[option(name = "no-start")]
    no_start: bool,
}

fn install_command(client: Client) -> Command<InstallOptions, ValueResult<Report>> {
    Command::new("install")
        .description("Install the service, enable it at login and start it.")
        .extend([HELP_COMMAND.value(help(
            "Writes the user unit (systemd) or LaunchAgent (launchd) that runs this \
             executable's norn serve by its absolute path, with the channel's directories, \
             enables it at login and starts it unless --no-start is given. Installing again \
             changes nothing that already stands; after this executable moves, it rewrites \
             the definition and restarts a running service. No token is written: the host \
             mints its own at first start. A file at the definition's name that norn did not \
             write, or another installation's definition pinning another XDG_CONFIG_HOME, is \
             left alone (exit 22). An explicit host already serving outside the \
             service is reported and left running, and the service is installed without \
             starting (exit 22).",
            &["service install", "service install --no-start"],
        ))])
        .inputs::<InstallOptions>()
        .result(report_views(reported, Report::clone))
        .action(move |ctx: Context<InstallOptions, ValueResult<Report>>| {
            let client = client.clone();
            async move {
                let no_start = ctx.inputs.no_start;
                run(
                    &client,
                    &ctx,
                    Action::Install,
                    |control, facts, rendered, done| {
                        install(control, facts, rendered, no_start, done)
                    },
                )
                .await
            }
        })
}

fn uninstall_command(client: Client) -> Command<NoInputs, ValueResult<Report>> {
    Command::new("uninstall")
        .description("Stop the service and remove it.")
        .extend([HELP_COMMAND.value(help(
            "Stops the managed host, which drains first, stops starting it at login and \
             removes the definition. The executable, the channel's data, its configuration \
             and its credentials stay, and vault commands start a background host again. \
             With nothing installed it changes nothing.",
            &["service uninstall"],
        ))])
        .result(report_views(reported, Report::clone))
        .action(move |ctx: Context<NoInputs, ValueResult<Report>>| {
            let client = client.clone();
            async move {
                run(
                    &client,
                    &ctx,
                    Action::Uninstall,
                    |control, facts, _, done| uninstall(control, facts, done),
                )
                .await
            }
        })
}

fn action_command(
    client: Client,
    action: Action,
    description: &'static str,
    details: &'static str,
    examples: &'static [&'static str],
) -> Command<NoInputs, ValueResult<Report>> {
    Command::new(action.name())
        .description(description)
        .extend([HELP_COMMAND.value(help(details, examples))])
        .result(report_views(reported, Report::clone))
        .action(move |ctx: Context<NoInputs, ValueResult<Report>>| {
            let client = client.clone();
            async move {
                run(
                    &client,
                    &ctx,
                    action,
                    |control, facts, _, done| match action {
                        Action::Start => start(control, facts, done),
                        Action::Restart => restart(control, facts, done),
                        _ => stop(control, facts, done),
                    },
                )
                .await
            }
        })
}

fn status_command(client: Client) -> Command<NoInputs, ValueResult<Report>> {
    Command::new("status")
        .description("Show the service's definition, process and host.")
        .extend([HELP_COMMAND.value(help(
            "Reports apart whether the definition stands and is this build's, whether the \
             manager starts it at login, whether its process runs, and whether a verified \
             host answers at the endpoint and how that host was started. It reads only: it \
             starts no host and changes nothing.",
            &["service status", "service status --format json"],
        ))])
        .result(report_views(reported, Report::clone))
        .action(move |ctx: Context<NoInputs, ValueResult<Report>>| {
            let client = client.clone();
            async move { run(&client, &ctx, Action::Status, |_, _, _, _| Ok(())).await }
        })
}

/// What every service command shares: the refusals of options it does not
/// take, the manager's probe, the facts, the command's own steps, the wait
/// for a started host, and the report.
async fn run<I, F>(
    client: &Client,
    ctx: &Context<I, ValueResult<Report>>,
    action: Action,
    steps: F,
) -> Result<(), Error>
where
    F: FnOnce(&mut Control, &Facts, &str, &mut Done) -> Result<(), Stop>,
{
    let globals = ctx.globals::<Globals>()?;
    if globals.config.is_some() || globals.port.is_some() {
        return Err(super::usage(
            "The service serves the channel's default settings, so service commands take no \
             --config or --port. Set [endpoint] port in the channel's config.toml instead.",
        ));
    }
    let Some(manager) = Manager::for_platform() else {
        return Err(Stop::Unsupported.into_error(&[]));
    };
    let dirs = Client::dirs(ctx)?;
    let mut service_dirs = ServiceDirs::from_environment().map_err(local)?;
    let runner = ProcessRunner;
    // The unit goes where the manager reads units, which its own
    // environment decides; the definition still pins this command's bases.
    let probed = Control::new(&runner, manager, service_dirs.definition(manager)).probe();
    if let Ok(Some(config_home)) = &probed {
        service_dirs = service_dirs
            .with_manager_config_home(config_home)
            .map_err(local)?;
    }
    let path = service_dirs.definition(manager);
    let mut control = Control::new(&runner, manager, path.clone());
    let endpoint = client.endpoint(ctx, &globals, &dirs).await?;
    let rendered = rendering(manager, &service_dirs).map_err(local)?;

    if action == Action::Status {
        let status = gather(&mut control, &dirs, &endpoint, &rendered).await;
        return report(client, ctx, action, Done::default(), status, 0).await;
    }

    probed.map_err(|refusal| Stop::from(refusal).into_error(&[]))?;
    let found = definition::inspect(&path, &rendered).map_err(local)?;
    let unit = control
        .state()
        .map_err(|refusal| Stop::from(refusal).into_error(&[]))?;
    let outside_host = match &endpoint {
        Ok(address) if action.starts() && !unit.process.is_running() => {
            probe_host(&dirs, *address).await.serves_explicitly()
        }
        _ => false,
    };
    let facts = Facts {
        found,
        unit,
        outside_host,
    };
    if action == Action::Install && manager == Manager::Launchd {
        definition::prepare_agent_log(&service_dirs).map_err(local)?;
    }
    let mut done = Done::default();
    if let Err(stop) = steps(&mut control, &facts, &rendered, &mut done) {
        return Err(stop.into_error(&done.steps));
    }
    if done.awaits_host {
        // Settings that do not resolve leave no address to verify, and the
        // host refuses them too: no verified host, as doctor reports it.
        let verified = match &endpoint {
            Ok(address) => {
                let within = globals.timeout.unwrap_or(VERIFY_WITHIN);
                await_host(&mut control, &dirs, *address, within).await
            }
            Err(settings) => Err(Stop::Unverified(format!(
                "No verified host can be asked: {settings}"
            ))),
        };
        if let Err(stop) = verified {
            return Err(stop.into_error(&done.steps));
        }
    }
    let code = if done.conflict { 22 } else { 0 };
    let status = gather(&mut control, &dirs, &endpoint, &rendered).await;
    report(client, ctx, action, done, status, code).await
}

/// The definition this executable would write now.
fn rendering(manager: Manager, dirs: &ServiceDirs) -> Result<String, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("Could not resolve this executable's path: {error}"))?;
    definition::render(manager, &executable, dirs).map_err(|error| error.to_string())
}

async fn report<I>(
    client: &Client,
    ctx: &Context<I, ValueResult<Report>>,
    action: Action,
    done: Done,
    status: Status,
    code: u8,
) -> Result<(), Error> {
    ctx.out
        .results(Report {
            action,
            steps: done.steps,
            notice: done.notice,
            status,
        })
        .await?;
    client.finish(ctx, code).await
}

/// The service's facts as they stand, read only.
async fn gather(
    control: &mut Control<'_>,
    dirs: &ConfigDirs,
    endpoint: &Result<SocketAddr, SettingsError>,
    rendered: &str,
) -> Status {
    let definition = DefinitionCheck {
        path: control.definition().to_string_lossy().into_owned(),
        state: match definition::inspect(control.definition(), rendered) {
            Ok(found) => DefinitionState::from(&found),
            Err(error) => DefinitionState::Unreadable {
                reason: error.to_string(),
            },
        },
    };
    let unit = match control.probe().and_then(|_| control.state()) {
        Ok(state) => UnitCheck::Known {
            // launchd starts an agent at login from its file, so with none
            // it starts nothing, whatever its override says.
            enabled: match (control.manager(), &definition.state) {
                (Manager::Launchd, DefinitionState::Absent) => Some(false),
                _ => state.enabled,
            },
            process: state.process.into(),
        },
        Err(refusal) => UnitCheck::Unavailable {
            reason: refusal.message().to_owned(),
        },
    };
    let host = match endpoint {
        Ok(address) => probe_host(dirs, *address).await,
        Err(error) => HostCheck::Unresolved {
            reason: error.to_string(),
        },
    };
    Status {
        manager: control.manager().as_str(),
        service: control.name().to_owned(),
        definition,
        unit,
        host,
    }
}

/// Wait until a verified explicit host serves, while the unit's process
/// runs; stop waiting as soon as the process has ended.
async fn await_host(
    control: &mut Control<'_>,
    dirs: &ConfigDirs,
    address: SocketAddr,
    within: Duration,
) -> Result<(), Stop> {
    let deadline = Instant::now() + within;
    loop {
        if probe_host(dirs, address).await.serves_explicitly() {
            return Ok(());
        }
        if !control.state()?.process.is_running() {
            return Err(Stop::Unverified(format!(
                "{} started and then exited before a verified host answered at {address}. {}",
                control.name(),
                where_it_logs(control)
            )));
        }
        if Instant::now() >= deadline {
            return Err(Stop::Unverified(format!(
                "{} runs, and no verified host answered at {address} within {} s. {}",
                control.name(),
                within.as_secs(),
                where_it_logs(control)
            )));
        }
        tokio::time::sleep(VERIFY_POLL).await;
    }
}

fn where_it_logs(control: &Control) -> String {
    match control.manager() {
        Manager::Systemd => format!(
            "Its log is in the journal: journalctl --user -u {}.",
            control.name()
        ),
        Manager::Launchd => match ServiceDirs::from_environment() {
            Ok(dirs) => format!("Its log is {}.", dirs.agent_log().display()),
            Err(_) => "Its log is service.log in the channel's state directory.".to_owned(),
        },
    }
}

/// One connect-only look at the endpoint: a verified hello with the token
/// file's token, or with no token one bare connect. Never a launch, and
/// never a bearer.
pub(crate) async fn probe_host(dirs: &ConfigDirs, address: SocketAddr) -> HostCheck {
    let shown = address.to_string();
    let tokens = match tokens::read(dirs) {
        Ok(tokens) => tokens,
        Err(error) => {
            return HostCheck::Unresolved {
                reason: super::dispatch::config_error_message(&error, dirs),
            };
        }
    };
    if tokens.dialer_token().is_none() {
        return match tokio::time::timeout(DIAL_BOUND, hello::knock(address)).await {
            Ok(Err(_)) => HostCheck::Absent { address: shown },
            _ => HostCheck::Unverifiable {
                address: shown,
                reason: "something listens there, and the token file holds no token to verify \
                         it with"
                    .to_owned(),
            },
        };
    }
    let channel = norn_config::Channel::COMPILED.into();
    match tokio::time::timeout(DIAL_BOUND, hello::dial(address, channel, &tokens)).await {
        Ok(Ok(verified)) => {
            let facts = verified.answer().facts();
            HostCheck::Verified {
                address: shown,
                build: facts.build().to_owned(),
                launch: facts.launch(),
                draining: facts.state() == HelloState::Draining,
            }
        }
        Ok(Err(HelloFailure::Connect { error, .. }))
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            HostCheck::Absent { address: shown }
        }
        Ok(Err(failure)) => HostCheck::Unverifiable {
            address: shown,
            reason: failure.to_string(),
        },
        Err(_) => HostCheck::Unverifiable {
            address: shown,
            reason: "the hello was not answered in time".to_owned(),
        },
    }
}

// ---- human view ---------------------------------------------------------

fn reported(report: &Report, ctx: &ViewContext) -> Result<String, Error> {
    let status = &report.status;
    let mut text = String::new();
    if report.action != Action::Status {
        let steps: Vec<&str> = report.steps.iter().map(|step| step.words()).collect();
        text.push_str(&if steps.is_empty() {
            format!("Service {}: nothing to change.\n\n", report.action.name())
        } else {
            format!(
                "Service {}: {}.\n\n",
                report.action.name(),
                steps.join(", ")
            )
        });
    }
    let entries = [
        (
            "service",
            format!("{} ({})", literal(&status.service), status.manager),
        ),
        ("definition", definition_words(&status.definition)),
        ("at login", login_words(&status.unit)),
        ("process", process_words(&status.unit)),
        ("host", host_words(&status.host)),
    ];
    text.push_str(&super::check::block(&entries, ctx)?);
    if let Some(notice) = &report.notice {
        text.push_str(&format!("\n{}\n", literal(notice)));
    }
    Ok(text)
}

fn definition_words(check: &DefinitionCheck) -> String {
    let path = literal(&check.path);
    match &check.state {
        DefinitionState::Current => format!("{path} (installed)"),
        DefinitionState::Stale => format!(
            "{path} (installed for another executable or directories: run norn service install)"
        ),
        DefinitionState::Absent => format!("{path} (not installed)"),
        DefinitionState::OtherInstallation { config_home } => format!(
            "{path} (another installation's, serving the config base {})",
            literal(config_home)
        ),
        DefinitionState::Foreign => format!("{path} (not written by norn)"),
        DefinitionState::Newer { format } => {
            format!("{path} (format {format}, from a newer build)")
        }
        DefinitionState::Unreadable { reason } => {
            format!("{path} (unreadable: {})", literal(reason))
        }
    }
}

fn login_words(unit: &UnitCheck) -> String {
    match unit {
        UnitCheck::Known {
            enabled: Some(true),
            ..
        } => "enabled".to_owned(),
        UnitCheck::Known {
            enabled: Some(false),
            ..
        } => "not enabled".to_owned(),
        UnitCheck::Known { enabled: None, .. } | UnitCheck::Unavailable { .. } => {
            "unknown".to_owned()
        }
    }
}

fn process_words(unit: &UnitCheck) -> String {
    match unit {
        UnitCheck::Known { process, .. } => match process {
            ProcessCheck::Running { pid: Some(pid) } => format!("running (pid {pid})"),
            ProcessCheck::Running { pid: None } => "running".to_owned(),
            ProcessCheck::Changing => "starting or stopping".to_owned(),
            ProcessCheck::Stopped => "stopped".to_owned(),
            ProcessCheck::Failed => "failed".to_owned(),
        },
        UnitCheck::Unavailable { reason } => format!("unknown: {}", literal(reason)),
    }
}

fn host_words(host: &HostCheck) -> String {
    match host {
        HostCheck::Verified {
            address,
            build,
            launch,
            draining,
        } => format!(
            "verified {} host at {address}, build {}{}",
            match launch {
                HelloLaunch::Explicit => "explicit",
                HelloLaunch::Auto => "background",
            },
            literal(build),
            if *draining { ", draining" } else { "" }
        ),
        HostCheck::Absent { address } => format!("none answering at {address}"),
        HostCheck::Unverifiable { address, reason } => {
            format!("unverified at {address}: {}", literal(reason))
        }
        HostCheck::Unresolved { reason } => format!("unknown: {}", literal(reason)),
    }
}
