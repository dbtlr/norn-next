//! `target_type`: the `type` a rule allows a note reached by a frontmatter
//! wikilink — its grammar, its refusals, and how several rules combine.

use norn_config::schema::{
    CaseFold, FieldType, RuleProblem, RulesConflict, Shape, TargetTypes, VaultSchema,
    VaultSchemaError,
};
use norn_wire::{AuthoredValue, Severity, ValueMap};

fn schema(bytes: &str) -> VaultSchema {
    VaultSchema::parse(bytes.as_bytes()).expect("a schema that reads")
}

fn refused(bytes: &str) -> VaultSchemaError {
    VaultSchema::parse(bytes.as_bytes()).expect_err("a schema refused at read")
}

fn frontmatter(entries: &[(&str, AuthoredValue)]) -> ValueMap {
    ValueMap::new(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone())),
    )
    .expect("each key once")
}

fn text(value: &str) -> AuthoredValue {
    AuthoredValue::string(value)
}

/// What the document at `path` holding `entries` is constrained to.
fn constrained(
    schema: &VaultSchema,
    path: &str,
    entries: &[(&str, AuthoredValue)],
) -> Vec<TargetTypes> {
    schema
        .judge(path, &frontmatter(entries), CaseFold::Exact)
        .target_types()
        .to_vec()
}

fn on(field: &str, allowed: &[&str], rules: &[&str], severity: Severity) -> TargetTypes {
    TargetTypes {
        field: field.to_string(),
        allowed: allowed.iter().map(|name| name.to_string()).collect(),
        rules: rules.iter().map(|name| name.to_string()).collect(),
        severity,
    }
}

#[test]
fn a_target_type_is_one_name_or_a_list_of_them() {
    let schema = schema(
        "version: 1
fields:
  area: { type: link }
rules:
  task:
    match: { frontmatter: { type: task } }
    target_type: { project: project, parent: [phase, initiative], area: 5 }
",
    );
    let task = schema.rule("task").expect("the rule");
    let declared: Vec<(&str, &[String])> = task.target_type().collect();
    assert_eq!(
        declared,
        [
            ("area", ["5".to_string()].as_slice()),
            (
                "parent",
                ["phase".to_string(), "initiative".to_string()].as_slice()
            ),
            ("project", ["project".to_string()].as_slice()),
        ],
        "each name as written, in the order written, a scalar by its text"
    );
}

#[test]
fn a_target_type_that_names_no_type_is_refused() {
    for written in [
        "[]",
        "''",
        "[phase, '']",
        "",
        "[[phase]]",
        "{ a: b }",
        "[null]",
    ] {
        let bytes =
            format!("version: 1\nrules:\n  task: {{ target_type: {{ project: {written} }} }}\n");
        match refused(&bytes) {
            VaultSchemaError::Section { at, wanted, .. } => {
                assert_eq!(at, "rules.task.target_type.project", "{written:?}");
                assert_eq!(
                    wanted, "a type name or a non-empty list of type names",
                    "{written:?}"
                );
            }
            other => panic!("a section refusal of {written:?}: {other}"),
        }
    }
    for written in ["project", "[project]"] {
        let bytes = format!("version: 1\nrules:\n  task: {{ target_type: {written} }}\n");
        assert!(
            matches!(refused(&bytes), VaultSchemaError::Section { ref at, .. } if at == "rules.task.target_type"),
            "{written:?} is no map of field to type"
        );
    }
}

#[test]
fn a_field_declared_as_a_type_that_holds_no_link_is_refused() {
    let declaring = |kind: &str| {
        format!(
            "version: 1\nfields:\n  project: {{ type: {kind} }}\nrules:\n  task: {{ target_type: {{ project: project }} }}\n"
        )
    };
    for (kind, declared) in [
        ("number", FieldType::Number),
        ("boolean", FieldType::Boolean),
        ("date", FieldType::Date),
        ("tags", FieldType::Tags),
    ] {
        match refused(&declaring(kind)) {
            VaultSchemaError::Rule { at, problem } => {
                assert_eq!(at, "rules.task.target_type.project", "{kind}");
                assert_eq!(problem, RuleProblem::TargetTypeField { declared }, "{kind}");
            }
            other => panic!("a rule refusal of a {kind} field: {other}"),
        }
    }
    for kind in ["text", "link"] {
        schema(&declaring(kind));
    }

    // A declaration a repair would propose for the field answers the same.
    let undeclared = schema("version: 1\nrules:\n  task: { target_type: { project: project } }\n");
    for (kind, admitted) in [
        (FieldType::Text, true),
        (FieldType::Link, true),
        (FieldType::Number, false),
        (FieldType::Boolean, false),
        (FieldType::Date, false),
        (FieldType::Tags, false),
    ] {
        assert_eq!(
            undeclared.admits_declaration("project", kind, Some(Shape::Single)),
            admitted,
            "{kind}"
        );
    }
}

#[test]
fn rules_that_always_select_together_and_share_no_type_are_refused() {
    let disjoint = |left: &str, right: &str| {
        format!(
            "version: 1\nrules:\n  a: {{ {left}, target_type: {{ project: project }} }}\n  b: {{ {right}, target_type: {{ project: [area, goal] }} }}\n"
        )
    };
    let task = "match: { frontmatter: { type: task } }";
    for (left, right) in [(task, task), (task, "description: every note")] {
        match refused(&disjoint(left, right)) {
            VaultSchemaError::RulesConflict { conflict } => {
                assert_eq!(
                    conflict,
                    RulesConflict::EmptyTargetType {
                        field: "project".to_string(),
                        rules: vec!["a".to_string(), "b".to_string()],
                    }
                );
                assert_eq!(
                    conflict.to_string(),
                    "the `target_type` names of `project` share no type under the rules `a`, `b`"
                );
            }
            other => panic!("a rules conflict: {other}"),
        }
    }
    // Where only a particular note brings them together, the schema reads and
    // that note is allowed no type at all.
    let schema = schema(&disjoint(task, "match: { path: 'notes/**' }"));
    let entries = [("type", text("task")), ("project", text("[[x]]"))];
    assert_eq!(
        constrained(&schema, "notes/a.md", &entries),
        [on("project", &[], &["a", "b"], Severity::Warning)]
    );
    assert_eq!(
        schema
            .judge("notes/a.md", &frontmatter(&entries), CaseFold::Exact)
            .findings(),
        [],
        "disjoint target types are no conflict finding"
    );
}

#[test]
fn several_rules_intersect_and_are_all_cited_at_the_highest_severity() {
    let schema = schema(
        "version: 1
rules:
  wide: { target_type: { project: [project, area, goal] } }
  task: { severity: error, match: { frontmatter: { type: task } }, target_type: { project: [goal, project], parent: phase } }
  limit: { severity: error, max_length: { project: 80 } }
",
    );
    assert_eq!(
        constrained(
            &schema,
            "a.md",
            &[
                ("type", text("task")),
                ("project", text("[[x]]")),
                ("parent", text("[[y]]")),
            ],
        ),
        [
            on("parent", &["phase"], &["task"], Severity::Error),
            on(
                "project",
                &["goal", "project"],
                &["task", "wide"],
                Severity::Error
            ),
        ],
        "a rule stating no target type for the field is not cited"
    );
    assert_eq!(
        constrained(&schema, "a.md", &[("project", text("[[x]]"))]),
        [on(
            "project",
            &["area", "goal", "project"],
            &["wide"],
            Severity::Warning
        )]
    );
}

#[test]
fn a_field_the_document_does_not_hold_is_not_constrained_and_a_mismatched_one_is() {
    let schema = schema(
        "version: 1
fields:
  project: { type: link, shape: single }
rules:
  task: { target_type: { project: project } }
",
    );
    assert_eq!(constrained(&schema, "a.md", &[]), []);
    assert_eq!(
        constrained(&schema, "a.md", &[("project", AuthoredValue::Null)]),
        []
    );
    // A link inside longer text, and a list in a single-shaped field, breach
    // the declaration and still hold links this rule reads.
    for value in [
        text("see [[x]]"),
        AuthoredValue::list([text("[[x]]"), text("[[y]]")]),
    ] {
        assert_eq!(
            constrained(&schema, "a.md", &[("project", value)]),
            [on("project", &["project"], &["task"], Severity::Warning)]
        );
    }
}
