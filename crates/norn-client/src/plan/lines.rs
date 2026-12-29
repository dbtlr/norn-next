//! What a plan changes, what a write came to and what an earlier call made,
//! as the change lines `docs/cli-output.md` defines.
use std::collections::HashSet;

use loomcli_core::{Glyph, ViewContext};
use norn_console::{Change, Detail, Marker, literal};
use norn_wire::{
    AppliedTarget, AttemptedFile, Backlinks, ControlFile, DocumentPath, FolderPath, Forecast,
    LinkAdvisory, LinkFamily, Operation, OperationKind, RecordedAttempt, ResolvedPlan,
    TargetResult, WriteTarget,
};

use super::changes;
use super::view::{change_target, data, family};

/// `from` and what it becomes, inside one detail.
fn becomes(from: &str, to: &str, context: &ViewContext) -> String {
    let arrow = context.style.dim().apply(&Glyph::ArrowRight.marked());
    format!("{from} {arrow} {to}")
}

fn folder(path: &FolderPath) -> String {
    literal(path.as_str())
}

/// The document a frontmatter write names, or the filter that selects it.
fn written(target: &WriteTarget) -> String {
    match target {
        WriteTarget::Path(path) => literal(path.as_str()),
        WriteTarget::Where(predicates) => data(predicates),
    }
}

fn rewrite(
    path: &DocumentPath,
    syntax: LinkFamily,
    from: &str,
    to: &str,
    context: &ViewContext,
) -> Change {
    let action = format!("rewrite {}", family(syntax));
    Change::new(Marker::Changed, action, literal(path.as_str())).text(becomes(
        &data(&from),
        &data(&to),
        context,
    ))
}

/// One operation of `plan` as a change line.
pub(super) fn operation_line(
    plan: &ResolvedPlan,
    kind: &OperationKind,
    context: &ViewContext,
) -> Change {
    use Marker::{Added, Changed, Removed};
    let becomes = |from: String, to: String| becomes(&from, &to, context);
    match kind {
        OperationKind::SetFrontmatter {
            target,
            field,
            value,
        } => Change::new(Changed, "set field", written(target)).text(format!(
            "{}: {}",
            literal(field),
            data(value)
        )),
        OperationKind::RemoveFrontmatter { target, field } => {
            Change::new(Removed, "remove field", written(target)).text(literal(field))
        }
        OperationKind::RenameFrontmatter { target, field, to } => {
            Change::new(Changed, "rename field", written(target))
                .text(becomes(literal(field), literal(to)))
        }
        OperationKind::PushFrontmatter {
            target,
            field,
            value,
        } => Change::new(Added, "append value", written(target)).text(format!(
            "{}: {}",
            literal(field),
            data(value)
        )),
        OperationKind::PopFrontmatter {
            target,
            field,
            value,
        } => Change::new(Removed, "remove value", written(target)).text(format!(
            "{}: {}",
            literal(field),
            data(value)
        )),
        OperationKind::CreateDocument { path, content } => {
            Change::new(Added, "create document", literal(path.as_str())).text(data(content))
        }
        OperationKind::CreateByRule {
            rule,
            variables,
            fields,
            body,
        } => {
            let line = match rule {
                Some(name) => Change::new(Added, "create by rule", data(name)),
                None => Change::new(Added, "create in inbox", "the inbox"),
            };
            let supplied: Vec<String> = [
                (!fields.is_empty()).then(|| format!("fields {}", data(fields))),
                (!variables.is_empty()).then(|| format!("variables {}", data(variables))),
                body.as_ref().map(data),
            ]
            .into_iter()
            .flatten()
            .collect();
            match supplied.is_empty() {
                true => line,
                false => line.text(supplied.join(" ")),
            }
        }
        OperationKind::MoveDocument { from, to } => {
            Change::new(Changed, "move document", literal(from.as_str())).to(literal(to.as_str()))
        }
        OperationKind::MoveFolder { from, to } => {
            Change::new(Changed, "move folder", literal(from.as_str())).to(literal(to.as_str()))
        }
        OperationKind::DeleteDocument { path, backlinks } => {
            let line = Change::new(Removed, "delete document", literal(path.as_str()));
            match backlinks {
                Backlinks::Forbidden => line,
                Backlinks::LeftBroken => line.text("leave backlinks as written"),
                Backlinks::RewrittenTo(target) => {
                    line.text(format!("redirect backlinks to {}", data(target)))
                }
            }
        }
        OperationKind::RewriteLink {
            path,
            syntax,
            from,
            to,
        } => rewrite(path, *syntax, from, to, context),
        OperationKind::RewriteAnchor {
            path,
            syntax,
            address,
            from,
            to,
        } => {
            let action = format!("rewrite {} anchor", family(*syntax));
            Change::new(Changed, action, literal(path.as_str())).text(format!(
                "{} {}",
                data(address),
                becomes(data(from), data(to))
            ))
        }
        OperationKind::RewriteTag { path, from, to } => {
            Change::new(Changed, "rewrite tag", literal(path.as_str()))
                .text(becomes(data(from), data(to)))
        }
        OperationKind::RewriteWikilink { old, new } => {
            Change::new(Changed, "retarget wikilinks", data(old)).to(data(new))
        }
        OperationKind::StrReplace {
            path,
            old_str,
            new_str,
        } => Change::new(Changed, "replace text", literal(path.as_str()))
            .text(becomes(data(old_str), data(new_str))),
        OperationKind::ReplaceBody { path, content } => {
            Change::new(Changed, "replace body", literal(path.as_str())).text(data(content))
        }
        OperationKind::ReplaceSection {
            path,
            heading,
            content,
        } => Change::new(Changed, "replace section", literal(path.as_str())).text(format!(
            "{} {}",
            data(heading),
            data(content)
        )),
        OperationKind::AppendToSection {
            path,
            heading,
            content,
        } => Change::new(Added, "append to section", literal(path.as_str())).text(format!(
            "{} {}",
            data(heading),
            data(content)
        )),
        OperationKind::InsertBeforeHeading {
            path,
            heading,
            content,
        } => Change::new(Added, "insert before heading", literal(path.as_str())).text(format!(
            "{} {}",
            data(heading),
            data(content)
        )),
        OperationKind::InsertAfterHeading {
            path,
            heading,
            content,
        } => Change::new(Added, "insert after heading", literal(path.as_str())).text(format!(
            "{} {}",
            data(heading),
            data(content)
        )),
        OperationKind::DeleteSection { path, heading } => {
            Change::new(Removed, "delete section", literal(path.as_str())).text(data(heading))
        }
        OperationKind::WriteControlFile { file, content } => {
            let path = match file {
                ControlFile::Schema => norn_config::IN_VAULT_SCHEMA_PATH,
                ControlFile::Config => norn_config::IN_VAULT_CONFIG_PATH,
            };
            let path = DocumentPath::new(path).expect("a control file has a vault path");
            Change::new(Changed, "write control file", change_target(plan, &path))
                .text(data(content))
        }
    }
}

/// `change` with the `id` and `requires` of the operation it shows after its
/// detail. A repair names its operations in its citations instead.
fn identified(change: Change, plan: &ResolvedPlan, operation: &Operation) -> Change {
    if plan.provenance.is_some() {
        return change;
    }
    let requires: Vec<String> = operation.requires.iter().map(data).collect();
    let said: Vec<String> = [
        operation.id.as_ref().map(|id| format!("id {}", data(id))),
        (!requires.is_empty()).then(|| format!("requires {}", requires.join(", "))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if said.is_empty() {
        return change;
    }
    let said = format!("({})", said.join("; "));
    let detail = match change.detail {
        Detail::None => Detail::Text(said),
        Detail::To(destination) => Detail::To(format!("{destination} {said}")),
        Detail::Text(detail) => Detail::Text(format!("{detail} {said}")),
    };
    Change { detail, ..change }
}

/// A change as text inside a value, where no column aligns it.
pub(super) fn in_words(change: &Change, context: &ViewContext) -> String {
    let head = format!("{} {}", change.action, change.target);
    match &change.detail {
        Detail::None => head,
        Detail::To(destination) => becomes(&head, destination, context),
        Detail::Text(detail) => format!("{head} {detail}"),
    }
}

/// The change lines of a preview, and the message lines beside them: the note
/// of an operation, and in place of a change line, a link rewrite with a
/// skipped occurrence.
pub(super) struct Previewed {
    pub(super) lines: Vec<Change>,
    pub(super) notes: String,
}

/// A line for each folder made and then for each one removed.
fn folder_lines(
    actions: [&str; 2],
    made: impl Iterator<Item = String>,
    removed: impl Iterator<Item = String>,
) -> Vec<Change> {
    let [create, remove] = actions;
    made.map(|folder| Change::new(Marker::Added, create, folder))
        .chain(removed.map(|folder| Change::new(Marker::Removed, remove, folder)))
        .collect()
}

/// Folders, then the operations in plan order, each followed by the rewrites
/// it causes that skip no occurrence, then the files that this plan leaves as
/// they are.
pub(super) fn preview_lines(
    plan: &ResolvedPlan,
    forecast: &Forecast,
    context: &ViewContext,
) -> Previewed {
    let mut lines = folder_lines(
        ["create folder", "remove folder"],
        forecast.folders_made.iter().map(folder),
        forecast.folders_removed.iter().map(folder),
    );
    let mut notes = String::new();
    // An address can occur in both writable text and an unplaceable
    // frontmatter value. A skip applies to occurrences, not the whole file.
    // The forecast does not say whether another occurrence is written, so a
    // sentence tells such a rewrite and no change line claims it.
    let skipped: HashSet<_> = forecast
        .links
        .iter()
        .filter(|advisory| {
            matches!(
                advisory,
                LinkAdvisory::SkippedAmbiguous { .. }
                    | LinkAdvisory::SkippedUnrepresentable { .. }
                    | LinkAdvisory::SkippedTargetHasTwin { .. }
                    | LinkAdvisory::SkippedWouldCorruptFrontmatter { .. }
                    | LinkAdvisory::SkippedNotRewritable { .. }
                    | LinkAdvisory::SkippedUnplaced { .. }
            )
        })
        .map(|advisory| {
            let link = advisory.link();
            (&link.holder, link.syntax, &link.address)
        })
        .collect();
    let mut unchanged = HashSet::new();
    let mut progress = Vec::new();
    if !forecast.landed.is_empty() {
        // The forecast keeps the plan's transition order. An operation can
        // span several targets, so show progress separately from its intent.
        let mut landed = forecast.landed.iter().peekable();
        for transition in &plan.transitions {
            let found = landed.next_if_eq(&&transition.path).is_some();
            let state = if transition.before.same_content(&transition.after) {
                unchanged.insert(&transition.path);
                "unchanged"
            } else if found {
                "already landed"
            } else {
                "pending"
            };
            let path = change_target(plan, &transition.path);
            progress.push(Change::new(Marker::None, state, path));
        }
    }
    // Where nothing is left to change, the files say so and no operation runs.
    let operations = match changes(plan, forecast) {
        true => &plan.operations[..],
        false => &[],
    };
    for op in operations {
        let line = identified(operation_line(plan, &op.kind, context), plan, op);
        if let Some(note) = &op.footnote {
            notes.push_str(&format!(
                "{} {}  Operation note {}\n",
                line.action,
                line.target,
                data(note)
            ));
        }
        lines.push(line);
        for link in &op.cascade {
            // A skipped link can still be in the requested cascade. Its
            // advisory explains why the holder's bytes stay the same.
            if unchanged.contains(&link.path) {
                continue;
            }
            if skipped.contains(&(&link.path, link.syntax, &link.from)) {
                notes.push_str(&format!(
                    "{}  Only writable occurrences of {} {} change to {}. Skipped links stay as written.\n",
                    data(&link.path),
                    family(link.syntax),
                    data(&link.from),
                    data(&link.to)
                ));
                continue;
            }
            lines.push(rewrite(
                &link.path,
                link.syntax,
                &link.from,
                &link.to,
                context,
            ));
        }
    }
    let left = forecast.left_behind.iter();
    lines
        .extend(left.map(|file| Change::new(Marker::None, "leave behind", literal(file.as_str()))));
    lines.extend(progress);
    Previewed { lines, notes }
}

/// What became of each folder and file of an applied plan.
pub(super) fn applied_lines(
    plan: &ResolvedPlan,
    targets: &[AppliedTarget],
    made: &[FolderPath],
    removed: &[FolderPath],
) -> Vec<Change> {
    let mut lines = folder_lines(
        ["created folder", "removed folder"],
        made.iter().map(folder),
        removed.iter().map(folder),
    );
    for (index, target) in targets.iter().enumerate() {
        // The host reports results in transition order. Only specialize
        // a published change when the corresponding path agrees.
        let transition = plan
            .transitions
            .get(index)
            .filter(|t| t.path == target.path);
        let (marker, action) = match target.result {
            TargetResult::Wrote => match transition {
                Some(t) if t.after.hash().is_none() => (Marker::Removed, "deleted"),
                Some(t) if t.before.hash().is_none() => (Marker::Added, "created"),
                _ => (Marker::Changed, "changed"),
            },
            TargetResult::Found if transition.is_some_and(|t| t.before.same_content(&t.after)) => {
                (Marker::None, "unchanged")
            }
            TargetResult::Found => (Marker::None, "already landed"),
            _ => (Marker::Changed, "applied"),
        };
        let path = change_target(plan, &target.path);
        lines.push(Change::new(marker, action, path));
    }
    lines
}

/// One file of an earlier call, by the change its record names. A file the
/// call wrote needs no further word, and any other result is said.
fn attempted_line(file: &AttemptedFile) -> Change {
    let marker = match (file.result.as_deref(), file.change.as_str()) {
        (Some("already" | "not_written"), _) => Marker::None,
        (_, "create") => Marker::Added,
        (_, "delete") => Marker::Removed,
        _ => Marker::Changed,
    };
    let result = file.result.as_deref().filter(|result| *result != "wrote");
    let said: Vec<String> = [
        file.outside_path
            .as_ref()
            .map(|at| format!("at {}", literal(at))),
        result.map(|result| literal(&result.replace('_', " "))),
        file.observed.as_deref().map(crate::audit::query::seen),
    ]
    .into_iter()
    .flatten()
    .collect();
    let said = said.join(", ");
    let path = literal(file.path.as_str());
    let action = literal(&file.change);
    match &file.earlier_path {
        Some(earlier) => {
            let to = match said.is_empty() {
                true => path,
                false => format!("{path} ({said})"),
            };
            Change::new(marker, action, literal(earlier.as_str())).to(to)
        }
        None if said.is_empty() => Change::new(marker, action, path),
        None => Change::new(marker, action, path).text(said),
    }
}

/// The folders and files of an earlier call that made this change.
pub(super) fn attempt_lines(attempt: &RecordedAttempt) -> Vec<Change> {
    let mut lines = folder_lines(
        ["created folder", "removed folder"],
        attempt.folders_made.iter().map(|folder| literal(folder)),
        attempt.folders_removed.iter().map(|folder| literal(folder)),
    );
    lines.extend(attempt.files.iter().map(attempted_line));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use loomcli_testing::{ViewValues, view_context};
    use norn_console::change_lines;
    use norn_wire::{RootIdentity, VaultAddress, VaultName};
    use serde_json::{Value, json};

    fn plan() -> ResolvedPlan {
        ResolvedPlan::new(
            VaultAddress::name(VaultName::new("notes").unwrap()),
            RootIdentity::from_device_and_inode(1, 2),
            vec![],
            vec![],
            vec![],
        )
    }

    /// The change line of the operation `kind` with `fields`.
    fn line(kind: &str, fields: Value) -> String {
        let context = view_context(ViewValues::new());
        let op: Operation = serde_json::from_value(json!({"kind":kind,"fields":fields})).unwrap();
        let change = operation_line(&plan(), &op.kind, &context);
        context.plain(&change_lines(&[change], &context))
    }

    /// Every operation kind has the marker, action, target and detail that
    /// the table of the output standard gives it.
    #[test]
    fn every_operation_kind_is_one_change_line() {
        let arrow = view_context(ViewValues::new()).plain(&Glyph::ArrowRight.marked());
        for (kind, fields, expected) in [
            (
                "set_frontmatter",
                json!({"path":"a.md","field":"status","value":"done"}),
                r#"  ~ set field  a.md      status: "done""#,
            ),
            (
                "remove_frontmatter",
                json!({"path":"a.md","field":"status"}),
                r#"  - remove field  a.md      status"#,
            ),
            (
                "rename_frontmatter",
                json!({"path":"a.md","field":"old","to":"new"}),
                r#"  ~ rename field  a.md      old > new"#,
            ),
            (
                "push_frontmatter",
                json!({"path":"a.md","field":"tags","value":"x"}),
                r#"  + append value  a.md      tags: "x""#,
            ),
            (
                "pop_frontmatter",
                json!({"path":"a.md","field":"tags","value":"x"}),
                r#"  - remove value  a.md      tags: "x""#,
            ),
            (
                "create_document",
                json!({"path":"a.md","content":"# A\n"}),
                r##"  + create document  a.md      "# A\n""##,
            ),
            (
                "create_by_rule",
                json!({"rule":"task","fields":{"done":true},"variables":{"project":"p"},"body":"B"}),
                r#"  + create by rule  "task"      fields {"done":true} variables {"project":"p"} "B""#,
            ),
            (
                "create_by_rule",
                json!({"body":"B"}),
                r#"  + create in inbox  the inbox      "B""#,
            ),
            (
                "move_document",
                json!({"from":"a.md","to":"b.md"}),
                r#"  ~ move document  a.md   >  b.md"#,
            ),
            (
                "move_folder",
                json!({"from":"a","to":"b"}),
                r#"  ~ move folder  a   >  b"#,
            ),
            (
                "delete_document",
                json!({"path":"a.md"}),
                r#"  - delete document  a.md"#,
            ),
            (
                "delete_document",
                json!({"path":"a.md","allow_broken_links":true}),
                r#"  - delete document  a.md      leave backlinks as written"#,
            ),
            (
                "delete_document",
                json!({"path":"a.md","rewrite_to":"b"}),
                r#"  - delete document  a.md      redirect backlinks to "b""#,
            ),
            (
                "rewrite_link",
                json!({"path":"a.md","syntax":"wikilink","from":"b","to":"c"}),
                r#"  ~ rewrite wikilink  a.md      "b" > "c""#,
            ),
            (
                "rewrite_link",
                json!({"path":"a.md","syntax":"markdown","from":"b.md","to":"c.md"}),
                r#"  ~ rewrite Markdown link  a.md      "b.md" > "c.md""#,
            ),
            (
                "rewrite_anchor",
                json!({"path":"a.md","syntax":"wikilink","address":"b","from":"Old","to":"New"}),
                r#"  ~ rewrite wikilink anchor  a.md      "b" "Old" > "New""#,
            ),
            (
                "rewrite_tag",
                json!({"path":"a.md","from":"x","to":"y"}),
                r#"  ~ rewrite tag  a.md      "x" > "y""#,
            ),
            (
                "rewrite_wikilink",
                json!({"old":"b","new":"c"}),
                r#"  ~ retarget wikilinks  "b"   >  "c""#,
            ),
            (
                "str_replace",
                json!({"path":"a.md","old_str":"x\n","new_str":"y"}),
                r#"  ~ replace text  a.md      "x\n" > "y""#,
            ),
            (
                "replace_body",
                json!({"path":"a.md","content":"B\n"}),
                r#"  ~ replace body  a.md      "B\n""#,
            ),
            (
                "replace_section",
                json!({"path":"a.md","heading":"H","content":"B"}),
                r#"  ~ replace section  a.md      "H" "B""#,
            ),
            (
                "append_to_section",
                json!({"path":"a.md","heading":"H","content":"B"}),
                r#"  + append to section  a.md      "H" "B""#,
            ),
            (
                "insert_before_heading",
                json!({"path":"a.md","heading":"H","content":"B"}),
                r#"  + insert before heading  a.md      "H" "B""#,
            ),
            (
                "insert_after_heading",
                json!({"path":"a.md","heading":"H","content":"B"}),
                r#"  + insert after heading  a.md      "H" "B""#,
            ),
            (
                "delete_section",
                json!({"path":"a.md","heading":"H"}),
                r#"  - delete section  a.md      "H""#,
            ),
            (
                "write_control_file",
                json!({"file":"config","content":"x = 1\n"}),
                r#"  ~ write control file  .norn/config.toml      "x = 1\n""#,
            ),
        ] {
            let expected = expected.replace(" > ", &format!(" {arrow} "));
            assert_eq!(line(kind, fields), format!("{expected}\n"), "{kind}");
        }
    }

    /// What an author names an operation by, and what it runs after, end its
    /// detail. A repair says them in its citations.
    #[test]
    fn an_authored_operation_shows_its_id_and_what_it_requires() {
        let context = view_context(ViewValues::new());
        let arrow = context.plain(&Glyph::ArrowRight.marked());
        let shown = |plan: &ResolvedPlan, operation: Value| {
            let op: Operation = serde_json::from_value(operation).unwrap();
            let change = identified(operation_line(plan, &op.kind, &context), plan, &op);
            context.plain(&change_lines(&[change], &context))
        };
        let set = json!({"kind":"set_frontmatter","id":"op-2","requires":["op-1"],
            "fields":{"path":"a.md","field":"status","value":"done"}});
        assert_eq!(
            shown(&plan(), set.clone()),
            "  ~ set field  a.md      status: \"done\" (id \"op-2\"; requires \"op-1\")\n"
        );
        assert_eq!(
            shown(
                &plan(),
                json!({"kind":"move_document","id":"op-1","fields":{"from":"a.md","to":"b.md"}})
            ),
            format!("  ~ move document  a.md   {arrow}  b.md (id \"op-1\")\n")
        );
        assert_eq!(
            shown(
                &plan(),
                json!({"kind":"delete_document","requires":["op-1","op-2"],
                    "fields":{"path":"a.md"}})
            ),
            "  - delete document  a.md      (requires \"op-1\", \"op-2\")\n"
        );
        let mut repair = serde_json::to_value(plan()).unwrap();
        repair["provenance"] = json!({"finding_generation":1,"citations":[],"skipped":[]});
        let repair: ResolvedPlan = serde_json::from_value(repair).unwrap();
        assert_eq!(
            shown(&repair, set),
            "  ~ set field  a.md      status: \"done\"\n"
        );
    }

    /// Text a document holds stays on its line and draws nothing.
    #[test]
    fn hostile_text_cannot_leave_its_change_line() {
        let text = line(
            "set_frontmatter",
            json!({"path":"[bold]a.md","field":"x\ny","value":"\u{1b}[31m"}),
        );
        assert_eq!(
            text,
            "  ~ set field  [bold]a.md      x\\u000ay: \"\\u001b[31m\"\n"
        );
    }

    #[test]
    fn a_change_reads_in_one_value_without_columns() {
        let context = view_context(ViewValues::new());
        let arrow = context.plain(&Glyph::ArrowRight.marked());
        let said = |change: Change| context.plain(&in_words(&change, &context));
        let line = |action| Change::new(Marker::Changed, action, "a.md");
        assert_eq!(said(line("delete document")), "delete document a.md");
        assert_eq!(
            said(line("move document").to("b.md")),
            format!("move document a.md {arrow} b.md")
        );
        assert_eq!(said(line("set field").text("x: 1")), "set field a.md x: 1");
    }
}
