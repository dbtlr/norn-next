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
//!
//! `records` prints each document as a record block with its frontmatter and
//! its text in parts under it, and a collection as a record set.
use super::dispatch::Client;
use super::find::{Marks, heading_line as written, known, part, sized, token, unknown};
use super::grammar::{PageRequest, Paging, Projection, resolution_target};
use super::reads::{
    self, SELECT_HELP, candidates_text, continuation, field_text, hint_text, label_text, notes,
    span_text, target_hint,
};
use super::select::VaultOption;
use super::usage;
use super::validate::finding_records;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_console::{
    Column as View, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TableConfig, literal,
    literal_text, record, record_set, section, table,
};
use norn_wire::{
    Anchor, BlockRow, BodyText, CandidateHead, CollectionPage, CollectionSelector, Content, Cursor,
    DocumentPath, DocumentRow, GetParams, GetReport, GetResult, GetTarget, HeadingRow, LinkRow,
    MAX_SECTIONS, MAX_TARGETS, Moved, ResolutionTarget, SectionResult, TagRow, VaultAddress,
    VaultAnswer, Verb,
};
use serde::Serialize;
use serde_json::{Value, json};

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
                .view(norn_console::TABLE, loomcli_core::View::new(grid)),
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
    if let GetReport::Collection { path, page, .. } = &answer.report {
        return collection_records(answer, path, page, ctx);
    }
    let mut parts = Parts::new(ctx);
    match &answer.report {
        GetReport::Record {
            document, sections, ..
        } => {
            parts.document(Vec::new(), document)?;
            parts.sections(sections)?;
        }
        GetReport::Section {
            path,
            heading,
            body,
            ..
        } => parts.heading(Vec::new(), path, heading, body)?,
        GetReport::Block {
            path, block, body, ..
        } => parts.block(Vec::new(), path, block, body)?,
        GetReport::Targets { results, .. } => {
            for result in results {
                parts.result(result)?;
            }
        }
        _ => parts.message(UNSHOWN),
    }
    parts.message(&notes(answer));
    Ok(parts.text)
}

/// The identifier of a block that lists properties and so highlights none. A
/// label quotes its control characters, so no frontmatter key can equal it.
const NO_IDENTIFIER: &str = "\n";

/// The parts of a record's answer, one blank line before each. Message lines
/// stand together, so one follows another with none.
struct Parts<'a> {
    text: String,
    after_message: bool,
    marks: Marks,
    ctx: &'a ViewContext,
}

type Fields = Vec<(&'static str, Option<String>)>;

impl<'a> Parts<'a> {
    fn new(ctx: &'a ViewContext) -> Self {
        Self {
            text: String::new(),
            after_message: false,
            marks: Marks::new(ctx),
            ctx,
        }
    }

    fn part(&mut self, text: &str) {
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(text);
        self.after_message = false;
    }

    fn message(&mut self, lines: &str) {
        if lines.is_empty() {
            return;
        }
        if !self.text.is_empty() && !self.after_message {
            self.text.push('\n');
        }
        self.text.push_str(lines);
        self.after_message = true;
    }

    /// A record block of the fields that hold a value.
    fn record(&mut self, identifier: &str, fields: Fields) -> Result<(), Error> {
        let fields: Vec<(&str, String)> = fields
            .into_iter()
            .filter_map(|(label, value)| Some((label, value?)))
            .collect();
        self.part(&record(identifier, &fields, self.ctx)?);
        Ok(())
    }

    /// A block about a document: `asked` holds the target that named it where
    /// the request named several, which is then what identifies the block.
    fn about(&mut self, asked: Fields, path: &DocumentPath, rest: Fields) -> Result<(), Error> {
        let identifier = if asked.is_empty() { "path" } else { "target" };
        let path = ("path", Some(literal(path.as_str())));
        let fields = asked.into_iter().chain([path]).chain(rest).collect();
        self.record(identifier, fields)
    }

    fn document(&mut self, asked: Fields, document: &DocumentRow) -> Result<(), Error> {
        let parts = [
            "content_hash",
            "links",
            "headings",
            "blocks",
            "tags",
            "findings",
        ];
        let parts = parts
            .map(|label| (label, part(document, label, &self.marks)))
            .into();
        self.about(asked, &document.path, parts)?;
        if let Some(fields) = &document.fields {
            let header = section("Fields:", self.ctx)?;
            let fields = match fields {
                Content::Known { value, .. } if !value.is_empty() => {
                    let labels: Vec<String> = value.keys().map(|key| label_text(key)).collect();
                    let values = value.values().map(field_text);
                    let fields: Vec<(&str, String)> =
                        labels.iter().map(String::as_str).zip(values).collect();
                    record(NO_IDENTIFIER, &fields, self.ctx)?
                }
                Content::Known { .. } => "(none)\n".to_owned(),
                other => reason_line(other),
            };
            self.part(&(header + &fields));
        }
        if let Some(body) = &document.body {
            self.body(body)?;
        }
        Ok(())
    }

    fn body(&mut self, body: &Content<BodyText>) -> Result<(), Error> {
        let mut text = section("Body:", self.ctx)?;
        let Content::Known { value, .. } = body else {
            self.part(&(text + &reason_line(body)));
            return Ok(());
        };
        text.push_str(&literal_text(value.text()));
        if !text.ends_with('\n') {
            text.push('\n');
        }
        self.part(&text);
        self.message(&cut_line(value));
        Ok(())
    }

    /// The section a heading target names.
    fn heading(
        &mut self,
        asked: Fields,
        path: &DocumentPath,
        heading: &Content<HeadingRow>,
        body: &Content<BodyText>,
    ) -> Result<(), Error> {
        self.about(asked, path, heading_fields("section", heading))?;
        self.body(body)
    }

    fn block(
        &mut self,
        asked: Fields,
        path: &DocumentPath,
        block: &Content<BlockRow>,
        body: &Content<BodyText>,
    ) -> Result<(), Error> {
        let span = match block {
            Content::Known { value, .. } => value.span.as_ref().map(span_text),
            _ => None,
        };
        let block = known(Some(block), |block| format!("^{}", literal(&block.id)));
        self.about(asked, path, vec![("block", block), ("span", span)])?;
        self.body(body)
    }

    /// Each section under the name it was asked by, which can differ from the
    /// heading it matched.
    fn sections(&mut self, sections: &[SectionResult]) -> Result<(), Error> {
        for each in sections {
            let (name, why) = match each {
                SectionResult::Section {
                    section,
                    heading,
                    body,
                    ..
                } => {
                    let mut fields = vec![("section", Some(literal(section)))];
                    fields.extend(heading_fields("heading", heading));
                    self.record("section", fields)?;
                    self.body(body)?;
                    continue;
                }
                SectionResult::Missing { section, .. } => (section, "missing".to_owned()),
                SectionResult::Ambiguous { section, total, .. } => {
                    (section, format!("ambiguous: {total} headings match"))
                }
                _ => {
                    self.message(UNSHOWN);
                    continue;
                }
            };
            let name = format!("{} ({why})", literal(name));
            self.record("section", vec![("section", Some(name))])?;
        }
        Ok(())
    }

    fn result(&mut self, result: &GetResult) -> Result<(), Error> {
        let asked =
            |target: &ResolutionTarget| vec![("target", Some(literal(&target.to_string())))];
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
                        self.document(asked(target), document)?;
                        return self.sections(sections);
                    }
                };
                // The record of a place the document lacks is its path alone.
                let missing = vec![(part, Some("(missing)".to_owned()))];
                self.about(asked(target), &document.path, missing)
            }
            GetResult::Section {
                target,
                path,
                heading,
                body,
                ..
            } => self.heading(asked(target), path, heading, body),
            GetResult::Block {
                target,
                path,
                block,
                body,
                ..
            } => self.block(asked(target), path, block, body),
            GetResult::Missing { target, .. } => {
                let mut fields = asked(target);
                fields.push(("path", Some("(no document matches)".to_owned())));
                self.record("target", fields)
            }
            GetResult::Ambiguous {
                target, head, hint, ..
            } => {
                let mut fields = asked(target);
                let named = format!(
                    "(names {} documents)\n{}",
                    head.total(),
                    candidates_text(head)
                );
                fields.extend([("path", Some(named)), ("hint", Some(hint_text(hint)))]);
                self.record("target", fields)
            }
            _ => {
                self.message(UNSHOWN);
                Ok(())
            }
        }
    }
}

/// A heading's fields: the heading as written under `label`, its slug and
/// where it stands.
fn heading_fields(label: &'static str, heading: &Content<HeadingRow>) -> Fields {
    let mut fields = vec![(label, known(Some(heading), written))];
    if let Content::Known { value, .. } = heading {
        fields.push(("slug", Some(literal(&value.slug))));
        fields.push(("span", Some(span_text(&value.span))));
    }
    fields
}

/// Why content under a section header is unknown, as its one line.
fn reason_line<T>(content: &Content<T>) -> String {
    known(Some(content), |_| String::new()).unwrap_or_default() + "\n"
}

/// One page of a collection as a record set under a header that names it.
fn collection_records(
    answer: &Answer,
    path: &DocumentPath,
    page: &CollectionPage,
    ctx: &ViewContext,
) -> Result<String, Error> {
    let name = json!(page.selector());
    let name = capitalized(name.as_str().unwrap_or_default());
    let header = section(&format!("{name} of {}:", literal(path.as_str())), ctx)?;
    let (rows, next) = match page {
        CollectionPage::Links { page, .. } => paged(page, |page| {
            Ok((
                set("target", &page.rows, link_fields, ctx)?,
                page.next.as_ref(),
                &page.moved,
            ))
        }),
        CollectionPage::Headings { page, .. } => paged(page, |page| {
            let fields = |row: &HeadingRow| {
                vec![
                    ("text", Some(literal(&row.text))),
                    ("level", Some(row.level.to_string())),
                    ("slug", Some(literal(&row.slug))),
                    ("span", Some(span_text(&row.span))),
                ]
            };
            Ok((
                set("text", &page.rows, fields, ctx)?,
                page.next.as_ref(),
                &page.moved,
            ))
        }),
        CollectionPage::Blocks { page, .. } => paged(page, |page| {
            let fields = |row: &BlockRow| {
                vec![
                    ("id", Some(literal(&row.id))),
                    ("span", row.span.as_ref().map(span_text)),
                ]
            };
            Ok((
                set("id", &page.rows, fields, ctx)?,
                page.next.as_ref(),
                &page.moved,
            ))
        }),
        CollectionPage::Tags { page, .. } => paged(page, |page| {
            let fields = |row: &TagRow| {
                vec![
                    ("name", Some(literal(&row.name))),
                    ("source", Some(cell(&json!(row.source)))),
                    ("span", row.span.as_ref().map(span_text)),
                ]
            };
            Ok((
                set("name", &page.rows, fields, ctx)?,
                page.next.as_ref(),
                &page.moved,
            ))
        }),
        CollectionPage::Findings {
            page, rule_sets, ..
        } => paged(page, |page| {
            Ok((
                finding_records(&page.rows, rule_sets, ctx)?,
                page.next.as_ref(),
                &page.moved,
            ))
        }),
        _ => Ok((UNSHOWN.to_owned(), String::new())),
    }?;
    Ok(header + &rows + &notes(answer) + &next)
}

/// A known page as `show` prints its rows and its continuation, or why it is
/// unknown.
fn paged<'a, P>(
    page: &'a Content<P>,
    show: impl FnOnce(&'a P) -> Result<(String, Option<&'a Cursor>, &'a [Moved]), Error>,
) -> Result<(String, String), Error> {
    match page {
        Content::Known { value, .. } => {
            let (rows, next, moved) = show(value)?;
            Ok((rows, continuation(next, moved)))
        }
        other => Ok((reason_line(other), String::new())),
    }
}

/// A record set of `rows`, each by the `fields` it holds a value under.
fn set<T>(
    identifier: &str,
    rows: &[T],
    fields: impl Fn(&T) -> Fields,
    ctx: &ViewContext,
) -> Result<String, Error> {
    let rows: Vec<Entries> = rows
        .iter()
        .map(|row| {
            let fields = fields(row).into_iter();
            fields
                .filter_map(|(label, value)| Some((label.to_owned(), value?)))
                .collect()
        })
        .collect();
    record_set(identifier, &rows, ctx)
}

fn link_fields(link: &LinkRow) -> Fields {
    let anchor = link.anchor.as_ref();
    vec![
        ("target", Some(literal(&link.target))),
        ("family", Some(cell(&json!(link.family)))),
        ("embed", Some(link.embed.to_string())),
        ("protocol", link.protocol.as_deref().map(literal)),
        ("title", link.title.as_deref().map(literal)),
        (
            "anchor",
            anchor.map(|anchor| literal(&json!(anchor).to_string())),
        ),
        ("span", link.span.as_ref().map(span_text)),
        ("targets", link.targets.as_ref().map(resolved)),
        ("health", Some(cell(&json!(link.health())))),
    ]
}

/// The documents a link resolves to. The one document of a healthy link is
/// its path alone; several give the suffixes that tell them apart.
fn resolved(head: &CandidateHead) -> String {
    match head.candidates() {
        [document] if head.total() == 1 => literal(document.path.as_str()),
        _ => candidates_text(head),
    }
}

fn grid(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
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
        Content::Known { value, .. } => written(value),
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
            text.push_str(&cut_line(value));
            text
        }
        Content::Unknown { reason, .. } => format!("\nBody: {}\n", unknown(reason)),
        _ => String::new(),
    }
}

/// The line that gives a cut body's size, or nothing for a whole one.
fn cut_line(body: &BodyText) -> String {
    if !body.is_truncated() {
        return String::new();
    }
    format!(
        "Body truncated: showing {} of {} bytes.\n",
        body.text().len(),
        body.byte_length()
    )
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

type Rows = (Vec<Value>, Option<Cursor>, Vec<Moved>);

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

    use crate::find::tests::whole_document;
    use crate::reads::testing::{answer, partial, piped};

    const WHOLE: &str = "\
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
        \x20         error document/unreadable: the file is not UTF-8\n\n\
        Fields:\ndue     \"2027-01-15\"\nstatus  \"active\"\n\n\
        Body:\n# Release plan\n\nText\n";

    fn known(value: Value) -> Value {
        json!({"state": "known", "value": value})
    }

    fn heading(text: &str) -> Value {
        known(json!({"level": 2, "text": text, "slug": "risks",
            "span": {"line": 9, "column": 1, "byte_offset": 90}}))
    }

    fn body(text: &str, byte_length: usize) -> Value {
        known(json!({"text": text, "byte_length": byte_length}))
    }

    #[test]
    fn a_document_is_a_record_then_its_fields_then_its_text() {
        let whole: Answer = partial(
            json!({"shape": "record", "document": whole_document(), "rule_sets": []}),
            json!([{"part": "missing_section", "section": "Nope"}]),
        );
        let text = piped(human, &whole);
        let (record, note) = text.split_once("\n\nUnsatisfied: ").expect("a note");
        assert_eq!(
            format!("{record}\n"),
            format!("path      projects/plan.md\n{WHOLE}")
        );
        assert!(note.starts_with("No heading matches \"Nope\"."), "{note}");
    }

    #[test]
    fn empty_and_unknown_parts_stand_under_their_headers() {
        let unknown = json!({"state": "unknown", "reason": "unreadable"});
        let shown = |fields: Value, body: Value| {
            let document = json!({"path": "a.md", "fields": fields, "body": body});
            let record: Answer =
                answer(json!({"shape": "record", "document": document, "rule_sets": []}));
            piped(human, &record)
        };
        assert_eq!(
            shown(known(json!({})), body("", 0)),
            "path  a.md\n\nFields:\n(none)\n\nBody:\n"
        );
        assert_eq!(
            shown(unknown.clone(), unknown),
            "path  a.md\n\nFields:\n(unknown: unreadable)\n\nBody:\n(unknown: unreadable)\n"
        );
    }

    #[test]
    fn a_section_and_a_block_are_records_with_their_text() {
        let section: Answer = answer(json!({"shape": "section", "path": "a.md",
            "heading": heading("Risks"), "body": body("late", 900)}));
        assert_eq!(
            piped(human, &section),
            "path     a.md\nsection  ## Risks\nslug     risks\nspan     9:1\n\n\
             Body:\nlate\n\nBody truncated: showing 4 of 900 bytes.\n"
        );
        let block: Answer = answer(json!({"shape": "block", "path": "a.md",
            "block": known(json!({"id": "one", "span": null})), "body": body("x ^one\n", 7)}));
        assert_eq!(
            piped(human, &block),
            "path   a.md\nblock  ^one\n\nBody:\nx ^one\n"
        );
    }

    #[test]
    fn each_named_section_is_a_record_under_the_name_it_was_asked_by() {
        let record: Answer = answer(json!({"shape": "record", "rule_sets": [],
        "document": {"path": "a.md"}, "sections": [
            {"result": "section", "section": "risks", "heading": heading("Risks"),
                "body": body("late\n", 5)},
            {"result": "missing", "section": "Nope"},
            {"result": "ambiguous", "section": "Day", "total": 2},
        ]}));
        assert_eq!(
            piped(human, &record),
            "path  a.md\n\n\
             section  risks\nheading  ## Risks\nslug     risks\nspan     9:1\n\n\
             Body:\nlate\n\n\
             section  Nope (missing)\n\n\
             section  Day (ambiguous: 2 headings match)\n"
        );
    }

    #[test]
    fn several_targets_are_records_that_open_with_the_target() {
        let targets: Answer = answer(json!({"shape": "targets", "rule_sets": [], "results": [
            {"result": "record", "target": "plan", "document": whole_document()},
            {"result": "missing", "target": "gone"},
            {"result": "ambiguous", "target": "log", "hint": {"hint": "resolves", "target": "log"},
                "head": {"total": 3, "candidates": [{"path": "a/log.md", "suffix": "a/log"},
                    {"path": "b/log.md", "suffix": "b/log"}]}},
            {"result": "record", "target": "a#Nope", "document": {"path": "a.md"}},
            {"result": "section", "target": "a#Risks", "path": "a.md",
                "heading": heading("Risks"), "body": body("late\n", 5)},
        ]}));
        assert_eq!(
            piped(human, &targets),
            format!(
                "target    plan\npath      projects/plan.md\n{WHOLE}\n\
                 target  gone\npath    (no document matches)\n\n\
                 target  log\npath    (names 3 documents)\n\
                 \x20       a/log.md (suffix a/log)\n\
                 \x20       b/log.md (suffix b/log)\n\
                 \x20       (2 of 3 shown)\n\
                 hint    find --resolves 'log'\n\n\
                 target   a#Nope\npath     a.md\nsection  (missing)\n\n\
                 target   a#Risks\npath     a.md\nsection  ## Risks\n\
                 slug     risks\nspan     9:1\n\nBody:\nlate\n"
            )
        );
    }

    fn collection(of: &str, page: Value) -> Answer {
        let page = match of {
            "findings" => json!({"of": of, "page": page, "rule_sets": []}),
            _ => json!({"of": of, "page": page}),
        };
        answer(json!({"shape": "collection", "path": "projects/plan.md", "page": page}))
    }

    #[test]
    fn a_collection_is_a_record_set_under_a_header_that_names_it() {
        let whole = whole_document();
        let page = |of: &str| {
            let mut rows = whole[of]["value"]["items"].clone();
            rows.as_array_mut().unwrap().truncate(4);
            piped(
                human,
                &collection(of, known(json!({"rows": rows, "next": null, "moved": []}))),
            )
        };
        assert_eq!(
            page("links"),
            "Links of projects/plan.md:\n\
             target   roadmap\nfamily   wikilink\nembed    false\nspan     4:3\n\
             targets  projects/roadmap.md\nhealth   healthy\n\n\
             target   welcome\nfamily   wikilink\nembed    false\n\
             anchor   {\"kind\":\"heading\",\"text\":\"Start here\"}\nspan     4:3\n\
             targets  notes/welcome.md\nhealth   healthy\n\n\
             target   missing-note\nfamily   wikilink\nembed    false\nspan     4:3\n\
             targets  (none)\nhealth   broken\n\n\
             target   log\nfamily   wikilink\nembed    false\nspan     4:3\n\
             targets  a/log.md (suffix a/log)\n\x20        b/log.md (suffix b/log)\n\
             health   ambiguous\n\n\
             4 records\n"
        );
        assert_eq!(
            page("headings"),
            "Headings of projects/plan.md:\n\
             text   Release plan\nlevel  1\nslug   release-plan\nspan   5:3\n\n\
             text   Risks\nlevel  2\nslug   risks\nspan   9:3\n\n2 records\n"
        );
        assert_eq!(
            page("tags"),
            "Tags of projects/plan.md:\n\
             name    release\nsource  frontmatter\n\n\
             name    planning\nsource  body\nspan    8:3\n\n2 records\n"
        );
        let findings = page("findings");
        assert!(
            findings.starts_with(
                "Findings of projects/plan.md:\nseverity  warning\nkind      link/broken\n"
            ),
            "{findings}"
        );
    }

    #[test]
    fn an_empty_collection_counts_no_record_and_an_unknown_one_says_why() {
        let empty = collection(
            "blocks",
            known(json!({"rows": [], "next": null, "moved": []})),
        );
        assert_eq!(
            piped(human, &empty),
            "Blocks of projects/plan.md:\n0 records\n"
        );
        let unknown = collection("blocks", json!({"state": "unknown", "reason": "loading"}));
        assert_eq!(
            piped(human, &unknown),
            "Blocks of projects/plan.md:\n(unknown: loading)\n"
        );
    }
}
