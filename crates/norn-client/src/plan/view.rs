//! Project the wire report and typed recovery details onto the shared console.
use std::collections::{HashMap, HashSet};

use loomcli_core::{Error, ViewContext};
use norn_console::literal;
use norn_wire::{
    AmbiguousEnd, ApplyReport, AttemptedFile, Backlinks, ChangeRecord, ChangesetOutcome,
    ControlFile, DocumentPath, DocumentPathHead, EarlierAttempt, ErrorDetail, ErrorEnvelope,
    Forecast, FreshPlanning, InterruptionCause, LinkAdvisory, LinkFamily, OperationKind,
    PlanCondition, PlanMatch, RecordedAttempt, RefusedCheck, RepairAdvisories, ResolvedPlan,
    Resolves, SchemaViolation, SkippedCandidates, SkippedFinding, TargetResult, UnresolvedReason,
    ValueHead, VaultAddress, Verb,
};
use serde::Serialize;

use super::fault::fault_text;
use super::{Answer, changes};
use crate::reads::{continuation, notes, target_hint};

fn value_text(head: &ValueHead) -> String {
    let mut text = raw(&head.text());
    if head.is_truncated() {
        text.push_str(" (truncated)");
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
    let record = error.record()?;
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

/// What the audit history holds of a change that was applied, as its own
/// line.
fn applied_record_text(record: &ChangeRecord) -> String {
    let mut text = record
        .id
        .as_ref()
        .map_or_else(String::new, |id| format!("Audit record {id}\n"));
    if let Some(unsaved) = &record.unsaved {
        text.push_str(&format!(
            "Warning: the change was made, and its outcome is not recorded ({}): {}. Norn saves it \
             before the vault's next write.\n",
            unsaved.cause,
            literal(unsaved.detail.trim_end_matches('.'))
        ));
    }
    text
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
fn already_applied(attempt: &RecordedAttempt) -> String {
    let mut text = "This change is already made. An earlier call with the same approval made it, \
                    and this one wrote nothing.\n"
        .to_owned();
    for file in &attempt.files {
        text.push_str(&format!("{}\n", attempted_text(file)));
    }
    text.push_str(&format!("Audit record {}\n", attempt.record));
    text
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

/// An operation on one line, after the note its target names.
fn targeted(kind: &OperationKind) -> String {
    let described = literal(&operation(kind));
    match kind.target().and_then(|target| target.as_path()) {
        Some(path) => format!("{}  {described}", data(path)),
        None => described,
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

// The wire's schema path names a role. Only a resolved registration
// tells us which file the role actually addresses.
fn target_name(plan: &ResolvedPlan, path: &DocumentPath) -> String {
    if path.as_str() == norn_config::IN_VAULT_SCHEMA_PATH {
        let VaultAddress::Resolved { registration, .. } = &plan.vault else {
            return "the registered schema".into();
        };
        if let Some(source) = &registration.schema_source {
            return raw(source);
        }
    }
    raw(path)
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
    link_warnings(
        &mut text,
        plan,
        &forecast.links,
        forecast
            .incomplete_link_holders
            .as_deref()
            .unwrap_or_default(),
    );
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
            text.push_str(&format!(
                "{state} {}\n",
                literal(&target_name(plan, &transition.path))
            ));
        }
        if !changes(plan, forecast) {
            return text;
        }
        text.push_str("Original operations\n");
    }
    for op in &plan.operations {
        if plan.provenance.is_some()
            && let Some(id) = &op.id
        {
            text.push_str(&format!("{}  ", data(id)));
        }
        text.push_str(&targeted(&op.kind));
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

/// The widest path or subject the skipped rows align to where the output has
/// no width of its own, such as a pipe.
const UNSIZED_ALIGNMENT: usize = 80;

/// The findings a repair left alone, one row each: the note, the finding's
/// kind, the field, link or tag it is about, and why it was skipped, with the
/// evidence it carries beneath. A column no finding fills is left out.
///
/// The rows align up to a quarter of the terminal for a path and for a
/// subject, which leaves an ordinary row on one line. A longer one prints
/// whole and pushes out the rest of its own row alone, so the block's size
/// follows its text and not its rows times its longest link.
fn skipped_findings(text: &mut String, skipped: &[SkippedFinding], context: &ViewContext) {
    if skipped.is_empty() {
        return;
    }
    let rows: Vec<[String; 3]> = skipped
        .iter()
        .map(|skip| {
            let field = skip.field.iter().map(|field| ("field", field));
            let link = skip.link.iter().map(|link| ("link", link));
            let tag = skip.tag.iter().map(|tag| ("tag", tag));
            [
                match &skip.path {
                    Some(path) => literal(path.as_str()),
                    // A plan saved before skips named their notes.
                    None => format!("finding {}", skip.finding),
                },
                skip.kind
                    .map(|kind| literal(kind.as_str()))
                    .unwrap_or_default(),
                field
                    .chain(link)
                    .chain(tag)
                    .map(|(label, value)| format!("{label}: {}", literal(value)))
                    .collect::<Vec<_>>()
                    .join(", "),
            ]
        })
        .collect();
    let aligned = context
        .columns
        .filter(|columns| *columns > 0)
        .map_or(UNSIZED_ALIGNMENT, |columns| usize::from(columns) / 4);
    // A kind is one of Norn's own short words, so it always aligns.
    let columns: Vec<(usize, usize)> = [(0, aligned), (1, usize::MAX), (2, aligned)]
        .into_iter()
        .filter(|(column, _)| rows.iter().any(|row| !row[*column].is_empty()))
        .map(|(column, widest)| {
            let widths = rows.iter().map(|row| context.width(&row[column]));
            let width = widths.filter(|width| *width <= widest).max();
            (column, width.unwrap_or_default())
        })
        .collect();
    text.push_str(&format!("Skipped findings ({})\n", skipped.len()));
    for (row, skip) in rows.iter().zip(skipped) {
        for (column, width) in &columns {
            let cell = &row[*column];
            let padding = " ".repeat(width.saturating_sub(context.width(cell)));
            text.push_str(&format!("  {cell}{padding}"));
        }
        text.push_str(&format!("  {}\n", literal(&word(&skip.reason))));
        for line in skip_evidence(skip) {
            text.push_str(&format!("    {line}\n"));
        }
    }
}

/// What a skip carries beside its row, one line for each part present.
fn skip_evidence(skip: &SkippedFinding) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(value) = &skip.value {
        lines.push(format!("Value {}", literal(&value_text(value))));
    }
    match &skip.candidates {
        Some(SkippedCandidates::Documents { head, .. }) => {
            let paths = head.candidates().iter().map(|one| data(&one.path));
            lines.push(format!("Candidates {}", bounded(paths, head.total())));
        }
        Some(SkippedCandidates::Values { head, .. }) => {
            let values = head.candidates().iter().map(|one| {
                let value = literal(&value_text(&one.value));
                match &one.rule {
                    Some(rule) => format!("{value} by rule {}", data(rule)),
                    None => value,
                }
            });
            lines.push(format!("Candidates {}", bounded(values, head.total())));
        }
        Some(other) => lines.push(format!("Candidates {}", data(other))),
        None => {}
    }
    if let Some(head) = &skip.required_fields {
        let fields = head.fields().iter().map(|one| match &one.default {
            Some(default) => {
                format!(
                    "{} default {}",
                    data(&one.field),
                    literal(&value_text(default))
                )
            }
            None => data(&one.field),
        });
        lines.push(format!("Required fields {}", bounded(fields, head.total())));
    }
    if let Some(proposed) = &skip.proposed {
        lines.push(format!("Proposed {}", targeted(&proposed.kind)));
    }
    lines.extend(skip.note.as_deref().map(literal));
    lines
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

fn repair_notes(text: &mut String, plan: &ResolvedPlan, context: &ViewContext) {
    let Some(source) = &plan.provenance else {
        return;
    };
    text.push_str(&format!(
        "Repair from finding generation {}.\n",
        source.finding_generation
    ));
    for citation in &source.citations {
        for fix in &citation.findings {
            text.push_str(&format!(
                "{}  Finding {}  Confidence {}",
                data(&citation.operation),
                fix.finding,
                data(&fix.confidence)
            ));
            if let Some(value) = &fix.value {
                text.push_str("  Original value ");
                text.push_str(&literal(&value_text(value)));
            }
            text.push('\n');
            for note in &fix.notes {
                text.push_str(&format!("  {}\n", literal(note)));
            }
        }
    }
    list(text, "Planning condition", &plan.conditions);
    skipped_findings(text, &source.skipped, context);
    match &source.advisories {
        Some(RepairAdvisories::Omitted(reason)) => {
            text.push_str(&format!("Repair advisories omitted ({}).\n", data(reason)));
        }
        Some(RepairAdvisories::Computed(head)) => {
            text.push_str(&format!(
                "Repair advisories ({} of {}).\n",
                head.items().len(),
                head.total()
            ));
            list(text, "Advisory", head.items());
        }
        Some(other) => text.push_str(&format!("Repair advisories {}\n", data(other))),
        None => {}
    }
    if let Some(remaining) = source.remaining {
        text.push_str(&format!(
            "Selected findings outside this batch ({remaining} remaining).\n"
        ));
    }
    text.push_str(&continuation(source.cursor.as_deref(), &[]));
}

pub(super) fn human(answer: &Answer, context: &ViewContext) -> Result<String, Error> {
    let mut text = apply_text(&answer.report, context)?;
    // A standalone apply has no automatic activation step. The migration
    // command renders its own reload outcome beside the nested report.
    if let ApplyReport::Applied { plan, .. } = &answer.report
        && writes_controls(plan)
    {
        text.push_str("Run vault reload on the same vault to activate the control files.\n");
    }
    text.push_str(&notes(answer));
    Ok(text)
}

/// The native landing or forecast, also used inside a control-file report.
pub(crate) fn apply_text(report: &ApplyReport, context: &ViewContext) -> Result<String, Error> {
    let (mut text, forced, plan) = match report {
        ApplyReport::Previewed { plan, forecast, .. } => {
            (preview(plan, forecast), &forecast.forced, plan)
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
                text.push_str(&format!(
                    "{result} {}\n",
                    literal(&target_name(plan, &target.path))
                ));
            }
            list(&mut text, "Created folder", folders_made);
            list(&mut text, "Removed folder", folders_removed);
            if let Some(links) = links {
                link_warnings(
                    &mut text,
                    plan,
                    links,
                    incomplete_link_holders.as_deref().unwrap_or_default(),
                );
            }
            if *changeset == ChangesetOutcome::Healing {
                text.push_str("The index is healing.\n");
            }
            if let Some(record) = record {
                text.push_str(&applied_record_text(record));
            }
            (text, forced, plan)
        }
        ApplyReport::AlreadyApplied { attempt, .. } => return Ok(already_applied(attempt)),
        _ => return Err(crate::dispatch::unavailable("Unrecognized apply report.")),
    };
    // The preview's operation names the role, while the landing already
    // lists the destination alongside the result.
    if matches!(report, ApplyReport::Previewed { .. })
        && let VaultAddress::Resolved { registration, .. } = &plan.vault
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
        text.push_str(&format!("Registered schema source {}\n", data(source)));
    }
    repair_notes(&mut text, plan, context);
    for violation in forced {
        text.push_str(&format!(
            "Warning: forced schema violation. {}\n",
            literal(&violation_text(violation))
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::{RootIdentity, VaultName};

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
        let text = already_applied(&attempt);
        assert!(text.starts_with("This change is already made."), "{text}");
        assert!(text.contains("\nAudit record 0101"), "{text}");
    }

    /// A change is told with its record, and one whose outcome is not saved
    /// says that first of all it was made.
    #[test]
    fn a_change_is_told_with_its_record() {
        let id = norn_wire::RecordId::new("00112233445566778899aabbccddeeff").unwrap();
        let why = norn_wire::UnsavedOutcome::new(norn_wire::AuditFault::NoSpace, "disk full");
        assert_eq!(
            applied_record_text(&ChangeRecord::saved(id.clone())),
            "Audit record 00112233445566778899aabbccddeeff\n"
        );
        let unsaved = ChangeRecord::unsaved(Some(id), why.clone());
        let text = applied_record_text(&unsaved);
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
