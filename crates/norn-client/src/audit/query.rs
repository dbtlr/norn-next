//! `norn audit`: one page of the records and marks of a vault's audit history,
//! or of an archive, and the filters an export shares.
//!
//! **What is known is checked before a connection**: a filter this build
//! cannot read, or a vault and an archive named together, is a usage error. A
//! day or a time without an offset is sent as it was written, since it is the
//! host's zone it is read in.
//!
//! The human view shows each time as the UTC time the host answered, which
//! `--since` and `--until` take back unchanged.

use loomcli_core::{
    Command, Context, Error, Fresh, Glyph, Inputs, NoInputs, NoResult, ValueResult, ViewContext,
};
use norn_console::{Entries, literal, literal_text, page_views, record_set};
use norn_wire::{
    AuditEntry, AuditMark, AuditMoment, AuditOutcome, AuditParams, AuditRecord, AuditReport,
    AuditSelection, AuditTarget, AuditText, RecordId, Verb,
};
use serde::Serialize;
use serde_json::Value;

use crate::Globals;
use crate::dispatch::{Client, Effect, Link};
use crate::grammar::{PageRequest, Paging};
use crate::reads::continuation;
use crate::select::{Selection, VaultOption};
use crate::usage;

/// The folders a record made that the host shows in a list, and as many that
/// it removed.
const LISTED_FOLDERS: usize = 20;

/// Which entries of a history are wanted.
#[derive(Default, Inputs)]
#[inputs(option_set)]
pub(super) struct Filters {
    /// Read the archived history with this ID, as norn audit archives prints
    /// it, in place of a registered vault's.
    #[option]
    history: Option<String>,
    /// Select what started at or after this day or time, such as 2026-12-21,
    /// 2026-12-21T10:30 or 2026-12-21T10:30Z. Without an offset it is in the
    /// host's time zone.
    #[option]
    since: Option<String>,
    /// Select what started at or before this day or time. A day includes all
    /// of it.
    #[option]
    until: Option<String>,
    /// Select changes to this vault path, or to anything in this folder. Both
    /// names of a moved file match, and so does the own path of a schema
    /// outside the vault.
    #[option]
    path: Option<String>,
    /// Select one record by its ID, as an answer to a write names it.
    #[option]
    record: Option<String>,
    /// Select this outcome: complete, unchanged, refused, failed, interrupted,
    /// unknown or pending. Repeat for any of several.
    #[option]
    outcome: Vec<String>,
}

/// Filters every one of which was read, and where the history is looked for.
pub(super) struct Asked<'a> {
    /// The vault still to be resolved, or `None` where an archive is named.
    vault: Option<Selection<'a>>,
    selection: AuditSelection,
}

impl Filters {
    pub(super) fn read<'a, I, R>(
        &self,
        ctx: &Context<I, R>,
        vault: &VaultOption,
        globals: &'a Globals,
    ) -> Result<Asked<'a>, Error> {
        let selection = self.selection()?;
        if selection.history.is_none() {
            let vault = Selection::of(ctx, vault, globals)?;
            return Ok(Asked {
                vault: Some(vault),
                selection,
            });
        }
        if vault.named()?.is_some() {
            return Err(usage(
                "Use --vault or --history, not both. An archive belongs to no registered vault.",
            ));
        }
        Ok(Asked {
            vault: None,
            selection,
        })
    }

    fn selection(&self) -> Result<AuditSelection, Error> {
        let moment = |text: &Option<String>| {
            text.as_ref()
                .map(|text| AuditMoment::new(text).map_err(|e| usage(literal(&e.to_string()))))
                .transpose()
        };
        let mut selection = AuditSelection::default();
        selection.history = self.history.as_deref().map(super::history).transpose()?;
        selection.since = moment(&self.since)?;
        selection.until = moment(&self.until)?;
        if self.path.as_deref() == Some("") {
            return Err(usage("Name a file or a folder after --path."));
        }
        selection.path.clone_from(&self.path);
        selection.record = self.record.as_deref().map(record_id).transpose()?;
        let outcomes = self.outcome.iter().map(|word| outcome(word));
        selection.outcomes = outcomes.collect::<Result<_, _>>()?;
        Ok(selection)
    }
}

impl Asked<'_> {
    /// The selection as the host takes it, its vault resolved on `link`.
    pub(super) async fn resolve<R>(self, link: &mut Link<R>) -> Result<AuditSelection, Error> {
        let mut selection = self.selection;
        if let Some(vault) = self.vault {
            selection.vault = Some(vault.resolve(link).await?.into_address());
        }
        Ok(selection)
    }
}

fn record_id(text: &str) -> Result<RecordId, Error> {
    RecordId::new(text).map_err(|_| {
        usage("Name one record by its whole ID, 32 lowercase hexadecimal digits, after --record.")
    })
}

fn outcome(word: &str) -> Result<AuditOutcome, Error> {
    AuditOutcome::parse(word).ok_or_else(|| {
        let known = AuditOutcome::ALL.map(AuditOutcome::as_str).join(", ");
        usage(literal(&format!(
            "Unknown outcome {word:?}. Use any of {known}."
        )))
    })
}

#[derive(Inputs)]
pub(crate) struct List {
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    paging: Paging,
}

/// A page, and whether it was asked for one record, which it then shows whole.
#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct Listed {
    #[serde(skip)]
    named: bool,
    report: AuditReport,
}

pub(crate) type Listing = ValueResult<Listed>;

/// `norn audit` itself, to which the group's other commands are added.
pub(super) fn listing(
    command: Command<NoInputs, NoResult, Fresh>,
) -> Command<List, Listing, Fresh> {
    command
        .inputs::<List>()
        .result(page_views(human, |meta: &mut Value| {
            meta.as_object_mut()?.remove("entries")
        }))
}

pub(super) async fn list(client: Client, ctx: Context<List, Listing>) -> Result<(), Error> {
    let globals = ctx.globals::<Globals>()?;
    let asked = ctx.inputs.filters.read(&ctx, &ctx.inputs.vault, &globals)?;
    let PageRequest { limit, after } = ctx.inputs.paging.page()?;
    let mut link = client.connect(&ctx, &globals).await?;
    let mut params = AuditParams::new(asked.resolve(&mut link).await?);
    (params.limit, params.after) = (limit, after);
    let named = params.selection.record.is_some();
    let report: AuditReport = link
        .call(Verb::Audit, &params, None, Effect::of(Verb::Audit))
        .await?;
    ctx.out.results(Listed { named, report }).await?;
    client.finish(&ctx, 0).await
}

fn human(listed: &Listed, ctx: &ViewContext) -> Result<String, Error> {
    let report = &listed.report;
    let mut text = match report.history {
        None => "Norn has recorded no change to this vault yet.\n".to_owned(),
        Some(_) => {
            let entries = report.entries.iter().map(|entry| match entry {
                AuditEntry::Record(record) => record_entries(record, listed.named, ctx),
                AuditEntry::Mark(mark) => mark_entries(mark),
                other => vec![("entry".to_owned(), data(&serde_json::json!(other)))],
            });
            record_set("id", &entries.collect::<Vec<_>>(), ctx)?
        }
    };
    text.push_str(&continuation(report.next.as_ref(), &[]));
    Ok(text)
}

fn data(value: &Value) -> String {
    literal(&value.to_string())
}

/// One record: what it was and came to, with a line for each target, and
/// whatever else it holds. One that was `named` is shown with everything.
fn record_entries(record: &AuditRecord, named: bool, ctx: &ViewContext) -> Entries {
    let mut entries = Entries::new();
    let mut field = |label: &str, value: String| entries.push((label.to_owned(), value));
    field("id", record.id.to_string());
    field("started", record.started.to_string());
    if let Some(ended) = record.ended.filter(|_| named) {
        field("ended", ended.to_string());
    }
    field("outcome", literal(&record.outcome));
    field("command", literal(&record.command));
    let targets = target_lines(record, named, ctx);
    if !targets.is_empty() {
        field("targets", targets.join("\n"));
    }
    if record.forced {
        field("forced", true.to_string());
    }
    if let Some(approval) = &record.approval {
        field("approval", literal(approval.as_str()));
    }
    if let Some(cause) = &record.cause {
        field("cause", data(&serde_json::json!(cause)));
    }
    if let Some(settled) = record.settled {
        field(
            "settled",
            format!(
                "The host stopped before it saved the outcome. It looked at the files at \
                 {settled}."
            ),
        );
    }
    if !record.skipped.is_empty() {
        let skipped = record.skipped.iter();
        let skipped = skipped.map(|(reason, count)| format!("{count} {}", literal(reason)));
        field("skipped", skipped.collect::<Vec<_>>().join("\n"));
    }
    for (label, folders) in [
        ("folders_made", &record.folders_made),
        ("folders_removed", &record.folders_removed),
    ] {
        if !folders.is_empty() {
            let mut shown: Vec<_> = folders.iter().map(|folder| literal(folder)).collect();
            if !named && folders.len() >= LISTED_FOLDERS {
                shown.push(format!(
                    "(a list shows {LISTED_FOLDERS} at most: --record {})",
                    record.id
                ));
            }
            field(label, shown.join("\n"));
        }
    }
    if record.holds_text {
        field(
            "holds_text",
            match named {
                true => true.to_string(),
                false => format!("true: --record {}", record.id),
            },
        );
    }
    if named {
        field("position", record.position.to_string());
        field("build", literal(&record.build));
        field("root", data_of(&record.root));
        field("detail", record.detail.to_string());
    }
    entries
}

/// A line for each target, with what a `named` record holds of it under it,
/// and then how many are not shown.
fn target_lines(record: &AuditRecord, named: bool, ctx: &ViewContext) -> Vec<String> {
    let mut lines = Vec::new();
    for target in &record.targets {
        lines.push(target_line(record, target, ctx));
        if named {
            lines.extend(target_details(target));
        }
    }
    let left_out = record.target_count - record.targets.len() as u64;
    if left_out > 0 {
        let how = if named {
            "norn audit export writes them all"
        } else {
            "--record shows more"
        };
        lines.push(format!("and {left_out} more targets: {how}"));
    }
    lines
}

/// A value that serializes as one string.
fn data_of(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => literal(&text),
        other => data(&other.unwrap_or_default()),
    }
}

/// What Norn saw later of a target, from the word its record stores.
pub(crate) fn seen(observed: &str) -> String {
    literal(match observed {
        "planned" => "it matched the planned state",
        "earlier" => "it matched the earlier state",
        "other" => "it held something else",
        "absent" => "nothing stood there",
        "unreadable" => "it could not be read",
        word => word,
    })
}

fn target_line(record: &AuditRecord, target: &AuditTarget, ctx: &ViewContext) -> String {
    let mut line = literal(&target.change);
    if let Some(earlier) = &target.earlier_path {
        let arrow = ctx.style.dim().apply(&Glyph::ArrowRight.marked());
        line.push_str(&format!(" {} {arrow}", literal(earlier.as_str())));
    }
    line.push_str(&format!(" {}", literal(target.path.as_str())));
    if let Some(outside) = &target.outside_path {
        line.push_str(&format!(" at {}", literal(outside)));
    }
    if !target.fields.is_empty() {
        let fields: Vec<_> = target.fields.iter().map(|name| literal(name)).collect();
        line.push_str(&format!(" ({})", fields.join(", ")));
    }
    // A complete change wrote its targets, so only the others are said.
    if let Some(result) = &target.result
        && (record.outcome != "complete" || result != "wrote")
    {
        line.push_str(&format!(": {}", literal(&result.replace('_', " "))));
    }
    if let Some(observed) = &target.observed {
        line.push_str(&format!(", {}", seen(observed)));
    }
    line
}

/// The hashes and the text of a target of a record that was named. They are
/// indented under the target's line, so no line of a note reads as a target.
fn target_details(target: &AuditTarget) -> Vec<String> {
    let hash = |hash: &Option<norn_wire::ContentHash>| hash.as_ref().map(data_of);
    let mut lines = Vec::new();
    for (when, hash, text) in [
        ("Before", hash(&target.before_hash), &target.before),
        ("After", hash(&target.after_hash), &target.after),
    ] {
        if let Some(hash) = hash {
            lines.push(format!("  {when}: {hash}"));
        }
        if let Some(text) = text {
            lines.push(format!("  {when}, {}:", length(text)));
            let text = literal_text(text.text.trim_end_matches('\n'));
            lines.extend(text.lines().map(|line| match line.is_empty() {
                true => String::new(),
                false => format!("    {line}"),
            }));
        }
    }
    lines
}

fn length(text: &AuditText) -> String {
    let encoded = match text.encoding {
        None => "",
        Some(_) => ", which is not UTF-8 and is shown as base64",
    };
    let bytes = text.byte_length;
    if text.is_truncated() {
        format!("the beginning of {bytes} bytes{encoded} (norn audit export writes it whole)")
    } else {
        format!("{bytes} bytes{encoded}")
    }
}

/// One mark: its kind first, when it was saved, and what it says.
fn mark_entries(mark: &AuditMark) -> Entries {
    vec![
        ("mark".to_owned(), literal(&mark.mark)),
        ("at".to_owned(), mark.at.to_string()),
        ("facts".to_owned(), mark_text(mark)),
    ]
}

/// What a mark says, in words where this build knows its kind.
fn mark_text(mark: &AuditMark) -> String {
    let facts = serde_json::json!(mark.facts);
    let fact = |name: &str| match &facts[name] {
        Value::String(text) => literal(text),
        other => data(other),
    };
    let mut said = match mark.mark.as_str() {
        "gap" => format!(
            "Gap: this history took the place of {}, which was {}. The directory of that one was \
             {}, and what it recorded is not in this one.",
            fact("earlier"),
            fact("cause"),
            fact("files")
        ),
        "recovery" => {
            let mut said = "Recovery: the history was found usable".to_owned();
            if facts.get("cause").is_some() {
                said.push_str(&format!(" after it had refused ({})", fact("cause")));
            }
            if facts["log_missing"] == true {
                said.push_str(". Its log was gone, so entries before this may be missing");
            }
            said + "."
        }
        "root" => format!("The vault moved from {} to {}.", fact("from"), fact("to")),
        "settings" => {
            let shown = |side: &str| {
                let kept = match &facts[side]["max_age_days"] {
                    Value::Null => "forever".to_owned(),
                    days if *days == 1 => "for 1 day".to_owned(),
                    days => format!("for {} days", data(days)),
                };
                let detail = facts[side]["detail"].as_str().unwrap_or("unknown");
                format!("detail {}, kept {kept}", literal(detail))
            };
            format!("Audit settings: {}, now {}.", shown("from"), shown("to"))
        }
        _ => data(&facts),
    };
    if let Some(unsaved) = facts["unsaved"]
        .as_array()
        .filter(|_| matches!(mark.mark.as_str(), "gap" | "recovery"))
    {
        said.push_str(&format!(
            " Changes with an outcome no record holds: {}.",
            data(&serde_json::json!(unsaved))
        ));
    }
    said
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
