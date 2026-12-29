//! `count`: how many documents match, grouped by the keys `--by` names.
//!
//! One document can stand in several groups (a list value, several tags), so
//! the human view never sums groups into a total. Without `--by` the host
//! answers one ungrouped tally, which is the match total. With `--summary` it
//! answers that total and each `--by` key's own breakdown.
use super::dispatch::{Client, shell_word};
use super::grammar::{FIELD_FLAG_HELP, Filters, PageRequest, Paging, group_keys};
use super::reads::{self, FILTER_HELP, SELECT_HELP, Shown, continuation, group_text, notes};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, table, tally,
};
use norn_wire::{
    CountPage, CountParams, CountReport, CountSummary, DateSummary, GroupEntry, GroupKey,
    KeySummary, Tally, VaultAddress, VaultAnswer, Verb,
};
use serde_json::json;

#[derive(Inputs)]
pub(super) struct Count {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Group by this frontmatter field, or by tag. Repeat for one group per
    /// combination of values.
    #[option]
    by: Vec<String>,
    /// Answer the total and each --by field's own largest groups and date
    /// range instead of the combinations.
    #[option]
    summary: bool,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    paging: Paging,
}

impl Count {
    /// Check every input locally, before any connection, and return the
    /// params for whichever vault the selection names.
    fn query(&self) -> Result<impl FnOnce(VaultAddress) -> CountParams + use<>, Error> {
        if self.summary && self.by.is_empty() {
            return Err(usage(
                "A summary covers the fields you name. Add --by FIELD for each one, \
                or remove --summary to count every match.",
            ));
        }
        if self.summary && self.paging.cursor.is_some() {
            return Err(usage(
                "A summary is one answer and has no next page. Remove --cursor, or use \
                --limit to show more groups of each field.",
            ));
        }
        let by = group_keys(&self.by)?;
        let predicates = self.filters.predicates()?;
        let PageRequest { limit, after } = self.paging.page()?;
        let summary = self.summary;
        Ok(move |vault| {
            let mut params = CountParams::new(vault)
                .with_by(by)
                .with_predicates(predicates);
            if summary {
                params = params.summarized();
            }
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
            Omit --by for the total. Use --cursor to request the next page. \
            With --summary, each --by field is counted on its own and shows its 10 \
            largest groups, or --limit of them, how many more it has, and its earliest \
            and latest date when the schema declares it a date."
        ))
        .examples([
            CommandExample::new("count --vault notes --by status"),
            CommandExample::new("-C notes count --by status"),
            CommandExample::new("count --vault notes --by status --by tag"),
            CommandExample::new("count --vault notes --summary --by status --by due"),
            CommandExample::new("count --vault notes --where 'status=[draft,review]'"),
            CommandExample::new(r#"count --vault notes --by status --where 'status="[draft]"'"#),
        ]);
    Command::new("count")
        .description("Count documents, grouped by fields or tags.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Count>()
        .result(
            norn_console::page_views(human, |meta| meta["report"].as_object_mut()?.remove("rows"))
                .view(norn_console::TABLE, loomcli_core::View::new(grid)),
        )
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
    let text = match &answer.report {
        CountReport::Tallies(page) if shown.labels.is_empty() || page.rows.is_empty() => {
            tallies(&shown.labels, page, ctx)?
        }
        CountReport::Tallies(page) => tally_rows(&shown.labels.join(", "), &page.rows, ctx),
        CountReport::Summary(summary) => {
            summary
                .keys
                .iter()
                .fold(matched(summary.total), |text, key| {
                    let word = literal(&by_word(&key.by));
                    text + "\n" + &tally_rows(&word, &key_groups(key), ctx) + &under_key(key)
                })
        }
        _ => String::new(),
    };
    Ok(text + &closing(answer))
}

/// Tally rows under `by KEYS`, a group of several keys joined by the glyph
/// that separates them.
fn tally_rows(keys: &str, rows: &[Tally], ctx: &ViewContext) -> String {
    let rows: Vec<(String, u64)> = rows
        .iter()
        .map(|row| {
            let members: Vec<String> = row.group.iter().map(group_text).collect();
            (members.join(" · "), row.count)
        })
        .collect();
    tally(&format!("by {keys}"), &rows, ctx)
}

fn grid(shown: &Shown<CountReport>, ctx: &ViewContext) -> Result<String, Error> {
    let answer = &shown.answer;
    let text = match &answer.report {
        CountReport::Tallies(page) => tallies(&shown.labels, page, ctx)?,
        CountReport::Summary(summary) => summarized(summary, ctx)?,
        _ => String::new(),
    };
    Ok(text + &closing(answer))
}

/// What follows the groups of either human view.
fn closing(answer: &VaultAnswer<CountReport>) -> String {
    let mut text = notes(answer);
    if let Some(page) = answer.report.page() {
        text.push_str(&continuation(page.next.as_ref(), &page.moved));
    }
    text
}

fn matched(total: u64) -> String {
    format!("{} matched.\n", counted(total, "document"))
}

/// `count` of `noun`, in the plural unless there is one.
fn counted(count: u64, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

/// One page of an ordinary count, under the `--by` words as they were written.
fn tallies(labels: &[String], page: &CountPage, ctx: &ViewContext) -> Result<String, Error> {
    let rows = &page.rows;
    if labels.is_empty() {
        // The ungrouped tally is the match total; no rows means none matched.
        return Ok(matched(rows.first().map_or(0, |row| row.count)));
    }
    if rows.is_empty() {
        return Ok("No groups on this page.\n".to_owned());
    }
    group_table(labels.iter().cloned(), rows, ctx)
}

/// One row per tally: a column per key, headed as `headers` name them, and the
/// documents in the group.
fn group_table(
    headers: impl IntoIterator<Item = String>,
    rows: &[Tally],
    ctx: &ViewContext,
) -> Result<String, Error> {
    let mut columns: Vec<Column<Tally>> = headers
        .into_iter()
        .enumerate()
        .map(|(at, header)| {
            Column::new("group")
                .header(header)
                .format(move |_, row: &Tally, _| {
                    row.group.get(at).map(group_text).unwrap_or_default()
                })
        })
        .collect();
    columns.push(Column::new("count").header("Documents"));
    table(TableConfig::new().columns(columns)).render(rows, ctx)
}

/// The total, then each key's groups under its own heading.
fn summarized(summary: &CountSummary, ctx: &ViewContext) -> Result<String, Error> {
    let mut text = matched(summary.total);
    for key in &summary.keys {
        text.push('\n');
        text.push_str(&key_text(key, ctx)?);
    }
    Ok(text)
}

/// One key's groups as a grid, and the lines under them.
fn key_text(key: &KeySummary, ctx: &ViewContext) -> Result<String, Error> {
    let word = literal(&by_word(&key.by));
    Ok(group_table([word], &key_groups(key), ctx)? + &under_key(key))
}

/// One key's groups: the documents with no value to group by, then its
/// largest groups.
fn key_groups(key: &KeySummary) -> Vec<Tally> {
    let mut rows = vec![Tally::new([GroupEntry::missing()], key.missing)];
    // A tag grouping has no such group.
    if key.by != GroupKey::tag() {
        rows.push(Tally::new(
            [GroupEntry::no_usable_value()],
            key.no_usable_value,
        ));
    }
    rows.extend(key.groups.iter().cloned());
    rows
}

/// How many more groups a key has, and the range of a date field.
fn under_key(key: &KeySummary) -> String {
    let mut text = String::new();
    if key.groups_omitted > 0 {
        text.push_str(&format!(
            "{} not shown. Raise --limit, or list every group with count --by {} and the same filters.\n",
            counted(key.groups_omitted, "more group"),
            literal(&shell_word(&by_word(&key.by)))
        ));
    }
    if let Some(dates) = &key.dates {
        text.push_str(&dates_text(dates));
    }
    text
}

fn dates_text(dates: &DateSummary) -> String {
    let mut text = match (&dates.earliest, &dates.latest) {
        (Some(earliest), Some(latest)) => format!(
            "Earliest {}. Latest {}.",
            literal(&json!(earliest).to_string()),
            literal(&json!(latest).to_string())
        ),
        _ => "No dates.".to_owned(),
    };
    if dates.not_a_date > 0 {
        let hold = if dates.not_a_date == 1 {
            "holds"
        } else {
            "hold"
        };
        text.push_str(&format!(
            " {} {hold} something that is not a date.",
            counted(dates.not_a_date, "document")
        ));
    }
    text.push('\n');
    text
}

/// The `--by` word that names `key`.
fn by_word(key: &GroupKey) -> String {
    match key {
        GroupKey::Tag { .. } => "tag".to_owned(),
        GroupKey::Field { key, .. } if key == "tag" || key.starts_with("field:") => {
            format!("field:{key}")
        }
        GroupKey::Field { key, .. } => key.clone(),
        _ => "(unknown)".to_owned(),
    }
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
            summary: false,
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

    #[test]
    fn a_summary_names_its_fields_and_takes_a_limit_but_no_cursor() {
        use crate::grammar::tests::message;
        let name = VaultName::new("notes").unwrap();
        let summary = |by: &[&str], cursor: Option<&str>| {
            let mut asked = count(by);
            asked.summary = true;
            asked.paging.cursor = cursor.map(str::to_owned);
            asked
        };
        assert_eq!(
            summary(&["status", "tag"], None).query().unwrap()(VaultAddress::name(name.clone())),
            CountParams::new(VaultAddress::name(name))
                .with_by([GroupKey::field("status"), GroupKey::tag()])
                .summarized()
                .with_limit(2)
        );
        for (bad, expected) in [
            (summary(&[], None), "Add --by FIELD"),
            (summary(&["status"], Some("abc")), "Remove --cursor"),
        ] {
            let Err(error) = bad.query() else {
                panic!("{expected} was accepted");
            };
            let text = message(error);
            assert!(text.contains(expected), "{text}");
        }
    }

    /// The printed word names the same key when it is passed back.
    #[test]
    fn a_printed_field_word_names_its_own_key() {
        for key in [
            GroupKey::tag(),
            GroupKey::field("status"),
            GroupKey::field("tag"),
            GroupKey::field("field:x"),
        ] {
            assert_eq!(group_keys(&[by_word(&key)]).unwrap(), [key]);
        }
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

    use crate::reads::testing::{answer, piped};
    use serde_json::Value;

    fn shown(labels: &[&str], report: Value) -> Shown<CountReport> {
        Shown {
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            answer: answer(report),
        }
    }

    fn page(rows: Value) -> Value {
        json!({"rows": rows, "next": null, "moved": [],
            "counted_at": {"epoch": "e", "generation": 1}})
    }

    fn value(text: &str) -> Value {
        json!({"kind": "value", "value": text})
    }

    #[test]
    fn groups_are_tally_rows_under_the_keys_with_their_values_joined() {
        let rows = json!([
            {"group": [value("task"), {"kind": "missing"}], "count": 12},
            {"group": [value("project"), value("active")], "count": 1},
        ]);
        assert_eq!(
            piped(human, &shown(&["type", "status"], page(rows))),
            "  by type, status\n\
             \x20   \"task\" · (missing)    ··········  12\n\
             \x20   \"project\" · \"active\"  ··········   1\n"
        );
        assert_eq!(
            piped(human, &shown(&["type"], page(json!([])))),
            "No groups on this page.\n"
        );
        let total = json!([{"group": [], "count": 8}]);
        assert_eq!(
            piped(human, &shown(&[], page(total))),
            "8 documents matched.\n"
        );
    }

    #[test]
    fn a_summary_tallies_each_key_with_its_sentences_directly_under_it() {
        let summary = json!({"total": 3, "keys": [
            {"by": {"by": "field", "key": "due"}, "missing": 1, "no_usable_value": 0,
                "groups": [{"group": [value("2027-01-10")], "count": 2}], "groups_omitted": 4,
                "dates": {"earliest": "2027-01-10", "latest": "2027-01-15", "not_a_date": 0}},
            {"by": {"by": "tag"}, "missing": 3, "no_usable_value": 0, "groups": [],
                "groups_omitted": 0, "dates": null},
        ]});
        assert_eq!(
            piped(human, &shown(&["due", "tag"], summary)),
            "3 documents matched.\n\n\
             \x20 by due\n\
             \x20   (missing)          ··········  1\n\
             \x20   (no usable value)  ··········  0\n\
             \x20   \"2027-01-10\"       ··········  2\n\
             4 more groups not shown. Raise --limit, or list every group with count --by \
             'due' and the same filters.\n\
             Earliest \"2027-01-10\". Latest \"2027-01-15\".\n\n\
             \x20 by tag\n\
             \x20   (missing)  ··········  3\n"
        );
    }
}
