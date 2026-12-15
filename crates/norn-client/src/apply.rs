//! `apply` takes a single native plan document. Its address and any
//! registration precondition survive both a preview and a later submission.
use std::path::PathBuf;

use loomcli_core::{Command, Content, Context, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::PlanDocument;

use super::dispatch::Client;
use super::plan::{self, Approval, Output};
use super::select::{self, VaultOption};
use super::{Globals, NativePath, usage};

#[derive(Inputs)]
pub(super) struct Apply {
    /// One JSON plan file, relative to -C DIR when given, or - for piped stdin.
    #[argument(validate = NativePath::AsWritten)]
    plan: Option<PathBuf>,
    /// A piped JSON plan when the file is omitted or given as -.
    #[stdin]
    input: Option<Content>,
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    approval: Approval,
}

pub(super) fn command(client: Client) -> Command<Apply, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "Supply authored operations or a resolved plan. Save report.plan from a JSON preview, \
            or error.detail.plan after an interruption. Keep the plan intact. It names its own \
            vault, and --vault must agree. Repeating operations makes a new change. \
            {} See norn --help for global options.",
            plan::HELP
        ))
        .examples([
            CommandExample::new("apply plan.json --dry-run"),
            CommandExample::new("apply plan.json --yes"),
            CommandExample::new("apply - --dry-run < plan.json"),
        ]);
    Command::new("apply")
        .description("Preview or apply a JSON plan.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Apply>()
        .result(plan::views())
        .action(move |ctx: Context<Apply, Output>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let mode = ctx.inputs.approval.mode();
                // Loom's file content argument resolves against the process
                // directory before the action can apply the global -C option.
                let bytes = match ctx.inputs.plan.as_deref() {
                    Some(file) if file.as_os_str() != "-" => {
                        let path = select::working_directory(&ctx, &globals).join(file);
                        tokio::fs::read(&path).await.map_err(|e| {
                            usage(literal(&format!(
                                "Cannot read plan {}: {e}",
                                path.display()
                            )))
                        })?
                    }
                    _ => {
                        ctx.inputs
                            .input
                            .as_ref()
                            .ok_or_else(|| {
                                usage("Supply a plan file or pipe a JSON plan to stdin.")
                            })?
                            .bytes()
                            .await?
                    }
                };
                let plan: PlanDocument = serde_json::from_slice(&bytes).map_err(|e| {
                    usage(literal(&format!("Expected one JSON plan document. {e}")))
                })?;
                if let Some(name) = ctx.inputs.vault.named()?
                    && &name != plan.vault().registered_name()
                {
                    return Err(usage(format!(
                        "The plan names {}. Remove --vault or supply a matching plan.",
                        plan.vault().registered_name()
                    )));
                }
                let mut link = client.connect(&ctx, &globals).await?;
                let answer = plan::apply(&mut link, plan, mode).await?;
                plan::finish(&client, &ctx, &mut link, &ctx.inputs.approval, answer).await
            }
        })
}
