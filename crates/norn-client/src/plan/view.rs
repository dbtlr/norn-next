//! Project the wire report and typed recovery details onto the shared console.
use std::collections::{HashMap, HashSet};

use loomcli_core::{Error, ViewContext};
use norn_console::literal;
use norn_wire::{
    AmbiguousEnd, ApplyReport, Backlinks, ChangesetOutcome, ErrorDetail, ErrorEnvelope, Forecast,
    LinkAdvisory, LinkFamily, OperationKind, PlanCondition, RefusedCheck, ResolvedPlan, Resolves,
    SchemaViolation, TargetResult, UnresolvedReason, Verb,
};
use serde::Serialize;

use super::{Answer, changes};
use crate::reads::{notes, target_hint};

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

pub(super) fn refusal(verb: Verb, error: &ErrorEnvelope) -> Option<String> {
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

fn raw(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("wire data serializes")
}

fn data(value: &impl Serialize) -> String {
    literal(&raw(value))
}

fn family(syntax: LinkFamily) -> &'static str {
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
        OperationKind::PushFrontmatter { field, value, .. } => {
            format!("Append {} to {}", raw(value), raw(field))
        }
        OperationKind::PopFrontmatter { field, value, .. } => {
            format!("Remove {} from {}", raw(value), raw(field))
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
        _ => raw(kind),
    }
}

fn list<T: Serialize>(text: &mut String, label: &str, items: &[T]) {
    for item in items {
        text.push_str(&format!("{label} {}\n", data(item)));
    }
}

fn destination(resolution: &Resolves) -> String {
    match resolution {
        Resolves::One { path } => data(path),
        Resolves::Several {} => "multiple matches".into(),
        Resolves::None {} => "no match".into(),
    }
}

fn link_warnings(text: &mut String, plan: &ResolvedPlan, forecast: &Forecast) {
    // Only retargeted links need a lookup. Join them to the plan's
    // conditions once, even when one deletion affects many holders.
    let mut destinations = HashMap::new();
    for advisory in &forecast.links {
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
    for advisory in &forecast.links {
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

fn preview(plan: &ResolvedPlan, forecast: &Forecast) -> String {
    let mut text = format!(
        "Preview for {}. Nothing written.\n",
        plan.vault.registered_name()
    );
    if let Some(note) = &plan.footnote {
        text.push_str(&format!("Plan note {}\n", data(note)));
    }
    if !changes(plan, forecast) {
        text.push_str("Nothing to change.\n");
    }
    list(&mut text, "Would create folder", &forecast.folders_made);
    list(&mut text, "Would remove folder", &forecast.folders_removed);
    list(&mut text, "Would leave behind", &forecast.left_behind);
    link_warnings(&mut text, plan, forecast);
    // An address can occur in both writable text and an unplaceable
    // frontmatter value. A skip applies to occurrences, not the whole file.
    let mut skipped = HashSet::new();
    for advisory in &forecast.links {
        if matches!(
            advisory,
            LinkAdvisory::SkippedAmbiguous { .. }
                | LinkAdvisory::SkippedUnrepresentable { .. }
                | LinkAdvisory::SkippedTargetHasTwin { .. }
                | LinkAdvisory::SkippedWouldCorruptFrontmatter { .. }
                | LinkAdvisory::SkippedNotRewritable { .. }
                | LinkAdvisory::SkippedUnplaced { .. }
        ) {
            let link = advisory.link();
            skipped.insert((&link.holder, link.syntax, &link.address));
        }
    }
    let mut unchanged = HashSet::new();
    if !forecast.landed.is_empty() {
        // The forecast keeps the plan's transition order. An operation can
        // span several targets, so show progress separately from its intent.
        let mut landed = forecast.landed.iter().peekable();
        for transition in &plan.transitions {
            let found = landed.next_if_eq(&&transition.path).is_some();
            let state = if transition.before.same_content(&transition.after) {
                unchanged.insert(&transition.path);
                "Unchanged"
            } else if found {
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
        text.push_str(&literal(&operation(&op.kind)));
        text.push('\n');
        if let Some(note) = &op.footnote {
            text.push_str(&format!("  Operation note {}\n", data(note)));
        }
        for rewrite in &op.cascade {
            // A skipped link can still be in the requested cascade. Its
            // advisory above explains why the holder's bytes stay the same.
            if unchanged.contains(&rewrite.path) {
                continue;
            }
            if skipped.contains(&(&rewrite.path, rewrite.syntax, &rewrite.from)) {
                text.push_str(&format!(
                    "{}  Only writable occurrences of {} {} change to {}. Skipped links stay as written.\n",
                    data(&rewrite.path), family(rewrite.syntax), data(&rewrite.from), data(&rewrite.to)
                ));
                continue;
            }
            text.push_str(&format!(
                "{}  Rewrite {} {} to {}\n",
                data(&rewrite.path),
                family(rewrite.syntax),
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
            for (index, target) in targets.iter().enumerate() {
                // The host reports results in transition order. Only specialize
                // a published change when the corresponding path agrees.
                let transition = plan
                    .transitions
                    .get(index)
                    .filter(|t| t.path == target.path);
                let result = match target.result {
                    TargetResult::Wrote => match transition {
                        Some(t) if t.after.hash().is_none() => "Deleted",
                        Some(t) if t.before.hash().is_none() => "Created",
                        _ => "Changed",
                    },
                    TargetResult::Found
                        if transition.is_some_and(|t| t.before.same_content(&t.after)) =>
                    {
                        "Unchanged"
                    }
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
