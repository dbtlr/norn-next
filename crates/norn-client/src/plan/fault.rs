//! What is wrong with a plan's shape, said to a person: one or two sentences
//! naming the operations or files, and what to do about it.
//!
//! The host's message already says the plan was refused; these sentences
//! follow it as the next step. An operation is named by its position in the
//! plan's `operations` list, counting from 0, as the wire names it, so the
//! words point at the same entry a person finds in the plan file.
use norn_console::literal;
use norn_wire::{DocumentPath, PlanFault};

/// The next step for a plan refused for `fault`. A kind this client does not
/// know is shown as data.
pub(super) fn fault_text(fault: &PlanFault) -> String {
    match fault {
        PlanFault::NotMigration {} => "The vault's control files or the plan changed after \
             the preview, so this is not the migration the vault needs now. Run vault migrate \
             again to preview the current migration."
            .to_owned(),
        PlanFault::NotInit {} => "The vault changed after the preview, so this plan is not \
             the starter init would write now. Run init again to preview the current starter."
            .to_owned(),
        PlanFault::DuplicateId { id, positions, .. } => {
            let ops = Operations::at(positions);
            format!(
                "{} the id \"{}\". Give each operation its own id.",
                ops.with("carries", "all carry"),
                literal(id.as_str())
            )
        }
        PlanFault::UnknownRequirement {
            position, requires, ..
        } => format!(
            "{} requires \"{}\", but no operation in the plan carries that id. Correct the \
             requirement or add the operation it names.",
            Operations::at(&[*position]).subject,
            literal(requires.as_str())
        ),
        PlanFault::RequiresCycle { positions, .. } => format!(
            "{} each other in a cycle, so none of them can run first. Remove one of the \
             requirements.",
            Operations::at(positions).with("requires", "require")
        ),
        PlanFault::ContentCycle { positions, .. } => format!(
            "{} on each other's documents in a cycle, as when two documents exchange places, \
             so no order can run them all. Split the plan into plans that each finish.",
            Operations::at(positions).with("depends", "depend")
        ),
        PlanFault::TransitionsDisagree { paths, .. } => format!(
            "The changes the plan records{} are not what its operations do, so none of it can \
             be trusted. Preview the operations again and apply the plan that preview returns.",
            files(paths)
        ),
        PlanFault::UnexpandedTarget { positions, .. } => format!(
            "{} a where target or a folder move, which a preview always expands into one \
             operation per document. Preview the operations again and apply the plan that \
             preview returns.",
            Operations::at(positions).with("still carries", "still carry")
        ),
        PlanFault::UnexpandedRule { positions, .. } => format!(
            "{} a document by rule, which a preview always expands into a document with its \
             path and content. Preview the operations again and apply the plan that preview \
             returns.",
            Operations::at(positions).with("still creates", "still create")
        ),
        PlanFault::MisplacedCascade { positions, .. } => format!(
            "{} a link cascade. Only a preview writes cascades, and only on moves, deletes \
             that rewrite links, and wikilink rewrites. Remove the cascade and preview the \
             operations again.",
            Operations::at(positions).with("carries", "carry")
        ),
        PlanFault::ExpandedTargetOrdered { positions, .. } => format!(
            "{} documents with a where target or a folder move and also an id or a \
             requirement, which such an operation cannot carry. Split the plan, or name its \
             documents by path.",
            Operations::at(positions).with("selects", "select")
        ),
        PlanFault::ControlFileBesideDocuments { positions, .. } => format!(
            "{} a control file in a plan that also changes documents. Split the plan: one \
             plan for the control files, another for the documents.",
            Operations::at(positions).with("writes", "write")
        ),
        PlanFault::UncreatedStem {
            position,
            operation,
            ..
        } => {
            let carrying = Operations::at(&[*position]).subject;
            match operation {
                Some(id) => format!(
                    "{carrying} expects the notes matching the stem \"{}\" creates, but no \
                     create operation in the plan carries that id. Name a create operation.",
                    literal(id.as_str())
                ),
                None => format!(
                    "{carrying} expects the notes matching the stem it creates, but it creates \
                     no note. Name a create operation by its id."
                ),
            }
        }
        other => format!(
            "Check the plan: {}.",
            literal(&serde_json::to_string(other).expect("wire data serializes"))
        ),
    }
}

/// The operations at some positions, as the subject of a sentence.
struct Operations {
    subject: String,
    one: bool,
}

impl Operations {
    fn at(positions: &[usize]) -> Self {
        match positions {
            [one] => Operations {
                subject: format!("The operation at position {one} (counting from 0)"),
                one: true,
            },
            many => Operations {
                subject: format!(
                    "The operations at positions {} (counting from 0)",
                    series(many.iter().map(usize::to_string).collect())
                ),
                one: false,
            },
        }
    }

    /// The subject and the verb that agrees with it.
    fn with(&self, one: &str, many: &str) -> String {
        format!("{} {}", self.subject, if self.one { one } else { many })
    }
}

/// ` for a.md and b.md`, or nothing for no file.
fn files(paths: &[DocumentPath]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let names = paths
        .iter()
        .map(|path| literal(path.as_str()))
        .collect::<Vec<_>>();
    format!(" for {}", series(names))
}

/// `a`, `a and b`, `a, b and c`.
fn series(mut items: Vec<String>) -> String {
    match items.len() {
        0 => String::new(),
        1 => items.remove(0),
        _ => {
            let last = items.pop().unwrap_or_default();
            format!("{} and {last}", items.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text(fault: serde_json::Value) -> String {
        fault_text(&serde_json::from_value(fault).unwrap())
    }

    /// Every kind is a sentence that names what it is about and holds no raw
    /// wire value.
    #[test]
    fn every_plan_fault_kind_is_a_sentence_naming_its_subject() {
        let cases = [
            (json!({"kind": "not_migration"}), "vault migrate again"),
            (json!({"kind": "not_init"}), "Run init again"),
            (
                json!({"kind": "duplicate_id", "id": "move-a", "positions": [0, 3]}),
                "positions 0 and 3 (counting from 0) all carry the id \"move-a\"",
            ),
            (
                json!({"kind": "unknown_requirement", "position": 2, "requires": "first"}),
                "position 2 (counting from 0) requires \"first\"",
            ),
            (
                json!({"kind": "requires_cycle", "positions": [0, 1, 2]}),
                "positions 0, 1 and 2 (counting from 0) require each other",
            ),
            (
                json!({"kind": "content_cycle", "positions": [4, 5]}),
                "positions 4 and 5 (counting from 0) depend",
            ),
            (
                json!({"kind": "transitions_disagree", "paths": ["a.md", "b/c.md"]}),
                "records for a.md and b/c.md are not",
            ),
            (
                json!({"kind": "unexpanded_target", "positions": [1]}),
                "position 1 (counting from 0) still carries a where target",
            ),
            (
                json!({"kind": "unexpanded_rule", "positions": [0]}),
                "position 0 (counting from 0) still creates a document by rule",
            ),
            (
                json!({"kind": "misplaced_cascade", "positions": [0, 2]}),
                "positions 0 and 2 (counting from 0) carry a link cascade",
            ),
            (
                json!({"kind": "expanded_target_ordered", "positions": [3]}),
                "position 3 (counting from 0) selects documents",
            ),
            (
                json!({"kind": "control_file_beside_documents", "positions": [0]}),
                "position 0 (counting from 0) writes a control file",
            ),
        ];
        assert_eq!(cases.len(), 12, "one case per kind");
        for (fault, subject) in cases {
            let text = text(fault.clone());
            assert!(text.contains(subject), "{fault}: {text}");
            assert!(
                !text.contains('{') && !text.contains('_'),
                "{fault}: {text}"
            );
            assert!(text.ends_with('.'), "{fault}: {text}");
        }
    }

    /// Init's stale preview says why and what to run.
    #[test]
    fn a_stale_init_plan_says_the_vault_changed_and_to_preview_init_again() {
        let text = text(json!({"kind": "not_init"}));
        assert!(
            text.contains("The vault changed after the preview"),
            "{text}"
        );
        assert!(text.contains("Run init again to preview"), "{text}");
    }

    /// A file disagreement with no file named still reads as a sentence.
    #[test]
    fn a_disagreement_naming_no_file_reads_without_a_list() {
        let text = text(json!({"kind": "transitions_disagree", "paths": []}));
        assert!(
            text.starts_with("The changes the plan records are not"),
            "{text}"
        );
    }

    /// A requirement and a path are data: markup and control characters in
    /// them are quoted.
    #[test]
    fn identifiers_and_paths_are_quoted_as_data() {
        let text = text(json!({
            "kind": "unknown_requirement", "position": 0, "requires": "a\u{1b}[2J",
        }));
        assert!(!text.contains('\u{1b}'), "{text:?}");
    }
}
