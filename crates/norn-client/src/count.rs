//! A count sends one typed request on the connection that passed hello. A
//! count selected by working directory resolves it first on that connection.
use super::dispatch::{Client, Effect, shell_word};
use super::predicate::PredicateOptions;
use super::select::Selection;
use super::{Globals, usage};
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, table,
};
use norn_wire::{
    CountParams, CountReport, GroupKey, Tally, Unsatisfied, VaultAddress, VaultAnswer, VaultName,
    Verb,
};
use serde_json::json;

type Answer = VaultAnswer<CountReport>;

#[derive(Inputs)]
pub(super) struct Count {
    /// Group documents by this frontmatter field.
    #[option]
    by: String,
    #[inputs(flatten)]
    filters: PredicateOptions,
    /// Return at most this many groups.
    #[option]
    limit: Option<String>,
    /// Continue from the previous page's cursor.
    #[option]
    cursor: Option<String>,
}

impl Count {
    /// Check every input locally, before any connection, and return the
    /// params for whichever vault the selection names.
    fn query(&self) -> Result<impl FnOnce(VaultName) -> CountParams + use<>, Error> {
        if self.by.is_empty() {
            return Err(usage("Supply a field name after --by."));
        }
        let predicates = self.filters.predicates()?;
        let limit = self
            .limit
            .as_ref()
            .map(|limit| {
                limit
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| usage("Supply a positive integer for --limit."))
            })
            .transpose()?;
        let after = self
            .cursor
            .as_ref()
            .map(|cursor| {
                serde_json::from_str(cursor)
                    .map_err(|_| usage("Use the cursor from the previous page."))
            })
            .transpose()?;
        let by = GroupKey::field(&self.by);
        Ok(move |name| {
            let mut params = CountParams::new(VaultAddress::name(name))
                .with_by([by])
                .with_predicates(predicates);
            if let Some(limit) = limit {
                params = params.with_limit(limit);
            }
            if let Some(after) = after {
                params = params.with_after(after);
            }
            params
        })
    }
}

pub(super) fn command(client: Client) -> Command<Count, ValueResult<Answer>> {
    let help = HelpCommandFacts::new()
        .details(
            "Select a registered vault with --vault NAME, or run inside one; -C DIR \
            resolves DIR instead. The host starts if none answers, unless --config or \
            --port names its endpoint. \
            Repeat --where KEY=VALUE to require every filter. A bracketed list matches \
            any listed value. Double-quote items to preserve spaces or commas. \
            Double-quote the whole value to match literal brackets. \
            A document can occur in several groups. Use --cursor for the next page. \
            See norn --help for global options.",
        )
        .examples([
            CommandExample::new("count --vault notes --by status"),
            CommandExample::new("-C notes count --by status"),
            CommandExample::new("count --vault notes --by status --where 'status=[draft,review]'"),
            CommandExample::new(r#"count --vault notes --by status --where 'status="[draft]"'"#),
        ]);
    Command::new("count")
        .description("Count documents grouped by a frontmatter field.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Count>()
        .result(norn_console::page_views(human, |meta| {
            meta["report"].as_object_mut()?.remove("rows")
        }))
        .action(move |ctx: Context<Count, ValueResult<Answer>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let query = ctx.inputs.query()?;
                let selection = Selection::of(&ctx, &globals)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let name = selection.name(&mut link).await?;
                let answer: Answer = link
                    .call(Verb::Count, &query(name), Effect::of(Verb::Count))
                    .await?;
                let code = if answer.is_complete() { 0 } else { 3 };
                ctx.out.results(answer).await?;
                client.finish(&ctx, code).await?;
                Ok(())
            }
        })
}

fn human(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let mut text = if answer.report.rows.is_empty() {
        "No groups matched.\n".to_owned()
    } else {
        let groups = Column::new("group")
            .header("Value")
            .format(
                |_, row: &Tally, _| match row.group.first().and_then(Option::as_ref) {
                    Some(value) => literal(&json!(value).to_string()),
                    None => "(absent)".to_owned(),
                },
            );
        table(TableConfig::new().columns(vec![groups, Column::new("count").header("Documents")]))
            .render(&answer.report.rows, ctx)?
    };
    for part in &answer.unsatisfied {
        let reason = match part {
            Unsatisfied::UnknownGroupKey {
                key, did_you_mean, ..
            }
            | Unsatisfied::UnknownPredicateKey {
                key, did_you_mean, ..
            } => {
                let hint = if did_you_mean.is_empty() {
                    "Check its spelling.".to_owned()
                } else {
                    let names = did_you_mean
                        .iter()
                        .map(|name| json!(name).to_string())
                        .collect::<Vec<_>>()
                        .join(" or ");
                    format!("Did you mean {names}?")
                };
                format!("Unknown field {}. {hint}", json!(key))
            }
            _ => json!(part).to_string(),
        };
        text.push_str(&format!("Unsatisfied: {}\n", literal(&reason)));
    }
    for advisory in &answer.advisories {
        text.push_str(&format!(
            "Warning: {}\n",
            literal(&json!(advisory).to_string())
        ));
    }
    if !answer.report.moved.is_empty() {
        text.push_str("Warning: The source changed between pages.\n");
    }
    if let Some(cursor) = &answer.report.next {
        text.push_str(&format!(
            "Continue with --cursor {}\n",
            literal(&shell_word(&json!(cursor).to_string()))
        ));
    }
    Ok(text)
}
