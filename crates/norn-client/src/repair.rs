//! One batch of findings, resolved by the host and approved like any document plan.
use loomcli_core::{Command, Context, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts};
use norn_wire::{Confidence, RepairParams, Verb};

use super::dispatch::Client;
use super::grammar::{Filters, Findings, Paging};
use super::plan::{self, Approval, Output};
use super::reads::{FILTER_HELP, SELECT_HELP};
use super::select::VaultOption;
use super::usage;

#[derive(Inputs)]
pub(super) struct Repair {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Weakest fix to include (declared, derived or suggested). Defaults to derived.
    #[option]
    threshold: Option<String>,
    #[inputs(flatten)]
    findings: Findings,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    paging: Paging,
    #[inputs(flatten)]
    approval: Approval,
}

pub(super) fn command(client: Client) -> Command<Repair, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} {FILTER_HELP} Use --kind, --field, --target, --severity and --rule as in validate. \
            By default include schema fixes and unambiguous deductions. Use --threshold declared \
            for schema fixes alone or suggested to include guesses. --limit counts selected \
            findings, finishing the last document. Repeat the selection with --cursor to \
            continue after it. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("repair --vault notes --dry-run"),
            CommandExample::new("repair --rule tasks --threshold declared --limit 20"),
            CommandExample::new("repair --kind link/broken --threshold suggested --dry-run"),
            CommandExample::new("repair --field owner --dry-run"),
        ]);
    Command::new("repair")
        .description("Preview or apply fixes for one batch of findings.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Repair>()
        .result(plan::views())
        .action(move |ctx: Context<Repair, Output>| {
            let client = client.clone();
            async move {
                let inputs = &ctx.inputs;
                let predicates = inputs.filters.predicates()?;
                let kinds = inputs.findings.kinds()?;
                let fields = inputs.findings.fields()?;
                let targets = inputs.findings.targets()?;
                let severity = inputs.findings.severity()?;
                let rule = inputs.findings.rule()?;
                let page = inputs.paging.page()?;
                let threshold = inputs
                    .threshold
                    .as_deref()
                    .map(|word| {
                        serde_json::from_value::<Confidence>(word.into())
                            .map_err(|_| usage("Use --threshold declared, derived or suggested."))
                    })
                    .transpose()?;
                plan::document(
                    &client,
                    &ctx,
                    &inputs.vault,
                    &inputs.approval,
                    Verb::Repair,
                    move |vault, mode| {
                        let mut params = RepairParams::new(vault, mode)
                            .with_predicates(predicates)
                            .with_kinds(kinds)
                            .with_fields(fields)
                            .with_targets(targets);
                        params.rule = rule;
                        params.severity = severity;
                        params.limit = page.limit;
                        params.after = page.after;
                        params.threshold = threshold;
                        params
                    },
                )
                .await
            }
        })
}
