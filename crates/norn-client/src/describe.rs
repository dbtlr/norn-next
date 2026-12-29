//! `describe`: one page of the facets a vault declares about itself and what
//! its documents carry, optionally of chosen kinds.
use super::dispatch::Client;
use super::grammar::{PageRequest, Paging};
use super::reads::SELECT_HELP;
use super::reads::{self, continuation, label_text, lines_text, notes};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TableConfig, literal,
    record_set, table,
};
use norn_wire::{DescribeParams, DescribeReport, FacetKind, VaultAddress, VaultAnswer, Verb};
use serde_json::{Map, Value};

type Answer = VaultAnswer<DescribeReport>;

#[derive(Inputs)]
pub(super) struct Describe {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Report only facets of this kind: declared_field, observed_field,
    /// declared_tag, path_rule, tag_pattern, undeclared_tags, creation_rule,
    /// inbox, rule or folder. Repeat for several kinds. With none, every kind
    /// but folder, which lists the folders that directly hold notes, is
    /// reported.
    #[option]
    facets: Vec<String>,
    #[inputs(flatten)]
    paging: Paging,
}

impl Describe {
    fn query(&self) -> Result<impl FnOnce(VaultAddress) -> DescribeParams + use<>, Error> {
        let facets = self
            .facets
            .iter()
            .map(|kind| {
                serde_json::from_value::<FacetKind>(Value::String(kind.clone())).map_err(|_| {
                    usage(format!(
                        "Unknown facet kind {}. Use one of {}.",
                        serde_json::json!(kind),
                        FacetKind::ALL.map(|kind| kind.as_str()).join(", ")
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let PageRequest { limit, after } = self.paging.page()?;
        Ok(move |vault| {
            let mut params = DescribeParams::new(vault).with_facets(facets);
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

pub(super) fn command(client: Client) -> Command<Describe, ValueResult<Answer>> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Facets are answered kind by kind. One invocation returns one \
            page. Use --cursor for the next."
        ))
        .examples([
            CommandExample::new("describe --vault notes"),
            CommandExample::new("describe --vault notes --facets declared_field --facets rule"),
            CommandExample::new("describe --vault notes --facets folder"),
        ]);
    Command::new("describe")
        .description("Describe what a vault declares and what its documents carry.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Describe>()
        .result(
            norn_console::page_views(human, |meta| meta["report"].as_object_mut()?.remove("rows"))
                .view(norn_console::TABLE, loomcli_core::View::new(grid)),
        )
        .action(move |ctx: Context<Describe, ValueResult<Answer>>| {
            let client = client.clone();
            async move {
                let query = ctx.inputs.query()?;
                reads::answer(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    Verb::Describe,
                    query,
                    |answer| answer,
                )
                .await
            }
        })
}

/// The field naming a facet, by the first of these its shape carries.
const NAMES: [&str; 5] = ["key", "name", "pattern", "target", "path"];

fn human(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let facets = facets(&answer.report);
    let rows: Vec<Entries> = facets.iter().map(entries).collect();
    Ok(record_set("facet", &rows, ctx)? + &closing(answer))
}

/// A facet as a record: its kind, its name, then every other key it holds.
fn entries(row: &Value) -> Entries {
    let Some(map) = row.as_object() else {
        return Entries::new();
    };
    let name = named(map);
    let leading = ["facet"].into_iter().chain(name);
    let leading = leading.filter_map(|key| map.get_key_value(key));
    let rest = map
        .iter()
        .filter(|(key, _)| key.as_str() != "facet" && Some(key.as_str()) != name);
    leading
        .chain(rest)
        .filter_map(|(key, value)| {
            let value = match value {
                Value::Null => return None,
                Value::String(text) => lines_text(text),
                other => literal(&other.to_string()),
            };
            Some((label_text(key), value))
        })
        .collect()
}

fn grid(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let page = &answer.report;
    let mut text = if page.rows.is_empty() {
        "No facets on this page.\n".to_owned()
    } else {
        let rows = facets(page);
        let columns = vec![
            Column::new("facet")
                .header("Facet")
                .format(|value: &Value, _: &Value, _| literal(value.as_str().unwrap_or_default())),
            Column::new("facet")
                .header("Name")
                .format(|_, row: &Value, _| {
                    NAMES
                        .iter()
                        .find_map(|key| row.get(*key).and_then(Value::as_str))
                        .map(literal)
                        .unwrap_or_default()
                }),
            Column::new("facet")
                .header("Details")
                .format(|_, row: &Value, _| details(row)),
        ];
        table(TableConfig::new().columns(columns)).render(&rows, ctx)?
    };
    text.push_str(&closing(answer));
    Ok(text)
}

/// What follows the facets of either human view.
fn closing(answer: &Answer) -> String {
    let page = &answer.report;
    notes(answer) + &continuation(page.next.as_ref(), &page.moved)
}

/// The page's facets as data, so one view shows every kind of them.
fn facets(page: &DescribeReport) -> Vec<Value> {
    let rows = page.rows.iter();
    rows.map(|facet| serde_json::to_value(facet).unwrap_or_default())
        .collect()
}

/// The key that names a facet, where its shape has one.
fn named(row: &Map<String, Value>) -> Option<&'static str> {
    NAMES
        .into_iter()
        .find(|key| row.get(*key).is_some_and(Value::is_string))
}

/// Every other field as `key=value`, values as compact data.
fn details(row: &Value) -> String {
    let Some(map) = row.as_object() else {
        return String::new();
    };
    let name = named(map);
    map.iter()
        .filter(|(key, _)| key.as_str() != "facet" && Some(key.as_str()) != name)
        .map(|(key, value)| {
            let value = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            format!("{key}={}", literal(&value))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::VaultName;

    #[test]
    fn describe_reads_facet_kinds_and_refuses_an_unknown_one_locally() {
        let describe = |facets: &[&str]| Describe {
            vault: VaultOption::default(),
            facets: facets.iter().map(|kind| (*kind).to_owned()).collect(),
            paging: Paging {
                limit: Some("3".into()),
                cursor: None,
            },
        };
        let name = VaultName::new("notes").unwrap();
        assert_eq!(
            describe(&["declared_field", "rule"]).query().unwrap()(VaultAddress::name(
                name.clone()
            )),
            DescribeParams::new(VaultAddress::name(name))
                .with_facets([FacetKind::DeclaredField, FacetKind::Rule])
                .with_limit(3)
        );
        assert_eq!(
            describe(&["folder"]).query().unwrap()(VaultAddress::name(
                VaultName::new("notes").unwrap()
            ))
            .facets,
            [FacetKind::Folder]
        );
        let Err(error) = describe(&["fields"]).query() else {
            panic!("an unknown kind was accepted")
        };
        let text = crate::grammar::tests::message(error);
        assert!(text.contains("declared_field"), "{text}");
    }

    #[test]
    fn a_facet_is_a_record_named_by_the_key_that_holds_its_name() {
        use crate::reads::testing::{answer, piped};
        let rows = serde_json::json!([
            {"facet": "declared_field", "key": "due", "field_type": "date"},
            {"facet": "rule", "name": "meeting", "severity": "warning",
                "match": {"frontmatter": {"type": ["meeting"]}}, "required": {"date": null}},
            {"facet": "undeclared_tags", "stance": "report"},
            {"facet": "creation_rule", "name": "task", "target": "tasks/x.md", "variables": [],
                "frontmatter_defaults": {}, "body": "# Task\n\nText\n"},
            {"facet": "creation_rule", "name": "bare", "target": "bare/x.md", "variables": ["x"],
                "frontmatter_defaults": {}, "body": null},
        ]);
        let page = |rows: Value| -> Answer {
            answer(serde_json::json!({"rows": rows, "next": null, "moved": []}))
        };
        assert_eq!(
            piped(human, &page(rows)),
            "facet       declared_field\nkey         due\nfield_type  date\n\n\
             facet     rule\nname      meeting\nseverity  warning\n\
             match     {\"frontmatter\":{\"type\":[\"meeting\"]}}\n\
             required  {\"date\":null}\n\n\
             facet   undeclared_tags\nstance  report\n\n\
             facet                 creation_rule\nname                  task\n\
             target                tasks/x.md\nvariables             []\n\
             frontmatter_defaults  {}\n\
             body                  # Task\n\
             \x20                     \n\
             \x20                     Text\n\n\
             facet                 creation_rule\nname                  bare\n\
             target                bare/x.md\nvariables             [\"x\"]\n\
             frontmatter_defaults  {}\n\n\
             5 records\n"
        );
        assert_eq!(piped(human, &page(Value::Array(vec![]))), "0 records\n");
        assert_eq!(
            piped(grid, &page(Value::Array(vec![]))),
            "No facets on this page.\n"
        );
    }
}
