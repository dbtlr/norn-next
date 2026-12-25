//! `apply` takes a single native plan document. Its address and any
//! registration precondition survive both a preview and a later submission.
use std::path::{Path, PathBuf};

use loomcli_core::{Command, Content, Context, Inputs};
use loomcli_validators::one_of;
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{ApplyParams, PlanDocument, Verb, read_yaml_plan};

use super::dispatch::Client;
use super::plan::{self, Approval, Output};
use super::select::{self, VaultOption};
use super::{Globals, NativePath, usage};

#[derive(Inputs)]
pub(super) struct Apply {
    /// One plan file, relative to -C DIR when given, or - for piped stdin.
    #[argument(validate = NativePath::AsWritten)]
    plan: Option<PathBuf>,
    /// A piped plan when the file is omitted or given as -.
    #[stdin]
    input: Option<Content>,
    /// Read the plan as json or yaml. Without it a .yaml or .yml file is
    /// YAML, and any other file and piped input are JSON.
    #[option(name = "input-format", validate = one_of(["json", "yaml"]))]
    input_format: Option<String>,
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    approval: Approval,
}

/// The format a plan's bytes are read as.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputFormat {
    Json,
    Yaml,
}

impl InputFormat {
    /// What `--input-format` says, and otherwise what the ending of `file`
    /// says. Piped input has no file and is JSON.
    fn of(named: Option<&str>, file: Option<&Path>) -> Self {
        let yaml = match named {
            Some(named) => named == "yaml",
            None => file
                .and_then(Path::extension)
                .is_some_and(|ending| ending == "yaml" || ending == "yml"),
        };
        if yaml {
            InputFormat::Yaml
        } else {
            InputFormat::Json
        }
    }

    /// The plan `bytes` spell, or what to tell the caller.
    fn read(self, bytes: &[u8]) -> Result<PlanDocument, String> {
        match self {
            InputFormat::Json => serde_json::from_slice(bytes)
                .map_err(|e| format!("Expected one JSON plan document. {e}")),
            InputFormat::Yaml => read_yaml_plan(bytes)
                .map(PlanDocument::operations)
                .map_err(|refusal| refusal.to_string()),
        }
    }
}

pub(super) fn command(client: Client) -> Command<Apply, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "Supply authored operations, in JSON or YAML, or a resolved plan, in JSON only. Save report.plan from a JSON preview, \
            or error.detail.plan after an interruption. Keep the plan intact. It names its own \
            vault, and --vault must agree. Repeating operations makes a new change. \
            Plans written for Norn 0.48.3 are not read. Write them again as operations. \
            {} See norn --help for global options.",
            plan::HELP
        ))
        .examples([
            CommandExample::new("apply plan.json --dry-run"),
            CommandExample::new("apply plan.json --yes"),
            CommandExample::new("apply - --dry-run < plan.json"),
            CommandExample::new("apply operations.yaml --dry-run"),
            CommandExample::new("apply - --input-format yaml --dry-run < operations.yaml"),
        ]);
    Command::new("apply")
        .description("Preview or apply a plan.")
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
                let file = ctx
                    .inputs
                    .plan
                    .as_deref()
                    .filter(|file| file.as_os_str() != "-");
                let bytes = match file {
                    Some(file) => {
                        let path = select::working_directory(&ctx, &globals).join(file);
                        tokio::fs::read(&path).await.map_err(|e| {
                            usage(literal(&format!(
                                "Cannot read plan {}: {e}",
                                path.display()
                            )))
                        })?
                    }
                    None => {
                        ctx.inputs
                            .input
                            .as_ref()
                            .ok_or_else(|| usage("Supply a plan file or pipe a plan to stdin."))?
                            .bytes()
                            .await?
                    }
                };
                let format = InputFormat::of(ctx.inputs.input_format.as_deref(), file);
                let plan = format
                    .read(&bytes)
                    .map_err(|refusal| usage(literal(&refusal)))?;
                if let Some(name) = ctx.inputs.vault.named()?
                    && &name != plan.vault().registered_name()
                {
                    return Err(usage(format!(
                        "The plan names {}. Remove --vault or supply a matching plan.",
                        plan.vault().registered_name()
                    )));
                }
                let mut link = client.connect(&ctx, &globals).await?;
                let answer = plan::apply(&mut link, ApplyParams::new(mode, plan)).await?;
                let approval = &ctx.inputs.approval;
                plan::finish(&client, &ctx, &mut link, approval, Verb::Apply, answer).await
            }
        })
}
