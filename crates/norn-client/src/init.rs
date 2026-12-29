//! `norn init`: set up a vault, registering its directory first when no
//! registration contains it.
//!
//! **A registered vault takes the plan approval flow.** Init sends the host's
//! `init` once to preview or, under `--yes`, to apply directly. Interactive
//! confirmation sends the same request again with the preview's approval, so
//! the host lands that exact starter or refuses with the one it would write
//! now. `already_set_up` and `schema_elsewhere` need no
//! confirmation and write nothing.
//!
//! **An unregistered directory is set up in two requests.** A dry run, or an
//! unflagged init that cannot prompt, previews the setup: the directory, the
//! host's suggested name and the exact command, with the schema unevaluated
//! and nothing registered. `--yes` registers under `--name`, exactly, or the
//! suggestion; an interactive init asks once for the name after saying that
//! accepting registers the directory and creates the starter schema if none
//! stands. Only after the registration succeeds does init initialize the
//! registration it made, by its pinned address. If init fails, the report
//! retains the registration. A definite refusal can offer a retry. A lost
//! answer calls for inspection. Nothing is retried automatically.
//!
//! A resolution the host refuses is that refusal, never a setup preview.

use loomcli_core::{
    Command, Context, Error, Failure, FatalError, Inputs, Issue, ValidationContext, Validator,
    ValueResult, ViewContext,
};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, exact_json, literal, record};
use norn_wire::{
    ApplyMode, Directory, ErrorDetail, ErrorEnvelope, FaultClass, InitParams, InitReport,
    RegisterParams, RegisterReport, Registration, ResolveParams, ResolveReport, ResolvedPlan,
    VaultAddress, VaultName, VaultRoot, Verb,
};
use serde::Serialize;

use crate::dispatch::{self, Client, Effect, Link};
use crate::plan::{self, Approval, Decision};
use crate::select::{self, VaultOption};
use crate::{Globals, usage};

const NEXT: &str = "Next: have your agent turn the schema's commented hints into declarations.";
/// What accepting a setup does, after the word "Accepting" or beside it.
const ACCEPTING: &str = "registers the directory and creates a starter schema if none exists";

#[derive(Inputs)]
pub(super) struct Init {
    /// Register an unregistered directory under exactly this name instead of
    /// the suggested one.
    #[option]
    name: Option<String>,
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    approval: Approval,
}

/// Machine output is the host's init report for a registered vault, or the
/// setup stages for a directory init registered. The skipped fields serve
/// the human view.
#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct Answer {
    #[serde(skip)]
    name: Option<VaultName>,
    #[serde(skip)]
    mode: ApplyMode,
    #[serde(skip)]
    invocation: Option<String>,
    body: Body,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Body {
    Vault(InitReport),
    Setup(Box<Stage>),
}

/// What setting up an unregistered directory came to.
#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
enum Stage {
    /// Nothing was registered or written.
    SetupPreview(Preview),
    /// The prompt was declined. Nothing was registered or written.
    Declined(Preview),
    /// Registered, then initialized by the registration made.
    SetUp {
        register: RegisterReport,
        init: InitReport,
    },
    /// Preserve the original registration report even if the name has
    /// changed hands or the second request had no answer.
    Registered {
        register: RegisterReport,
        #[serde(skip_serializing_if = "Option::is_none")]
        init_refused: Option<Refused>,
        retry: Option<String>,
    },
}

#[derive(Serialize)]
struct Preview {
    directory: Directory,
    resolution: ResolveReport,
    name: VaultName,
    /// The schema is read only once the directory is registered.
    schema: &'static str,
    command: Option<String>,
}

#[derive(Serialize)]
struct Refused {
    error: ErrorEnvelope,
    class: FaultClass,
}

impl Refused {
    /// A retry by name could now write to a different directory.
    fn selection_lost(&self) -> bool {
        matches!(
            self.error.detail(),
            ErrorDetail::RegistrationChanged { .. } | ErrorDetail::UnknownVault { .. }
        )
    }
}

type Output = ValueResult<Answer>;

pub(super) fn command(client: Client) -> Command<Init, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "Run inside the directory, use -C DIR, or select a registered vault with --vault \
            NAME. A registered vault gets a starter schema at .norn/schema.yaml when none \
            stands; an existing schema or a registered schema file is never written. An \
            unregistered directory is registered first, under --name or the host's suggested \
            name, after one prompt or with --yes; a dry run or a run without a terminal only \
            previews the setup. {} {NEXT} See norn --help for global options.",
            plan::HELP
        ))
        .examples([
            CommandExample::new("init --dry-run"),
            CommandExample::new("-C notes init --yes --name notes"),
            CommandExample::new("init --vault notes --yes"),
        ]);
    Command::new("init")
        .description("Set up a vault with a starter schema, registering it first if needed.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Init>()
        .result(norn_console::report_views(human, exact_json))
        .action(move |ctx: Context<Init, Output>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let explicit = ctx
                    .inputs
                    .name
                    .as_deref()
                    .map(|name| VaultName::new(name).map_err(|e| usage(literal(&e.to_string()))))
                    .transpose()?;
                let named = ctx.inputs.vault.named()?;
                if named.is_some() && explicit.is_some() {
                    return Err(usage(
                        "--name registers a directory and --vault selects a registration. \
                         Remove one of them.",
                    ));
                }
                let directory = match named {
                    Some(_) => None,
                    None => Some(select::directory(&ctx, &globals)?),
                };
                let mut link = client.connect(&ctx, &globals).await?;
                let vault = match (named, directory) {
                    (Some(name), _) => VaultAddress::name(name),
                    (None, Some(directory)) => {
                        let resolution: ResolveReport = link
                            .call(
                                Verb::VaultResolve,
                                &ResolveParams::new(directory.clone()),
                                None,
                                Effect::Reads,
                            )
                            .await?;
                        match resolution {
                            ResolveReport::Registered { registration, .. } => {
                                if let Some(name) = &explicit
                                    && *name != registration.name
                                {
                                    return Err(registered_as(&directory, &registration));
                                }
                                VaultAddress::resolved(registration)
                            }
                            ResolveReport::None { .. } => {
                                let setup = Setting {
                                    client: &client,
                                    ctx: &ctx,
                                    globals: &globals,
                                    directory,
                                    explicit,
                                };
                                return setup.run(&mut link, resolution).await;
                            }
                            _ => {
                                return Err(dispatch::unavailable(
                                    "The host answered with a resolution this build cannot read.",
                                ));
                            }
                        }
                    }
                    (None, None) => unreachable!("a directory is read whenever no name is"),
                };
                registered(&client, &ctx, &globals, &mut link, vault).await
            }
        })
}

/// Preview, confirm and apply the starter of a registered vault.
async fn registered(
    client: &Client,
    ctx: &Context<Init, Output>,
    globals: &Globals,
    link: &mut Link<Output>,
    vault: VaultAddress,
) -> Result<(), Error> {
    let approval = &ctx.inputs.approval;
    let mode = approval.mode();
    let report = request(link, InitParams::new(vault.clone(), mode)).await?;
    let mut answer = Answer {
        name: Some(vault.registered_name().clone()),
        mode,
        invocation: globals.invocation(),
        body: Body::Vault(report),
    };
    if let Body::Vault(InitReport::Scaffolded { report, .. }) = &answer.body {
        match approval.decide(ctx, link, &answer, report, human).await? {
            Decision::Report => {}
            Decision::Declined => {
                ctx.out.results(answer).await?;
                return client.finish(ctx, 5).await;
            }
            Decision::Apply(plan) => {
                let approval = plan::approval_of(report)?;
                let params = InitParams::new(vault, ApplyMode::Apply).approving(approval);
                let landed = request_showing(link, params, Some(plan)).await?;
                answer.body = Body::Vault(landed);
                answer.mode = ApplyMode::Apply;
            }
        }
    }
    let code = match &answer.body {
        Body::Vault(report) => reload_exit(report),
        Body::Setup(_) => 0,
    };
    ctx.out.results(answer).await?;
    client.finish(ctx, code).await
}

async fn request(link: &mut Link<Output>, params: InitParams) -> Result<InitReport, Error> {
    request_showing(link, params, None).await
}

/// Send `params`. Where the outcome of the approved `plan` is never learned, it
/// is shown for the caller to inspect the vault by.
async fn request_showing(
    link: &mut Link<Output>,
    params: InitParams,
    plan: Option<&ResolvedPlan>,
) -> Result<InitReport, Error> {
    link.call_submitting(
        Verb::Init,
        &params,
        Some(&params.vault),
        Effect::plan(params.mode),
        plan,
        |error| plan::refusal(Verb::Init, error),
    )
    .await
}

/// Activation may fail after the starter landed. Keep the whole report and
/// signal the refusal through the exit.
fn reload_exit(report: &InitReport) -> u8 {
    match report {
        InitReport::Scaffolded {
            reload_refused: Some(error),
            ..
        } => dispatch::exit(error, Effect::Mutates),
        _ => 0,
    }
}

/// How an unregistered directory's setup was authorized.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Consent {
    Yes,
    Prompted,
}

/// The setup of one unregistered directory.
struct Setting<'a> {
    client: &'a Client,
    ctx: &'a Context<Init, Output>,
    globals: &'a Globals,
    directory: Directory,
    explicit: Option<VaultName>,
}

impl Setting<'_> {
    async fn run(self, link: &mut Link<Output>, resolution: ResolveReport) -> Result<(), Error> {
        let ResolveReport::None { suggested_name, .. } = &resolution else {
            unreachable!("setup runs only for an unregistered directory");
        };
        // Resolution also accepts missing paths. Validate the local working
        // directory before offering setup. The host still admits the root.
        let metadata = tokio::fs::metadata(self.directory.as_path())
            .await
            .map_err(|error| {
                usage(literal(&format!(
                    "Cannot access directory {}: {error}",
                    self.directory.as_str()
                )))
            })?;
        if !metadata.is_dir() {
            return Err(usage(literal(&format!(
                "{} is not a directory.",
                self.directory.as_str()
            ))));
        }
        let suggested = suggested_name.clone();
        let preview = Preview {
            directory: self.directory.clone(),
            name: self.explicit.clone().unwrap_or_else(|| suggested.clone()),
            resolution,
            schema: "not_evaluated",
            command: select::setup_command(
                &self.directory,
                self.globals,
                &["--yes"],
                self.explicit.as_ref(),
            ),
        };
        let approval = &self.ctx.inputs.approval;
        let (mut name, consent) = if approval.yes() {
            (preview.name.clone(), Consent::Yes)
        } else if approval.dry_run() || !self.ctx.interactive {
            return self.report(Stage::SetupPreview(preview), 0).await;
        } else {
            norn_console::preview(self.ctx, &self.answer(Stage::SetupPreview(preview)), human)
                .await?;
            // The JSON preview carries the proposed name, but the person
            // answering the prompt also needs to know what acceptance does.
            if norn_console::machine_view(self.ctx)? {
                self.ctx
                    .out
                    .print(format!("Accepting {ACCEPTING}."))
                    .await?;
            }
            match self.choose(link, &suggested).await? {
                Some(name) => (name, Consent::Prompted),
                None => return self.declined(suggested).await,
            }
        };
        let register = loop {
            let registration = Registration::new(name.clone(), root(&self.directory)?);
            match link
                .answer::<_, RegisterReport>(
                    Verb::VaultRegister,
                    &RegisterParams::new(registration),
                    None,
                    Effect::Mutates,
                )
                .await?
            {
                Ok(report) => break report,
                Err(error) => {
                    // Only a name typed at the prompt is offered again. An
                    // explicit or suggested name under --yes is never replaced.
                    if consent == Consent::Prompted
                        && self.explicit.is_none()
                        && let ErrorDetail::AlreadyServed {
                            suggested_name: Some(suggested_name),
                            ..
                        } = error.detail()
                    {
                        self.ctx.out.warn(literal(error.message())).await?;
                        match self.choose(link, suggested_name).await? {
                            Some(chosen) => {
                                name = chosen;
                                continue;
                            }
                            None => return self.declined(suggested_name.clone()).await,
                        }
                    }
                    return Err(link.refused(
                        Verb::VaultRegister,
                        None,
                        Effect::Mutates,
                        &error,
                        |error| self.taken(error),
                    ));
                }
            }
        };
        // Initialize the registration just made, by its pinned address, so
        // a name reused meanwhile cannot redirect the starter.
        let vault = VaultAddress::resolved(register.registration.clone());
        let params = InitParams::new(vault.clone(), ApplyMode::Apply);
        match link
            .answer::<_, InitReport>(Verb::Init, &params, Some(&vault), Effect::Mutates)
            .await
        {
            Ok(Ok(init)) => {
                let code = reload_exit(&init);
                self.report(Stage::SetUp { register, init }, code).await
            }
            Ok(Err(error)) => {
                let code = dispatch::exit(&error, Effect::Mutates);
                let refused = Refused {
                    class: error.fault_class(),
                    error,
                };
                let retry = self
                    .globals
                    .invocation()
                    .filter(|_| code != 7 && !refused.selection_lost())
                    .map(|command| {
                        let yes = if consent == Consent::Yes {
                            " --yes"
                        } else {
                            ""
                        };
                        format!("{command} --vault {} init{yes}", register.registration.name)
                    });
                self.report(
                    Stage::Registered {
                        register,
                        init_refused: Some(refused),
                        retry,
                    },
                    code,
                )
                .await
            }
            Err(lost) => {
                // Keep the completed stage separate from the single failure
                // diagnostic. Do not flush pending warnings on failure or
                // let a failed output stream mask an uncertain write.
                let partial = self.answer(Stage::Registered {
                    register,
                    init_refused: None,
                    retry: None,
                });
                let _ = self.ctx.out.results(partial).await;
                Err(lost)
            }
        }
    }

    /// The one informed prompt: an explicit name is confirmed, default No;
    /// otherwise a name is typed, and an empty answer declines.
    async fn choose(
        &self,
        link: &mut Link<Output>,
        suggested: &VaultName,
    ) -> Result<Option<VaultName>, Error> {
        let began = std::time::Instant::now();
        let chosen =
            match &self.explicit {
                Some(name) => norn_console::confirm(
                    self.ctx,
                    &format!(
                        "Register {} as \"{name}\" and create its starter schema if none stands?",
                        literal(self.directory.as_str())
                    ),
                )
                .await?
                .then(|| name.clone()),
                None => norn_console::ask(
                    self.ctx,
                    &format!(
                        "Register under which name? Type a name such as \"{suggested}\", or press \
                         Enter to decline."
                    ),
                    NameAnswer,
                )
                .await?,
            };
        link.exclude_prompt(began);
        Ok(chosen)
    }

    async fn declined(&self, suggested: VaultName) -> Result<(), Error> {
        let preview = Preview {
            directory: self.directory.clone(),
            name: self.explicit.clone().unwrap_or_else(|| suggested.clone()),
            resolution: ResolveReport::none(suggested),
            schema: "not_evaluated",
            command: select::setup_command(
                &self.directory,
                self.globals,
                &["--yes"],
                self.explicit.as_ref(),
            ),
        };
        self.report(Stage::Declined(preview), 5).await
    }

    /// The exact command registering under the host's next suggestion.
    fn taken(&self, error: &ErrorEnvelope) -> Option<String> {
        let ErrorDetail::AlreadyServed {
            suggested_name: Some(suggested_name),
            ..
        } = error.detail()
        else {
            return None;
        };
        let command = select::setup_command(
            &self.directory,
            self.globals,
            &["--yes"],
            Some(suggested_name),
        )?;
        Some(format!(
            "Nothing was registered. To use the suggested name, run {command}"
        ))
    }

    fn answer(&self, setup: Stage) -> Answer {
        Answer {
            name: None,
            mode: ApplyMode::Apply,
            invocation: self.globals.invocation(),
            body: Body::Setup(Box::new(setup)),
        }
    }

    async fn report(&self, setup: Stage, code: u8) -> Result<(), Error> {
        self.ctx.out.results(self.answer(setup)).await?;
        self.client.finish(self.ctx, code).await
    }
}

fn root(directory: &Directory) -> Result<VaultRoot, Error> {
    VaultRoot::new(directory.as_str()).map_err(|e| usage(literal(&e.to_string())))
}

fn retry_line(retry: Option<&str>) -> String {
    match retry {
        Some(command) => format!("Retry with {command}"),
        None => "Retry init by that name with the same endpoint options.".to_owned(),
    }
}

/// A name typed at the prompt, checked with the registration grammar before
/// anything is sent. An empty answer declines.
struct NameAnswer;

impl Validator for NameAnswer {
    type Output = Option<VaultName>;

    fn validate(&self, input: &str, _: &ValidationContext) -> Result<Self::Output, Vec<Issue>> {
        typed_name(input).map_err(|message| vec![Issue::new(message)])
    }
}

fn typed_name(input: &str) -> Result<Option<VaultName>, String> {
    if input.is_empty() {
        return Ok(None);
    }
    VaultName::new(input)
        .map(Some)
        .map_err(|error| error.to_string())
}

#[derive(Debug, Failure)]
#[failure(code = "registered-under-another-name", exit_code = 22)]
struct RegisteredAs {
    #[failure(base)]
    base: FatalError,
}

fn registered_as(directory: &Directory, registration: &Registration) -> Error {
    Error::from_failure(RegisteredAs {
        base: FatalError::new(literal(&format!(
            "{} belongs to vault \"{}\" rooted at {}. Remove --name to initialize that vault.",
            directory.as_str(),
            registration.name,
            registration.root.as_str()
        ))),
    })
}

fn human(answer: &Answer, context: &ViewContext) -> Result<String, Error> {
    let mut text = match &answer.body {
        Body::Vault(report) => {
            let name = answer
                .name
                .as_ref()
                .map_or_else(String::new, |name| literal(name.as_str()));
            vault_text(
                &name,
                answer.mode,
                report,
                answer.invocation.as_deref(),
                context,
            )?
        }
        Body::Setup(setup) => match setup.as_ref() {
            Stage::SetupPreview(preview) => preview_text(preview, context)?,
            Stage::Declined(preview) => {
                return Ok(format!(
                    "Setup declined for {}. Nothing was registered or written.\n",
                    literal(preview.directory.as_str())
                ));
            }
            Stage::SetUp { register, init } => {
                let name = literal(register.registration.name.as_str());
                let mut text = format!(
                    "Registered \"{name}\" for {}.\n",
                    literal(register.registration.root.as_str())
                );
                text.push_str(&vault_text(
                    &name,
                    ApplyMode::Apply,
                    init,
                    answer.invocation.as_deref(),
                    context,
                )?);
                text
            }
            Stage::Registered {
                register,
                init_refused,
                retry,
            } => {
                let mut text = format!(
                    "Registered \"{}\" for {}.\n",
                    literal(register.registration.name.as_str()),
                    literal(register.registration.root.as_str()),
                );
                if !init_refused.as_ref().is_some_and(Refused::selection_lost) {
                    text.push_str("The registration stands.\n");
                }
                if let Some(refused) = init_refused {
                    let unknown = dispatch::exit(&refused.error, Effect::Mutates) == 7;
                    let label = if unknown {
                        "Init outcome unknown"
                    } else {
                        "Init refused"
                    };
                    text.push_str(&format!(
                        "{label}: {} ({})\n",
                        literal(refused.error.message()),
                        serde_json::json!(refused.error.code())
                    ));
                    if refused.selection_lost() {
                        text.push_str("Run norn vault resolve in the original directory with the same endpoint options before trying again.\n");
                        return Ok(text);
                    }
                    if !unknown {
                        text.push_str(&literal(&retry_line(retry.as_deref())));
                        text.push('\n');
                        return Ok(text);
                    }
                }
                text.push_str("Check .norn/schema.yaml before deciding whether to retry.\n");
                return Ok(text);
            }
        },
    };
    text.push_str(NEXT);
    text.push('\n');
    Ok(text)
}

/// The directory a setup would register, what accepting does, and the command
/// that accepts.
fn preview_text(preview: &Preview, context: &ViewContext) -> Result<String, Error> {
    let ResolveReport::None { suggested_name, .. } = &preview.resolution else {
        return Ok(String::new());
    };
    let mut entries = vec![("name", literal(preview.name.as_str()))];
    if preview.name != *suggested_name {
        entries.push(("suggested_name", literal(suggested_name.as_str())));
    }
    entries.push((
        "schema",
        "not evaluated until the directory is registered".to_owned(),
    ));
    entries.push(("accepting", ACCEPTING.to_owned()));
    let next = match &preview.command {
        Some(command) => format!("Run {command}"),
        None => format!(
            "Run init --yes --name {} from that directory with the same endpoint options.",
            preview.name
        ),
    };
    Ok(format!(
        "Setup preview for {}. Nothing was registered or written.\n\n{}\n{next}\n",
        literal(preview.directory.as_str()),
        record("name", &entries, context)?
    ))
}

fn vault_text(
    name: &str,
    mode: ApplyMode,
    report: &InitReport,
    invocation: Option<&str>,
    context: &ViewContext,
) -> Result<String, Error> {
    let label = if mode == ApplyMode::Preview {
        "Preview for"
    } else {
        "Checked"
    };
    Ok(match report {
        InitReport::AlreadySetUp { schema, record, .. } => format!(
            "{label} \"{name}\". A schema already stands at {}. Nothing written.\n{}",
            literal(schema.as_str()),
            record
                .as_ref()
                .and_then(plan::refused_record)
                .map_or_else(String::new, |line| format!("{}\n", literal(&line)))
        ),
        InitReport::SchemaElsewhere { source, .. } => format!(
            "{label} \"{name}\". Its schema is read from {}, which init never writes. \
             Nothing written.\n",
            literal(source.as_str())
        ),
        InitReport::Scaffolded {
            report,
            reload_refused,
            ..
        } => {
            let mut warning = String::new();
            if let Some(refusal) = reload_refused {
                warning.push_str(&format!(
                    "Warning: the starter schema was written, but reload refused. {} ({})\n",
                    literal(refusal.message()),
                    serde_json::json!(refusal.code())
                ));
                match invocation {
                    Some(command) => warning.push_str(&format!(
                        "Check the files and run {command} vault reload --vault {name}.\n"
                    )),
                    None => warning.push_str(
                        "Check the files and run vault reload with the same endpoint and vault.\n",
                    ),
                }
            }
            plan::apply_text(report, &warning, context)?
        }
        _ => return Err(dispatch::unavailable("Unrecognized init report.")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use loomcli_testing::{ViewValues, view_context};

    /// A setup preview is a status line, a record that the suggested name
    /// leads, and the command that accepts it.
    #[test]
    fn a_setup_preview_is_a_record_of_what_accepting_would_do() {
        let context = view_context(ViewValues::new());
        let shown = |name: &str, command: Option<&str>| {
            let preview = Preview {
                directory: Directory::new("/home/sam/notes").unwrap(),
                resolution: ResolveReport::none(VaultName::new("notes").unwrap()),
                name: VaultName::new(name).unwrap(),
                schema: "not_evaluated",
                command: command.map(str::to_owned),
            };
            context.plain(&preview_text(&preview, &context).unwrap())
        };
        assert_eq!(
            shown("notes", Some("norn init --yes")),
            "Setup preview for /home/sam/notes. Nothing was registered or written.\n\n\
             name       notes\n\
             schema     not evaluated until the directory is registered\n\
             accepting  registers the directory and creates a starter schema if none exists\n\n\
             Run norn init --yes\n"
        );
        assert_eq!(
            shown("journal", None),
            "Setup preview for /home/sam/notes. Nothing was registered or written.\n\n\
             name            journal\n\
             suggested_name  notes\n\
             schema          not evaluated until the directory is registered\n\
             accepting       registers the directory and creates a starter schema if none exists\n\n\
             Run init --yes --name journal from that directory with the same endpoint options.\n"
        );
    }

    /// An init that lost to another writer's schema says what the audit
    /// history holds of its refused attempt, as a refusal says it.
    #[test]
    fn a_schema_written_meanwhile_names_the_refused_attempt_s_record() {
        let context = view_context(ViewValues::new());
        let shown = |report: &InitReport| {
            context.plain(&vault_text("notes", ApplyMode::Apply, report, None, &context).unwrap())
        };
        let schema = norn_wire::DocumentPath::new(".norn/schema.yaml").unwrap();
        let status = "Checked \"notes\". A schema already stands at .norn/schema.yaml. Nothing \
                      written.\n";
        assert_eq!(shown(&InitReport::already_set_up(schema.clone())), status);
        let id = norn_wire::RecordId::new("00112233445566778899aabbccddeeff").unwrap();
        let why =
            norn_wire::UnsavedOutcome::new(norn_wire::AuditFault::NoSpace, "disk\u{1b} full.");
        let lines = [
            norn_wire::ChangeRecord::saved(id.clone()),
            norn_wire::ChangeRecord::unsaved(Some(id), why.clone()),
            norn_wire::ChangeRecord::unsaved(None, why),
        ]
        .map(|record| {
            let text = shown(&InitReport::set_up_meanwhile(schema.clone(), Some(record)));
            text.strip_prefix(status).unwrap().to_owned()
        });
        assert_eq!(
            lines,
            [
                "Audit record 00112233445566778899aabbccddeeff.\n",
                "Audit record 00112233445566778899aabbccddeeff, whose outcome is not saved yet \
                 (no_space).\n",
                "The audit history has no record of this (no_space: disk\\u001b full).\n",
            ]
        );
    }

    /// **The prompt checks a typed name with the registration grammar before
    /// anything is sent**, and an empty answer declines.
    #[test]
    fn a_typed_name_is_checked_locally_and_an_empty_answer_declines() {
        assert_eq!(typed_name(""), Ok(None));
        assert_eq!(
            typed_name("notes"),
            Ok(Some(VaultName::new("notes").unwrap()))
        );
        for invalid in ["a/b", " notes", "-x", "Notes", "1st"] {
            let message = typed_name(invalid).expect_err(invalid);
            assert!(!message.is_empty(), "{invalid}");
        }
    }
}
