//! Project the wire report and typed recovery details onto the shared console.
use loomcli_core::{Error, ViewContext};
use norn_console::literal;
use norn_wire::{
    ApplyReport, ChangesetOutcome, ErrorDetail, ErrorEnvelope, Forecast, OperationKind,
    RefusedCheck, ResolvedPlan, SchemaViolation, TargetResult, UnresolvedReason,
};
use serde::Serialize;

use super::{Answer, changes};
use crate::reads::notes;

fn violation_text(violation: &SchemaViolation) -> String {
    let mut text = violation.message.trim_end_matches('.').to_owned();
    if let Some(target) = &violation.target {
        text.push_str(&format!(" ({})", raw(target)));
    }
    if let Some(head) = &violation.value {
        text.push_str(&format!(" {}", raw(&head.text())));
        if head.is_truncated() {
            text.push_str(" (truncated)");
        }
    }
    text.push('.');
    text
}

/// A recoverable answer can carry an original plan, or a fresh one on
/// refusal. Only the caller can decide to submit either.
pub(crate) fn recovery(error: &ErrorEnvelope) -> Option<&ResolvedPlan> {
    match error.detail() {
        ErrorDetail::PlanRefused { plan, .. }
            if plan.operations.is_empty() && plan.transitions.is_empty() =>
        {
            None
        }
        ErrorDetail::PlanRefused { plan, .. }
        | ErrorDetail::WriteFailed { plan, .. }
        | ErrorDetail::PlanInterrupted { plan, .. }
        | ErrorDetail::ApplyOutcomeUnknown { plan, .. } => Some(plan),
        ErrorDetail::ApplyNotRun { plan, .. } => plan.as_ref(),
        _ => None,
    }
}

pub(super) fn refusal(error: &ErrorEnvelope) -> Option<String> {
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
            landed,
            cause,
            forced,
            ..
        } => {
            let mut text = format!("Landed: {}. Cause: {}.", raw(landed), raw(cause));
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
        ErrorDetail::PlanInvalid { fault, .. } => Some(format!("Check the plan: {}.", raw(fault))),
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
                    _ => text.push_str(&format!("Check failed: {}. ", raw(check))),
                }
            }
            for omitted in unresolved {
                let reason = match &omitted.reason {
                    UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
                    other => raw(other),
                };
                text.push_str(&format!(
                    "Unresolved {}. {}. ",
                    raw(&omitted.operation.kind),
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

fn raw(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("wire data serializes")
}

fn data(value: &impl Serialize) -> String {
    literal(&raw(value))
}

fn operation(kind: &OperationKind) -> String {
    match kind {
        OperationKind::SetFrontmatter { field, value, .. } => {
            format!("Set {} to {}", data(field), data(value))
        }
        OperationKind::RemoveFrontmatter { field, .. } => format!("Remove {}", data(field)),
        OperationKind::PushFrontmatter { field, value, .. } => {
            format!("Append {} to {}", data(value), data(field))
        }
        OperationKind::PopFrontmatter { field, value, .. } => {
            format!("Remove {} from {}", data(value), data(field))
        }
        OperationKind::CreateDocument { path, content } => {
            format!("Create {} with {}", data(path), data(content))
        }
        OperationKind::MoveDocument { from, to } => format!("Move {} to {}", data(from), data(to)),
        OperationKind::DeleteDocument { path, .. } => format!("Delete {}", data(path)),
        OperationKind::StrReplace {
            path,
            old_str,
            new_str,
        } => format!(
            "{}  Replace {} with {}",
            data(path),
            data(old_str),
            data(new_str)
        ),
        OperationKind::ReplaceBody { path, content } => {
            format!("{}  Replace body with {}", data(path), data(content))
        }
        _ => data(kind),
    }
}

fn list<T: Serialize>(text: &mut String, label: &str, items: &[T]) {
    for item in items {
        text.push_str(&format!("{label} {}\n", data(item)));
    }
}

fn preview(plan: &ResolvedPlan, forecast: &Forecast) -> String {
    let mut text = format!(
        "Preview for {}. Nothing written.\n",
        plan.vault.registered_name()
    );
    if !changes(plan, forecast) {
        text.push_str("Nothing to change.\n");
    }
    list(&mut text, "Would create folder", &forecast.folders_made);
    list(&mut text, "Would remove folder", &forecast.folders_removed);
    list(&mut text, "Would leave behind", &forecast.left_behind);
    for advisory in &forecast.links {
        let link = advisory.link();
        text.push_str(&format!(
            "Link warning in {}: {} ({})\n",
            data(&link.holder),
            data(&link.address),
            advisory.as_str()
        ));
    }
    if !forecast.landed.is_empty() {
        // The forecast keeps the plan's transition order. An operation can
        // span several targets, so show progress separately from its intent.
        let mut landed = forecast.landed.iter().peekable();
        for transition in &plan.transitions {
            let state = if landed.next_if_eq(&&transition.path).is_some() {
                "Already landed"
            } else {
                "Pending"
            };
            text.push_str(&format!("{state} {}\n", data(&transition.path)));
        }
        if !changes(plan, forecast) {
            return text;
        }
        text.push_str("Original operations\n");
    }
    for op in &plan.operations {
        if let Some(path) = op.kind.target().and_then(|target| target.as_path()) {
            text.push_str(&format!("{}  ", data(path)));
        }
        text.push_str(&operation(&op.kind));
        text.push('\n');
        for rewrite in &op.cascade {
            text.push_str(&format!(
                "{}  Rewrite {} to {}\n",
                data(&rewrite.path),
                data(&rewrite.from),
                data(&rewrite.to)
            ));
        }
    }
    text
}

pub(super) fn human(answer: &Answer, _: &ViewContext) -> Result<String, Error> {
    let (mut text, forced) = match &answer.report {
        ApplyReport::Previewed { plan, forecast, .. } => {
            (preview(plan, forecast), &forecast.forced)
        }
        ApplyReport::Applied {
            plan,
            targets,
            changeset,
            folders_made,
            folders_removed,
            forced,
            ..
        } => {
            let mut text = format!("Applied to {}.\n", plan.vault.registered_name());
            for target in targets {
                let result = match target.result {
                    TargetResult::Wrote => "Changed",
                    TargetResult::Found => "Already landed",
                    _ => "Applied",
                };
                text.push_str(&format!("{result} {}\n", data(&target.path)));
            }
            list(&mut text, "Created folder", folders_made);
            list(&mut text, "Removed folder", folders_removed);
            if *changeset == ChangesetOutcome::Healing {
                text.push_str("The index is healing.\n");
            }
            (text, forced)
        }
        _ => return Err(crate::dispatch::unavailable("Unrecognized apply report.")),
    };
    for violation in forced {
        text.push_str(&format!(
            "Warning: forced schema violation. {}\n",
            literal(&violation_text(violation))
        ));
    }
    text.push_str(&notes(answer));
    Ok(text)
}
