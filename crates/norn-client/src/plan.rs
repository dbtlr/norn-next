//! Shared selection and execution for commands that answer with an apply report.
use loomcli_core::{Context, Error, Inputs, ResultViews, ValueResult, ViewContext};
use norn_console::literal;
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuthorCondition, Forecast, PlanDocument, ResolvedPlan,
    VaultAddress, VaultAnswer, Verb,
};
use serde::Serialize;

mod fault;
mod lines;
mod provenance;
mod view;
use view::human;
pub(super) use view::{
    apply_text, recovery, recovery_advice, refusal, refused_record, refused_record_text,
};

use super::dispatch::{Client, Effect, Link};
use super::select::{Selection, VaultOption};
use super::{Globals, usage};

pub(super) type Answer = VaultAnswer<ApplyReport>;
pub(super) type Output = ValueResult<Answer>;

pub(super) const HELP: &str = "Use --dry-run to preview or --yes to apply directly. \
    With neither option, preview and ask before applying that exact plan (default No). \
    Without terminal stdin and stderr, in CI or with --no-input, the default is preview only. \
    Output format never grants approval.";

#[derive(Inputs)]
#[inputs(option_set, exclusive("dry-run", "yes"))]
pub(super) struct Approval {
    /// Preview without asking or writing.
    #[option(name = "dry-run")]
    dry_run: bool,
    /// Apply directly without a preview.
    #[option]
    yes: bool,
}

/// The authored guards shared by the document commands. An `apply` takes
/// the conditions and force flag from its plan instead.
#[derive(Inputs)]
#[inputs(option_set)]
pub(super) struct Guards {
    /// Require an author condition as JSON (content_hash, expected_value or match_set).
    #[option]
    condition: Vec<String>,
    /// Allow new schema violations and report them. Still requires approval.
    #[option]
    pub(super) force: bool,
}

impl Guards {
    pub(super) fn conditions(&self) -> Result<Vec<AuthorCondition>, Error> {
        self.condition
            .iter()
            .map(|word| {
                serde_json::from_str(word)
                    .map_err(|e| usage(literal(&format!("Expected --condition JSON. {e}"))))
            })
            .collect()
    }
}

/// A nested apply report (for example, a control file migration) can share
/// this decision while its own verb retains its post-apply behavior.
pub(super) enum Decision<'a> {
    Report,
    Declined,
    Apply(&'a ResolvedPlan),
}

/// The approval the preview `report` carries, for a command that sends its own
/// request again rather than the plan it showed.
pub(super) fn approval_of(report: &ApplyReport) -> Result<norn_wire::Approval, Error> {
    match report {
        ApplyReport::Previewed {
            approval: Some(approval),
            ..
        } => Ok(approval.clone()),
        _ => Err(super::dispatch::unavailable(
            "The host previewed this without an approval, so it cannot be applied as shown. Run \
             the command again.",
        )),
    }
}

impl Approval {
    pub(super) async fn decide<'a, I, R: 'static, T: Serialize + Sync + 'static>(
        &self,
        ctx: &Context<I, R>,
        link: &mut Link<R>,
        answer: &T,
        report: &'a ApplyReport,
        human: impl Fn(&T, &ViewContext) -> Result<String, Error> + Send + Sync + 'static,
    ) -> Result<Decision<'a>, Error> {
        let ApplyReport::Previewed { plan, forecast, .. } = report else {
            return Ok(Decision::Report);
        };
        if self.dry_run || self.yes || !ctx.interactive || !changes(plan, forecast) {
            return Ok(Decision::Report);
        }
        norn_console::preview(ctx, answer, human).await?;
        let began = std::time::Instant::now();
        let approved = norn_console::confirm(ctx, "Apply this plan?").await?;
        link.exclude_prompt(began);
        Ok(if approved {
            Decision::Apply(plan)
        } else {
            Decision::Declined
        })
    }

    pub(super) fn dry_run(&self) -> bool {
        self.dry_run
    }

    pub(super) fn yes(&self) -> bool {
        self.yes
    }

    pub(super) fn mode(&self) -> ApplyMode {
        if self.yes {
            ApplyMode::Apply
        } else {
            ApplyMode::Preview
        }
    }
}

pub(super) fn views() -> ResultViews<Answer> {
    norn_console::report_views(human, norn_console::exact_json)
}

/// Send the native command with its selected registration. Expand targets
/// only in the host. An approval goes through `apply` below.
pub(super) async fn document<I, P: Serialize>(
    client: &Client,
    ctx: &Context<I, Output>,
    vault: &VaultOption,
    approval: &Approval,
    verb: Verb,
    query: impl FnOnce(VaultAddress, ApplyMode) -> P,
) -> Result<(), Error> {
    let mode = approval.mode();
    let globals = ctx.globals::<Globals>()?;
    let selection = Selection::of(ctx, vault, &globals)?;
    let mut link = client.connect(ctx, &globals).await?;
    let address = selection.resolve(&mut link).await?.into_address();
    let params = query(address.clone(), mode);
    let answer: Answer = link
        .call_with_next_step(verb, &params, Some(&address), Effect::plan(mode), |error| {
            refusal(verb, error)
        })
        .await?;
    finish(client, ctx, &mut link, approval, verb, answer).await
}

fn changes(plan: &ResolvedPlan, forecast: &Forecast) -> bool {
    forecast.landed.len() != plan.transitions.len()
        || !forecast.folders_made.is_empty()
        || !forecast.folders_removed.is_empty()
}

pub(super) async fn finish<I>(
    client: &Client,
    ctx: &Context<I, Output>,
    link: &mut Link<Output>,
    approval: &Approval,
    command: Verb,
    mut answer: Answer,
) -> Result<(), Error> {
    let code = match approval
        .decide(ctx, link, &answer, &answer.report, human)
        .await?
    {
        Decision::Report => 0,
        Decision::Declined => 5,
        Decision::Apply(plan) => {
            let approved = ApplyParams::new(ApplyMode::Apply, PlanDocument::resolved(plan.clone()));
            answer = apply(link, approved.previewed_by(command)).await?;
            0
        }
    };
    ctx.out.results(answer).await?;
    client.finish(ctx, code).await
}

pub(super) async fn apply(link: &mut Link<Output>, params: ApplyParams) -> Result<Answer, Error> {
    let resolved = match &params.plan {
        PlanDocument::Resolved(plan) => Some(plan),
        _ => None,
    };
    link.call_submitting(
        Verb::Apply,
        &params,
        Some(params.plan.vault()),
        Effect::plan(params.mode),
        resolved,
        |error| refusal(Verb::Apply, error),
    )
    .await
}

/// A standalone Loom stdin declaration advertises a bare pipe as input.
/// These commands require explicit --stdin, even with redirected stdin.
#[derive(Inputs)]
#[inputs(option_set, exclusive("content", "stdin"))]
pub(super) struct TextInput {
    /// Literal text. Use --content=- for a single dash.
    #[option]
    content: Option<String>,
    /// Send UTF-8 text from piped stdin without trimming it.
    #[option]
    stdin: bool,
}

impl TextInput {
    pub(super) fn provided(&self) -> bool {
        self.stdin || self.content.is_some()
    }

    pub(super) async fn read(&self, host: &loomcli_core::Host) -> Result<Option<String>, Error> {
        if !self.stdin {
            return Ok(self.content.clone());
        }
        if host.terminal.stdin().is_tty {
            return Err(usage("Pipe text into norn when using --stdin."));
        }
        let input = host.stdin();
        let mut bytes = Vec::new();
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = input.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| usage("Supply valid UTF-8 text on stdin."))
    }
}
