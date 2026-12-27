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
    Command, Context, Error, Fresh, Inputs, NoInputs, NoResult, ValueResult, ViewContext,
};
use norn_console::{literal, literal_text, page_views};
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

fn human(listed: &Listed, _: &ViewContext) -> Result<String, Error> {
    let report = &listed.report;
    let mut text = match (&report.history, report.entries.is_empty()) {
        (None, _) => "Norn has recorded no change to this vault yet.\n".to_owned(),
        (_, true) => "No record and no mark matches.\n".to_owned(),
        _ => report
            .entries
            .iter()
            .map(|entry| match entry {
                AuditEntry::Record(record) => record_text(record, listed.named),
                AuditEntry::Mark(mark) => mark_text(mark),
                other => format!("{}\n", data(&serde_json::json!(other))),
            })
            .collect::<Vec<_>>()
            .join("\n"),
    };
    text.push_str(&continuation(report.next.as_ref(), &[]));
    Ok(text)
}

fn data(value: &Value) -> String {
    literal(&value.to_string())
}

/// One record: what it was and came to, then a line for each target. One that
/// was `named` is shown with everything it holds.
fn record_text(record: &AuditRecord, named: bool) -> String {
    let forced = if record.forced { ", forced" } else { "" };
    let approved = record.approval.as_ref().map_or("", |_| ", approved");
    let mut lines = vec![format!(
        "{}  {}  {}{forced}{approved}  {}",
        record.started,
        literal(&record.outcome),
        literal(&record.command),
        record.id
    )];
    for target in &record.targets {
        lines.push(format!("  {}", target_line(record, target)));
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
        lines.push(format!("  and {left_out} more targets: {how}"));
    }
    if let Some(cause) = &record.cause {
        lines.push(format!("  Cause: {}", data(&serde_json::json!(cause))));
    }
    if let Some(settled) = record.settled {
        lines.push(format!(
            "  The host stopped before it saved the outcome. It looked at the files at {settled}."
        ));
    }
    if !record.skipped.is_empty() {
        let skipped = record.skipped.iter();
        let skipped = skipped.map(|(reason, count)| format!("{count} {}", literal(reason)));
        let skipped = skipped.collect::<Vec<_>>().join(", ");
        lines.push(format!("  Findings skipped: {skipped}"));
    }
    for (what, folders) in [
        ("made", &record.folders_made),
        ("removed", &record.folders_removed),
    ] {
        if !folders.is_empty() {
            let shown: Vec<_> = folders.iter().map(|folder| literal(folder)).collect();
            let cut = match !named && folders.len() >= LISTED_FOLDERS {
                true => format!(
                    " (a list shows {LISTED_FOLDERS} at most: --record {})",
                    record.id
                ),
                false => String::new(),
            };
            lines.push(format!("  Folders {what}: {}{cut}", shown.join(", ")));
        }
    }
    if named {
        if let Some(ended) = record.ended {
            lines.push(format!("  Ended: {ended}"));
        }
        if let Some(approval) = &record.approval {
            lines.push(format!("  Approval: {}", literal(approval.as_str())));
        }
        lines.push(format!("  Norn: {}", literal(&record.build)));
        lines.push(format!("  Vault root identity: {}", data_of(&record.root)));
        lines.push(format!("  Audit detail: {}", record.detail));
    } else if record.holds_text {
        lines.push(format!(
            "  Holds the text of its files: --record {}",
            record.id
        ));
    }
    lines.join("\n") + "\n"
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

fn target_line(record: &AuditRecord, target: &AuditTarget) -> String {
    let mut line = literal(&target.change);
    if let Some(earlier) = &target.earlier_path {
        line.push_str(&format!(" {} ->", literal(earlier.as_str())));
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

/// The hashes and the text of a target of a record that was named.
fn target_details(target: &AuditTarget) -> Vec<String> {
    let hash = |hash: &Option<norn_wire::ContentHash>| hash.as_ref().map(data_of);
    let mut lines = Vec::new();
    for (when, hash, text) in [
        ("Before", hash(&target.before_hash), &target.before),
        ("After", hash(&target.after_hash), &target.after),
    ] {
        if let Some(hash) = hash {
            lines.push(format!("    {when}: {hash}"));
        }
        if let Some(text) = text {
            lines.push(format!("    {when}, {}:", length(text)));
            lines.push(literal_text(text.text.trim_end_matches('\n')));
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

/// One mark, in words where this build knows its kind.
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
                    days => format!("for {} days", data(days)),
                };
                let detail = facts[side]["detail"].as_str().unwrap_or("unknown");
                format!("detail {}, kept {kept}", literal(detail))
            };
            format!("Audit settings: {}, now {}.", shown("from"), shown("to"))
        }
        kind => format!("Mark {}: {}", literal(kind), data(&facts)),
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
    format!("{}  {said}\n", mark.at)
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
