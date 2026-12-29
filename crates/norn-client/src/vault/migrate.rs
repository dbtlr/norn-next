//! Approval must stay on the migration route so the host activates what landed.
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{HELP_COMMAND, exact_json, literal, report_views};
use norn_wire::{
    ApplyMode, ErrorDetail, ErrorEnvelope, MaintainerIdentity, MigrateParams, MigrateReport,
    ReloadFailure, ResolvedPlan, VaultName, Verb,
};
use serde::Serialize;

use crate::Globals;
use crate::dispatch::{self, Client, Effect, Link};
use crate::plan::{self, Approval, Decision};
use crate::select::{Selection, VaultOption};

#[derive(Inputs)]
pub(super) struct Migrate {
    #[inputs(flatten)]
    vault: VaultOption,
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
                let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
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
                            let approval = plan::approval_of(report)?;
                            let params =
                                MigrateParams::new(vault, ApplyMode::Apply).approving(approval);
                            let landed = request_showing(&mut link, params, Some(plan)).await?;
                            answer.report = landed;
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
    request_showing(link, params, None).await
}

/// Send `params`. Where the outcome of the approved `plan` is never learned, it
/// is shown for the caller to inspect the vault by.
async fn request_showing(
    link: &mut Link<Output>,
    params: MigrateParams,
    plan: Option<&ResolvedPlan>,
) -> Result<MigrateReport, Error> {
    link.call_submitting(
        Verb::VaultMigrate,
        &params,
        Some(&params.vault),
        Effect::plan(params.mode),
        plan,
        refusal,
    )
    .await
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

fn human(answer: &Selected, context: &ViewContext) -> Result<String, Error> {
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
            let mut warning = String::new();
            if let Some(refusal) = reload_refused {
                warning.push_str(&format!(
                    "Warning: files written, but reload refused. {} ({})\n",
                    literal(refusal.message()),
                    serde_json::json!(refusal.code())
                ));
                warning.push_str(&reload_advice(
                    &answer.name,
                    refusal.detail(),
                    answer.invocation.as_deref(),
                ));
                warning.push('\n');
            }
            plan::apply_text(report, &warning, context)
        }
        _ => Err(dispatch::unavailable("Unrecognized migration report.")),
    }
}

/// The files have landed. Only activation needs attention, and the report
/// does not say whether the vault is still serving.
fn reload_advice(name: &VaultName, detail: &ErrorDetail, command: Option<&str>) -> String {
    let invocation = command.map(literal);
    let command = invocation.as_deref();
    let ErrorDetail::ReloadFailed { failure, .. } = detail else {
        return format!(
            "Check the files and run {}.",
            super::follow_up(command, "vault reload", name)
        );
    };
    let status = super::follow_up(command, "vault status", name);
    match failure {
        ReloadFailure::ControlFile { failure, .. } => {
            super::standing::reload_failed_text(name, failure, None, command)
        }
        ReloadFailure::Environmental { detail, .. } => format!(
            "The system blocked the reload ({}). Check disk space and file permissions, \
             then check the vault with {status}.",
            literal(detail.trim_end_matches('.'))
        ),
        ReloadFailure::StoreDamaged { detail, .. } => format!(
            "The vault index is damaged ({}). Read the vault to let the host rebuild the \
             index, then check progress with {status}.",
            literal(detail.trim_end_matches('.'))
        ),
        ReloadFailure::WatcherTerminal { detail, .. } => format!(
            "File watching stopped ({}). Check the vault root is accessible, then read \
             the vault to restart watching and check recovery with {status}.",
            literal(detail.trim_end_matches('.'))
        ),
        ReloadFailure::LostMaintainership {} => format!(
            "This host lost exclusive access to the vault index. Check which host is \
             maintaining the index and inspect this vault with {status}."
        ),
        ReloadFailure::MaintainerContended { incumbent, .. } => {
            let holder = match incumbent {
                MaintainerIdentity::Named {
                    pid,
                    version,
                    started_unix_seconds,
                    ..
                } => format!(
                    "Process {pid} (version {}, started at Unix time {started_unix_seconds})",
                    literal(version)
                ),
                MaintainerIdentity::Unknown {} => "Another process".to_owned(),
                other => super::data(&serde_json::json!(other)),
            };
            format!(
                "{holder} holds exclusive access to the vault index. Wait for it to release \
                 the index, then check the vault with {status}."
            )
        }
        ReloadFailure::Unsupported {} => format!(
            "This vault attachment does not support reload. Check the registration with {status}."
        ),
        other => format!("Reload failure {}", super::data(&serde_json::json!(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::{ControlFile, ControlFileFailure, ReloadStage};

    #[test]
    fn migration_reload_failures_explain_what_stopped_activation_and_how_to_proceed() {
        let name = VaultName::new("notes").unwrap();
        let command = "norn --config 'my settings.toml' --port 47001";
        for (failure, subject, step) in [
            (
                ReloadFailure::control_file(ControlFileFailure::new(
                    ControlFile::Config,
                    ReloadStage::Parse,
                    "invalid TOML",
                )),
                "invalid TOML",
                "Fix the vault config",
            ),
            (
                ReloadFailure::environmental("disk full"),
                "disk full",
                "Check disk space",
            ),
            (
                ReloadFailure::store_damaged("bad page"),
                "bad page",
                "rebuild",
            ),
            (
                ReloadFailure::watcher_terminal("watch lost"),
                "watch lost",
                "Check the vault root",
            ),
            (
                ReloadFailure::lost_maintainership(),
                "lost exclusive access",
                "Check",
            ),
            (
                ReloadFailure::maintainer_contended(MaintainerIdentity::named(123, "1.2", 789)),
                "123",
                "Wait",
            ),
            (
                ReloadFailure::maintainer_contended(MaintainerIdentity::unknown()),
                "Another process",
                "Wait",
            ),
            (
                ReloadFailure::unsupported(),
                "does not support reload",
                "Check",
            ),
        ] {
            let detail = ErrorDetail::reload_failed(failure);
            let text = reload_advice(&name, &detail, Some(command));
            for part in [subject, step, command, "--vault notes"] {
                assert!(text.contains(part), "{part}: {text}");
            }
            assert!(!text.contains('{') && text.ends_with('.'), "{text}");
            let fallback = reload_advice(&name, &detail, None);
            assert!(
                fallback.contains("same endpoint and vault") && !fallback.contains("norn "),
                "{fallback}"
            );
        }
    }
}
