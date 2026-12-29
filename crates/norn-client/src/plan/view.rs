//! Project the wire report and typed recovery details onto the shared console.
use std::collections::HashMap;

use loomcli_core::{Error, ViewContext};
use norn_console::{Change, Marker, change_count, change_lines, literal, section};
use norn_wire::{
    AmbiguousEnd, ApplyReport, AttemptedFile, Backlinks, ChangeRecord, ChangesetOutcome,
    ControlFile, DocumentPath, DocumentPathHead, EarlierAttempt, ErrorDetail, ErrorEnvelope,
    Forecast, FreshPlanning, InterruptionCause, LinkAdvisory, LinkFamily, OperationKind,
    PlanCondition, PlanMatch, RecordedAttempt, RefusedCheck, ResolvedPlan, Resolves,
    SchemaViolation, UnresolvedReason, ValueHead, VaultAddress, Verb,
};
use serde::Serialize;

use super::fault::fault_text;
use super::lines::{applied_lines, attempt_lines, preview_lines};
use super::{Answer, changes, provenance};
use crate::reads::{continuation, notes, target_hint};

/// A value a finding judged. A cut one gives its hash too, which alone tells
/// it from another value with the same start. It stays on one line, because a
/// caller quotes the control characters of the whole text.
pub(super) fn value_text(head: &ValueHead) -> String {
    let mut text = raw(&head.text());
    if head.is_truncated() {
        text.push_str(&format!(
            " ({} of {} bytes shown, {})",
            head.text().len(),
            head.byte_length(),
            head.hash()
        ));
    }
    text
}

fn violation_text(violation: &SchemaViolation) -> String {
    let mut text = violation.message.trim_end_matches('.').to_owned();
    if let Some(target) = &violation.target {
        text.push_str(&format!(" ({})", raw(target)));
    }
    if let Some(head) = &violation.value {
        text.push(' ');
        text.push_str(&value_text(head));
    }
    text.push('.');
    text
}

/// A recoverable answer can carry an original plan, or a fresh one on
/// refusal. Only the caller can decide to submit either.
pub(crate) fn recovery(error: &ErrorEnvelope) -> Option<&ResolvedPlan> {
    match error.detail() {
        ErrorDetail::PlanRefused { plan, .. } => plan
            .as_ref()
            .filter(|plan| !plan.operations.is_empty() || !plan.transitions.is_empty()),
        ErrorDetail::WriteFailed { plan, .. }
        | ErrorDetail::PlanInterrupted { plan, .. }
        | ErrorDetail::ApplyOutcomeUnknown { plan, .. } => Some(plan),
        ErrorDetail::ApplyNotRun { plan, .. } => plan.as_ref(),
        _ => None,
    }
}

fn writes_controls(plan: &ResolvedPlan) -> bool {
    plan.operations
        .iter()
        .any(|op| matches!(op.kind, OperationKind::WriteControlFile { .. }))
}

/// Only the caller can decide to finish an interrupted plan. A standalone
/// apply does not activate the control files written during recovery.
pub(crate) fn recovery_advice(error: &ErrorEnvelope, command: Option<&str>) -> String {
    let mut text = "Save the JSON below and inspect the files before proceeding.".to_owned();
    if let Some(command) = command {
        text.push_str(&format!(
            " Preview it with {command} apply plan.json --dry-run."
        ));
    }
    if let ErrorDetail::PlanInterrupted { plan, .. } = error.detail()
        && writes_controls(plan)
    {
        let reload = crate::vault::follow_up(command, "vault reload", plan.vault.registered_name());
        text.push_str(&format!(
            " If you finish the plan, run {reload} to activate the control files."
        ));
    }
    text
}

fn interruption_text(plan: &ResolvedPlan, cause: &InterruptionCause) -> String {
    match cause {
        InterruptionCause::IoFailure { detail, .. } => format!(
            "The filesystem stopped the write to {} ({}). Check disk space and file permissions.",
            plan.vault.registered_name(),
            detail.trim_end_matches('.')
        ),
        InterruptionCause::NameTaken { path, .. } => format!(
            "The plan could not create {} because another writer took that name. \
             Inspect the existing file before deciding how to finish the plan.",
            target_name(plan, path)
        ),
        InterruptionCause::ForeignEdit { path, .. } => format!(
            "Another writer changed {} after staging. Compare the current file with the plan \
             before deciding which changes to keep.",
            target_name(plan, path)
        ),
        other => format!("Cause: {}.", raw(other)),
    }
}

/// What the audit history holds of the change `error` answers, where it says
/// so.
pub(crate) fn refused_record_text(error: &ErrorEnvelope) -> Option<String> {
    refused_record(error.record()?)
}

/// What the audit history holds of a refused change, as `record` says.
pub(crate) fn refused_record(record: &ChangeRecord) -> Option<String> {
    Some(match (&record.id, &record.unsaved) {
        (Some(id), None) => format!("Audit record {id}."),
        (Some(id), Some(unsaved)) => format!(
            "Audit record {id}, whose outcome is not saved yet ({}).",
            unsaved.cause
        ),
        (None, Some(unsaved)) => format!(
            "The audit history has no record of this ({}: {}).",
            unsaved.cause,
            unsaved.detail.trim_end_matches('.')
        ),
        (None, None) => return None,
    })
}

/// The audit record of a change, as a result line.
fn record_line(record: Option<&ChangeRecord>) -> String {
    record
        .and_then(|record| record.id.as_ref())
        .map_or_else(String::new, |id| format!("Audit record {id}\n"))
}

/// The warning for a change whose outcome the audit history does not hold yet.
fn unsaved_warning(record: Option<&ChangeRecord>) -> String {
    record
        .and_then(|record| record.unsaved.as_ref())
        .map_or_else(String::new, |unsaved| {
            format!(
                "Warning: the change was made, and its outcome is not recorded ({}): {}. Norn saves it \
                 before the vault's next write.\n",
                unsaved.cause,
                literal(unsaved.detail.trim_end_matches('.'))
            )
        })
}

/// One file of an earlier call: its paths, its change and what became of it.
fn attempted_text(file: &AttemptedFile) -> String {
    let mut text = literal(&file.change);
    if let Some(earlier) = &file.earlier_path {
        text.push_str(&format!(" {} ->", literal(earlier.as_str())));
    }
    text.push_str(&format!(" {}", literal(file.path.as_str())));
    if let Some(outside) = &file.outside_path {
        text.push_str(&format!(" at {}", literal(outside)));
    }
    if let Some(result) = &file.result {
        text.push_str(&format!(" {}", literal(&result.replace('_', " "))));
    }
    if let Some(observed) = &file.observed {
        text.push_str(&format!(", {}", crate::audit::query::seen(observed)));
    }
    text
}

/// A change that an earlier call with the same approval made.
fn already_applied(attempt: &RecordedAttempt, context: &ViewContext) -> String {
    let mut text = "This change is already made. An earlier call with the same approval made it, \
                    and this one wrote nothing.\n"
        .to_owned();
    text.push_str(&separated(&attempt_lines(attempt), context));
    text.push_str(&format!("Audit record {}\n", attempt.record));
    text
}

/// Change lines after the blank line that follows a status line, or nothing
/// where there is no line.
fn separated(lines: &[Change], context: &ViewContext) -> String {
    match lines.is_empty() {
        true => String::new(),
        false => format!("\n{}", change_lines(lines, context)),
    }
}

/// Why the plan a person approved was not applied, and the next step.
fn approval_text(verb: Verb, fresh: &FreshPlanning) -> String {
    match fresh {
        // The host says no more than that nothing is left: another schema than
        // the one shown can stand by now.
        FreshPlanning::NothingToChange { .. } if verb == Verb::Init => {
            "A schema is already in place or configured for this vault, so nothing is left for \
             this command to change."
                .to_owned()
        }
        FreshPlanning::NothingToChange { .. } => {
            "Nothing is left for this command to change.".to_owned()
        }
        FreshPlanning::Refusal {
            refusal: refused, ..
        } => {
            let next = refusal(verb, refused).unwrap_or_default();
            let message = refused.message().trim_end_matches('.');
            format!("The vault changed after the preview. {message}. {next}")
                .trim_end()
                .to_owned()
        }
        _ => "The vault changed after the preview, so the plan you approved is not the one it \
              needs now. Run the command again to preview the current plan."
            .to_owned(),
    }
}

pub(crate) fn refusal(verb: Verb, error: &ErrorEnvelope) -> Option<String> {
    match error.detail() {
        ErrorDetail::ApplyNotRun { cause, .. } => Some(format!(
            "Cause: {} ({}).",
            cause.message().trim_end_matches('.'),
            raw(cause.code())
        )),
        ErrorDetail::ApplyOutcomeUnknown { .. } => {
            Some("The write outcome is unknown. Do not repeat the original operations.".into())
        }
        ErrorDetail::PlanInterrupted {
            plan,
            landed,
            cause,
            forced,
            ..
        } => {
            let mut text = format!(
                "Landed: {}. {}",
                raw(landed),
                interruption_text(plan, cause)
            );
            for violation in forced {
                text.push_str(&format!(
                    " Warning: forced schema violation. {}",
                    violation_text(violation)
                ));
            }
            Some(text)
        }
        ErrorDetail::WriteFailed { landed, .. } if !landed.is_empty() => {
            Some(format!("Already landed: {}.", raw(landed)))
        }
        ErrorDetail::PlanInvalid { fault, .. } => Some(fault_text(fault)),
        ErrorDetail::ApprovalRefused { fresh, earlier, .. } => Some(match earlier.as_deref() {
            Some(EarlierAttempt::Recorded { attempt, .. }) => format!(
                "{} Look at each file before you change anything more: {}. Audit record {}. {}",
                match attempt.outcome.as_str() {
                    "complete" | "unchanged" => {
                        "An earlier call with this approval finished, and it was another request \
                         than this one."
                    }
                    _ => {
                        "An earlier call with this approval did not finish, or Norn cannot say \
                         what it wrote."
                    }
                },
                attempt
                    .files
                    .iter()
                    .map(attempted_text)
                    .collect::<Vec<_>>()
                    .join("; "),
                attempt.record,
                approval_text(verb, fresh)
            ),
            // The refusal's own message says what could not be checked.
            Some(EarlierAttempt::Unchecked {
                record: Some(id), ..
            }) => format!("Audit record {id}. {}", approval_text(verb, fresh)),
            _ => approval_text(verb, fresh),
        }),
        ErrorDetail::PlanRefused {
            checks,
            unresolved,
            landed,
            ..
        } => {
            let mut text = String::new();
            for check in checks {
                match check {
                    RefusedCheck::SchemaViolation { violation, .. } => {
                        text.push_str(&format!("{} ", violation_text(violation)))
                    }
                    RefusedCheck::Drifted { path, .. } => {
                        text.push_str(&format!("{path} changed since preview. "))
                    }
                    RefusedCheck::NameTaken { path, .. } => {
                        text.push_str(&format!("{path} is already taken. "))
                    }
                    RefusedCheck::MatchSetDiffers {
                        matching,
                        expected,
                        found,
                        missing,
                        unexpected,
                        ..
                    } => {
                        text.push_str(&format!(
                            "The notes {} are not the ones the plan expects. Expected {}. \
                             Found {}. ",
                            selected_by(matching),
                            counted(expected),
                            counted(found)
                        ));
                        for (label, head) in [("Missing", missing), ("Unexpected", unexpected)] {
                            if head.total() > 0 {
                                text.push_str(&format!("{label}: {}. ", counted(head)));
                            }
                        }
                        text.push_str(
                            "Read these notes. Any plan that keeps this condition, including one \
                             returned here, is refused until they match. To expect a different \
                             set, plan again. ",
                        );
                    }
                    RefusedCheck::MatchSetUnknown {
                        matching, detail, ..
                    } => text.push_str(&format!(
                        "Which notes {} is not known: {}. ",
                        selected_by(matching).trim_start_matches("that "),
                        literal(detail)
                    )),
                    _ => text.push_str(&format!("Check failed: {}. ", raw(check))),
                }
            }
            for omitted in unresolved {
                let reason = match &omitted.reason {
                    UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
                    UnresolvedReason::HasBacklinks { holders, total, .. } => {
                        let options = if verb == Verb::Delete {
                            "choose --rewrite-to TARGET or --allow-broken-links"
                        } else {
                            "set rewrite_to or allow_broken_links in the plan's delete operation"
                        };
                        format!(
                            "Backlinks ({total}) in {}. Review them before you {options}",
                            raw(holders)
                        )
                    }
                    UnresolvedReason::AmbiguousTarget {
                        end, candidates, ..
                    } => {
                        let which = match end {
                            AmbiguousEnd::Old => "old",
                            AmbiguousEnd::Target => "destination",
                        };
                        format!(
                            "The {which} target names {} documents. {}",
                            candidates.total(),
                            target_hint(candidates)
                        )
                    }
                    other => raw(other),
                };
                text.push_str(&format!(
                    "Unresolved {}. {}. ",
                    match &omitted.operation.kind {
                        // Unexpanded frontmatter operations still need their
                        // target, which can be a conjunction of predicates.
                        kind if kind.target().is_some() => raw(kind),
                        kind => operation(kind),
                    },
                    reason.trim_end_matches('.')
                ));
            }
            if !landed.is_empty() {
                text.push_str(&format!("Already landed: {}. ", raw(landed)));
            }
            if recovery(error).is_some() {
                text.push_str("The returned plan is a fresh proposal. Review it separately.");
            }
            Some(text)
        }
        _ => None,
    }
}

/// What a match set selects by, after "notes".
fn selected_by(matching: &PlanMatch) -> String {
    match matching {
        PlanMatch::Fields { eq } => {
            let fields: Vec<String> = eq
                .iter()
                .map(|field| format!("{} {}", raw(&field.key), raw(&field.value)))
                .collect();
            format!("that have {}", fields.join(" and "))
        }
        PlanMatch::Stem { stem } => format!("that are named {}", raw(stem)),
    }
}

/// The paths a head carries, saying how many more there are.
fn counted(head: &DocumentPathHead) -> String {
    if head.total() == 0 {
        return "none".into();
    }
    let paths: Vec<String> = head.paths().iter().map(raw).collect();
    let more = head.total() - paths.len() as u64;
    match more {
        0 => paths.join(", "),
        _ => format!("{} and {more} more", paths.join(", ")),
    }
}

pub(super) fn raw(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("wire data serializes")
}

pub(super) fn data(value: &impl Serialize) -> String {
    literal(&raw(value))
}

pub(super) fn family(syntax: LinkFamily) -> &'static str {
    match syntax {
        LinkFamily::Wikilink => "wikilink",
        LinkFamily::Markdown => "Markdown link",
        _ => "link",
    }
}

fn operation(kind: &OperationKind) -> String {
    match kind {
        OperationKind::SetFrontmatter { field, value, .. } => {
            format!("Set {} to {}", raw(field), raw(value))
        }
        OperationKind::RemoveFrontmatter { field, .. } => format!("Remove {}", raw(field)),
        OperationKind::RenameFrontmatter { field, to, .. } => {
            format!("Rename {} to {}", raw(field), raw(to))
        }
        OperationKind::PushFrontmatter { field, value, .. } => {
            format!("Append {} to {}", raw(value), raw(field))
        }
        OperationKind::PopFrontmatter { field, value, .. } => {
            format!("Remove {} from {}", raw(value), raw(field))
        }
        OperationKind::WriteControlFile { file, content } => {
            format!("Write control file {} with {}", raw(file), raw(content))
        }
        OperationKind::CreateDocument { path, content } => {
            format!("Create {} with {}", raw(path), raw(content))
        }
        OperationKind::CreateByRule { rule, .. } => match rule {
            Some(name) => format!("Create using rule {}", raw(name)),
            None => "Create in the inbox".into(),
        },
        OperationKind::MoveFolder { from, to } => {
            format!("Move folder {} to {}", raw(from), raw(to))
        }
        OperationKind::MoveDocument { from, to } => format!("Move {} to {}", raw(from), raw(to)),
        OperationKind::RewriteLink {
            path,
            syntax,
            from,
            to,
        } => format!(
            "{}  Rewrite {} {} to {}",
            raw(path),
            family(*syntax),
            raw(from),
            raw(to)
        ),
        OperationKind::RewriteAnchor {
            path,
            syntax,
            address,
            from,
            to,
        } => format!(
            "{}  Rewrite {} anchor at {} from {} to {}",
            raw(path),
            family(*syntax),
            raw(address),
            raw(from),
            raw(to)
        ),
        OperationKind::RewriteTag { path, from, to } => {
            format!("{}  Rewrite tag {} to {}", raw(path), raw(from), raw(to))
        }
        OperationKind::RewriteWikilink { old, new } => {
            format!("Retarget wikilinks from {} to {}", raw(old), raw(new))
        }
        OperationKind::DeleteDocument { path, backlinks } => match backlinks {
            Backlinks::Forbidden => format!("Delete {}", raw(path)),
            Backlinks::LeftBroken => format!("Delete {} and leave backlinks as written", raw(path)),
            Backlinks::RewrittenTo(target) => format!(
                "Delete {} and redirect backlinks to {}",
                raw(path),
                raw(target)
            ),
        },
        OperationKind::StrReplace {
            path,
            old_str,
            new_str,
        } => format!(
            "{}  Replace {} with {}",
            raw(path),
            raw(old_str),
            raw(new_str)
        ),
        OperationKind::ReplaceBody { path, content } => {
            format!("{}  Replace body with {}", raw(path), raw(content))
        }
        OperationKind::ReplaceSection {
            path,
            heading,
            content,
        } => format!(
            "{}  Replace section {} body with {}",
            raw(path),
            raw(heading),
            raw(content)
        ),
        OperationKind::AppendToSection {
            path,
            heading,
            content,
        } => format!(
            "{}  Append {} to section {}",
            raw(path),
            raw(content),
            raw(heading)
        ),
        OperationKind::DeleteSection { path, heading } => {
            format!("{}  Delete section {}", raw(path), raw(heading))
        }
        OperationKind::InsertBeforeHeading {
            path,
            heading,
            content,
        } => format!(
            "{}  Insert {} before heading {}",
            raw(path),
            raw(content),
            raw(heading)
        ),
        OperationKind::InsertAfterHeading {
            path,
            heading,
            content,
        } => format!(
            "{}  Insert {} after heading {}",
            raw(path),
            raw(content),
            raw(heading)
        ),
    }
}

fn destination(resolution: &Resolves) -> String {
    match resolution {
        Resolves::One { path } => data(path),
        Resolves::Several {} => "multiple matches".into(),
        Resolves::None {} => "no match".into(),
    }
}

fn link_warnings(
    text: &mut String,
    plan: &ResolvedPlan,
    links: &[LinkAdvisory],
    incomplete: &[DocumentPath],
) {
    for holder in incomplete {
        text.push_str(&format!(
            "Link warnings incomplete for {}. The original text was unavailable.\n",
            data(holder)
        ));
    }
    // Only retargeted links need a lookup. Join them to the plan's
    // conditions once, even when one deletion affects many holders.
    let mut destinations = HashMap::new();
    for advisory in links {
        if let LinkAdvisory::Retargeted { link, .. } = advisory {
            destinations.insert((&link.holder, link.syntax, &link.address), None);
        }
    }
    if !destinations.is_empty() {
        for condition in &plan.conditions {
            if let PlanCondition::LinkResolution {
                link,
                before,
                after,
            } = condition
                && let Some(entry) =
                    destinations.get_mut(&(&link.holder, link.syntax, &link.address))
            {
                *entry = Some((before, after));
            }
        }
    }
    for advisory in links {
        let link = advisory.link();
        text.push_str(&format!(
            "Link warning in {}: {} {} ({})",
            data(&link.holder),
            family(link.syntax),
            data(&link.address),
            advisory.as_str()
        ));
        if let LinkAdvisory::Retargeted { .. } = advisory
            && let Some(Some((before, after))) =
                destinations.get(&(&link.holder, link.syntax, &link.address))
        {
            text.push_str(&format!(
                " from {} to {}",
                destination(before),
                destination(after)
            ));
        }
        text.push('\n');
    }
}

/// The file `path` addresses, or none for a registered schema whose source the
/// plan does not name. The wire's schema path names a role, and only a resolved
/// registration tells which file the role addresses.
fn target_path<'a>(plan: &'a ResolvedPlan, path: &'a DocumentPath) -> Option<&'a str> {
    if path.as_str() == norn_config::IN_VAULT_SCHEMA_PATH {
        let VaultAddress::Resolved { registration, .. } = &plan.vault else {
            return None;
        };
        if let Some(source) = &registration.schema_source {
            return Some(source.as_str());
        }
    }
    Some(path.as_str())
}

const REGISTERED_SCHEMA: &str = "the registered schema";

/// The file `path` addresses as a sentence quotes it.
fn target_name(plan: &ResolvedPlan, path: &DocumentPath) -> String {
    target_path(plan, path).map_or_else(|| REGISTERED_SCHEMA.into(), |path| raw(&path))
}

/// The file `path` addresses as the target of a change line.
pub(super) fn change_target(plan: &ResolvedPlan, path: &DocumentPath) -> String {
    literal(target_path(plan, path).unwrap_or(REGISTERED_SCHEMA))
}

/// What a report says in each part of its rendering, in the order they print.
struct Parts {
    /// The status line, the change lines and what completes them: the count
    /// of a preview, or the audit record of a write.
    data: String,
    /// Message lines that follow all the data.
    messages: String,
}

impl Parts {
    /// A rendering that a status line leads.
    fn led_by(status: String) -> Self {
        Parts {
            data: status,
            messages: String::new(),
        }
    }
}

fn preview(
    plan: &ResolvedPlan,
    forecast: &Forecast,
    context: &ViewContext,
) -> Result<Parts, Error> {
    let mut parts = Parts::led_by(format!(
        "Preview for {}. Nothing written.\n",
        plan.vault.registered_name()
    ));
    let unchanged = !changes(plan, forecast);
    if unchanged {
        parts.data.push_str("Nothing to change.\n");
    }
    let previewed = preview_lines(plan, forecast, context);
    if unchanged || forecast.landed.is_empty() {
        parts.data.push_str(&separated(&previewed.lines, context));
    } else {
        // The lines are the plan's intent, some of it already in place.
        parts.data.push('\n');
        parts
            .data
            .push_str(&section("Original operations", context)?);
        parts
            .data
            .push_str(&change_lines(&previewed.lines, context));
    }
    // The sentence above already says that no line is a change.
    if !unchanged {
        let marked = previewed
            .lines
            .iter()
            .filter(|line| line.marker != Marker::None);
        parts.data.push_str(&change_count(marked.count(), context));
    }
    if let VaultAddress::Resolved { registration, .. } = &plan.vault
        && let Some(source) = &registration.schema_source
        && plan.operations.iter().any(|op| {
            matches!(
                op.kind,
                OperationKind::WriteControlFile {
                    file: ControlFile::Schema,
                    ..
                }
            )
        })
    {
        parts
            .data
            .push_str(&format!("Registered schema source {}\n", data(source)));
    }
    if let Some(note) = &plan.footnote {
        parts
            .messages
            .push_str(&format!("Plan note {}\n", data(note)));
    }
    parts.messages.push_str(&previewed.notes);
    link_warnings(
        &mut parts.messages,
        plan,
        &forecast.links,
        forecast
            .incomplete_link_holders
            .as_deref()
            .unwrap_or_default(),
    );
    Ok(parts)
}

pub(super) fn human(answer: &Answer, context: &ViewContext) -> Result<String, Error> {
    let mut text = apply_text(&answer.report, &notes(answer), context)?;
    // A standalone apply has no automatic activation step. The migration
    // command renders its own reload outcome beside the nested report.
    if let ApplyReport::Applied { plan, .. } = &answer.report
        && writes_controls(plan)
    {
        text.push_str("Run vault reload on the same vault to activate the control files.\n");
    }
    Ok(text)
}

/// The native landing or forecast, also used inside a control-file report.
/// `warnings` are the caller's own message lines, printed with the report's.
pub(crate) fn apply_text(
    report: &ApplyReport,
    warnings: &str,
    context: &ViewContext,
) -> Result<String, Error> {
    let (mut parts, forced, plan) = match report {
        ApplyReport::Previewed { plan, forecast, .. } => {
            (preview(plan, forecast, context)?, &forecast.forced, plan)
        }
        ApplyReport::Applied {
            plan,
            targets,
            changeset,
            folders_made,
            folders_removed,
            links,
            incomplete_link_holders,
            forced,
            record,
            ..
        } => {
            let mut parts =
                Parts::led_by(format!("Applied to {}.\n", plan.vault.registered_name()));
            let lines = applied_lines(plan, targets, folders_made, folders_removed);
            parts.data.push_str(&separated(&lines, context));
            parts.data.push_str(&record_line(record.as_ref()));
            if *changeset == ChangesetOutcome::Healing {
                parts.messages.push_str("The index is healing.\n");
            }
            parts.messages.push_str(&unsaved_warning(record.as_ref()));
            if let Some(links) = links {
                link_warnings(
                    &mut parts.messages,
                    plan,
                    links,
                    incomplete_link_holders.as_deref().unwrap_or_default(),
                );
            }
            (parts, forced, plan)
        }
        ApplyReport::AlreadyApplied { attempt, .. } => {
            return Ok(already_applied(attempt, context) + warnings);
        }
        _ => return Err(crate::dispatch::unavailable("Unrecognized apply report.")),
    };
    for violation in forced {
        parts.messages.push_str(&format!(
            "Warning: forced schema violation. {}\n",
            literal(&violation_text(violation))
        ));
    }
    parts.messages.push_str(warnings);
    let Some(source) = &plan.provenance else {
        return Ok(parts.data + &parts.messages);
    };
    let records = provenance::records(plan, source, context)?;
    parts.data.push_str(&records.text);
    for condition in &plan.conditions {
        parts
            .messages
            .push_str(&format!("Planning condition {}\n", data(condition)));
    }
    parts
        .messages
        .push_str(&provenance::advisories_text(source));
    parts
        .messages
        .push_str(&continuation(source.cursor.as_deref(), &[]));
    // A count line takes its message lines directly under it. A record block
    // has none, so a blank line ends it.
    if !records.counted && !parts.messages.is_empty() {
        parts.data.push('\n');
    }
    Ok(parts.data + &parts.messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use loomcli_testing::{ViewValues, view_context};
    use norn_wire::{RootIdentity, VaultName};
    use serde_json::{Value, json};

    const ARROW: &str = "→";

    fn hash(digit: &str) -> String {
        format!("sha256:{}", digit.repeat(64))
    }

    /// The states of a file that is changed, made, deleted or left alone.
    fn transition(path: &str, change: &str) -> Value {
        let file = |digit| json!({"state":"present","hash":hash(digit)});
        let absent = json!({"state":"absent"});
        let (before, after) = match change {
            "create" => (absent, file("1")),
            "delete" => (file("0"), absent),
            "same" => (file("0"), file("0")),
            _ => (file("0"), file("1")),
        };
        json!({"path":path,"before":before,"after":after})
    }

    fn plan(operations: Value, transitions: Vec<Value>) -> Value {
        json!({"plan":"resolved","vault":{"by":"name","name":"notes"},
            "root":RootIdentity::from_device_and_inode(1, 2),
            "operations":operations,"transitions":transitions,"conditions":[]})
    }

    fn forecast(more: Value) -> Value {
        let mut forecast = json!({"drifted":[],"folders_made":[],"folders_removed":[],
            "forced":[],"rule_sets":[],"links":[],"left_behind":[]});
        for (key, value) in more.as_object().unwrap() {
            forecast[key] = value.clone();
        }
        forecast
    }

    fn shown(report: Value) -> String {
        let context = view_context(ViewValues::new());
        let report: ApplyReport = serde_json::from_value(report).unwrap();
        context.plain(&apply_text(&report, "", &context).unwrap())
    }

    fn previewed(plan: &Value, more: Value) -> String {
        shown(json!({"outcome":"previewed","plan":plan,"forecast":forecast(more)}))
    }

    fn set_status() -> Value {
        json!({"kind":"set_frontmatter","fields":{"path":"a.md","field":"status","value":"done"}})
    }

    /// Folders come first, then each operation with the rewrites it causes,
    /// then the files left behind. The count is of the lines with a marker,
    /// and every message line stands directly under it. The rewrite in `h.md`
    /// has a skipped occurrence, so a message line alone tells it.
    #[test]
    fn a_preview_is_a_status_line_change_lines_and_their_count() {
        let mut plan = plan(
            json!([{"kind":"move_document","fields":{"from":"src/a.md","to":"dst/a.md"},
                "footnote":"Tell Kim.",
                "cascade":[{"path":"h.md","syntax":"wikilink","from":"src/a","to":"dst/a"},
                    {"path":"k.md","syntax":"wikilink","from":"src/a","to":"dst/a"}]}]),
            vec![
                transition("src/a.md", "delete"),
                transition("dst/a.md", "create"),
                transition("h.md", "edit"),
                transition("k.md", "edit"),
            ],
        );
        plan["footnote"] = json!("Archive first.");
        let text = previewed(
            &plan,
            json!({"folders_made":["dst"],"folders_removed":["src"],
                "left_behind":["src/image.png"],
                "links":[{"advisory":"skipped_unplaced",
                    "link":{"holder":"h.md","syntax":"wikilink","address":"src/a"}}]}),
        );
        assert_eq!(
            text,
            format!(
                r#"Preview for notes. Nothing written.

  + create folder     dst
  - remove folder     src
  ~ move document     src/a.md   {ARROW}  dst/a.md
  ~ rewrite wikilink  k.md          "src/a" {ARROW} "dst/a"
    leave behind      src/image.png

4 changes
Plan note "Archive first."
move document src/a.md  Operation note "Tell Kim."
"h.md"  Only writable occurrences of wikilink "src/a" change to "dst/a". Skipped links stay as written.
Link warning in "h.md": wikilink "src/a" (skipped_unplaced)
"#
            )
        );
    }

    /// The files of an interrupted plan say how far it came, without a marker
    /// and outside the count.
    #[test]
    fn an_interrupted_plan_shows_what_landed_and_what_is_pending() {
        let plan = plan(
            json!([set_status(), {"kind":"create_document","fields":{"path":"b.md","content":"B"}}]),
            vec![
                transition("a.md", "edit"),
                transition("b.md", "create"),
                transition("c.md", "same"),
            ],
        );
        assert_eq!(
            previewed(&plan, json!({"landed":["a.md","c.md"]})),
            r#"Preview for notes. Nothing written.

Original operations
  ~ set field        a.md      status: "done"
  + create document  b.md      "B"
    already landed   a.md
    pending          b.md
    unchanged        c.md

2 changes
"#
        );
    }

    #[test]
    fn a_preview_with_nothing_to_change_has_no_count_line() {
        let empty = plan(json!([]), vec![]);
        assert_eq!(
            previewed(&empty, json!({})),
            "Preview for notes. Nothing written.\nNothing to change.\n"
        );
        let landed = plan(json!([set_status()]), vec![transition("a.md", "edit")]);
        assert_eq!(
            previewed(&landed, json!({"landed":["a.md"]})),
            "Preview for notes. Nothing written.\nNothing to change.\n\n    \
             already landed  a.md\n"
        );
    }

    fn applied(plan: &Value, more: Value) -> String {
        let mut report = json!({"outcome":"applied","plan":plan,"changeset":"committed",
            "targets":[],"folders_made":[],"folders_removed":[],"forced":[],"rule_sets":[],
            "record":{"id":"00112233445566778899aabbccddeeff"}});
        for (key, value) in more.as_object().unwrap() {
            report[key] = value.clone();
        }
        shown(report)
    }

    /// A write says what became of each folder and file, with its audit
    /// record directly under them and no count.
    #[test]
    fn a_write_is_a_status_line_its_outcomes_and_the_audit_record() {
        let plan = plan(
            json!([]),
            vec![
                transition("a.md", "edit"),
                transition("new/b.md", "create"),
                transition("c.md", "same"),
                transition("old/d.md", "delete"),
                transition("e.md", "edit"),
            ],
        );
        let results = [
            ("a.md", "wrote"),
            ("new/b.md", "wrote"),
            ("c.md", "found"),
            ("old/d.md", "wrote"),
            ("e.md", "found"),
        ];
        let targets: Vec<Value> = results
            .iter()
            .map(|(path, result)| json!({"path":path,"result":result}))
            .collect();
        let text = applied(
            &plan,
            json!({"targets":targets,"folders_made":["new"],"folders_removed":["old"],
                "changeset":"healing",
                "links":[{"advisory":"left_broken",
                    "link":{"holder":"h.md","syntax":"markdown","address":"old/d.md"}}],
                "incomplete_link_holders":["a.md"]}),
        );
        assert_eq!(
            text,
            r#"Applied to notes.

  + created folder  new
  - removed folder  old
  ~ changed         a.md
  + created         new/b.md
    unchanged       c.md
  - deleted         old/d.md
    already landed  e.md
Audit record 00112233445566778899aabbccddeeff
The index is healing.
Link warnings incomplete for "a.md". The original text was unavailable.
Link warning in "h.md": Markdown link "old/d.md" (left_broken)
"#
        );
        assert_eq!(
            applied(&plan, json!({})),
            "Applied to notes.\nAudit record 00112233445566778899aabbccddeeff\n"
        );
    }

    fn value_head(text: &str) -> Value {
        json!({"text":text,"byte_length":text.len(),"hash":hash("0")})
    }

    /// A repair adds its block, the findings its operations fix and the ones
    /// it left alone, each with its evidence, then what it noticed.
    #[test]
    fn a_repair_shows_what_it_fixes_and_what_it_leaves_alone() {
        let mut operation = set_status();
        operation["id"] = json!("repair-1");
        let mut plan = plan(json!([operation]), vec![transition("a.md", "edit")]);
        plan["provenance"] = json!({"finding_generation":3,"remaining":4,
            "citations":[{"operation":"repair-1","findings":[{"finding":7,
                "confidence":"declared","value":value_head("complete"),
                "notes":["first","second"]}]}],
            "skipped":[
                {"finding":1,"reason":"no_declared_fix","path":"[bold]b.md","kind":"link/broken",
                    "link":"a\npath\u{1b}[31m"},
                {"finding":2,"reason":"tie","path":"b.md","kind":"field/not-one-of","field":"x",
                    "value":value_head("dome"),
                    "candidates":{"of":"values","head":{"total":7,"candidates":[
                        {"value":value_head("done"),"rule":"closed"},
                        {"value":value_head("dose")}]}},
                    "note":"one\ntwo"},
                {"finding":3,"reason":"ambiguous_link","path":"b.md","kind":"link/ambiguous",
                    "link":"twin","candidates":{"of":"documents","head":{"total":2,"candidates":[
                        {"path":"a/twin.md","suffix":"a/twin"},
                        {"path":"b/twin.md","suffix":"b/twin"}]}}},
                {"finding":4,"reason":"brings_in_required_fields","path":"b.md",
                    "kind":"field/required-missing","field":"kind",
                    "required_fields":{"total":2,"fields":[
                        {"field":"due"},{"field":"status","default":value_head("todo")}]}},
                {"finding":5,"reason":"below_threshold","path":"b.md",
                    "kind":"document/undeclared-tag","tag":"t",
                    "proposed":{"kind":"rewrite_tag",
                        "fields":{"path":"b.md","from":"t","to":"u"}}},
                {"finding":6,"reason":"unreadable"}],
            "advisories":{"omitted":"narrowed"}});
        let records = format!(
            r#"
finding_generation  3
remaining           4

Citations:
operation   repair-1
change      set field a.md status: "done"
finding     7
confidence  declared
value       "complete"
notes       first
            second

1 record

Skipped findings:
path    [bold]b.md
kind    link/broken
link    a\u000apath\u001b[31m
reason  no_declared_fix

path        b.md
kind        field/not-one-of
field       x
reason      tie
value       "dome"
candidates  "done" by rule "closed", "dose" (2 of 7)
note        one\u000atwo

path        b.md
kind        link/ambiguous
link        twin
reason      ambiguous_link
candidates  "a/twin.md", "b/twin.md"

path             b.md
kind             field/required-missing
field            kind
reason           brings_in_required_fields
required_fields  "due", "status" default "todo"

path      b.md
kind      document/undeclared-tag
tag       t
reason    below_threshold
proposed  rewrite tag b.md "t" {ARROW} "u"

finding  6
reason   unreadable

6 records
Repair advisories omitted ("narrowed").
"#
        );
        assert_eq!(
            previewed(&plan, json!({})),
            format!(
                "Preview for notes. Nothing written.\n\n  ~ set field  a.md      \
                 status: \"done\"\n\n1 change\n{records}"
            )
        );
        assert_eq!(
            applied(&plan, json!({"targets":[{"path":"a.md","result":"wrote"}]})),
            format!(
                "Applied to notes.\n\n  ~ changed  a.md\n\
                 Audit record 00112233445566778899aabbccddeeff\n{records}"
            )
        );
    }

    /// One list repair can answer a finding for each element it replaces, so
    /// its change is said once and each record names the operation.
    #[test]
    fn a_repair_says_its_change_once_for_all_the_findings_it_answers() {
        let mut plan = plan(
            json!([{"id":"repair-1","kind":"set_frontmatter",
                "fields":{"path":"a.md","field":"tags","value":["x","y","z"]}}]),
            vec![transition("a.md", "edit")],
        );
        let finding = |id| json!({"finding":id,"confidence":"declared"});
        plan["provenance"] = json!({"finding_generation":3,"skipped":[],
            "citations":[{"operation":"repair-1",
                "findings":[finding(7), finding(8), finding(9)]}]});
        let text = previewed(&plan, json!({}));
        assert!(
            text.ends_with(
                r#"
Citations:
operation   repair-1
change      set field a.md tags: ["x","y","z"]
finding     7
confidence  declared

operation   repair-1
finding     8
confidence  declared

operation   repair-1
finding     9
confidence  declared

3 records
"#
            ),
            "{text}"
        );
    }

    /// A cut value says how much of it is shown and its hash, which alone
    /// tells it from another value with the same start.
    #[test]
    fn a_cut_value_in_a_repair_states_its_size_and_hash() {
        let mut plan = plan(json!([]), vec![]);
        let cut = json!({"text":"x".repeat(256),"byte_length":400,"hash":hash("0")});
        plan["provenance"] = json!({"finding_generation":3,"citations":[],"skipped":[
            {"finding":1,"reason":"no_declared_fix","path":"b.md","field":"x","value":cut}]});
        let text = previewed(&plan, json!({}));
        let line = format!(
            "value   \"{}\" (256 of 400 bytes shown, {})\n",
            "x".repeat(256),
            hash("0")
        );
        assert!(text.contains(&line), "{text}");
    }

    /// A record block has no count line, so a blank line ends it before the
    /// message lines.
    #[test]
    fn a_repair_without_records_separates_its_messages_from_its_block() {
        let mut plan = plan(json!([]), vec![]);
        plan["provenance"] = json!({"finding_generation":3,"citations":[],"skipped":[],
            "remaining":0,"advisories":{"computed":{"total":1,"items":[
                {"kind":"schema_hygiene",
                    "hygiene":{"case":"rule_matches_nothing","rule":"stale"}}]}}});
        let text = previewed(&plan, json!({}));
        assert!(
            text.ends_with(
                "Nothing to change.\n\nfinding_generation  3\nremaining           0\n\n\
                 Repair advisories (1 of 1).\nAdvisory {\"kind\":\"schema_hygiene\",\
                 \"hygiene\":{\"case\":\"rule_matches_nothing\",\"rule\":\"stale\"}}\n"
            ),
            "{text}"
        );
        plan["provenance"]["advisories"].take();
        plan["provenance"]
            .as_object_mut()
            .unwrap()
            .remove("advisories");
        let text = previewed(&plan, json!({}));
        assert!(text.ends_with("remaining           0\n"), "{text}");
    }

    /// A control file is told by where it stands, and the source of a schema
    /// outside the vault is a result line.
    #[test]
    fn a_control_file_names_the_file_that_is_written() {
        let operation = json!([{"kind":"write_control_file",
            "fields":{"file":"schema","content":"version: 1\n"}}]);
        let mut plan = plan(operation, vec![transition(".norn/schema.yaml", "edit")]);
        plan["vault"] = json!({"by":"resolved","registration":{
            "name":"notes","root":"/n","schema_source":"/s/other.yaml"}});
        assert_eq!(
            previewed(&plan, json!({})),
            "Preview for notes. Nothing written.\n\n\
             \x20 ~ write control file  /s/other.yaml      \"version: 1\\n\"\n\n\
             1 change\nRegistered schema source \"/s/other.yaml\"\n"
        );
    }

    /// A refused approval says why and what to do next: preview again where the
    /// plan differs, nothing where the change already stands, and the refusal's
    /// own step where the request no longer plans.
    #[test]
    fn a_refused_approval_says_what_to_do_next() {
        let asked = |verb, fresh| {
            let detail = ErrorDetail::approval_refused(fresh, None);
            let error = ErrorEnvelope::new("not the plan approved", detail);
            refusal(verb, &error).expect("a next step")
        };
        let told = |fresh| asked(Verb::Init, fresh);
        let text = told(FreshPlanning::nothing_to_change());
        assert!(
            text.contains("A schema is already in place or configured"),
            "{text}"
        );
        let text = asked(Verb::VaultMigrate, FreshPlanning::nothing_to_change());
        assert_eq!(text, "Nothing is left for this command to change.");
        let plan = ResolvedPlan::new(
            VaultAddress::name(VaultName::new("notes").unwrap()),
            RootIdentity::from_device_and_inode(1, 2),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let forecast = Forecast::new(Vec::new(), Vec::new(), Vec::new());
        let text = told(FreshPlanning::previewed(ApplyReport::previewed(
            plan, forecast,
        )));
        assert!(
            text.contains("changed after the preview") && text.contains("Run the command again"),
            "{text}"
        );
        let text = told(FreshPlanning::refused(ErrorEnvelope::new(
            "the plan does not read",
            ErrorDetail::plan_invalid(norn_wire::PlanFault::unexpanded_rule(vec![1])),
        )));
        assert!(
            text.contains("the plan does not read. ") && text.ends_with('.'),
            "{text}"
        );
    }

    /// What a history says of an earlier call is told file by file, before the
    /// next step, and a change that is made already names its files and record.
    #[test]
    fn an_earlier_call_is_told_by_its_files() {
        let id = norn_wire::RecordId::from_bytes([1; 16]);
        let attempt: RecordedAttempt = serde_json::from_value(serde_json::json!({
            "record": id, "outcome": "unknown", "started": "2026-12-21T10:30:05.250Z",
            "files": [
                {"path": "new.md", "earlier_path": "old.md", "change": "move",
                    "result": "unknown", "observed": "planned"},
                {"path": "b.md", "outside_path": "/s\u{1b}.yaml", "change": "edit",
                    "result": "not_written"},
            ],
        }))
        .unwrap();
        let told = |earlier| {
            let detail =
                ErrorDetail::approval_refused(FreshPlanning::nothing_to_change(), Some(earlier));
            let error = ErrorEnvelope::new("refused", detail);
            refusal(Verb::VaultMigrate, &error).unwrap()
        };
        let text = told(EarlierAttempt::recorded(attempt.clone()));
        for part in [
            "move old.md -> new.md unknown, it matched the planned state; edit b.md at ",
            "not written. Audit record 0101",
            "Nothing is left for this command to change.",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!text.contains('\u{1b}'), "{text:?}");
        let text = told(EarlierAttempt::unchecked(Some(id), None, "it runs"));
        assert!(text.starts_with("Audit record 0101"), "{text}");
        let context = view_context(ViewValues::new());
        let text = context.plain(&already_applied(&attempt, &context));
        assert_eq!(
            text,
            format!(
                "This change is already made. An earlier call with the same approval made it, \
                 and this one wrote nothing.\n\n\
                 \x20 ~ move  old.md   {ARROW}  new.md (unknown, it matched the planned state)\n\
                 \x20   edit  b.md        at /s\\u001b.yaml, not written\n\
                 Audit record {}\n",
                "01".repeat(16)
            )
        );
    }

    /// A change is told with its record, and one whose outcome is not saved
    /// says that first of all it was made.
    #[test]
    fn a_change_is_told_with_its_record() {
        let id = norn_wire::RecordId::new("00112233445566778899aabbccddeeff").unwrap();
        let why = norn_wire::UnsavedOutcome::new(norn_wire::AuditFault::NoSpace, "disk full");
        let saved = ChangeRecord::saved(id.clone());
        assert_eq!(
            record_line(Some(&saved)),
            "Audit record 00112233445566778899aabbccddeeff\n"
        );
        assert_eq!(unsaved_warning(Some(&saved)), "");
        let unsaved = ChangeRecord::unsaved(Some(id), why.clone());
        assert_eq!(record_line(Some(&unsaved)), record_line(Some(&saved)));
        let text = unsaved_warning(Some(&unsaved));
        assert!(
            text.contains("the change was made") && text.contains("no_space): disk full."),
            "{text}"
        );
        let refusal = ErrorEnvelope::new("refused", ErrorDetail::reload_busy());
        assert_eq!(refused_record_text(&refusal), None);
        let text = refused_record_text(&refusal.clone().with_record(unsaved)).unwrap();
        assert!(text.contains("not saved yet (no_space)"), "{text}");
        let text =
            refused_record_text(&refusal.with_record(ChangeRecord::unsaved(None, why))).unwrap();
        assert!(text.contains("no record of this (no_space"), "{text}");
    }

    #[test]
    fn an_interruption_names_what_landed_and_what_to_check_before_recovery() {
        let plan = ResolvedPlan::new(
            VaultAddress::name(VaultName::new("notes").unwrap()),
            RootIdentity::from_device_and_inode(1, 2),
            vec![],
            vec![],
            vec![],
        );
        for (cause, parts) in [
            (
                InterruptionCause::io_failure("disk full"),
                ["filesystem", "disk full", "Check"],
            ),
            (
                InterruptionCause::name_taken(DocumentPath::new("new.md").unwrap()),
                ["another writer", "new.md", "Inspect"],
            ),
            (
                InterruptionCause::foreign_edit(DocumentPath::new("draft.md").unwrap()),
                ["changed", "draft.md", "Compare"],
            ),
        ] {
            let detail = ErrorDetail::plan_interrupted(
                plan.clone(),
                vec![DocumentPath::new("first.md").unwrap()],
                cause,
                vec![],
                vec![],
            );
            let error = ErrorEnvelope::new("interrupted", detail);
            let text = refusal(Verb::Apply, &error).unwrap();
            assert!(text.contains("first.md") && !text.contains('{'), "{text}");
            for part in parts {
                assert!(text.contains(part), "{part}: {text}");
            }
        }
    }
}
