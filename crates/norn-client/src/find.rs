//! `find`: one page of the documents a conjunction matches, in a stated
//! order, each projected onto the requested columns.
//!
//! The human views show the path and one field per requested projection:
//! `records` lists each item of a nested collection and prints a body, and the
//! grid of `--format table` shows them by their size. There is no bare paths
//! format; a script reads `--format jsonl`.
use super::dispatch::Client;
use super::grammar::{FIELD_FLAG_HELP, Filters, Order, PageRequest, Paging, Projection};
use super::reads::{self, Shown, continuation, field_text, label_text, lines_text, listed, notes};
use super::reads::{FILTER_HELP, SELECT_HELP};
use super::select::VaultOption;
use loomcli_core::{Command, Context, Error, Glyph, Inputs, ValueResult, View, ViewContext};
use norn_console::{
    Column, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TABLE, TableConfig, literal,
    record_set, table,
};
use norn_wire::{
    Anchor, Column as Projected, Content, ContentHash, DocumentRow, FindParams, FindReport,
    FindingRow, HeadingRow, LinkRow, Severity, VaultAddress, VaultAnswer, Verb,
};
use serde::Serialize;
use serde_json::json;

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

/// The marks a page's records share, styled once for all of them. A finding
/// in a row is marked by the word for its severity, in that severity's
/// colour, and not by its glyph: one character outside ASCII takes the whole
/// page off the fast path of Loom's last pass, which cost a page of a
/// thousand findings about fifteen times as long. A resolved link is the
/// exception: it is written with `→`, so a page of links is not ASCII.
pub(crate) struct Marks {
    arrow: String,
    warning: String,
    error: String,
}

impl Marks {
    pub(crate) fn new(ctx: &ViewContext) -> Self {
        Self {
            arrow: ctx.style.dim().apply(&Glyph::ArrowRight.marked()),
            warning: ctx.style.warning().apply("warning"),
            error: ctx.style.error().apply("error"),
        }
    }

    pub(crate) fn severity(&self, severity: Severity) -> &str {
        match severity {
            Severity::Error => &self.error,
            _ => &self.warning,
        }
    }
}

/// One requested column of a record: the label it prints under and the
/// [`label`] its value is read by.
pub(crate) struct Labelled<'a> {
    printed: String,
    column: &'a str,
}

/// The columns of a record whose own fields are `own` beside the path. A
/// frontmatter field with the name of a column or of one of them keeps its
/// qualifier, as does one whose name starts with it.
pub(crate) fn labelled<'a>(labels: &'a [String], own: &[&str]) -> Vec<Labelled<'a>> {
    labels
        .iter()
        .map(|column| {
            let name = column
                .strip_prefix("field:")
                .filter(|key| !super::grammar::COLUMNS.contains(key))
                .filter(|key| !own.contains(key) && !key.starts_with("field:"))
                .unwrap_or(column);
            Labelled {
                printed: label_text(name),
                column,
            }
        })
        .collect()
}

/// A field for each of `columns` that `row` holds.
pub(crate) fn projected(
    row: &DocumentRow,
    columns: &[Labelled<'_>],
    marks: &Marks,
) -> impl Iterator<Item = (String, String)> {
    columns.iter().filter_map(|column| {
        let value = part(row, column.column, marks)?;
        Some((column.printed.clone(), value))
    })
}

/// What a row holds under `label`, with each item of a collection listed, or
/// none for a part the row was not projected onto.
pub(crate) fn part(row: &DocumentRow, label: &str, marks: &Marks) -> Option<String> {
    let lines = "\n";
    if let Some(key) = label.strip_prefix("field:") {
        return known(row.fields.as_ref(), |fields| {
            fields
                .get(key)
                .map_or_else(|| "(absent)".to_owned(), field_text)
        });
    }
    match label {
        "content_hash" => known(row.content_hash.as_ref(), ToString::to_string),
        "fields" => known(row.fields.as_ref(), |fields| {
            let pairs = fields
                .iter()
                .map(|(key, value)| format!("{}={}", literal(key), field_text(value)));
            listed(pairs.collect(), fields.len() as u64, lines)
        }),
        "body" => known(row.body.as_ref(), |body| {
            let text = lines_text(body.text());
            match body.is_truncated() {
                true => format!(
                    "{text}\n({} of {} bytes shown)",
                    body.text().len(),
                    body.byte_length()
                ),
                false => text,
            }
        }),
        "links" => known(row.links.as_ref(), |links| {
            let items = links.items.iter().map(|link| link_line(link, marks));
            listed(items.collect(), links.total, lines)
        }),
        "headings" => known(row.headings.as_ref(), |headings| {
            let items = headings.items.iter().map(heading_line);
            listed(items.collect(), headings.total, lines)
        }),
        "blocks" => known(row.blocks.as_ref(), |blocks| {
            let items = blocks.items.iter();
            let items = items.map(|block| format!("^{}", literal(&block.id)));
            listed(items.collect(), blocks.total, lines)
        }),
        "tags" => known(row.tags.as_ref(), |tags| {
            let items = tags.items.iter().map(|tag| literal(&tag.name));
            listed(items.collect(), tags.total, ", ")
        }),
        _ => known(row.findings.as_ref(), |findings| {
            let items = findings.items.iter();
            let items = items.map(|finding| finding_line(finding, marks));
            listed(items.collect(), findings.total, lines)
        }),
    }
}

/// Content as `show` prints it, or why it is unknown.
pub(crate) fn known<T>(
    content: Option<&Content<T>>,
    show: impl FnOnce(&T) -> String,
) -> Option<String> {
    match content? {
        Content::Known { value, .. } => Some(show(value)),
        Content::Unknown { reason, .. } => Some(unknown(reason)),
        _ => None,
    }
}

/// A link by its target as written, then the document it resolves to, or its
/// health where that is not one document.
fn link_line(link: &LinkRow, marks: &Marks) -> String {
    let protocol = link.protocol.as_deref();
    let protocol = protocol.map_or_else(String::new, |protocol| format!("{protocol}://"));
    let anchor = match &link.anchor {
        Some(Anchor::Heading { text, .. }) => format!("#{text}"),
        Some(Anchor::Block { id, .. }) => format!("#^{id}"),
        _ => String::new(),
    };
    let written = literal(&format!("{protocol}{}{anchor}", link.target));
    let resolved = link.targets.as_ref().filter(|head| head.total() == 1);
    match resolved.and_then(|head| head.candidates().first()) {
        Some(document) => format!(
            "{written} {} {}",
            marks.arrow,
            literal(document.path.as_str())
        ),
        None => format!(
            "{written} ({})",
            json!(link.health()).as_str().unwrap_or("unknown")
        ),
    }
}

/// A heading as its document writes it.
pub(crate) fn heading_line(heading: &HeadingRow) -> String {
    format!(
        "{} {}",
        "#".repeat(heading.level.into()),
        literal(&heading.text)
    )
}

fn finding_line(finding: &FindingRow, marks: &Marks) -> String {
    let target = finding.target.as_ref();
    let target = target.map_or_else(String::new, |target| format!(" {}", json!(target)));
    format!(
        "{} {}{}: {}",
        marks.severity(finding.severity),
        finding.kind.as_str(),
        literal(&target),
        literal(&finding.message)
    )
}

/// What follows the rows of either human view.
fn closing(answer: &VaultAnswer<FindReport>) -> String {
    let page = &answer.report.page;
    notes(answer) + &continuation(page.next.as_ref(), &page.moved)
}

fn human(shown: &Shown<FindReport>, ctx: &ViewContext) -> Result<String, Error> {
    let columns = labelled(&shown.labels, &[]);
    let marks = Marks::new(ctx);
    let rows = shown.answer.report.page.rows.iter();
    let rows: Vec<Entries> = rows
        .map(|row| {
            let path = ("path".to_owned(), literal(row.path.as_str()));
            let projected = projected(row, &columns, &marks);
            std::iter::once(path).chain(projected).collect()
        })
        .collect();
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
pub(crate) mod tests {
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

    use crate::reads::testing::{answer, piped};
    use serde_json::{Value, json};

    fn shown(labels: &[&str], rows: Value) -> Shown<FindReport> {
        let page = json!({"rows": rows, "next": null, "moved": []});
        Shown {
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            answer: answer(json!({"page": page, "rule_sets": []})),
        }
    }

    fn known(value: Value) -> Value {
        json!({"state": "known", "value": value})
    }

    /// One document holding every part a record lists.
    pub(crate) fn whole_document() -> Value {
        let at = |line: u64| json!({"line": line, "column": 3, "byte_offset": 40});
        let link = |target: &str, protocol: Value, anchor: Value, paths: &[&str], health: &str| {
            let candidates: Vec<Value> = paths
                .iter()
                .map(|path| json!({"path": path, "suffix": path.trim_end_matches(".md")}))
                .collect();
            json!({"family": "wikilink", "embed": false, "protocol": protocol,
                "target": target, "title": null, "anchor": anchor, "span": at(4),
                "targets": {"candidates": candidates, "total": paths.len()}, "health": health})
        };
        let start = json!({"kind": "heading", "text": "Start here"});
        json!({
            "path": "projects/plan.md",
            "fields": known(json!({
                "due": {"kind": "scalar", "raw": "2027-01-15"},
                "status": {"kind": "scalar", "raw": "active"},
            })),
            "body": known(json!({"text": "# Release plan\n\nText\n", "byte_length": 21})),
            "links": known(json!({"total": 5, "items": [
                link("roadmap", Value::Null, Value::Null, &["projects/roadmap.md"], "healthy"),
                link("welcome", Value::Null, start, &["notes/welcome.md"], "healthy"),
                link("missing-note", Value::Null, Value::Null, &[], "broken"),
                link("log", Value::Null, Value::Null, &["a/log.md", "b/log.md"], "ambiguous"),
                link("example.com", json!("https"), Value::Null, &[], "not_judged"),
            ]})),
            "headings": known(json!({"total": 5, "items": [
                {"level": 1, "text": "Release plan", "slug": "release-plan", "span": at(5)},
                {"level": 2, "text": "Risks", "slug": "risks", "span": at(9)},
            ]})),
            "blocks": known(json!({"total": 1, "items": [{"id": "pinned", "span": at(7)}]})),
            "tags": known(json!({"total": 3, "items": [
                {"name": "release", "source": "frontmatter", "span": null},
                {"name": "planning", "source": "body", "span": at(8)},
            ]})),
            "findings": known(json!({"total": 2, "items": [
                {"id": 1, "kind": "link/broken", "severity": "warning",
                    "path": "projects/plan.md", "target": "missing-note", "span": at(4),
                    "head": {"candidates": [], "total": 0}, "hint": null,
                    "message": "the link names no document", "generation": 1,
                    "rule_set": null, "value": null},
                {"id": 2, "kind": "document/unreadable", "severity": "error",
                    "path": "projects/plan.md", "target": null, "span": null,
                    "head": {"candidates": [], "total": 0}, "hint": null,
                    "message": "the file is not UTF-8", "generation": 1,
                    "rule_set": null, "value": null},
            ]})),
        })
    }

    #[test]
    fn a_record_lists_every_item_of_a_collection_under_the_value_column() {
        let labels = [
            "links", "headings", "blocks", "tags", "findings", "fields", "body",
        ];
        assert_eq!(
            piped(human, &shown(&labels, json!([whole_document()]))),
            "path      projects/plan.md\n\
             links     roadmap → projects/roadmap.md\n\
             \x20         welcome#Start here → notes/welcome.md\n\
             \x20         missing-note (broken)\n\
             \x20         log (ambiguous)\n\
             \x20         https://example.com (not_judged)\n\
             headings  # Release plan\n\
             \x20         ## Risks\n\
             \x20         (2 of 5 shown)\n\
             blocks    ^pinned\n\
             tags      release, planning (2 of 3 shown)\n\
             findings  warning link/broken \"missing-note\": the link names no document\n\
             \x20         error document/unreadable: the file is not UTF-8\n\
             fields    due=\"2027-01-15\"\n\
             \x20         status=\"active\"\n\
             body      # Release plan\n\
             \n\
             \x20         Text\n\n\
             1 record\n"
        );
    }

    #[test]
    fn a_record_names_an_empty_part_an_absent_field_and_a_cut_body() {
        let empty = json!({"items": [], "total": 0});
        let row = json!({"path": "a.md", "links": known(empty.clone()), "tags": known(empty),
            "fields": known(json!({})),
            "body": known(json!({"text": "cut sho", "byte_length": 9000}))});
        let labels = ["links", "tags", "fields", "field:due", "body"];
        assert_eq!(
            piped(human, &shown(&labels, json!([row]))),
            "path    a.md\nlinks   (none)\ntags    (none)\nfields  (none)\n\
             due     (absent)\nbody    cut sho\n        (7 of 9000 bytes shown)\n\n\
             1 record\n"
        );
        let unknown = json!({"state": "unknown", "reason": "unreadable"});
        let row = json!({"path": "b.md", "links": unknown, "body": unknown, "fields": unknown});
        assert_eq!(
            piped(human, &shown(&["links", "body", "field:due"], json!([row]))),
            "path   b.md\nlinks  (unknown: unreadable)\nbody   (unknown: unreadable)\n\
             due    (unknown: unreadable)\n\n1 record\n"
        );
    }

    #[test]
    fn an_empty_page_is_a_count_in_records_and_a_sentence_in_the_grid() {
        let none = shown(&["links"], json!([]));
        assert_eq!(piped(human, &none), "0 records\n");
        assert_eq!(piped(grid, &none), "No documents on this page.\n");
    }

    #[test]
    fn the_grid_keeps_a_collection_by_its_size() {
        let text = piped(
            grid,
            &shown(&["links", "headings"], json!([whole_document()])),
        );
        assert!(
            text.contains("2 of 5") && !text.contains("roadmap"),
            "{text}"
        );
    }

    /// A label is data from the vault: its control characters are quoted, and
    /// Loom's own markup characters print as they are written.
    #[test]
    fn a_field_label_is_quoted_once_and_qualified_where_a_column_has_its_name() {
        let fields = json!({"path": {"kind": "scalar", "raw": "x"},
            "a\u{7}b": {"kind": "scalar", "raw": "y"},
            "m\u{E000}k": {"kind": "scalar", "raw": "z"}});
        let row = json!({"path": "a.md", "fields": known(fields)});
        let labels = ["field:path", "field:a\u{7}b", "field:m\u{E000}k"];
        let text = piped(human, &shown(&labels, json!([row])));
        for line in ["field:path  \"x\"", "a\\u0007b", "m\u{E000}k "] {
            assert!(text.contains(line), "{line:?}: {text}");
        }
    }
}
