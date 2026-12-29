//! `norn vault …`: registrations and per-vault control over the shared
//! verified dispatch.
//!
//! A command that acts on one registered vault takes `--vault NAME` or
//! resolves its working directory (`select`). `vault status` naming no vault
//! is the registry roll-up, so it never resolves. `vault register`, `vault
//! list` and `vault resolve` select no registered vault, so they do not
//! declare `--vault` and the grammar refuses it.
//!
//! `vault reload` is not a plan command: it activates without a prompt and
//! takes no `--yes`. `--dry-run` sends `dry_run = true`, which validates and
//! activates nothing, so an answer that never arrives is unavailable (24)
//! rather than an unknown write (7).
//!
//! `vault rebuild` is not a plan command either, and is spelled as a reload
//! is: it runs without a prompt, takes no `--yes`, and `--dry-run` changes
//! nothing. A discard of embeddings is approved only by
//! `--approve-regeneration` with the approval a dry run printed, which the
//! client passes through unread: the host alone judges whether it still
//! matches.

use std::path::PathBuf;

use loomcli_core::{Command, Context, Error, GroupCommand, Inputs, Opt, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_console::{
    Column, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, record,
    record_set, report_views, table,
};
use norn_wire::{
    ArchivedHistory, AuditDetail, AuditMaxAge, Directory, ErrorDetail, ErrorEnvelope, ListParams,
    ListReport, PlannedWork, PollBackend, RebuildParams, RebuildReason, RebuildReport,
    RegisterParams, RegisterReport, Registration, ReloadOutcome, ReloadParams, ReloadReport,
    ResolveParams, ResolveReport, SchemaSource, StatusParams, StatusReport, UnregisterParams,
    UnregisterReport, UnsavedMark, VaultAddress, VaultChange, VaultName, VaultReplace, VaultRoot,
    VaultSetAuditParams, VaultSetAuditReport, VaultSetParams, VaultSetReport, VectorImpact, Verb,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::dispatch::{Client, Effect, shell_word};
use super::select::{self, Selection, VaultOption};
use super::{Globals, usage};

mod block;
mod migrate;
mod standing;

pub(super) use block::{Fields, kept, row};
pub(super) use standing::{
    attention_lines, engine_stopped_text, follow_up, refusal_next_step, roll_up_tally,
};

const GLOBALS: &str = "See norn --help for global options.";

pub(super) fn command(client: Client) -> GroupCommand {
    Command::new("vault")
        .description("Manage registrations and inspect registered vaults.")
        .extend([HELP_COMMAND.value(HelpCommandFacts::new().details(
            "Every vault command talks to the running host. A command for one vault takes \
             --vault NAME, or resolves the working directory; -C DIR resolves DIR instead. \
             See norn --help for global options.",
        ))])
        // Hidden so `vault --vault NAME status` binds NAME to the subcommand
        // that takes it (the subcommands declare it too). A subcommand that
        // takes none, such as `vault list`, still refuses it, and the hint in
        // `lib.rs` says so. The group's help does not list it.
        .option("vault", Opt::string().hidden())
        .command(register(client.clone()))
        .command(unregister(client.clone()))
        .command(list(client.clone()))
        .command(set(client.clone()))
        .command(resolve(client.clone()))
        .command(status(client.clone()))
        .command(reload(client.clone()))
        .command(rebuild(client.clone()))
        .command(migrate::command(client))
}

fn help(details: &str, examples: &[&str]) -> HelpCommandFacts {
    HelpCommandFacts::new()
        .details(format!("{details} {GLOBALS}"))
        .examples(examples.iter().map(|example| CommandExample::new(*example)))
}

/// Why `vault register`, `vault list` and `vault resolve` declare no
/// `--vault`: the hint under Loom's refusal of it (`lib.rs`).
pub(super) const REGISTER_NO_VAULT: &str =
    "vault register registers a directory: name the registration with --name.";
pub(super) const LIST_NO_VAULT: &str = "vault list lists every registration.";
pub(super) const RESOLVE_NO_VAULT: &str =
    "vault resolve resolves the working directory: use -C DIR to ask about another one.";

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

fn registered(report: &RegisterReport, ctx: &ViewContext) -> Result<String, Error> {
    let fields = block::standing_registration(&report.registration, &report.published);
    Ok(format!(
        "Registered \"{}\".\n\n{}",
        literal(report.registration.name.as_str()),
        record("name", &fields, ctx)?,
    ))
}

// ---- unregister --------------------------------------------------------

#[derive(Inputs)]
struct Unregister {
    #[inputs(flatten)]
    vault: VaultOption,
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
                    let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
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
        "Unregistered \"{}\". {state}; its documents were not touched.\n{}",
        literal(report.name.as_str()),
        report.archived.as_ref().map_or_else(String::new, archived)
    ))
}

/// Where the vault's audit history went, and what is missing from it.
fn archived(archive: &ArchivedHistory) -> String {
    let kept = archive.max_age_days.map_or_else(
        || "until it is purged".to_owned(),
        |days| block::kept(Some(days)),
    );
    let mut text = format!(
        "Its audit history is archived as {}. Each record is kept {kept}.\n",
        archive.history
    );
    if let Some(unsaved) = &archive.unsaved {
        text.push_str(&format!(
            "Warning: the history could not be used ({}: {}), so it is archived as it stood. \
             An age limit that was set does not apply to it.\n",
            unsaved.cause,
            literal(&unsaved.detail)
        ));
    }
    if !archive.unsaved_outcomes.is_empty() {
        let records: Vec<_> = archive
            .unsaved_outcomes
            .iter()
            .map(|record| record.as_str())
            .collect();
        text.push_str(&format!(
            "Warning: the archive lacks the outcome of these changes, which the host knew: {}.\n",
            records.join(", ")
        ));
    }
    text
}

// ---- list --------------------------------------------------------------

fn list(client: Client) -> Command<loomcli_core::NoInputs, ValueResult<ListReport>> {
    Command::new("list")
        .description("List every registration.")
        .extend([HELP_COMMAND.value(help("Registrations are listed by name.", &["vault list"]))])
        .result(
            report_views(listed, ListReport::clone)
                .view(norn_console::TABLE, loomcli_core::View::new(grid)),
        )
        .action(
            move |ctx: Context<loomcli_core::NoInputs, ValueResult<ListReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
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
    let rows = report.registrations.iter().map(block::registration);
    let rows: Vec<Entries> = rows.map(block::row).collect();
    record_set("name", &rows, ctx)
}

fn grid(report: &ListReport, ctx: &ViewContext) -> Result<String, Error> {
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
    #[inputs(flatten)]
    vault: VaultOption,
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
    /// How much later audit records store: metadata, or full to add whole notes.
    #[option(name = "audit-detail", validate = one_of(["metadata", "full"]))]
    audit_detail: Option<String>,
    /// Days to keep audit records, from 1 to 36500, or off to keep them forever.
    #[option(name = "audit-max-age")]
    audit_max_age: Option<String>,
}

/// What `vault set` answered: the registration edit or the audit settings,
/// which are two requests. Machine output is the report alone.
#[derive(Clone, Serialize)]
#[serde(untagged)]
enum Edited {
    Registration(VaultSetReport),
    Audit(VaultSetAuditReport),
}

/// What to do with the detail level, and with the age limit.
type AuditChange = (VaultReplace<AuditDetail>, VaultChange<AuditMaxAge>);

impl Set {
    /// The audit settings the flags ask for, or `None` where they ask for
    /// none.
    ///
    /// They are a request of their own, which no MCP tool sends, so a command
    /// that also edits the registration would be two changes, and one could
    /// be made without the other. It is refused before anything is sent.
    fn audit(&self) -> Result<Option<AuditChange>, Error> {
        if self.audit_detail.is_none() && self.audit_max_age.is_none() {
            return Ok(None);
        }
        if self.root.is_some()
            || self.schema.is_some()
            || self.default_schema
            || self.watch.is_some()
        {
            return Err(usage(
                "--audit-detail and --audit-max-age change audit settings and cannot be combined \
                 with --root, --schema, --default-schema or --watch: run two commands. Nothing \
                 was changed.",
            ));
        }
        let detail = self
            .audit_detail
            .as_deref()
            .and_then(AuditDetail::parse)
            .map_or_else(VaultReplace::keep, VaultReplace::set);
        let max_age = match self.audit_max_age.as_deref() {
            None => VaultChange::keep(),
            Some("off") => VaultChange::clear(),
            Some(days) => VaultChange::set(
                days.parse()
                    .ok()
                    .and_then(|days| AuditMaxAge::new(days).ok())
                    .ok_or_else(|| {
                        usage(
                            "--audit-max-age takes a whole number of days from 1 to 36500, or off",
                        )
                    })?,
            ),
        };
        Ok(Some((detail, max_age)))
    }
}

fn set(client: Client) -> Command<Set, ValueResult<Edited>> {
    Command::new("set")
        .description("Change a field of one registration.")
        .extend([HELP_COMMAND.value(help(
            "A field not mentioned is kept. Moving the root discards the derived state the \
             old root left. Documents are never touched. The host detaches an attached vault \
             first, and refuses while a request or its own work on the vault is in flight. The \
             audit settings are this machine's alone, detach nothing and go in a command of \
             their own.",
            &[
                "vault set --vault notes --watch poll",
                "vault set --root /srv/notes --default-schema",
                "vault set --vault notes --audit-detail metadata --audit-max-age 365",
            ],
        ))])
        .inputs::<Set>()
        .result(report_views(edited, Edited::clone))
        .action(move |ctx: Context<Set, ValueResult<Edited>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let inputs = &ctx.inputs;
                if let Some((detail, max_age)) = inputs.audit()? {
                    let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let params = VaultSetAuditParams::selected(selection.resolve(&mut link).await?)
                        .with_detail(detail)
                        .with_max_age_days(max_age);
                    let report: VaultSetAuditReport = link
                        .call(
                            Verb::VaultSetAudit,
                            &params,
                            None,
                            Effect::of(Verb::VaultSetAudit),
                        )
                        .await?;
                    ctx.out.results(Edited::Audit(report)).await?;
                    return client.finish(&ctx, 0).await;
                }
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
                let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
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
                ctx.out.results(Edited::Registration(report)).await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

fn edited(edited: &Edited, ctx: &ViewContext) -> Result<String, Error> {
    let (status, fields, unsaved) = match edited {
        Edited::Registration(report) => (
            format!(
                "Registration of \"{}\" now stands as:",
                literal(report.registration.name.as_str())
            ),
            block::standing_registration(&report.registration, &report.published),
            &report.unsaved_mark,
        ),
        Edited::Audit(report) => {
            let mut fields = block::registration(&report.registration);
            fields.extend(block::audit(&report.audit));
            let name = literal(report.registration.name.as_str());
            let status = format!("Audit settings of \"{name}\" on this machine:");
            (status, fields, &report.unsaved_mark)
        }
    };
    let mut text = format!("{status}\n\n{}", record("name", &fields, ctx)?);
    if let Some(mark) = unsaved {
        text.push_str(&format!("\n{}", unsaved_mark_line(mark)));
    }
    Ok(text)
}

/// That the change was made and the vault's audit history does not say so.
fn unsaved_mark_line(mark: &UnsavedMark) -> String {
    format!(
        "Warning: the change was made, and the audit history has no mark of it ({}): {}\n",
        mark.cause,
        literal(&mark.detail)
    )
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

fn resolved(resolution: &Resolution, ctx: &ViewContext) -> Result<String, Error> {
    let directory = literal(resolution.directory.as_str());
    Ok(match &resolution.report {
        ResolveReport::Registered { registration, .. } => format!(
            "{directory} is in vault \"{}\".\n\n{}",
            literal(registration.name.as_str()),
            record("name", &block::registration(registration), ctx)?,
        ),
        ResolveReport::None { suggested_name, .. } => format!(
            "No registered vault contains {directory}.\n\n{}\n{}\n",
            record("name", &[("name", literal(suggested_name.as_str()))], ctx)?,
            literal(&resolution.setup)
        ),
        other => format!("{}\n", literal(&json!(other).to_string())),
    })
}

// ---- status ------------------------------------------------------------

/// The status report, and the command prefix its next steps start with.
/// Machine output is the report alone.
#[derive(Clone, Serialize)]
#[serde(transparent)]
struct Standing {
    #[serde(skip)]
    invocation: Option<String>,
    report: StatusReport,
}

#[derive(Inputs)]
struct Status {
    #[inputs(flatten)]
    vault: VaultOption,
}

fn status(client: Client) -> Command<Status, ValueResult<Standing>> {
    Command::new("status")
        .description("Show where one vault stands, or a roll-up of every vault.")
        .extend([HELP_COMMAND.value(help(
            "With --vault NAME, report that vault's standing. Without it, report the counts \
             and every vault that wants attention. Status observes; it attaches nothing.",
            &["vault status", "vault status --vault notes"],
        ))])
        .inputs::<Status>()
        .result(report_views(standing, |answer: &Standing| {
            answer.report.clone()
        }))
        .action(move |ctx: Context<Status, ValueResult<Standing>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let params = match ctx.inputs.vault.named()? {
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
                ctx.out
                    .results(Standing {
                        invocation: globals.invocation(),
                        report,
                    })
                    .await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

fn standing(answer: &Standing, ctx: &ViewContext) -> Result<String, Error> {
    let command = answer.invocation.as_deref();
    Ok(match &answer.report {
        StatusReport::Vault { status, .. } => {
            let mut text = record("name", &block::status(status, command), ctx)?;
            if !status.advisories.is_empty() {
                text.push('\n');
            }
            for advisory in &status.advisories {
                text.push_str(&format!(
                    "Warning: {}\n",
                    standing::advisory_text(&status.registration.name, advisory, command)
                ));
            }
            text
        }
        StatusReport::RollUp { roll_up, .. } => {
            standing::roll_up_tally(roll_up, ctx) + &standing::attention_lines(roll_up, command)
        }
        other => format!("{}\n", data(&json!(other))),
    })
}

// ---- reload ------------------------------------------------------------

#[derive(Inputs)]
struct Reload {
    #[inputs(flatten)]
    vault: VaultOption,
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
                let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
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

// ---- rebuild -----------------------------------------------------------

#[derive(Inputs)]
struct Rebuild {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Report what a rebuild would do, and the approval a regeneration
    /// needs, without doing it.
    #[option]
    dry_run: bool,
    /// Approve the regeneration a dry run reported, by its approval.
    #[option(name = "approve-regeneration")]
    approve_regeneration: Option<String>,
}

/// Keep the selected name and the follow-up commands' prefix for display
/// without adding them to the wire report.
#[derive(Serialize)]
struct SelectedRebuild {
    name: VaultName,
    #[serde(skip)]
    invocation: Option<String>,
    report: RebuildReport,
}

fn rebuild(client: Client) -> Command<Rebuild, ValueResult<SelectedRebuild>> {
    Command::new("rebuild")
        .description("Build one vault's index again from its documents.")
        .extend([HELP_COMMAND.value(help(
            "A rebuild discards the vault's index and builds it again from the documents, even \
             for a healthy vault, and recovers a vault a version change withheld. It never \
             writes a note or a control file, and it keeps the embeddings. Where this build \
             would discard them, it runs only with --approve-regeneration and the approval \
             --dry-run reports, which binds the vault, its root, this build and the discard; \
             --yes and --force never approve it. A started rebuild runs in the host: follow it \
             with vault status.",
            &[
                "vault rebuild --vault notes --dry-run",
                "vault rebuild --vault notes",
                "vault rebuild --vault notes --approve-regeneration regenerate-0123456789abcdef",
            ],
        ))])
        .inputs::<Rebuild>()
        .result(report_views(rebuilt, |selected: &SelectedRebuild| {
            selected.report.clone()
        }))
        .action(move |ctx: Context<Rebuild, ValueResult<SelectedRebuild>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let address = selection.resolve(&mut link).await?.into_address();
                let name = address.registered_name().clone();
                let mut params = RebuildParams::new(address);
                if let Some(approval) = &ctx.inputs.approve_regeneration {
                    params = params.approving(approval.clone());
                }
                let (params, effect) = if ctx.inputs.dry_run {
                    (params.dry_run(), Effect::Reads)
                } else {
                    (params, Effect::of(Verb::VaultRebuild))
                };
                let report: RebuildReport = link
                    .call(Verb::VaultRebuild, &params, Some(&params.vault), effect)
                    .await?;
                ctx.out
                    .results(SelectedRebuild {
                        name,
                        invocation: globals.invocation(),
                        report,
                    })
                    .await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

/// What the rebuild does or would do as a status line, then the judgment it
/// was made from as a record block, with the rebuild's own work and what the
/// status line leaves out.
fn rebuilt(selected: &SelectedRebuild, ctx: &ViewContext) -> Result<String, Error> {
    let report = &selected.report;
    let mut fields = super::check::registration(&report.check, &report.work);
    let judged = &report.check.work;
    if judged.iter().any(|work| !report.work.contains(work)) {
        let work: Vec<String> = judged.iter().map(super::check::work_words).collect();
        fields.push(("first-use work", work.join("\n")));
    }
    let reason = json!(report.reason);
    fields.push(("reason", literal(reason.as_str().unwrap_or_default())));
    if let Some(regeneration) = &report.regeneration {
        fields.push(("sidecar", literal(&regeneration.sidecar)));
        fields.push(("target", literal(&regeneration.target)));
    }
    // The status line of a started rebuild names `vault status`.
    if !(report.started && report.observe == Verb::VaultStatus) {
        fields.push(("observe", report.observe.as_str().to_owned()));
    }
    let status = rebuild_status(selected);
    Ok(format!("{status}\n{}", record("name", &fields, ctx)?))
}

fn rebuild_status(selected: &SelectedRebuild) -> String {
    let name = literal(selected.name.as_str());
    let report = &selected.report;
    let index = if report
        .work
        .first()
        .is_some_and(|work| matches!(work, PlannedWork::BuildIndex))
    {
        "the index is built from the vault's documents"
    } else {
        "the index is built again from the vault's documents"
    };
    let vectors = match report.vectors {
        VectorImpact::None => "the vault runs no semantic engine".to_owned(),
        VectorImpact::Kept => "its embeddings are kept".to_owned(),
        VectorImpact::Computed => "its embeddings are computed".to_owned(),
        VectorImpact::Regenerated => match &report.regeneration {
            Some(regeneration) => format!(
                "its embeddings are discarded ({}) and computed again, and semantic search \
                 covers nothing until that finishes",
                literal(&regeneration.discard)
            ),
            None => "its embeddings are discarded and computed again".to_owned(),
        },
        _ => "the embeddings are handled as the host reports".to_owned(),
    };
    let transition = if report.reason == RebuildReason::VersionTransition {
        " This is the first use of the vault by this build."
    } else {
        ""
    };
    // A follow-up runs on this invocation's endpoint, or is told in words
    // where that endpoint cannot be shown faithfully.
    let invocation = selected.invocation.as_deref().map(literal);
    let command = invocation.as_deref();
    let next = |verb: &str, extra: &str| {
        let step = follow_up(command, verb, &selected.name);
        match (command, extra) {
            (Some(_), _) => format!("`{step}{extra}`"),
            (None, "") => step,
            (None, _) => format!("{step} and{extra}"),
        }
    };
    if report.started {
        return format!(
            "Rebuilding \"{name}\": {index}, and {vectors}.{transition} Follow it with {}.\n",
            next("vault status", "")
        );
    }
    let approval = match &report.regeneration {
        Some(regeneration) => format!(
            " To approve exactly this regeneration, run {}.",
            next(
                "vault rebuild",
                &format!(
                    " --approve-regeneration {}",
                    literal(&regeneration.approval)
                )
            )
        ),
        None => String::new(),
    };
    format!(
        "Dry run for \"{name}\": {index}, and {vectors}.{transition} Nothing was \
         discarded.{approval}\n"
    )
}

/// A nested report value as data: JSON text, quoted for the terminal.
pub(super) fn data(value: &Value) -> String {
    literal(&value.to_string())
}

#[cfg(test)]
mod tests;
