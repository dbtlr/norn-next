//! `norn doctor`: the installation half this client checks on its own
//! machine surface, beside the registry half the host answers.
//!
//! **Read only, and never a launch.** `doctor` looks at the channel's config
//! directory, token file and host log without creating any of them (the log
//! check is where a log-open failure is told after a failed machine command,
//! which prints one stderr line), then dials the
//! endpoint connect-only ([`Reach::ConnectOnly`]) whatever the options: a
//! host that is not running is a finding, not something to start so that the
//! check passes. A verified connection carries one `doctor_registry`
//! request, a read. Nothing here changes a registration, a token or a vault,
//! and a diagnosis takes no `--vault`. `--recover-audit` asks for something
//! else, and is the only part that changes anything ([`recovery`]).
//!
//! **Two reports.** The JSON answer is
//! `{"installation":{…},"registry":{…}}`. The registry half is either
//! `{"state":"reported","report":…}`, holding the host's report exactly as
//! native and MCP callers read it, or `{"state":"unavailable","reason":…}`
//! saying why it was not read. A host refusal keeps its envelope and class
//! beside the reason.
//!
//! **The exit follows the registry half.** A reported registry exits 0,
//! whatever problems it names: the operator asked what stands and was told.
//! An unreachable host or an unresolved endpoint exits 24 with the whole
//! report on stdout, and a host refusal exits as its class does. Model and
//! weight checks belong with the real-model runtime, not here.

use std::time::Instant;

use loomcli_core::{Command, Context, Error, FailureFacts, ValueResult, ViewContext};
use norn_config::machine::host_log::{HostLog, LogPresence};
use norn_config::machine::tokens::{self, Presence};
use norn_config::machine::{ConfigDirectory, config_directory};
use norn_config::{ConfigDirs, StateDir};
use norn_console::{
    CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, literal, record_set, report_views,
    section, tally,
};
use norn_wire::{
    DoctorRegistryParams, DoctorRegistryReport, EngineHealth, EngineSection, EngineStatus,
    ErrorEnvelope, FaultClass, Freshness, HelloLaunch, RegistryProblem, RegistrySanity, RollUp,
    Verb,
};
use serde::Serialize;
use serde_json::json;

use super::Globals;
use super::check::{block, finding_warning};
use super::connect::Reach;
use super::dispatch::{self, Client, Effect, Unreachable};
use super::vault::{data, engine_stopped_text, follow_up, roll_up_lines};

mod recovery;

/// What the command answered: the diagnosis, or what a recovery came to.
/// Machine output is either one alone.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum Answer {
    Diagnosis(Box<Doctor>),
    Recovery(norn_wire::VaultRecoverAuditReport),
}

/// The composite answer: what this machine holds, and what the host said.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Doctor {
    installation: Installation,
    registry: RegistryHalf,
}

#[derive(Clone, Debug, Serialize)]
struct Installation {
    config_directory: DirectoryCheck,
    token_file: TokenCheck,
    host_log: LogCheck,
    endpoint: EndpointCheck,
    /// Something holds the endpoint that no token here can verify, so no
    /// host this installation starts would get the port. Its words are in
    /// the endpoint's reason.
    #[serde(skip)]
    held_unverified: bool,
    /// The command prefix a next step in the registry half starts with, so
    /// it reaches this host (`Globals::invocation`).
    #[serde(skip)]
    invocation: Option<String>,
}

/// The channel's config directory and what stands at its name.
#[derive(Clone, Debug, Serialize)]
struct DirectoryCheck {
    path: String,
    #[serde(flatten)]
    state: DirectoryState,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DirectoryState {
    Present,
    Absent,
    NotADirectory,
    Refused { reason: String },
}

/// Whether the token file carries a token to dial with. Never a secret.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum TokenCheck {
    Absent,
    Empty,
    Ready,
    Refused { reason: String },
}

/// Whether the private log an auto-launched host writes could be opened. It
/// is where a log-open failure stays discoverable after a machine command
/// that launched a host failed, since that failure prints one stderr line.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum LogCheck {
    Usable {
        path: String,
    },
    /// The state directory or the log is not made yet, and a launch could
    /// make it: a first run, and no fault.
    NotCreatedYet {
        path: String,
    },
    Unusable {
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        reason: String,
    },
}

/// Whether a verified host of this build answers at the endpoint.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum EndpointCheck {
    Verified {
        address: String,
        build: String,
        launch: HelloLaunch,
    },
    Unavailable {
        address: String,
        reason: String,
    },
    /// The settings could not be read, so no endpoint is known.
    Unresolved {
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum RegistryHalf {
    Reported {
        report: DoctorRegistryReport,
    },
    Unavailable {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<ErrorEnvelope>,
        #[serde(skip_serializing_if = "Option::is_none")]
        class: Option<FaultClass>,
    },
}

impl RegistryHalf {
    fn unavailable(reason: impl Into<String>) -> Self {
        RegistryHalf::Unavailable {
            reason: reason.into(),
            error: None,
            class: None,
        }
    }
}

const UNREACHED: &str = "The registry is read from a running host, and no verified host \
    answered. doctor never starts one.";
const UNRESOLVED: &str = "The settings could not be read, so no host was asked.";

impl DirectoryCheck {
    fn of(dirs: &ConfigDirs) -> Self {
        DirectoryCheck {
            path: dirs.config_dir().to_string_lossy().into_owned(),
            state: match config_directory(dirs) {
                Ok(ConfigDirectory::Present) => DirectoryState::Present,
                Ok(ConfigDirectory::Absent) => DirectoryState::Absent,
                Ok(ConfigDirectory::NotADirectory) => DirectoryState::NotADirectory,
                Err(error) => DirectoryState::Refused {
                    reason: dispatch::config_error_message(&error, dirs),
                },
            },
        }
    }
}

impl TokenCheck {
    fn of(dirs: &ConfigDirs) -> Self {
        match tokens::presence(dirs) {
            Ok(Presence::Absent) => TokenCheck::Absent,
            Ok(Presence::Empty) => TokenCheck::Empty,
            Ok(Presence::Ready) => TokenCheck::Ready,
            Err(error) => TokenCheck::Refused {
                reason: dispatch::config_error_message(&error, dirs),
            },
        }
    }
}

impl LogCheck {
    /// Asks what a launch would, creating nothing ([`HostLog::inspect`]).
    fn of_environment() -> Self {
        match StateDir::from_environment() {
            Ok(state) => {
                let path = HostLog::path(&state).to_string_lossy().into_owned();
                match HostLog::inspect(&state) {
                    Ok(LogPresence::Present) => LogCheck::Usable { path },
                    Ok(LogPresence::NotMadeYet) => LogCheck::NotCreatedYet { path },
                    Err(error) => LogCheck::Unusable {
                        path: Some(path),
                        reason: error.to_string(),
                    },
                }
            }
            Err(error) => LogCheck::Unusable {
                path: None,
                reason: error.to_string(),
            },
        }
    }
}

/// Why a diagnosis takes no `--vault`.
const NO_VAULT: &str = "It reads the whole installation.";

pub(super) fn command(client: Client) -> Command<recovery::Doctor, ValueResult<Answer>> {
    Command::new("doctor")
        .description("Check this installation and report the registry's health.")
        .extend([HELP_COMMAND.value(
            HelpCommandFacts::new()
                .details(
                    "Checks the config directory, the token file, the host log and whether a verified \
                     host answers at the endpoint, then shows the host's registry report. \
                     With no host running, the installation checks still answer and the \
                     registry report says why it is unavailable (exit 24). Without \
                     --recover-audit, doctor never starts a host, changes nothing and takes no \
                     --vault.\n\n\
                     --recover-audit --vault NAME checks the whole audit history of a vault \
                     whose writes are refused, saves what the host still knows, and accepts \
                     writes again if the history is whole. Correct the cause, or put a backup \
                     back, first. --start-new shows what replacing a damaged or lost history \
                     would mean, and changes nothing without --approve and the token it shows. \
                     No recovery writes to a note or deletes a history's file. \
                     See norn --help for global options.",
                )
                .examples([
                    CommandExample::new("doctor"),
                    CommandExample::new("doctor --format json"),
                    CommandExample::new("doctor --recover-audit --vault notes"),
                ]),
        )])
        .inputs::<recovery::Doctor>()
        .result(report_views(answered, Answer::clone))
        .action(move |ctx: Context<recovery::Doctor, ValueResult<Answer>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                if let Some(params) = ctx.inputs.recovery()? {
                    let report = recovery::run(&client, &ctx, &globals, &params).await?;
                    ctx.out.results(Answer::Recovery(report)).await?;
                    return client.finish(&ctx, 0).await;
                }
                let (doctor, code) = diagnose(&client, &ctx, &globals).await?;
                ctx.out.results(Answer::Diagnosis(Box::new(doctor))).await?;
                client.finish(&ctx, code).await?;
                Ok(())
            }
        })
}

/// Run every check, then ask a verified host for the registry half.
async fn diagnose<I, R>(
    client: &Client,
    ctx: &Context<I, R>,
    globals: &Globals,
) -> Result<(Doctor, u8), Error> {
    let began = Instant::now();
    let dirs = Client::dirs(ctx)?;
    let config_directory = DirectoryCheck::of(&dirs);
    let token_file = TokenCheck::of(&dirs);
    let host_log = LogCheck::of_environment();
    let installation = |endpoint, held_unverified| Installation {
        config_directory,
        token_file,
        host_log,
        endpoint,
        held_unverified,
        invocation: globals.invocation(),
    };
    let address = match client.endpoint(ctx, globals, &dirs).await? {
        Ok(address) => address,
        Err(settings) => {
            return Ok(installation(
                EndpointCheck::Unresolved {
                    reason: settings.to_string(),
                },
                false,
            )
            .unavailable(UNRESOLVED));
        }
    };
    let mut link = match client
        .open(ctx, globals, began, dirs, address, Reach::ConnectOnly)
        .await
    {
        Ok(link) => link,
        Err(Unreachable::Local(error)) => return Err(error),
        Err(Unreachable::Host(reason, _)) => {
            return Ok(installation(
                EndpointCheck::Unavailable {
                    address: address.to_string(),
                    reason: reason.message,
                },
                reason.unverifiable,
            )
            .unavailable(UNREACHED));
        }
    };
    let facts = link.facts();
    let verified = installation(
        EndpointCheck::Verified {
            address: address.to_string(),
            build: facts.build().to_owned(),
            launch: facts.launch(),
        },
        false,
    );
    verified.with_registry(
        link.answer(
            Verb::DoctorRegistry,
            &DoctorRegistryParams::new(),
            None,
            Effect::Reads,
        )
        .await,
    )
}

impl Installation {
    fn unavailable(self, reason: &str) -> (Doctor, u8) {
        (
            Doctor {
                installation: self,
                registry: RegistryHalf::unavailable(reason),
            },
            24,
        )
    }

    // A lost registry reply does not undo the completed endpoint check.
    fn with_registry(
        self,
        answer: Result<Result<DoctorRegistryReport, ErrorEnvelope>, Error>,
    ) -> Result<(Doctor, u8), Error> {
        let (registry, code) = match answer {
            Ok(Ok(report)) => (RegistryHalf::Reported { report }, 0),
            Ok(Err(error)) => {
                let code = dispatch::exit(&error, Effect::Reads);
                let registry = RegistryHalf::Unavailable {
                    reason: error.message().to_owned(),
                    class: Some(error.fault_class()),
                    error: Some(error),
                };
                (registry, code)
            }
            Err(error) => {
                let Some(failure) = error.downcast_failure::<dispatch::Unavailable>() else {
                    return Err(error);
                };
                return Ok(self.unavailable(failure.message()));
            }
        };
        Ok((
            Doctor {
                installation: self,
                registry,
            },
            code,
        ))
    }
}

// ---- human view ---------------------------------------------------------

fn answered(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    match answer {
        Answer::Diagnosis(doctor) => diagnosed(doctor, ctx),
        Answer::Recovery(report) => recovery::told(report, ctx),
    }
}

fn diagnosed(doctor: &Doctor, ctx: &ViewContext) -> Result<String, Error> {
    let installation = &doctor.installation;
    let directory = &installation.config_directory;
    let entries = [
        (
            "Config directory",
            format!(
                "{} ({})",
                literal(&directory.path),
                directory_words(&directory.state)
            ),
        ),
        (
            "Token file",
            token_words(&installation.token_file, installation.held_unverified),
        ),
        ("Host log", log_words(&installation.host_log)),
        ("Endpoint", endpoint_words(&installation.endpoint)),
    ];
    let mut text = section("Installation", ctx)?;
    text.push_str(&block(&entries, ctx)?);
    text.push('\n');
    text.push_str(&section("Registry", ctx)?);
    text.push_str(&registry_text(
        &doctor.registry,
        installation.invocation.as_deref(),
        ctx,
    )?);
    Ok(text)
}

fn directory_words(state: &DirectoryState) -> String {
    match state {
        DirectoryState::Present => "present".to_owned(),
        DirectoryState::Absent => "absent".to_owned(),
        DirectoryState::NotADirectory => "not a directory".to_owned(),
        DirectoryState::Refused { reason } => format!("refused: {}", literal(reason)),
    }
}

/// The token file in words. Where something else already holds the
/// endpoint, a host this installation starts would not get the port, so the
/// words do not promise that one writes the first token.
fn token_words(check: &TokenCheck, held_unverified: bool) -> String {
    match check {
        TokenCheck::Absent if held_unverified => "absent".to_owned(),
        TokenCheck::Absent => {
            "absent: the host writes the first token when it first starts".to_owned()
        }
        TokenCheck::Empty => "present, holding no token".to_owned(),
        TokenCheck::Ready => "present, holding a token to connect with".to_owned(),
        TokenCheck::Refused { reason } => format!("refused: {}", literal(reason)),
    }
}

fn log_words(check: &LogCheck) -> String {
    match check {
        LogCheck::Usable { path } => format!("{} (usable)", literal(path)),
        LogCheck::NotCreatedYet { path } => {
            format!(
                "{} (not created yet: the first launch makes it)",
                literal(path)
            )
        }
        LogCheck::Unusable {
            path: Some(path),
            reason,
        } => format!("{} (unusable: {})", literal(path), literal(reason)),
        LogCheck::Unusable { path: None, reason } => format!("unusable: {}", literal(reason)),
    }
}

fn endpoint_words(check: &EndpointCheck) -> String {
    match check {
        EndpointCheck::Verified {
            address,
            build,
            launch,
        } => {
            let started = match launch {
                HelloLaunch::Explicit => "started explicitly",
                HelloLaunch::Auto => "started automatically",
            };
            format!(
                "{} answers: a verified host, {started}, build {}",
                literal(address),
                literal(build)
            )
        }
        EndpointCheck::Unavailable { address, reason } => {
            format!("{} unavailable: {}", literal(address), literal(reason))
        }
        EndpointCheck::Unresolved { reason } => {
            format!(
                "unresolved: {}",
                norn_console::literal_text(reason.trim_end())
            )
        }
    }
}

/// The registry half: the vaults by state, the engines, whether the registry
/// is in order, then a warning line for each thing that wants attention.
fn registry_text(
    registry: &RegistryHalf,
    command: Option<&str>,
    ctx: &ViewContext,
) -> Result<String, Error> {
    let report = match registry {
        RegistryHalf::Reported { report } => report,
        RegistryHalf::Unavailable { reason, class, .. } => {
            let class = class
                .map(|class| format!(" ({})", json!(class).as_str().unwrap_or_default()))
                .unwrap_or_default();
            return Ok(format!("Report unavailable{class}: {}\n", literal(reason)));
        }
    };
    let mut text = vaults_by_state(&report.roll_up, ctx);
    let engines: Vec<Entries> = report
        .engines
        .iter()
        .map(|engine| engine_entries(engine, command))
        .collect();
    text.push('\n');
    text.push_str(&record_set("name", &engines, ctx)?);
    let problems: &[RegistryProblem] = match &report.registry {
        RegistrySanity::Sound { .. } => {
            text.push_str("Registry: sound\n");
            &[]
        }
        RegistrySanity::Problems { problems, .. } => problems,
        other => {
            text.push_str(&format!("Registry: {}\n", data(&json!(other))));
            &[]
        }
    };
    for attention in attention(&report.roll_up, command) {
        text.push_str(&format!("Warning: {attention}\n"));
    }
    for problem in problems {
        text.push_str(&format!("Warning: {}\n", problem_text(problem)));
    }
    for finding in &report.machine {
        text.push_str(&finding_warning(finding));
    }
    Ok(text)
}

fn vaults_by_state(roll_up: &RollUp, ctx: &ViewContext) -> String {
    let noun = if roll_up.vaults() == 1 {
        "vault"
    } else {
        "vaults"
    };
    let rows = [
        ("ready", roll_up.ready()),
        ("warming", roll_up.warming()),
        ("untrusted", roll_up.untrusted()),
        ("parked", roll_up.parked()),
        ("unattached", roll_up.unattached()),
    ]
    .map(|(state, count)| (state.to_owned(), count));
    tally(&format!("{} {noun} by state", roll_up.vaults()), &rows, ctx)
}

/// The label `vault status` starts each attention reason with.
const ATTENTION: &str = "Attention: ";

/// Each vault that wants attention, and why, in the words `vault status`
/// uses: one line each, without its label.
fn attention(roll_up: &RollUp, command: Option<&str>) -> Vec<String> {
    roll_up_lines(roll_up, command)
        .lines()
        .filter_map(|line| line.strip_prefix(ATTENTION))
        .map(str::to_owned)
        .collect()
}

fn problem_text(problem: &RegistryProblem) -> String {
    let names = |aliases: &norn_wire::NameSet| {
        aliases
            .names()
            .iter()
            .map(|name| literal(name.as_str()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match problem {
        RegistryProblem::DuplicateRoot { aliases, .. } => {
            format!("duplicate root: {}", names(aliases))
        }
        RegistryProblem::SharedSchema { aliases, .. } => {
            format!("shared schema: {}", names(aliases))
        }
        RegistryProblem::RootUnreadable { name, detail, .. } => format!(
            "root unreadable: {}: {}",
            literal(name.as_str()),
            literal(detail)
        ),
        RegistryProblem::RootMissing { name, .. } => {
            format!("root missing: {}", literal(name.as_str()))
        }
        other => data(&json!(other)),
    }
}

/// One vault's engine: the delivered section and the slot's state in words,
/// then, for a section that could not be read or an engine that stopped
/// itself, the host's words for why and what to do.
fn engine_entries(engine: &EngineHealth, command: Option<&str>) -> Entries {
    let mut notes = Vec::new();
    let section = match &engine.section {
        EngineSection::Undelivered {} => "not delivered".to_owned(),
        EngineSection::Absent {} => "absent".to_owned(),
        EngineSection::Disabled {} => "disabled".to_owned(),
        EngineSection::Enabled {} => "enabled".to_owned(),
        EngineSection::Malformed { detail, .. } => {
            notes.push(format!(
                "The engine section of the vault config could not be read: {}. Fix it, then \
                 run {}.",
                literal(detail).trim_end_matches('.'),
                follow_up(command, "vault reload", &engine.name)
            ));
            "malformed".to_owned()
        }
    };
    let state = match &engine.engine {
        EngineStatus::Off {} => "off".to_owned(),
        EngineStatus::Preparing {} => "preparing".to_owned(),
        EngineStatus::On {
            last_drain_error,
            freshness,
            coverage,
            ..
        } => {
            let mut facts = Vec::new();
            match freshness {
                Some(Freshness::Trailing { generations: 0, .. }) => facts.push("current".into()),
                Some(Freshness::Trailing { generations, .. }) => {
                    facts.push(format!("{generations} generations behind"))
                }
                Some(Freshness::Rescanning { .. }) => facts.push("rescanning".to_owned()),
                Some(other) => facts.push(data(&json!(other))),
                None => {}
            }
            if let Some(coverage) = coverage {
                facts.push(format!(
                    "{} of {} documents embedded",
                    coverage.embedded, coverage.total
                ));
            }
            if let Some(error) = last_drain_error {
                facts.push(format!("last embedding update failed: {}", literal(error)));
            }
            match facts.is_empty() {
                true => "on".to_owned(),
                false => format!("on ({})", facts.join("; ")),
            }
        }
        EngineStatus::SelfDisabled { detail, .. } => {
            notes.push(engine_stopped_text(&literal(detail)));
            "stopped".to_owned()
        }
        other => data(&json!(other)),
    };
    let mut line = format!("section {section}, engine {state}.");
    for note in notes {
        line.push(' ');
        line.push_str(&note);
    }
    vec![
        ("name".to_owned(), literal(engine.name.as_str())),
        ("state".to_owned(), line),
    ]
}

#[cfg(test)]
mod tests {
    use loomcli_testing::{ViewValues, view_context};
    use serde_json::Value;

    use super::*;

    fn told(doctor: &Doctor) -> String {
        let context = view_context(ViewValues::new());
        context.plain(&diagnosed(doctor, &context).unwrap())
    }

    fn reported(report: Value) -> RegistryHalf {
        RegistryHalf::Reported {
            report: serde_json::from_value(report).unwrap(),
        }
    }

    const INSTALLATION: &str = "Installation\n\
         Config directory  /test/config/norn\\u001b[31m (absent)\n\
         Token file        absent: the host writes the first token when it first starts\n\
         Host log          /test/state/norn/serve.log (not created yet: the first launch makes it)\n\
         Endpoint          127.0.0.1:47001 unavailable: no host is listening\n\
         \n\
         Registry\n";

    #[test]
    fn an_unreached_registry_is_a_status_line_in_place_of_its_tally() {
        assert_eq!(
            told(&unreached()),
            format!("{INSTALLATION}Report unavailable: {UNREACHED}\n")
        );
    }

    #[test]
    fn a_sound_registry_is_a_tally_the_engines_and_a_result_line() {
        let registry = reported(json!({
            "roll_up": {"vaults": 1, "ready": 1, "warming": 0, "untrusted": 0, "parked": 0,
                "unattached": 0, "attention": []},
            "registry": {"state": "sound"},
            "engines": [{"name": "notes", "section": {"state": "undelivered"},
                "engine": {"state": "off"}}],
        }));
        assert_eq!(
            told(&Doctor {
                registry,
                ..unreached()
            }),
            format!(
                "{INSTALLATION}  1 vault by state\n\
                 \x20   ready       ··········  1\n\
                 \x20   warming     ··········  0\n\
                 \x20   untrusted   ··········  0\n\
                 \x20   parked      ··········  0\n\
                 \x20   unattached  ··········  0\n\
                 \n\
                 name   notes\n\
                 state  section not delivered, engine off.\n\
                 \n\
                 1 record\n\
                 Registry: sound\n"
            )
        );
    }

    /// Everything that wants attention is a warning line under the count, and
    /// a registry with a problem has no line that calls it sound.
    #[test]
    fn attention_problems_and_machine_findings_are_warning_lines() {
        let registry = reported(json!({
            "roll_up": {"vaults": 2, "ready": 2, "warming": 0, "untrusted": 0, "parked": 0,
                "unattached": 0, "attention": [
                    {"attention": "engine_self_disabled", "name": "notes", "detail": "gone"}]},
            "registry": {"state": "problems", "problems": [
                {"problem": "root_missing", "name": "work"}]},
            "engines": [],
            "machine": [{"level": "refusal", "subject": "transitions", "path": "/c/t.toml",
                "message": "the ledger is unreadable", "remedy": "remove the file"}],
        }));
        let text = told(&Doctor {
            registry,
            ..unreached()
        });
        let (_, closing) = text.split_once("\n\n0 records\n").expect(&text);
        assert_eq!(
            closing,
            "Warning: notes: search engine stopped. The search engine took itself out of \
             service: gone. Searches use the full-text index alone. See the host log for the \
             cause.\n\
             Warning: root missing: work\n\
             Warning: refused (transitions): the ledger is unreadable (at /c/t.toml); next: \
             remove the file\n"
        );
    }

    fn unreached() -> Doctor {
        Doctor {
            installation: Installation {
                config_directory: DirectoryCheck {
                    path: "/test/config/norn\u{1b}[31m".to_owned(),
                    state: DirectoryState::Absent,
                },
                token_file: TokenCheck::Absent,
                host_log: LogCheck::NotCreatedYet {
                    path: "/test/state/norn/serve.log".to_owned(),
                },
                endpoint: EndpointCheck::Unavailable {
                    address: "127.0.0.1:47001".to_owned(),
                    reason: "no host is listening".to_owned(),
                },
                held_unverified: false,
                invocation: Some("norn --port 47001".to_owned()),
            },
            registry: RegistryHalf::unavailable(UNREACHED),
        }
    }

    /// The machine shape: two halves, each tagged by state, with no field a
    /// reachable host would fill.
    #[test]
    fn an_unreached_host_is_two_tagged_halves() {
        let value = serde_json::to_value(unreached()).unwrap();
        assert_eq!(
            value,
            json!({
                "installation": {
                    "config_directory": {"path": "/test/config/norn\u{1b}[31m", "state": "absent"},
                    "token_file": {"state": "absent"},
                    "host_log": {"state": "not_created_yet", "path": "/test/state/norn/serve.log"},
                    "endpoint": {
                        "state": "unavailable",
                        "address": "127.0.0.1:47001",
                        "reason": "no host is listening",
                    },
                },
                "registry": {"state": "unavailable", "reason": UNREACHED},
            })
        );
    }

    #[test]
    fn losing_the_registry_reply_preserves_the_completed_installation_checks() {
        let installation = Installation {
            endpoint: EndpointCheck::Verified {
                address: "127.0.0.1:47001".to_owned(),
                build: "local".to_owned(),
                launch: HelloLaunch::Explicit,
            },
            ..unreached().installation
        };
        let lost = dispatch::unavailable("The doctor_registry answer was lost.");
        let (doctor, code) = installation.with_registry(Err(lost)).unwrap();
        let report = json!(doctor);
        assert_eq!(code, 24);
        assert_eq!(report["installation"]["endpoint"]["state"], "verified");
        assert_eq!(report["registry"]["state"], "unavailable");
        assert_eq!(
            report["registry"]["reason"],
            "The doctor_registry answer was lost."
        );
    }

    /// A token file with no token promises a first token only where a host
    /// this installation starts could get the port.
    #[test]
    fn an_absent_token_promises_nothing_where_the_endpoint_is_held() {
        assert_eq!(token_words(&TokenCheck::Absent, true), "absent");
        assert!(token_words(&TokenCheck::Absent, false).contains("first token"));
    }

    #[test]
    fn an_unusable_log_names_its_path_and_reason_in_both_reports() {
        let check = LogCheck::Unusable {
            path: Some("/state/norn/serve.log".to_owned()),
            reason: "too open".to_owned(),
        };
        assert_eq!(
            json!(check),
            json!({"state": "unusable", "path": "/state/norn/serve.log", "reason": "too open"})
        );
        let words = log_words(&check);
        assert!(words.contains("/state/norn/serve.log") && words.contains("too open"));
    }

    #[test]
    fn problems_and_engines_render_as_data() {
        let name = |text: &str| norn_wire::VaultName::new(text).unwrap();
        let missing = problem_text(&RegistryProblem::root_missing(name("notes")));
        assert_eq!(missing, "root missing: notes");
        let unreadable = problem_text(&RegistryProblem::root_unreadable(
            name("notes"),
            "denied\u{1b}[2J",
        ));
        assert!(!unreadable.contains('\u{1b}'), "{unreadable:?}");
        let engine = |value: serde_json::Value| {
            let engine = serde_json::from_value(value).unwrap();
            let entries = engine_entries(&engine, Some("norn --port 47001"));
            assert_eq!(entries[0], ("name".to_owned(), "notes".to_owned()));
            entries[1].1.clone()
        };
        let line = engine(json!({
            "name": "notes",
            "section": {"state": "malformed", "detail": "bad key."},
            "engine": {"state": "self_disabled", "detail": "gone"},
        }));
        assert!(
            line.starts_with("section malformed, engine stopped. "),
            "{line}"
        );
        for words in [
            "could not be read: bad key. Fix it, then run norn --port 47001 vault reload --vault notes.",
            "out of service: gone.",
        ] {
            assert!(line.contains(words), "{words}: {line}");
        }
        assert!(!line.contains('{'), "{line}");
        let line = engine(json!({
            "name": "notes",
            "section": {"state": "enabled"},
            "engine": {
                "state": "on",
                "last_drain_error": "sidecar\u{1b}[2J",
                "freshness": {"state": "trailing", "generations": 3},
                "coverage": {"embedded": 2, "total": 5},
            },
        }));
        assert!(
            line.starts_with(
                "section enabled, engine on (3 generations behind; 2 of 5 \
                 documents embedded; last embedding update failed: sidecar"
            ),
            "{line}"
        );
        assert!(!line.contains('\u{1b}') && !line.contains('{'), "{line:?}");
    }
}
