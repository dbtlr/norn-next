//! What a repair adds under its change lines: the findings it read, fixed and
//! left alone, as records, and what it noticed, as message lines.
use std::collections::HashMap;

use loomcli_core::{Error, ViewContext};
use norn_console::{Entries, literal, record, record_set, section};
use norn_wire::{Provenance, RepairAdvisories, ResolvedPlan, SkippedCandidates, SkippedFinding};
use serde::Serialize;

use super::lines::{in_words, operation_line};
use super::view::{data, raw, value_text};

/// The records of a repair, each part after a blank line.
pub(super) struct Records {
    pub(super) text: String,
    /// Whether the text ends with a count line, which a message line follows
    /// directly.
    pub(super) counted: bool,
}

/// The generation of the findings `source` was planned from and how many
/// selected findings remain, then the findings its operations fix and the
/// ones it left alone.
pub(super) fn records(
    plan: &ResolvedPlan,
    source: &Provenance,
    context: &ViewContext,
) -> Result<Records, Error> {
    let mut entries = vec![("finding_generation", source.finding_generation.to_string())];
    if let Some(remaining) = source.remaining {
        entries.push(("remaining", remaining.to_string()));
    }
    // The block lists properties of the repair, so no field names it.
    let mut text = format!("\n{}", record("", &entries, context)?);
    let mut counted = false;
    for (header, identifier, rows) in [
        ("Citations:", "operation", citations(plan, source, context)),
        (
            "Skipped findings:",
            "path",
            source
                .skipped
                .iter()
                .map(|skip| skipped(plan, skip, context))
                .collect(),
        ),
    ] {
        if !rows.is_empty() {
            text.push('\n');
            text.push_str(&section(header, context)?);
            text.push_str(&record_set(identifier, &rows, context)?);
            counted = true;
        }
    }
    Ok(Records { text, counted })
}

/// One record for each finding an operation fixes. A change line carries no
/// identifier, so an operation's first record says the change beside it. The
/// later ones name the operation alone: one list repair can answer a finding
/// for each element, and repeating the list would grow with their square.
fn citations(plan: &ResolvedPlan, source: &Provenance, context: &ViewContext) -> Vec<Entries> {
    let operations: HashMap<_, _> = plan
        .operations
        .iter()
        .filter_map(|op| Some((op.id.as_ref()?.as_str(), &op.kind)))
        .collect();
    let mut rows = Vec::new();
    for citation in &source.citations {
        let id = citation.operation.as_str();
        let mut change = operations
            .get(id)
            .map(|kind| in_words(&operation_line(plan, kind, context), context));
        for fix in &citation.findings {
            let mut row = vec![entry("operation", literal(id))];
            row.extend(change.take().map(|change| entry("change", change)));
            row.push(entry("finding", fix.finding.to_string()));
            row.push(entry("confidence", literal(&word(&fix.confidence))));
            let value = fix.value.as_ref();
            row.extend(value.map(|value| entry("value", literal(&value_text(value)))));
            if !fix.notes.is_empty() {
                let notes: Vec<String> = fix.notes.iter().map(|note| literal(note)).collect();
                row.push(entry("notes", notes.join("\n")));
            }
            rows.push(row);
        }
    }
    rows
}

/// A finding a repair left alone: its note, its kind, the field, link or tag
/// it is about and why it was skipped, then the evidence it carries.
fn skipped(plan: &ResolvedPlan, skip: &SkippedFinding, context: &ViewContext) -> Entries {
    let mut row = vec![match &skip.path {
        Some(path) => entry("path", literal(path.as_str())),
        // A plan saved before skips named their notes.
        None => entry("finding", skip.finding.to_string()),
    }];
    let kind = skip.kind.map(|kind| literal(kind.as_str()));
    row.extend(kind.map(|kind| entry("kind", kind)));
    for (label, about) in [
        ("field", &skip.field),
        ("link", &skip.link),
        ("tag", &skip.tag),
    ] {
        row.extend(about.as_deref().map(|about| entry(label, literal(about))));
    }
    row.push(entry("reason", literal(&word(&skip.reason))));
    let value = skip.value.as_ref();
    row.extend(value.map(|value| entry("value", literal(&value_text(value)))));
    row.extend(
        skip.candidates
            .as_ref()
            .map(|candidates| entry("candidates", candidates_text(candidates))),
    );
    if let Some(head) = &skip.required_fields {
        let fields = head.fields().iter().map(|one| match &one.default {
            Some(default) => format!(
                "{} default {}",
                data(&one.field),
                literal(&value_text(default))
            ),
            None => data(&one.field),
        });
        row.push(entry("required_fields", bounded(fields, head.total())));
    }
    if let Some(proposed) = &skip.proposed {
        let change = operation_line(plan, &proposed.kind, context);
        row.push(entry("proposed", in_words(&change, context)));
    }
    let note = skip.note.as_deref();
    row.extend(note.map(|note| entry("note", literal(note))));
    row
}

fn candidates_text(candidates: &SkippedCandidates) -> String {
    match candidates {
        SkippedCandidates::Documents { head, .. } => {
            let paths = head.candidates().iter().map(|one| data(&one.path));
            bounded(paths, head.total())
        }
        SkippedCandidates::Values { head, .. } => {
            let values = head.candidates().iter().map(|one| {
                let value = literal(&value_text(&one.value));
                match &one.rule {
                    Some(rule) => format!("{value} by rule {}", data(rule)),
                    None => value,
                }
            });
            bounded(values, head.total())
        }
        other => data(other),
    }
}

/// What the repair noticed about the vault's fields and schema.
pub(super) fn advisories_text(source: &Provenance) -> String {
    match &source.advisories {
        Some(RepairAdvisories::Omitted(reason)) => {
            format!("Repair advisories omitted ({}).\n", data(reason))
        }
        Some(RepairAdvisories::Computed(head)) => {
            let mut text = format!(
                "Repair advisories ({} of {}).\n",
                head.items().len(),
                head.total()
            );
            for item in head.items() {
                text.push_str(&format!("Advisory {}\n", data(item)));
            }
            text
        }
        Some(other) => format!("Repair advisories {}\n", data(other)),
        None => String::new(),
    }
}

fn entry(label: &str, value: String) -> (String, String) {
    (label.to_owned(), value)
}

/// The head of a list, saying how many there are where it holds fewer.
fn bounded(shown: impl Iterator<Item = String>, total: u64) -> String {
    let shown: Vec<String> = shown.collect();
    let text = shown.join(", ");
    if shown.len() as u64 == total {
        text
    } else {
        format!("{text} ({} of {total})", shown.len())
    }
}

/// A closed vocabulary's member as the word it is on the wire, unquoted.
fn word(member: &impl Serialize) -> String {
    raw(member).trim_matches('"').to_owned()
}
