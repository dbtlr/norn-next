//! `find`: one page of the documents a conjunction matches, in a stated
//! order, each projected onto the requested columns.
//!
//! The human views show the path and one field per requested projection, a
//! nested collection or body by its size: a record for each document, or a
//! grid with `--format table`. There is no bare paths format; a script reads
//! `--format jsonl`.
use super::dispatch::Client;
use super::grammar::{FIELD_FLAG_HELP, Filters, Order, PageRequest, Paging, Projection};
use super::reads::{self, Shown, continuation, field_text, notes};
use super::reads::{FILTER_HELP, SELECT_HELP};
use super::select::VaultOption;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, View, ViewContext};
use norn_console::{
    Column, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TABLE, TableConfig, literal,
    record_set, table,
};
use norn_wire::{
    Column as Projected, Content, ContentHash, DocumentRow, FindParams, FindReport, VaultAddress,
    VaultAnswer, Verb,
};
use serde::Serialize;

#[derive(Inputs)]
pub(super) struct Find {
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    projection: Projection,
    #[inputs(flatten)]
    order: Order,
    #[inputs(flatten)]
    paging: Paging,
}

impl Find {
    fn query(
        &self,
    ) -> Result<
        (
            impl FnOnce(VaultAddress) -> FindParams + use<>,
            Vec<Projected>,
        ),
        Error,
    > {
        let predicates = self.filters.predicates()?;
        let columns = self.projection.columns()?;
        let sort = self.order.sort()?;
        let PageRequest { limit, after } = self.paging.page()?;
        let shown = columns.clone();
        Ok((
            move |vault| {
                let mut params = FindParams::new(vault)
                    .with_predicates(predicates)
                    .with_columns(columns);
                if let Some(sort) = sort {
                    params = params.with_sort(sort);
                }
                if let Some(limit) = limit {
                    params = params.with_limit(limit);
                }
                if let Some(after) = after {
                    params = params.with_after(after);
                }
                params
            },
            shown,
        ))
    }
}

pub(super) fn command(client: Client) -> Command<Find, ValueResult<Shown<FindReport>>> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} {FILTER_HELP} {FIELD_FLAG_HELP} \
            --col adds a column, field:NAME names a field \
            that shares a column's name, and --all-cols projects every column. Rows are \
            in path order unless --sort names path or a field. One invocation returns \
            one page. Use --cursor for the next."
        ))
        .examples([
            CommandExample::new("find --vault notes --eq status:draft"),
            CommandExample::new("find --vault notes --tag work --col status --sort due --desc"),
            CommandExample::new("find --vault notes --path 'archive/**' --limit 20"),
            CommandExample::new(r#"find --vault notes --matches='"-draft"' --format jsonl"#),
        ]);
    Command::new("find")
        .description("Find documents matching filters.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Find>()
        .result(
            norn_console::page_views(human, |meta| {
                meta["report"]["page"].as_object_mut()?.remove("rows")
            })
            .view(TABLE, View::new(grid)),
        )
        .action(move |ctx: Context<Find, ValueResult<Shown<FindReport>>>| {
            let client = client.clone();
            async move {
                let (query, columns) = ctx.inputs.query()?;
                let labels = columns.iter().filter_map(label).collect();
                reads::answer(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    Verb::Find,
                    query,
                    |answer| Shown { labels, answer },
                )
                .await
            }
        })
}

/// The column key a requested projection is read from on a serialized row,
/// tagged so a field named like a column stays a field. Path is always shown.
pub(crate) fn label(column: &Projected) -> Option<String> {
    match column {
        Projected::Path {} => None,
        Projected::Field { key, .. } => Some(format!("field:{key}")),
        other => serde_json::to_value(other)
            .ok()
            .and_then(|value| value["col"].as_str().map(str::to_owned)),
    }
}

pub(crate) fn cell(row: &DocumentRow, label: &str) -> String {
    if let Some(key) = label.strip_prefix("field:") {
        return match &row.fields {
            Some(Content::Known { value, .. }) => value
                .get(key)
                .map_or_else(|| "(absent)".to_owned(), field_text),
            Some(Content::Unknown { reason, .. }) => unknown(reason),
            _ => String::new(),
        };
    }
    match label {
        "content_hash" => row.content_hash.as_ref().map_or_else(String::new, token),
        "fields" => match &row.fields {
            Some(Content::Known { value, .. }) => value
                .iter()
                .map(|(key, value)| format!("{}={}", literal(key), field_text(value)))
                .collect::<Vec<_>>()
                .join(", "),
            Some(Content::Unknown { reason, .. }) => unknown(reason),
            _ => String::new(),
        },
        "body" => match &row.body {
            Some(Content::Known { value, .. }) => {
                if value.is_truncated() {
                    format!("{} of {} bytes", value.text().len(), value.byte_length())
                } else {
                    format!("{} bytes", value.byte_length())
                }
            }
            Some(Content::Unknown { reason, .. }) => unknown(reason),
            _ => String::new(),
        },
        "links" => sized(row.links.as_ref(), |c| (c.items.len(), c.total)),
        "headings" => sized(row.headings.as_ref(), |c| (c.items.len(), c.total)),
        "blocks" => sized(row.blocks.as_ref(), |c| (c.items.len(), c.total)),
        "tags" => sized(row.tags.as_ref(), |c| (c.items.len(), c.total)),
        _ => sized(row.findings.as_ref(), |c| (c.items.len(), c.total)),
    }
}

/// A row's content hash, printed whole so it can be copied into a write's
/// condition.
pub(crate) fn token(hash: &Content<ContentHash>) -> String {
    match hash {
        Content::Known { value, .. } => value.to_string(),
        Content::Unknown { reason, .. } => unknown(reason),
        _ => String::new(),
    }
}

/// A nested collection by size: `3`, or `2 of 5` when the row was cut.
pub(crate) fn sized<C>(
    collection: Option<&Content<C>>,
    size: impl Fn(&C) -> (usize, u64),
) -> String {
    match collection {
        Some(Content::Known { value, .. }) => match size(value) {
            (shown, total) if (shown as u64) < total => format!("{shown} of {total}"),
            (_, total) => total.to_string(),
        },
        Some(Content::Unknown { reason, .. }) => unknown(reason),
        _ => String::new(),
    }
}

pub(crate) fn unknown<R: Serialize>(reason: &R) -> String {
    let reason = serde_json::to_value(reason).unwrap_or_default();
    format!(
        "(unknown: {})",
        literal(reason.as_str().unwrap_or("unknown"))
    )
}

/// Keep the field qualifier where a heading would otherwise be ambiguous.
pub(crate) fn header(label: &str) -> String {
    let name = label
        .strip_prefix("field:")
        .filter(|key| !super::grammar::COLUMNS.contains(key) && !key.starts_with("field:"))
        .unwrap_or(label);
    literal(name)
}

/// A document as a record: its path, then a field for each projection.
pub(crate) fn entries(row: &DocumentRow, labels: &[String]) -> Entries {
    let path = ("path".to_owned(), literal(row.path.as_str()));
    let projected = labels.iter().map(|label| (header(label), cell(row, label)));
    std::iter::once(path).chain(projected).collect()
}

/// What follows the rows of either human view.
fn closing(answer: &VaultAnswer<FindReport>) -> String {
    let page = &answer.report.page;
    notes(answer) + &continuation(page.next.as_ref(), &page.moved)
}

fn human(shown: &Shown<FindReport>, ctx: &ViewContext) -> Result<String, Error> {
    let rows = shown.answer.report.page.rows.iter();
    let rows: Vec<Entries> = rows.map(|row| entries(row, &shown.labels)).collect();
    Ok(record_set("path", &rows, ctx)? + &closing(&shown.answer))
}

fn grid(shown: &Shown<FindReport>, ctx: &ViewContext) -> Result<String, Error> {
    let page = &shown.answer.report.page;
    let text = if page.rows.is_empty() {
        "No documents on this page.\n".to_owned()
    } else {
        let mut columns = vec![
            Column::new("path")
                .header("Path")
                .format(|_, row: &DocumentRow, _| literal(row.path.as_str())),
        ];
        for label in &shown.labels {
            let header = header(label);
            let label = label.clone();
            columns.push(
                Column::new("path")
                    .header(header)
                    .format(move |_, row: &DocumentRow, _| cell(row, &label)),
            );
        }
        table(TableConfig::new().columns(columns)).render(&page.rows, ctx)?
    };
    Ok(text + &closing(&shown.answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::tests::no_filters;
    use norn_wire::VaultName;
    use norn_wire::{Direction, Predicate, Sort, SortKey};

    #[test]
    fn find_builds_one_typed_request_from_the_shared_grammar() {
        let find = Find {
            vault: VaultOption::default(),
            filters: Filters {
                eq: vec!["status:draft".into(), "status:review".into()],
                tag: vec!["work".into()],
                ..no_filters()
            },
            projection: Projection {
                col: vec!["due".into(), "links".into()],
                all_cols: false,
            },
            order: Order {
                sort: Some("due".into()),
                desc: true,
            },
            paging: Paging {
                limit: Some("10".into()),
                cursor: None,
            },
        };
        let name = VaultName::new("notes").unwrap();
        let (query, columns) = find.query().unwrap();
        assert_eq!(
            query(VaultAddress::name(name.clone())),
            FindParams::new(VaultAddress::name(name))
                .with_predicates([
                    Predicate::equal_to("status", "draft"),
                    Predicate::equal_to("status", "review"),
                    Predicate::tag("work"),
                ])
                .with_columns([Projected::field("due"), Projected::links()])
                .with_sort(Sort::new(SortKey::field("due"), Direction::Descending))
                .with_limit(10)
        );
        assert_eq!(
            columns.iter().filter_map(label).collect::<Vec<_>>(),
            ["field:due", "links"]
        );
    }

    #[tokio::test]
    async fn field_equality_spellings_build_the_same_find_request() {
        crate::grammar::tests::check_field_equality(&["find"], |inputs: Find, vault, predicate| {
            let (query, _) = inputs.query().unwrap();
            assert_eq!(
                query(vault.clone()),
                FindParams::new(vault).with_predicates([predicate])
            );
        })
        .await;
    }
}
