//! `get`: one document as a structured record, the section or block its
//! target's anchor names, or one bounded page of one nested collection; or
//! several documents, one result each.
//!
//! A target is written as a link writes one: `note`, `folder/note`,
//! `note#Heading` or `note#^block`. One target is sent as `target`, and one
//! naming several documents or none is the host's refusal, kept whole. More
//! are sent as `targets` in one request, and such a target is its own result
//! beside the others. This is a structured read, never
//! an exact Markdown export: a body cut to fit the row says so, with how many
//! bytes the whole body has.
//!
//! `--section NAME`, repeatable, reads headings by name beside each note's
//! record, sent as `sections`.
use super::dispatch::Client;
use super::find::{sized, token, unknown};
use super::grammar::{PageRequest, Paging, Projection, resolution_target};
use super::reads::SELECT_HELP;
use super::reads::{self, continuation, field_text, notes, target_hint};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_console::{
    Column as View, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal,
    literal_text, record, table,
};
use norn_wire::{
    Anchor, BlockRow, BodyText, CollectionPage, CollectionSelector, Content, DocumentPath,
    DocumentRow, GetParams, GetReport, GetResult, GetTarget, HeadingRow, MAX_SECTIONS, MAX_TARGETS,
    ResolutionTarget, SectionResult, VaultAddress, VaultAnswer, Verb,
};
use serde::Serialize;
use serde_json::Value;

type Answer = VaultAnswer<GetReport>;

#[derive(Inputs)]
pub(super) struct Get {
    #[inputs(flatten)]
    vault: VaultOption,
    /// One or more documents, as a link names them: note, folder/note,
    /// note#Heading or note#^block. Put a target that starts with a hyphen
    /// after --.
    #[argument(name = "target", required)]
    targets: Vec<String>,
    #[inputs(flatten)]
    projection: Projection,
    /// Read the section under this heading in each note, as note#Name names
    /// it, taken whole, commas included. Repeat to read more. Without --col,
    /// the record is the path and these.
    #[option]
    section: Vec<String>,
    /// Page one nested collection instead of the record: links, headings,
    /// blocks, tags or findings.
    #[option(validate = one_of(["links", "headings", "blocks", "tags", "findings"]))]
    collection: Option<String>,
    #[inputs(flatten)]
    paging: Paging,
}

impl Get {
    fn query(&self) -> Result<impl FnOnce(VaultAddress) -> GetParams + use<>, Error> {
        let mut targets = self
            .targets
            .iter()
            .map(|target| resolution_target(target, "get"))
            .collect::<Result<Vec<_>, _>>()?;
        if targets.len() > MAX_TARGETS {
            return Err(usage(format!("Name at most {MAX_TARGETS} targets.")));
        }
        if self.section.len() > MAX_SECTIONS {
            return Err(usage(format!("Name at most {MAX_SECTIONS} sections.")));
        }
        if self.section.iter().any(String::is_empty) {
            return Err(usage("A --section names a heading, and one is empty."));
        }
        let sections = self.section.clone();
        let several = targets.len() > 1;
        if several && (self.collection.is_some() || self.paging.is_set()) {
            return Err(usage(
                "--collection, --limit and --cursor page one document. Name one target.",
            ));
        }
        let target = if several {
            GetTarget::Several(targets)
        } else {
            GetTarget::One(targets.pop().ok_or_else(|| usage("Name a target."))?)
        };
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
            let mut params = GetParams::of(vault, target)
                .with_columns(columns)
                .with_sections(sections);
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
            section or note#^block for a block. Name up to {MAX_TARGETS} targets to read \
            them together; a missing or ambiguous one keeps its place and exits 3. \
            Read up to {MAX_SECTIONS} headings in each with --section; a missing or \
            ambiguous one exits 3, where note#Heading takes the first match. \
            Use --collection with --limit and \
            --cursor to page through a collection. A truncated body or collection \
            shows its full size. Use cat for a whole file unchanged."
        ))
        .examples([
            CommandExample::new("get --vault notes projects/plan"),
            CommandExample::new("get --vault notes 'plan#Next steps'"),
            CommandExample::new("get --vault notes plan --col status --col tags"),
            CommandExample::new("get --vault notes plan budget timeline --col status"),
            CommandExample::new("get --vault notes plan budget --section Risks"),
            CommandExample::new("get --vault notes plan --collection links --limit 20"),
            CommandExample::new("get --vault notes -- -draft"),
        ]);
    Command::new("get")
        .description("Read documents, sections, blocks or a collection page.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Get>()
        .result(
            norn_console::page_views(human, collection_rows)
                .view(norn_console::TABLE, loomcli_core::View::new(human)),
        )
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
/// none. Several targets answer a row each. Any other shape is one record, not
/// a page.
fn collection_rows(meta: &mut Value) -> Option<Value> {
    let report = &mut meta["report"];
    if report["shape"] == "targets" {
        return report.as_object_mut()?.remove("results");
    }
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
        GetReport::Record {
            document, sections, ..
        } => {
            let mut text = document_text(document, Vec::new(), ctx)?;
            text.push_str(&sections_text(sections));
            text
        }
        GetReport::Section {
            path,
            heading,
            body,
            ..
        } => section_text(path, heading, body, Vec::new(), ctx)?,
        GetReport::Block {
            path, block, body, ..
        } => block_text(path, block, body, Vec::new(), ctx)?,
        GetReport::Collection { path, page, .. } => collection_text(path.as_str(), page, ctx)?,
        GetReport::Targets { results, .. } => results
            .iter()
            .map(|result| result_text(result, ctx))
            .collect::<Result<Vec<_>, _>>()?
            .join("\n"),
        _ => UNSHOWN.to_owned(),
    };
    text.push_str(&notes(answer));
    Ok(text)
}

const UNSHOWN: &str = "This build cannot show this answer. Use --format json.\n";

/// One of several targets' results: the target as it was asked for, above
/// what a get of it alone shows, so a name that matched a document elsewhere
/// is seen beside its path.
fn result_text(result: &GetResult, ctx: &ViewContext) -> Result<String, Error> {
    let asked = |target: &ResolutionTarget| vec![("target", literal(&target.to_string()))];
    match result {
        GetResult::Record {
            target,
            document,
            sections,
            ..
        } => {
            let part = match target.anchor().filter(|anchor| !anchor.is_empty()) {
                Some(Anchor::Heading { .. }) => "section",
                Some(Anchor::Block { .. }) => "block",
                _ => {
                    let mut text = document_text(document, asked(target), ctx)?;
                    text.push_str(&sections_text(sections));
                    return Ok(text);
                }
            };
            // The record of a place the document lacks is its path alone.
            let mut entries = asked(target);
            entries.push(("path", literal(document.path.as_str())));
            entries.push((part, "(missing)".to_owned()));
            record("path", &entries, ctx)
        }
        GetResult::Section {
            target,
            path,
            heading,
            body,
            ..
        } => section_text(path, heading, body, asked(target), ctx),
        GetResult::Block {
            target,
            path,
            block,
            body,
            ..
        } => block_text(path, block, body, asked(target), ctx),
        GetResult::Missing { target, .. } => {
            let mut entries = asked(target);
            entries.push(("path", "(no document matches)".to_owned()));
            record("target", &entries, ctx)
        }
        GetResult::Ambiguous { target, head, .. } => {
            let mut entries = asked(target);
            entries.push((
                "path",
                format!(
                    "(names {} documents) {}",
                    head.total(),
                    literal(&target_hint(head))
                ),
            ));
            record("target", &entries, ctx)
        }
        _ => Ok(UNSHOWN.to_owned()),
    }
}

/// Labeled values shown above a document's path.
type Above = Vec<(&'static str, String)>;

fn section_text(
    path: &DocumentPath,
    heading: &Content<HeadingRow>,
    body: &Content<BodyText>,
    mut entries: Above,
    ctx: &ViewContext,
) -> Result<String, Error> {
    let heading = heading_line(heading);
    entries.extend([("path", literal(path.as_str())), ("section", heading)]);
    let mut text = record("path", &entries, ctx)?;
    text.push_str(&body_text(body));
    Ok(text)
}

/// Each section under the name it was asked by: its heading and body, or
/// why it has none, a cut body stating its full size.
fn sections_text(sections: &[SectionResult]) -> String {
    sections
        .iter()
        .map(|section| match section {
            SectionResult::Section {
                section,
                heading,
                body,
                ..
            } => {
                let heading = heading_line(heading);
                format!(
                    "\nSection {}: {heading}{}",
                    literal(section),
                    body_text(body)
                )
            }
            SectionResult::Missing { section, .. } => {
                format!("\nSection {}: (missing)\n", literal(section))
            }
            SectionResult::Ambiguous { section, total, .. } => format!(
                "\nSection {}: (ambiguous: {total} headings match)\n",
                literal(section)
            ),
            _ => format!("\n{UNSHOWN}"),
        })
        .collect()
}

/// A heading as its document writes it, or why it is unknown.
fn heading_line(heading: &Content<HeadingRow>) -> String {
    match heading {
        Content::Known { value, .. } => {
            format!(
                "{} {}",
                "#".repeat(value.level.into()),
                literal(&value.text)
            )
        }
        Content::Unknown { reason, .. } => unknown(reason),
        _ => String::new(),
    }
}

fn block_text(
    path: &DocumentPath,
    block: &Content<BlockRow>,
    body: &Content<BodyText>,
    mut entries: Above,
    ctx: &ViewContext,
) -> Result<String, Error> {
    let block = match block {
        Content::Known { value, .. } => format!("^{}", literal(&value.id)),
        Content::Unknown { reason, .. } => unknown(reason),
        _ => String::new(),
    };
    entries.extend([("path", literal(path.as_str())), ("block", block)]);
    let mut text = record("path", &entries, ctx)?;
    text.push_str(&body_text(body));
    Ok(text)
}

fn document_text(
    document: &DocumentRow,
    mut entries: Above,
    ctx: &ViewContext,
) -> Result<String, Error> {
    entries.push(("path", literal(document.path.as_str())));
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
    use norn_wire::Column;
    use norn_wire::VaultName;

    fn get(target: &str, col: &[&str], collection: Option<&str>, limit: Option<&str>) -> Get {
        Get {
            vault: VaultOption::default(),
            targets: target.split(' ').map(str::to_owned).collect(),
            projection: Projection {
                col: col.iter().map(|word| (*word).to_owned()).collect(),
                all_cols: false,
            },
            section: Vec::new(),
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
        let hundred = vec!["a"; 100].join(" ");
        assert_eq!(
            get("plan budget#Q1", &[], None, None).query().unwrap()(address()),
            GetParams::several(address(), [target("plan"), target("budget#Q1")])
        );
        assert!(get(&hundred, &[], None, None).query().is_ok());
        let sectioned = |names: &[&str]| Get {
            section: names.iter().map(|name| (*name).to_owned()).collect(),
            ..get("plan", &["status"], None, None)
        };
        assert_eq!(
            sectioned(&["Risks, open", "Risks, open"]).query().unwrap()(address()),
            GetParams::new(address(), target("plan"))
                .with_columns([Column::field("status")])
                .with_sections(["Risks, open", "Risks, open"])
        );
        assert!(sectioned(&["a"; 20]).query().is_ok());
        for (bad, expected) in [
            (get("a b", &[], Some("tags"), None), "Name one target"),
            (get("a b", &[], None, Some("2")), "Name one target"),
            (get(&format!("{hundred} a"), &[], None, None), "at most 100"),
            (get("plan", &[], None, Some("2")), "--collection"),
            (
                get("plan", &["status"], Some("tags"), None),
                "--col or --collection",
            ),
            (get("", &[], None, None), "get"),
            (sectioned(&["a"; 21]), "at most 20 sections"),
            (sectioned(&["a", ""]), "empty"),
        ] {
            let Err(error) = bad.query() else {
                panic!("{expected} accepted")
            };
            let text = crate::grammar::tests::message(error);
            assert!(text.contains(expected), "{text}");
        }
    }
}
