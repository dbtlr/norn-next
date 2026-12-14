//! `norn vault …`: registrations and per-vault control over the shared
//! verified dispatch.
//!
//! A command that acts on one registered vault takes `--vault NAME` or
//! resolves its working directory (`select`). `vault status` naming no vault
//! is the registry roll-up, so it never resolves. `vault register`, `vault
//! list` and `vault resolve` select no registered vault.
//!
//! `vault reload` is not a plan command: it activates without a prompt and
//! takes no `--yes`. `--dry-run` sends `dry_run = true`, which validates and
//! activates nothing, so an answer that never arrives is unavailable (24)
//! rather than an unknown write (7).

use std::path::PathBuf;

use loomcli_core::{Command, Context, Error, GroupCommand, Inputs, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_console::{
    Column, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, report_views,
    table,
};
use norn_wire::{
    Directory, ErrorDetail, ErrorEnvelope, ListParams, ListReport, PollBackend, Published,
    RegisterParams, RegisterReport, Registration, ReloadOutcome, ReloadParams, ReloadReport,
    ResolveParams, ResolveReport, SchemaSource, StatusParams, StatusReport, UnregisterParams,
    UnregisterReport, VaultAddress, VaultChange, VaultName, VaultReplace, VaultRoot,
    VaultSetParams, VaultSetReport, Verb,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::dispatch::{Client, Effect, shell_word};
use super::select::{self, Selection};
use super::{Globals, usage};

mod migrate;

const GLOBALS: &str = "See norn --help for global options.";

pub(super) fn command(client: Client) -> GroupCommand {
    Command::new("vault")
        .description("Manage registrations and inspect registered vaults.")
        .extend([HELP_COMMAND.value(HelpCommandFacts::new().details(
            "Every vault command talks to the running host. A command for one vault takes \
             --vault NAME, or resolves the working directory; -C DIR resolves DIR instead. \
             See norn --help for global options.",
        ))])
        .command(register(client.clone()))
        .command(unregister(client.clone()))
        .command(list(client.clone()))
        .command(set(client.clone()))
        .command(resolve(client.clone()))
        .command(status(client.clone()))
        .command(reload(client.clone()))
        .command(migrate::command(client))
}

fn help(details: &str, examples: &[&str]) -> HelpCommandFacts {
    HelpCommandFacts::new()
        .details(format!("{details} {GLOBALS}"))
        .examples(examples.iter().map(|example| CommandExample::new(*example)))
}

/// Commands that name no registered vault refuse `--vault` rather than
/// ignore it.
fn no_vault(globals: &Globals, command: &str) -> Result<(), Error> {
    match globals.vault {
        Some(_) => Err(usage(format!(
            "vault {command} selects no registered vault. Remove --vault."
        ))),
        None => Ok(()),
    }
}

/// A path argument, relative to the command's working directory.
fn path_from<I, R>(ctx: &Context<I, R>, globals: &Globals, path: &str) -> PathBuf {
    select::working_directory(ctx, globals).join(path)
}

fn root(path: PathBuf) -> Result<VaultRoot, Error> {
    VaultRoot::new(path).map_err(|e| usage(literal(&e.to_string())))
}

fn schema(path: PathBuf) -> Result<SchemaSource, Error> {
    SchemaSource::new(path).map_err(|e| usage(literal(&e.to_string())))
}

/// `native` is the absence of a pinned backend.
fn backend(watch: &str) -> Option<PollBackend> {
    PollBackend::try_from(watch).ok()
}

// ---- register ----------------------------------------------------------

#[derive(Inputs)]
struct Register {
    /// The vault's root directory. Defaults to the working directory.
    #[argument]
    root: Option<String>,
    /// The name to register the vault under.
    #[option]
    name: String,
    /// Read the schema from this file instead of .norn/schema.yaml.
    #[option]
    schema: Option<String>,
    /// The watch backend: native or poll.
    #[option(validate = one_of(["native", "poll"]))]
    watch: Option<String>,
}

fn register(client: Client) -> Command<Register, ValueResult<RegisterReport>> {
    Command::new("register")
        .description("Register a vault under a name.")
        .extend([HELP_COMMAND.value(help(
            "The host serves the vault from now on; nothing is attached until a request \
             needs it. A taken name is refused with a suggested name.",
            &[
                "vault register --name notes",
                "vault register notes-dir --name notes",
            ],
        ))])
        .inputs::<Register>()
        .result(report_views(registered, RegisterReport::clone))
        .action(move |ctx: Context<Register, ValueResult<RegisterReport>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                no_vault(&globals, "register")?;
                let inputs = &ctx.inputs;
                let name =
                    VaultName::new(&inputs.name).map_err(|e| usage(literal(&e.to_string())))?;
                let directory = match &inputs.root {
                    Some(path) => path_from(&ctx, &globals, path),
                    None => select::working_directory(&ctx, &globals),
                };
                let mut registration = Registration::new(name, root(directory)?);
                if let Some(path) = &inputs.schema {
                    registration =
                        registration.with_schema_source(schema(path_from(&ctx, &globals, path))?);
                }
                if let Some(backend) = inputs.watch.as_deref().and_then(backend) {
                    registration = registration.with_poll_backend(backend);
                }
                let mut link = client.connect(&ctx, &globals).await?;
                let report: RegisterReport = link
                    .call_with_next_step(
                        Verb::VaultRegister,
                        &RegisterParams::new(registration.clone()),
                        None,
                        Effect::of(Verb::VaultRegister),
                        |error| suggestion(error, &registration, &globals),
                    )
                    .await?;
                ctx.out.results(report).await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

/// The exact command registering under the host's suggestion.
fn suggestion(
    error: &ErrorEnvelope,
    registration: &Registration,
    globals: &Globals,
) -> Option<String> {
    let ErrorDetail::AlreadyServed {
        suggested_name: Some(suggested_name),
        ..
    } = error.detail()
    else {
        return None;
    };
    if !norn_console::copyable(registration.root.as_str())
        || registration
            .schema_source
            .as_ref()
            .is_some_and(|source| !norn_console::copyable(source.as_str()))
    {
        return None;
    }
    let mut command = format!(
        "{} vault register {} --name {}",
        globals.invocation()?,
        shell_word(registration.root.as_str()),
        shell_word(suggested_name.as_str())
    );
    if let Some(source) = &registration.schema_source {
        command.push_str(&format!(" --schema {}", shell_word(source.as_str())));
    }
    if let Some(backend) = &registration.poll_backend {
        command.push_str(&format!(" --watch {backend}"));
    }
    Some(format!("If the directory is unregistered, run {command}"))
}

fn registered(report: &RegisterReport, _: &ViewContext) -> Result<String, Error> {
    Ok(format!(
        "Registered \"{}\".\n{}{}",
        literal(report.registration.name.as_str()),
        registration_lines(&report.registration),
        state_line(&report.published)
    ))
}

// ---- unregister --------------------------------------------------------

#[derive(Inputs)]
struct Unregister {
    /// Leave the derived state on disk instead of discarding it.
    #[option]
    keep_state: bool,
}

fn held_guidance(error: &ErrorEnvelope) -> Option<String> {
    matches!(error.detail(), ErrorDetail::EntryHeld { .. }).then(|| {
        "If a request or the host's own work holds the vault, retry once it has \
         finished; the host already waits up to five seconds for routine work \
         such as a watcher poll. If that work or the vault's detach did not \
         finish within those five seconds, nothing changed and asking again \
         may succeed."
            .to_owned()
    })
}

fn unregister(client: Client) -> Command<Unregister, ValueResult<UnregisterReport>> {
    Command::new("unregister")
        .description("Stop serving a vault and remove its registration.")
        .extend([HELP_COMMAND.value(help(
            "The vault's documents are never touched. Its derived state is discarded unless \
             --keep-state keeps it. The host detaches an attached vault first, and refuses \
             while a request or its own work on the vault is in flight.",
            &[
                "vault unregister --vault notes",
                "vault unregister --keep-state",
            ],
        ))])
        .inputs::<Unregister>()
        .result(report_views(unregistered, UnregisterReport::clone))
        .action(
            move |ctx: Context<Unregister, ValueResult<UnregisterReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    let selection = Selection::of(&ctx, &globals)?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let mut params =
                        UnregisterParams::selected(selection.resolve(&mut link).await?);
                    if ctx.inputs.keep_state {
                        params = params.keeping_state();
                    }
                    let report: UnregisterReport = link
                        .call_with_next_step(
                            Verb::VaultUnregister,
                            &params,
                            None,
                            Effect::of(Verb::VaultUnregister),
                            held_guidance,
                        )
                        .await?;
                    ctx.out.results(report).await?;
                    client.finish(&ctx, 0).await?;
                    Ok(())
                }
            },
        )
}

fn unregistered(report: &UnregisterReport, _: &ViewContext) -> Result<String, Error> {
    let state = if report.state_discarded {
        "Its derived state was discarded"
    } else {
        "Its derived state was kept"
    };
    Ok(format!(
        "Unregistered \"{}\". {state}; its documents were not touched.\n",
        literal(report.name.as_str())
    ))
}

// ---- list --------------------------------------------------------------

fn list(client: Client) -> Command<loomcli_core::NoInputs, ValueResult<ListReport>> {
    Command::new("list")
        .description("List every registration.")
        .extend([HELP_COMMAND.value(help("Registrations are listed by name.", &["vault list"]))])
        .result(report_views(listed, ListReport::clone))
        .action(
            move |ctx: Context<loomcli_core::NoInputs, ValueResult<ListReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    no_vault(&globals, "list")?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let report: ListReport = link
                        .call(
                            Verb::VaultList,
                            &ListParams::new(),
                            None,
                            Effect::of(Verb::VaultList),
                        )
                        .await?;
                    ctx.out.results(report).await?;
                    client.finish(&ctx, 0).await?;
                    Ok(())
                }
            },
        )
}

fn listed(report: &ListReport, ctx: &ViewContext) -> Result<String, Error> {
    if report.registrations.is_empty() {
        return Ok("No vaults are registered.\n".to_owned());
    }
    let text = |value: &Value| value.as_str().map(literal);
    let columns = vec![
        Column::new("name").header("Name"),
        Column::new("root")
            .header("Root")
            .format(|_, row: &Registration, _| literal(row.root.as_str())),
        Column::new("schema_source").header("Schema").format(
            move |value: &Value, _: &Registration, _| {
                text(value).unwrap_or_else(|| "(in-vault default)".to_owned())
            },
        ),
        Column::new("poll_backend").header("Watch").format(
            move |value: &Value, _: &Registration, _| {
                text(value).unwrap_or_else(|| "native".to_owned())
            },
        ),
    ];
    table(TableConfig::new().columns(columns)).render(&report.registrations, ctx)
}

// ---- set ---------------------------------------------------------------

#[derive(Inputs)]
#[inputs(exclusive("schema", "default-schema"))]
struct Set {
    /// Move the registration to this root directory.
    #[option]
    root: Option<String>,
    /// Read the schema from this file.
    #[option]
    schema: Option<String>,
    /// Read the schema from .norn/schema.yaml under the root again.
    #[option]
    default_schema: bool,
    /// The watch backend: native or poll.
    #[option(validate = one_of(["native", "poll"]))]
    watch: Option<String>,
}

fn set(client: Client) -> Command<Set, ValueResult<VaultSetReport>> {
    Command::new("set")
        .description("Change a field of one registration.")
        .extend([HELP_COMMAND.value(help(
            "A field not mentioned is kept. Moving the root discards the derived state the \
             old root left. Documents are never touched. The host detaches an attached vault \
             first, and refuses while a request or its own work on the vault is in flight.",
            &[
                "vault set --vault notes --watch poll",
                "vault set --root /srv/notes --default-schema",
            ],
        ))])
        .inputs::<Set>()
        .result(report_views(edited, VaultSetReport::clone))
        .action(move |ctx: Context<Set, ValueResult<VaultSetReport>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let inputs = &ctx.inputs;
                let root = match &inputs.root {
                    Some(path) => VaultReplace::set(root(path_from(&ctx, &globals, path))?),
                    None => VaultReplace::keep(),
                };
                let schema_source = match (&inputs.schema, inputs.default_schema) {
                    (Some(path), _) => VaultChange::set(schema(path_from(&ctx, &globals, path))?),
                    (None, true) => VaultChange::clear(),
                    (None, false) => VaultChange::keep(),
                };
                let poll_backend = match inputs.watch.as_deref() {
                    None => VaultChange::keep(),
                    Some(watch) => backend(watch).map_or_else(VaultChange::clear, VaultChange::set),
                };
                let selection = Selection::of(&ctx, &globals)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let params = VaultSetParams::selected(selection.resolve(&mut link).await?)
                    .with_root(root)
                    .with_schema_source(schema_source)
                    .with_poll_backend(poll_backend);
                let report: VaultSetReport = link
                    .call_with_next_step(
                        Verb::VaultSet,
                        &params,
                        None,
                        Effect::of(Verb::VaultSet),
                        held_guidance,
                    )
                    .await?;
                ctx.out.results(report).await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

fn edited(report: &VaultSetReport, _: &ViewContext) -> Result<String, Error> {
    Ok(format!(
        "Registration of \"{}\" now stands as:\n{}{}",
        literal(report.registration.name.as_str()),
        registration_lines(&report.registration),
        state_line(&report.published)
    ))
}

// ---- resolve -----------------------------------------------------------

/// A resolution beside the directory it answers for. Only the human view
/// reads the directory; the machine views are the host's report.
#[derive(Serialize)]
struct Resolution {
    directory: Directory,
    setup: String,
    report: ResolveReport,
}

fn resolve(client: Client) -> Command<loomcli_core::NoInputs, ValueResult<Resolution>> {
    Command::new("resolve")
        .description("Show which registered vault contains the working directory.")
        .extend([HELP_COMMAND.value(help(
            "Use -C DIR to ask about DIR. A directory no registration contains is a \
             successful answer carrying the name the host suggests registering it under.",
            &["vault resolve", "-C notes vault resolve"],
        ))])
        .result(report_views(resolved, |r: &Resolution| r.report.clone()))
        .action(
            move |ctx: Context<loomcli_core::NoInputs, ValueResult<Resolution>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    no_vault(&globals, "resolve")?;
                    let directory = select::directory(&ctx, &globals)?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let report: ResolveReport = link
                        .call(
                            Verb::VaultResolve,
                            &ResolveParams::new(directory.clone()),
                            None,
                            Effect::of(Verb::VaultResolve),
                        )
                        .await?;
                    let setup = select::setup(&directory, &globals);
                    ctx.out
                        .results(Resolution {
                            directory,
                            setup,
                            report,
                        })
                        .await?;
                    client.finish(&ctx, 0).await?;
                    Ok(())
                }
            },
        )
}

fn resolved(resolution: &Resolution, _: &ViewContext) -> Result<String, Error> {
    let directory = literal(resolution.directory.as_str());
    Ok(match &resolution.report {
        ResolveReport::Registered { registration, .. } => format!(
            "{directory} is in vault \"{}\".\n{}",
            literal(registration.name.as_str()),
            registration_lines(registration)
        ),
        ResolveReport::None { suggested_name, .. } => format!(
            "No registered vault contains {directory}.\nSuggested name: \"{}\"\n\
             {}\n",
            literal(suggested_name.as_str()),
            literal(&resolution.setup)
        ),
        other => format!("{}\n", literal(&json!(other).to_string())),
    })
}

// ---- status ------------------------------------------------------------

fn status(client: Client) -> Command<loomcli_core::NoInputs, ValueResult<StatusReport>> {
    Command::new("status")
        .description("Show where one vault stands, or a roll-up of every vault.")
        .extend([HELP_COMMAND.value(help(
            "With --vault NAME, report that vault's standing. Without it, report the counts \
             and every vault that wants attention. Status observes; it attaches nothing.",
            &["vault status", "vault status --vault notes"],
        ))])
        .result(report_views(standing, StatusReport::clone))
        .action(
            move |ctx: Context<loomcli_core::NoInputs, ValueResult<StatusReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    let params = match select::named(&globals)? {
                        Some(name) => StatusParams::new().with_vault(VaultAddress::name(name)),
                        None => StatusParams::new(),
                    };
                    let mut link = client.connect(&ctx, &globals).await?;
                    let report: StatusReport = link
                        .call(
                            Verb::VaultStatus,
                            &params,
                            params.vault.as_ref(),
                            Effect::of(Verb::VaultStatus),
                        )
                        .await?;
                    ctx.out.results(report).await?;
                    client.finish(&ctx, 0).await?;
                    Ok(())
                }
            },
        )
}

fn standing(report: &StatusReport, _: &ViewContext) -> Result<String, Error> {
    let value = json!(report);
    let mut text = String::new();
    match report {
        StatusReport::Vault { status, .. } => {
            text.push_str(&registration_lines(&status.registration));
            text.push_str(&state_line(&status.published));
            let status = &value["status"];
            if let Some(reason) = status["reads_refusing"].as_str() {
                text.push_str(&format!("Reads refusing: {}\n", literal(reason)));
            }
            if let Some(drift) = status.get("drift").filter(|drift| !drift.is_null()) {
                text.push_str(&format!("Control files: {}\n", data(drift)));
            }
            if let Some(failure) = status.get("last_reload_failure").filter(|f| !f.is_null()) {
                text.push_str(&format!("Last reload failed: {}\n", data(failure)));
            }
            for advisory in status["advisories"].as_array().into_iter().flatten() {
                text.push_str(&format!("Warning: {}\n", data(advisory)));
            }
        }
        StatusReport::RollUp { .. } => text.push_str(&roll_up_lines(&value["roll_up"])),
        _ => text.push_str(&format!("{}\n", data(&value))),
    }
    Ok(text)
}

/// The registry roll-up's counts and attention reasons, as `vault status`
/// and `doctor` show it. `roll_up` is the roll-up as JSON.
pub(super) fn roll_up_lines(roll_up: &Value) -> String {
    let count = |key: &str| roll_up[key].as_u64().unwrap_or_default();
    let mut text = format!(
        "Vaults: {} (ready {}, warming {}, untrusted {}, parked {}, unattached {})\n",
        count("vaults"),
        count("ready"),
        count("warming"),
        count("untrusted"),
        count("parked"),
        count("unattached"),
    );
    for attention in roll_up["attention"].as_array().into_iter().flatten() {
        text.push_str(&attention_line(attention));
    }
    text
}

// ---- reload ------------------------------------------------------------

#[derive(Inputs)]
struct Reload {
    /// Validate the control files without putting them into service.
    #[option]
    dry_run: bool,
}

/// Keep the selected name for display without adding it to the wire report.
#[derive(Serialize)]
struct SelectedReload {
    name: VaultName,
    report: ReloadReport,
}

fn reload(client: Client) -> Command<Reload, ValueResult<SelectedReload>> {
    Command::new("reload")
        .description("Re-read one vault's control files and activate what changed.")
        .extend([HELP_COMMAND.value(help(
            "A reload activates without asking. --dry-run validates the authored control \
             files and leaves the vault serving what it was serving.",
            &["vault reload --vault notes", "vault reload --dry-run"],
        ))])
        .inputs::<Reload>()
        .result(report_views(reloaded, |selected: &SelectedReload| {
            selected.report.clone()
        }))
        .action(move |ctx: Context<Reload, ValueResult<SelectedReload>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let selection = Selection::of(&ctx, &globals)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let address = selection.resolve(&mut link).await?.into_address();
                let name = address.registered_name().clone();
                let (params, effect) = if ctx.inputs.dry_run {
                    (ReloadParams::new(address).dry_run(), Effect::Reads)
                } else {
                    (ReloadParams::new(address), Effect::of(Verb::VaultReload))
                };
                let report: ReloadReport = link
                    .call(Verb::VaultReload, &params, Some(&params.vault), effect)
                    .await?;
                ctx.out.results(SelectedReload { name, report }).await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

fn reloaded(selected: &SelectedReload, _: &ViewContext) -> Result<String, Error> {
    let name = literal(selected.name.as_str());
    let report = &selected.report;
    let schema = match (report.outcome, report.activated) {
        (ReloadOutcome::SchemaChanged, true) => "The changed schema was activated",
        (ReloadOutcome::SchemaChanged, false) => "The schema would change",
        (ReloadOutcome::ConfigOnly, _) => "The schema is unchanged",
        _ => "The reload finished",
    };
    Ok(if report.activated {
        let settings = if report.fingerprints.config.is_some() {
            "Settings from the vault configuration file are active."
        } else {
            "The vault uses default settings."
        };
        format!("Reloaded \"{name}\". {schema}. {settings}\n")
    } else {
        format!("Dry run for \"{name}\". {schema}. Nothing was activated.\n")
    })
}

// ---- shared human lines -------------------------------------------------

fn registration_lines(registration: &Registration) -> String {
    let schema = registration
        .schema_source
        .as_ref()
        .map_or_else(|| "(in-vault default)".to_owned(), |s| literal(s.as_str()));
    let watch = registration
        .poll_backend
        .map_or_else(|| "native".to_owned(), |b| b.to_string());
    format!(
        "Vault: {}\nRoot: {}\nSchema: {schema}\nWatch: {watch}\n",
        literal(registration.name.as_str()),
        literal(registration.root.as_str()),
    )
}

fn state_line(published: &Published) -> String {
    let value = json!(published);
    match published {
        Published::State { .. } => match value["state"]["state"].as_str() {
            Some("untrusted") => {
                let reason = &value["state"]["reason"];
                let kind = reason["kind"]
                    .as_str()
                    .unwrap_or("unknown")
                    .replace('_', " ");
                let detail = reason["detail"]
                    .as_str()
                    .map(|message| format!(" — {}", literal(message)))
                    .unwrap_or_default();
                format!("State: untrusted ({}){detail}\n", literal(&kind))
            }
            Some(state) => format!("State: {}\n", literal(state)),
            None => format!("State: {}\n", data(&value["state"])),
        },
        Published::Parked { refusal, .. } => format!(
            "State: parked ({}): {}\n",
            json!(refusal.code()).as_str().unwrap_or_default(),
            literal(refusal.message())
        ),
        _ => format!("State: {}\n", data(&value)),
    }
}

/// One roll-up attention reason: the vault, the reason, and its details.
fn attention_line(attention: &Value) -> String {
    let mut details = attention.clone();
    let (name, reason) = match details.as_object_mut() {
        Some(fields) => (fields.remove("name"), fields.remove("attention")),
        None => (None, None),
    };
    let text = |value: Option<Value>| value.as_ref().and_then(Value::as_str).map(literal);
    let mut line = format!(
        "Attention: {}: {}",
        text(name).unwrap_or_default(),
        text(reason).unwrap_or_default().replace('_', " ")
    );
    if details.as_object().is_some_and(|fields| !fields.is_empty()) {
        line.push_str(&format!(" {}", data(&details)));
    }
    line.push('\n');
    line
}

/// A nested report value as data: JSON text, quoted for the terminal.
pub(super) fn data(value: &Value) -> String {
    literal(&value.to_string())
}
