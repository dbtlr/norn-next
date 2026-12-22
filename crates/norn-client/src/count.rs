//! `count`: how many documents match, grouped by the keys `--by` names.
//!
//! One document can stand in several groups (a list value, several tags), so
//! the human view never sums groups into a total. Without `--by` the host
//! answers one ungrouped tally, which is the match total.
use super::dispatch::Client;
use super::grammar::{FIELD_FLAG_HELP, Filters, PageRequest, Paging, group_keys};
use super::reads::{self, FILTER_HELP, SELECT_HELP, Shown, continuation, group_text, notes};
use super::select::VaultOption;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, table,
};
use norn_wire::{CountParams, CountReport, Tally, VaultAddress, Verb};

#[derive(Inputs)]
pub(super) struct Count {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Group by this frontmatter field, or by tag. Repeat for one group per
    /// combination of values.
    #[option]
    by: Vec<String>,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    paging: Paging,
}

impl Count {
    /// Check every input locally, before any connection, and return the
    /// params for whichever vault the selection names.
    fn query(&self) -> Result<impl FnOnce(VaultAddress) -> CountParams + use<>, Error> {
        let by = group_keys(&self.by)?;
        let predicates = self.filters.predicates()?;
        let PageRequest { limit, after } = self.paging.page()?;
        Ok(move |vault| {
            let mut params = CountParams::new(vault)
                .with_by(by)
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

pub(super) fn command(client: Client) -> Command<Count, ValueResult<Shown<CountReport>>> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} {FILTER_HELP} {FIELD_FLAG_HELP} \
            Use --by tag for vault tags and --by field:tag \
            for a frontmatter field named tag. A document can occur in several groups. \
            (missing) counts documents without the field or with it null, as --missing does. \
            (no usable value) counts those holding only something else, such as an empty list. \
            Omit --by for the total. Use --cursor to request the next page."
        ))
        .examples([
            CommandExample::new("count --vault notes --by status"),
            CommandExample::new("-C notes count --by status"),
            CommandExample::new("count --vault notes --by status --by tag"),
            CommandExample::new("count --vault notes --where 'status=[draft,review]'"),
            CommandExample::new(r#"count --vault notes --by status --where 'status="[draft]"'"#),
        ]);
    Command::new("count")
        .description("Count documents, grouped by fields or tags.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Count>()
        .result(norn_console::page_views(human, |meta| {
            meta["report"].as_object_mut()?.remove("rows")
        }))
        .action(
            move |ctx: Context<Count, ValueResult<Shown<CountReport>>>| {
                let client = client.clone();
                async move {
                    let query = ctx.inputs.query()?;
                    let labels = ctx.inputs.by.iter().map(|key| literal(key)).collect();
                    reads::answer(
                        &client,
                        &ctx,
                        &ctx.inputs.vault,
                        Verb::Count,
                        query,
                        |answer| Shown { labels, answer },
                    )
                    .await
                }
            },
        )
}

fn human(shown: &Shown<CountReport>, ctx: &ViewContext) -> Result<String, Error> {
    let answer = &shown.answer;
    let rows = &answer.report.rows;
    let mut text = if shown.labels.is_empty() {
        // The ungrouped tally is the match total; no rows means none matched.
        let total = rows.first().map_or(0, |row| row.count);
        let noun = if total == 1 { "document" } else { "documents" };
        format!("{total} {noun} matched.\n")
    } else if rows.is_empty() {
        "No groups on this page.\n".to_owned()
    } else {
        let mut columns: Vec<Column<Tally>> = shown
            .labels
            .iter()
            .enumerate()
            .map(|(at, label)| {
                Column::new("group")
                    .header(label.clone())
                    .format(move |_, row: &Tally, _| {
                        row.group.get(at).map(group_text).unwrap_or_default()
                    })
            })
            .collect();
        columns.push(Column::new("count").header("Documents"));
        table(TableConfig::new().columns(columns)).render(rows, ctx)?
    };
    text.push_str(&notes(answer));
    text.push_str(&continuation(
        answer.report.next.as_ref(),
        &answer.report.moved,
    ));
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::tests::no_filters;
    use norn_wire::GroupKey;
    use norn_wire::VaultName;

    fn count(by: &[&str]) -> Count {
        Count {
            vault: VaultOption::default(),
            by: by.iter().map(|word| (*word).to_owned()).collect(),
            filters: no_filters(),
            paging: Paging {
                limit: Some("2".to_owned()),
                cursor: None,
            },
        }
    }

    #[test]
    fn count_groups_by_several_keys_in_order_or_none_for_the_total() {
        let name = VaultName::new("notes").unwrap();
        let params = count(&["status", "tag"]).query().unwrap()(VaultAddress::name(name.clone()));
        assert_eq!(
            params,
            CountParams::new(VaultAddress::name(name.clone()))
                .with_by([GroupKey::field("status"), GroupKey::tag()])
                .with_limit(2)
        );
        let total = count(&[]).query().unwrap()(VaultAddress::name(name.clone()));
        assert!(total.by.is_empty());
    }

    #[tokio::test]
    async fn field_equality_spellings_build_the_same_count_request() {
        crate::grammar::tests::check_field_equality(
            &["count"],
            |inputs: Count, vault, predicate| {
                let query = inputs.query().unwrap();
                assert_eq!(
                    query(vault.clone()),
                    CountParams::new(vault).with_predicates([predicate])
                );
            },
        )
        .await;
    }
}
