//! Approval must stay on the migration route so the host activates what landed.
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{HELP_COMMAND, exact_json, literal, report_views};
use norn_wire::{
    ApplyMode, ErrorDetail, ErrorEnvelope, MigrateParams, MigrateReport, VaultName, Verb,
};
use serde::Serialize;

use crate::Globals;
use crate::dispatch::{self, Client, Effect, Link};
use crate::plan::{self, Approval, Decision};
use crate::select::Selection;

#[derive(Inputs)]
pub(super) struct Migrate {
    #[inputs(flatten)]
    approval: Approval,
}

/// An already-current answer carries no name or mode. Keep both for the
/// human view while machine output and the prompt use the native report.
#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct Selected {
    #[serde(skip)]
    name: VaultName,
    #[serde(skip)]
    mode: ApplyMode,
    #[serde(skip)]
    invocation: Option<String>,
    report: MigrateReport,
}

type Output = ValueResult<Selected>;

pub(super) fn command(client: Client) -> Command<Migrate, Output> {
    Command::new("migrate")
        .description("Bring a registered vault's schema and configuration up to date.")
        .extend([HELP_COMMAND.value(super::help(
            &format!(
                "Select the vault with --vault NAME or run inside it. The host rewrites \
                only outdated files, then reloads the vault. Missing files stay absent. \
                A current vault needs no confirmation. {}",
                plan::HELP
            ),
            &[
                "vault migrate --vault notes --dry-run",
                "vault migrate --yes",
            ],
        ))])
        .inputs::<Migrate>()
        .result(report_views(human, exact_json))
        .action(move |ctx: Context<Migrate, Output>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let selection = Selection::of(&ctx, &globals)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let vault = selection.resolve(&mut link).await?.into_address();
                let approval = &ctx.inputs.approval;
                let mode = approval.mode();
                let mut answer = Selected {
                    name: vault.registered_name().clone(),
                    mode,
                    invocation: globals.invocation(),
                    report: request(&mut link, MigrateParams::new(vault.clone(), mode)).await?,
                };
                if let MigrateReport::Migrated { report, .. } = &answer.report {
                    match approval
                        .decide(&ctx, &mut link, &answer, report, human)
                        .await?
                    {
                        Decision::Report => {}
                        Decision::Declined => {
                            ctx.out.results(answer).await?;
                            return client.finish(&ctx, 5).await;
                        }
                        Decision::Apply(plan) => {
                            let params = MigrateParams::new(vault, ApplyMode::Apply)
                                .with_expected(plan.clone());
                            answer.report = request(&mut link, params).await?;
                            answer.mode = ApplyMode::Apply;
                        }
                    }
                }
                // Activation may fail after a successful publication. Keep
                // the whole report and signal the refusal through the exit.
                let code = match &answer.report {
                    MigrateReport::Migrated {
                        reload_refused: Some(error),
                        ..
                    } => dispatch::exit(error, Effect::Mutates),
                    _ => 0,
                };
                ctx.out.results(answer).await?;
                client.finish(&ctx, code).await
            }
        })
}

async fn request(link: &mut Link<Output>, params: MigrateParams) -> Result<MigrateReport, Error> {
    let result = link
        .call_with_next_step(
            Verb::VaultMigrate,
            &params,
            Some(&params.vault),
            Effect::plan(params.mode),
            refusal,
        )
        .await;
    if let (Err(error), Some(plan)) = (&result, &params.expected) {
        link.recover_if_unknown(error, plan).await;
    }
    result
}

fn refusal(error: &ErrorEnvelope) -> Option<String> {
    if let ErrorDetail::MigrationRefused { reason, .. } = error.detail() {
        return Some(format!(
            "Reason: {}. Review the file and preview again with vault migrate --dry-run.",
            serde_json::json!(reason)
        ));
    }
    plan::refusal(Verb::VaultMigrate, error)
}

fn human(answer: &Selected, _: &ViewContext) -> Result<String, Error> {
    match &answer.report {
        MigrateReport::AlreadyCurrent => {
            let label = if answer.mode == ApplyMode::Preview {
                "Preview for"
            } else {
                "Checked"
            };
            Ok(format!(
                "{label} {}. Control files are already current. Nothing written.\n",
                literal(answer.name.as_str())
            ))
        }
        MigrateReport::Migrated {
            report,
            reload_refused,
            ..
        } => {
            let mut text = plan::apply_text(report)?;
            if let Some(refusal) = reload_refused {
                text.push_str(&format!(
                    "Warning: files written, but reload refused. {} ({})\n",
                    literal(refusal.message()),
                    serde_json::json!(refusal.code())
                ));
                if let ErrorDetail::ReloadFailed { failure, .. } = refusal.detail() {
                    text.push_str(&format!(
                        "Reload failure {}\n",
                        super::data(&serde_json::json!(failure))
                    ));
                }
                if let Some(command) = &answer.invocation {
                    text.push_str(&format!(
                        "Check the files and run {command} vault reload --vault {}.\n",
                        answer.name
                    ));
                } else {
                    text.push_str(
                        "Check the files and run vault reload with the same endpoint and vault.\n",
                    );
                }
            }
            Ok(text)
        }
        _ => Err(dispatch::unavailable("Unrecognized migration report.")),
    }
}
