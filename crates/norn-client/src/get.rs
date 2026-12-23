//! `get`: one document as a structured record, the section or block its
//! target's anchor names, or one bounded page of one nested collection.
//!
//! A target is written as a link writes one: `note`, `folder/note`,
//! `note#Heading` or `note#^block`. A target naming several documents or
//! none is the host's refusal, kept whole. This is a structured read, never
//! an exact Markdown export: a body cut to fit the row says so, with how many
//! bytes the whole body has.
use super::dispatch::Client;
use super::find::{sized, token, unknown};
use super::grammar::{PageRequest, Paging, Projection, resolution_target};
use super::reads::SELECT_HELP;
use super::reads::{self, continuation, field_text, notes};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_console::{
    Column as View, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal,
    literal_text, record, table,
};
use norn_wire::{
    BodyText, CollectionPage, CollectionSelector, Content, DocumentRow, GetParams, GetReport,
    VaultAddress, VaultAnswer, Verb,
};
use serde::Serialize;
use serde_json::Value;

type Answer = VaultAnswer<GetReport>;

#[derive(Inputs)]
pub(super) struct Get {
    #[inputs(flatten)]
    vault: VaultOption,
    /// The document, as a link names it: note, folder/note, note#Heading or
    /// note#^block. Put a target that starts with a hyphen after --.
    #[argument]
    target: String,
    #[inputs(flatten)]
    projection: Projection,
    /// Page one nested collection instead of the record: links, headings,
    /// blocks, tags or findings.
    #[option(validate = one_of(["links", "headings", "blocks", "tags", "findings"]))]
    collection: Option<String>,
    #[inputs(flatten)]
    paging: Paging,
}

impl Get {
    fn query(&self) -> Result<impl FnOnce(VaultAddress) -> GetParams + use<>, Error> {
        let target = resolution_target(&self.target, "get")?;
        let columns = self.projection.columns()?;
        let collection = self
            .collection
            .as_deref()
            .map(|word| {
                serde_json::from_value::<CollectionSelector>(Value::String(word.to_owned()))
                    .map_err(|_| usage("Use links, headings, blocks, tags or findings."))
            })
            .transpose()?;
        if collection.is_none() && self.paging.is_set() {
            return Err(usage(
                "--limit and --cursor page a nested collection. Add --collection.",
            ));
        }
        if collection.is_some() && !columns.is_empty() {
            return Err(usage("Use --col or --collection, not both."));
        }
        let PageRequest { limit, after } = self.paging.page()?;
        Ok(move |vault| {
            let mut params = GetParams::new(vault, target).with_columns(columns);
            if let Some(collection) = collection {
                params = params.with_collection(collection);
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

pub(super) fn command(client: Client) -> Command<Get, ValueResult<Answer>> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Omit --col to read the whole record. Use note#Heading for a \
            section or note#^block for a block. Use --collection with --limit and \
            --cursor to page through a collection. A truncated body or collection \
            shows its full size. Use cat for a whole file unchanged."
        ))
        .examples([
            CommandExample::new("get --vault notes projects/plan"),
            CommandExample::new("get --vault notes 'plan#Next steps'"),
            CommandExample::new("get --vault notes plan --col status --col tags"),
            CommandExample::new("get --vault notes plan --collection links --limit 20"),
            CommandExample::new("get --vault notes -- -draft"),
        ]);
    Command::new("get")
        .description("Read one document, section, block or collection page.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Get>()
        .result(norn_console::page_views(human, collection_rows))
        .action(move |ctx: Context<Get, ValueResult<Answer>>| {
            let client = client.clone();
            async move {
                let query = ctx.inputs.query()?;
                reads::answer(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    Verb::Get,
                    query,
                    |answer| answer,
                )
                .await
            }
        })
}

/// A collection page's rows; a known page may be empty, an unknown one has
/// none. Any other shape is one record, not a page.
fn collection_rows(meta: &mut Value) -> Option<Value> {
    let report = &mut meta["report"];
    if report["shape"] != "collection" {
        return None;
    }
    let page = &mut report["page"]["page"];
    if page["state"] == "known" {
        page["value"].as_object_mut()?.remove("rows")
    } else {
        Some(Value::Array(Vec::new()))
    }
}

fn human(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let mut text = match &answer.report {
        GetReport::Record { document, .. } => document_text(document, ctx)?,
        GetReport::Section {
            path,
            heading,
            body,
            ..
        } => {
            let heading = match heading {
                Content::Known { value, .. } => {
                    format!(
                        "{} {}",
                        "#".repeat(value.level.into()),
                        literal(&value.text)
                    )
                }
                Content::Unknown { reason, .. } => unknown(reason),
                _ => String::new(),
            };
            let mut text = record(
                "path",
                &[("path", literal(path.as_str())), ("section", heading)],
                ctx,
            )?;
            text.push_str(&body_text(body));
            text
        }
        GetReport::Block {
            path, block, body, ..
        } => {
            let block = match block {
                Content::Known { value, .. } => format!("^{}", literal(&value.id)),
                Content::Unknown { reason, .. } => unknown(reason),
                _ => String::new(),
            };
            let mut text = record(
                "path",
                &[("path", literal(path.as_str())), ("block", block)],
                ctx,
            )?;
            text.push_str(&body_text(body));
            text
        }
        GetReport::Collection { path, page, .. } => collection_text(path.as_str(), page, ctx)?,
        _ => "This build cannot show this answer. Use --format json.\n".to_owned(),
    };
    text.push_str(&notes(answer));
    Ok(text)
}

fn document_text(document: &DocumentRow, ctx: &ViewContext) -> Result<String, Error> {
    let mut entries = vec![("path", literal(document.path.as_str()))];
    for (label, shown) in [
        ("content_hash", document.content_hash.as_ref().map(token)),
        (
            "links",
            document
                .links
                .is_some()
                .then(|| sized(document.links.as_ref(), |c| (c.items.len(), c.total))),
        ),
        (
            "headings",
            document
                .headings
                .is_some()
                .then(|| sized(document.headings.as_ref(), |c| (c.items.len(), c.total))),
        ),
        (
            "blocks",
            document
                .blocks
                .is_some()
                .then(|| sized(document.blocks.as_ref(), |c| (c.items.len(), c.total))),
        ),
        (
            "tags",
            document.tags.as_ref().map(|tags| match tags {
                Content::Known { value, .. } => {
                    let names = value
                        .items
                        .iter()
                        .map(|tag| literal(&tag.name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if value.is_truncated() {
                        format!("{names} ({} of {})", value.items.len(), value.total)
                    } else if names.is_empty() {
                        "(none)".to_owned()
                    } else {
                        names
                    }
                }
                Content::Unknown { reason, .. } => unknown(reason),
                _ => String::new(),
            }),
        ),
        (
            "findings",
            document
                .findings
                .is_some()
                .then(|| sized(document.findings.as_ref(), |c| (c.items.len(), c.total))),
        ),
    ] {
        if let Some(shown) = shown {
            entries.push((label, shown));
        }
    }
    let mut text = record("path", &entries, ctx)?;
    match &document.fields {
        Some(Content::Known { value, .. }) if value.is_empty() => {
            text.push_str("\nNo frontmatter fields selected.\n");
        }
        Some(Content::Known { value, .. }) => {
            let rows: Vec<(String, String)> = value
                .iter()
                .map(|(key, value)| (literal(key), field_text(value)))
                .collect();
            text.push('\n');
            text.push_str(
                &table(TableConfig::new().columns(vec![
                        View::new("0")
                            .header("Field")
                            .format(|_, row: &(String, String), _| row.0.clone()),
                        View::new("1")
                            .header("Value")
                            .format(|_, row: &(String, String), _| row.1.clone()),
                    ]))
                .render(&rows, ctx)?,
            );
        }
        Some(Content::Unknown { reason, .. }) => {
            text.push_str(&format!("\nFields: {}\n", unknown(reason)));
        }
        _ => {}
    }
    if let Some(body) = &document.body {
        text.push_str(&body_text(body));
    }
    Ok(text)
}

/// A body under a label, its truncation stated with the whole body's size.
fn body_text(body: &Content<BodyText>) -> String {
    match body {
        Content::Known { value, .. } => {
            let mut text = format!("\nBody:\n{}", literal_text(value.text()));
            if !text.ends_with('\n') {
                text.push('\n');
            }
            if value.is_truncated() {
                text.push_str(&format!(
                    "Body truncated: showing {} of {} bytes.\n",
                    value.text().len(),
                    value.byte_length()
                ));
            }
            text
        }
        Content::Unknown { reason, .. } => format!("\nBody: {}\n", unknown(reason)),
        _ => String::new(),
    }
}

/// The keys a collection's human table shows, in order.
fn keys(selector: CollectionSelector) -> &'static [&'static str] {
    match selector {
        CollectionSelector::Links => &["target", "family", "anchor", "span"],
        CollectionSelector::Headings => &["level", "text", "span"],
        CollectionSelector::Blocks => &["id", "span"],
        CollectionSelector::Tags => &["name", "source", "span"],
        _ => &["kind", "severity", "message"],
    }
}

fn collection_text(path: &str, page: &CollectionPage, ctx: &ViewContext) -> Result<String, Error> {
    let selector = page.selector();
    let (rows, next, moved) = match page {
        CollectionPage::Links { page, .. } => known_rows(page),
        CollectionPage::Headings { page, .. } => known_rows(page),
        CollectionPage::Blocks { page, .. } => known_rows(page),
        CollectionPage::Tags { page, .. } => known_rows(page),
        CollectionPage::Findings { page, .. } => known_rows(page),
        _ => Err("(unknown: unsupported)".to_owned()),
    }
    .map_or_else(
        |reason| (Err(reason), None, Vec::new()),
        |(r, n, m)| (Ok(r), n, m),
    );
    let name = serde_json::to_value(selector).unwrap_or_default();
    let name = name.as_str().unwrap_or_default();
    let mut text = format!("{} of {}:\n", capitalized(name), literal(path));
    match rows {
        Err(reason) => text.push_str(&format!("{reason}\n")),
        Ok(rows) if rows.is_empty() => text.push_str(&format!("No {name} on this page.\n")),
        Ok(rows) => {
            let columns = keys(selector)
                .iter()
                .map(|key| {
                    View::new(key)
                        .header(capitalized(key))
                        .format(|value: &Value, _: &Value, _| cell(value))
                })
                .collect();
            text.push_str(&table(TableConfig::new().columns(columns)).render(&rows, ctx)?);
        }
    }
    text.push_str(&continuation(next.as_ref(), &moved));
    Ok(text)
}

type Rows = (Vec<Value>, Option<norn_wire::Cursor>, Vec<norn_wire::Moved>);

/// A page's rows as data, its continuation and movement, or why its content
/// is unknown. The rows are read as data so one table shows every row type.
fn known_rows<P: Serialize>(page: &Content<P>) -> Result<Rows, String> {
    match page {
        Content::Known { value, .. } => {
            let mut value = serde_json::to_value(value).unwrap_or_default();
            let rows = match value["rows"].take() {
                Value::Array(rows) => rows,
                _ => Vec::new(),
            };
            let next = serde_json::from_value(value["next"].take()).ok().flatten();
            let moved = serde_json::from_value(value["moved"].take()).unwrap_or_default();
            Ok((rows, next, moved))
        }
        Content::Unknown { reason, .. } => Err(unknown(reason)),
        _ => Err("(unknown)".to_owned()),
    }
}

/// A cell as data: text unquoted and made literal, a position by its line,
/// nothing for null, anything else compact.
fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => literal(text),
        Value::Object(map) if map.contains_key("line") => map["line"].to_string(),
        other => literal(&other.to_string()),
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::VaultName;
    use norn_wire::{Column, ResolutionTarget};

    fn get(target: &str, col: &[&str], collection: Option<&str>, limit: Option<&str>) -> Get {
        Get {
            vault: VaultOption::default(),
            target: target.to_owned(),
            projection: Projection {
                col: col.iter().map(|word| (*word).to_owned()).collect(),
                all_cols: false,
            },
            collection: collection.map(str::to_owned),
            paging: Paging {
                limit: limit.map(str::to_owned),
                cursor: None,
            },
        }
    }

    #[test]
    fn get_reads_records_sections_and_bounded_collections() {
        let name = VaultName::new("notes").unwrap();
        let address = || VaultAddress::name(name.clone());
        let target = |text| ResolutionTarget::new(text).unwrap();
        assert_eq!(
            get("-dash#Intro", &["status"], None, None).query().unwrap()(VaultAddress::name(
                name.clone()
            )),
            GetParams::new(address(), target("-dash#Intro"))
                .with_columns([Column::field("status")])
        );
        assert_eq!(
            get("plan", &[], Some("links"), Some("2")).query().unwrap()(VaultAddress::name(
                name.clone()
            )),
            GetParams::new(address(), target("plan"))
                .with_collection(CollectionSelector::Links)
                .with_limit(2)
        );
        for (bad, expected) in [
            (get("plan", &[], None, Some("2")), "--collection"),
            (
                get("plan", &["status"], Some("tags"), None),
                "--col or --collection",
            ),
            (get("", &[], None, None), "get"),
        ] {
            let Err(error) = bad.query() else {
                panic!("{expected} accepted")
            };
            let text = crate::grammar::tests::message(error);
            assert!(text.contains(expected), "{text}");
        }
    }
}
