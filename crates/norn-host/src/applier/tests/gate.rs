//! The write gate over the schema rules: a plan refuses exactly the
//! violations it introduces, each told apart by its kind, field, offending
//! value and combined constraint.

use norn_wire::{
    AuthoredValue, ErrorDetail, FindingKind, Operation, OperationKind, RefusedCheck, RuleSet,
    SchemaViolation, WriteTarget,
};

use super::{Fixture, applied, creating, editing, path, refused_for};
use crate::applier::ApplyOutcome;

/// A set of `field` in `at` to `value`.
fn setting(at: &str, field: &str, value: AuthoredValue) -> Operation {
    Operation::new(OperationKind::set_frontmatter(
        WriteTarget::path(path(at)),
        field,
        value,
    ))
}

fn text(value: &str) -> AuthoredValue {
    AuthoredValue::string(value)
}

fn list(items: &[&str]) -> AuthoredValue {
    AuthoredValue::List(items.iter().map(|item| text(item)).collect())
}

/// Each schema violation among `checks`, as its path, kind, field and the
/// text of the value it names.
fn violations(
    checks: &[RefusedCheck],
) -> Vec<(String, FindingKind, Option<String>, Option<String>)> {
    checks
        .iter()
        .map(|check| match check {
            RefusedCheck::SchemaViolation { violation, .. } => summary(violation),
            other => panic!("a schema check: {other:?}"),
        })
        .collect()
}

fn summary(violation: &SchemaViolation) -> (String, FindingKind, Option<String>, Option<String>) {
    (
        violation.path.as_str().to_string(),
        violation.kind,
        violation.target.clone(),
        violation.value.as_ref().map(|head| head.text().to_string()),
    )
}

fn violation(
    at: &str,
    kind: FindingKind,
    field: &str,
    value: Option<&str>,
) -> (String, FindingKind, Option<String>, Option<String>) {
    (
        at.to_string(),
        kind,
        Some(field.to_string()),
        value.map(str::to_string),
    )
}

/// The rule names each violation in `violations` cites, resolved against
/// `rule_sets`, the sets the response carries beside them.
fn cited(violations: &[&SchemaViolation], rule_sets: &[RuleSet]) -> Vec<Vec<String>> {
    violations
        .iter()
        .map(|violation| {
            violation.rule_set.map_or_else(Vec::new, |id| {
                rule_sets
                    .iter()
                    .find(|set| set.id == id)
                    .unwrap_or_else(|| panic!("the set {id} among {rule_sets:?}"))
                    .rules
                    .clone()
            })
        })
        .collect()
}

const TASKS: &str = "version: 1
fields:
  rating: { type: number }
rules:
  every: { required: { title: } }
  tasks: { match: { frontmatter: { type: task } }, one_of: { status: { values: [todo, done] } } }
";

/// **Schema findings gate creates and sets, while link health does not**:
/// missing required fields, closed-set mismatches, and type mismatches refuse
/// citing their rules and values, whereas breaking a link applies and leaves
/// a finding.
#[test]
fn schema_findings_gate_writes_while_link_health_does_not() {
    let mut fixture = Fixture::with_schema(TASKS, &[]);
    let outcome = fixture.apply(fixture.plan(vec![creating("a.md", "---\ntype: note\n---\n")]));
    let envelope = outcome
        .into_wire()
        .expect("a refusal is answered")
        .expect_err("a refusal");
    let ErrorDetail::PlanRefused {
        checks, rule_sets, ..
    } = envelope.detail()
    else {
        panic!("a refusal: {envelope:?}");
    };
    assert_eq!(
        violations(checks),
        [violation(
            "a.md",
            FindingKind::RequiredMissing,
            "title",
            None
        )]
    );
    let RefusedCheck::SchemaViolation {
        violation: first, ..
    } = &checks[0]
    else {
        unreachable!("a schema check");
    };
    assert_eq!(cited(&[first], rule_sets), [vec!["every".to_string()]]);
    assert_eq!(fixture.read("a.md"), None);

    let mut fixture = Fixture::with_schema(
        TASKS,
        &[(
            "a.md",
            "---\ntitle: A\ntype: task\nstatus: todo\n---\nSee here.\n",
        )],
    );
    let checks = refused_for(fixture.apply(fixture.plan(vec![
        setting("a.md", "status", text("someday")),
        setting("a.md", "rating", text("high")),
    ])));
    assert_eq!(
        violations(&checks),
        [
            violation("a.md", FindingKind::TypeMismatch, "rating", Some("high")),
            violation("a.md", FindingKind::NotOneOf, "status", Some("someday")),
        ]
    );
    let landed = applied(fixture.apply(fixture.plan(vec![editing(
        "a.md",
        "See here.",
        "See [[nowhere]].",
    )])));
    assert!(landed.forced.is_empty());
    assert!(
        Fixture::derived(&mut fixture.store)
            .iter()
            .any(|line| line.contains("link/broken")),
        "the broken link stands as a finding"
    );
}

/// **Only newly introduced element and combined-constraint violations refuse**:
/// a standing element violation keeping its identity applies while a new
/// offending element refuses; a combined constraint is compared by value, not
/// by the rules stating it.
#[test]
fn a_written_field_refuses_only_introduced_element_and_constraint_violations() {
    let mut fixture = Fixture::with_schema(
        "version: 1
fields:
  status: { type: text, shape: list }
rules:
  states: { one_of: { status: { values: [todo, done], synonyms: { complete: done } } } }
",
        &[("a.md", "---\nstatus: [complete, bogus]\n---\n")],
    );
    applied(fixture.apply(fixture.plan(vec![setting("a.md", "status", list(&["done", "bogus"]))])));
    assert_eq!(
        fixture.read("a.md").as_deref(),
        Some("---\nstatus: [done, bogus]\n---\n")
    );
    let checks = refused_for(fixture.apply(fixture.plan(vec![setting(
        "a.md",
        "status",
        list(&["done", "bogus", "wrong"]),
    )])));
    assert_eq!(
        violations(&checks),
        [violation(
            "a.md",
            FindingKind::NotOneOf,
            "status",
            Some("wrong")
        )]
    );
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::with_schema(
        "version: 1
rules:
  every: { required: { status: } }
  chores: { match: { frontmatter: { type: chore } }, required: { status: } }
  open: { match: { frontmatter: { area: open } }, one_of: { state: { values: [todo] } } }
  shut: { match: { frontmatter: { area: shut } }, one_of: { state: { values: [done] } } }
",
        &[
            ("a.md", "---\ntitle: A\n---\n"),
            ("b.md", "---\nstatus: x\narea: open\nstate: unknown\n---\n"),
        ],
    );
    applied(fixture.apply(fixture.plan(vec![setting("a.md", "type", text("chore"))])));
    let checks =
        refused_for(fixture.apply(fixture.plan(vec![setting("b.md", "area", text("shut"))])));
    assert_eq!(
        violations(&checks),
        [violation(
            "b.md",
            FindingKind::NotOneOf,
            "state",
            Some("unknown")
        )]
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// **Whole-value violations refuse swaps and allow unrelated writes**:
/// forbidden, misshaped, and conflicted fields are told apart by their whole
/// value, so changing them (including to null) refuses while editing another
/// field applies.
#[test]
fn whole_value_violations_refuse_swaps_and_allow_unrelated_writes() {
    let mut fixture = Fixture::with_schema(WHOLE_VALUES, &[("a.md", STANDING_WHOLE_VALUES)]);
    assert_eq!(
        violations(&refused_for(fixture.apply(fixture.plan(vec![setting(
            "a.md",
            "scratch",
            text("b")
        )])))),
        [violation(
            "a.md",
            FindingKind::Forbidden,
            "scratch",
            Some("b")
        )]
    );
    assert_eq!(
        violations(&refused_for(fixture.apply(fixture.plan(vec![setting(
            "a.md",
            "scratch",
            AuthoredValue::Null,
        )])))),
        [violation("a.md", FindingKind::Forbidden, "scratch", None)]
    );
    assert_eq!(
        violations(&refused_for(fixture.apply(fixture.plan(vec![setting(
            "a.md",
            "rank",
            list(&["3", "4"]),
        )])))),
        [violation(
            "a.md",
            FindingKind::ShapeMismatch,
            "rank",
            Some("[\"3\",\"4\"]")
        )]
    );
    assert_eq!(
        violations(&refused_for(fixture.apply(fixture.plan(vec![setting(
            "a.md",
            "owner",
            text("bo"),
        )])))),
        [violation(
            "a.md",
            FindingKind::FieldRulesConflict,
            "owner",
            Some("bo")
        )]
    );
    let landed = applied(fixture.apply(fixture.plan(vec![setting("a.md", "title", text("B"))])));
    assert!(landed.forced.is_empty());
    fixture.assert_store_is_a_build_from_zero();
}

/// **A forced plan lists violations, value heads, and distinct rule sets**
/// identically in its preview forecast and applied report.
#[test]
fn a_forced_plan_lists_violations_value_heads_and_distinct_rule_sets() {
    let mut fixture = Fixture::with_schema(TASKS, &[("a.md", "---\ntitle: A\ntype: task\n---\n")]);
    let mut plan = fixture.plan(vec![setting("a.md", "status", text("someday"))]);
    plan.force = true;
    let (_, forecast) = fixture
        .preview(plan.clone())
        .expect("the forced plan previews");
    assert_eq!(
        forecast.forced.iter().map(summary).collect::<Vec<_>>(),
        [violation(
            "a.md",
            FindingKind::NotOneOf,
            "status",
            Some("someday")
        )]
    );
    assert_eq!(
        cited(
            &forecast.forced.iter().collect::<Vec<_>>(),
            &forecast.rule_sets
        ),
        [vec!["tasks".to_string()]]
    );
    let report = ApplyOutcome::Applied(applied(fixture.apply(plan)))
        .into_wire()
        .expect("an applied plan is answered")
        .expect("an applied plan is a report");
    let norn_wire::ApplyReport::Applied {
        forced, rule_sets, ..
    } = report
    else {
        panic!("an applied report: {report:?}");
    };
    assert_eq!(forced, forecast.forced);
    assert_eq!(rule_sets, forecast.rule_sets);
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::with_schema(WHOLE_VALUES, &[("a.md", STANDING_WHOLE_VALUES)]);
    let mut plan = fixture.plan(vec![
        setting("a.md", "scratch", text("b")),
        setting("a.md", "rank", list(&["3", "4"])),
        setting("a.md", "owner", text("bo")),
        creating("b.md", "---\nscratch: c\n---\n"),
    ]);
    plan.force = true;
    let expected = [
        violation("a.md", FindingKind::FieldRulesConflict, "owner", Some("bo")),
        violation(
            "a.md",
            FindingKind::ShapeMismatch,
            "rank",
            Some("[\"3\",\"4\"]"),
        ),
        violation("a.md", FindingKind::Forbidden, "scratch", Some("b")),
        violation("b.md", FindingKind::Forbidden, "scratch", Some("c")),
    ];
    let (_, forecast) = fixture
        .preview(plan.clone())
        .expect("the forced plan previews");
    assert_eq!(
        forecast.forced.iter().map(summary).collect::<Vec<_>>(),
        expected
    );
    let landed = applied(fixture.apply(plan));
    assert_eq!(
        landed.forced.iter().map(summary).collect::<Vec<_>>(),
        expected
    );
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::with_schema(
        "version: 1
rules:
  owners: { required: { owner: } }
  titles: { required: { title: } }
",
        &[],
    );
    let mut plan = fixture.plan(vec![creating("a.md", "Body.\n")]);
    plan.force = true;
    let (_, forecast) = fixture
        .preview(plan.clone())
        .expect("the forced plan previews");
    let ids: Vec<Option<u64>> = forecast
        .forced
        .iter()
        .map(|violation| violation.rule_set)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        cited(
            &forecast.forced.iter().collect::<Vec<_>>(),
            &forecast.rule_sets
        ),
        [vec!["owners".to_string()], vec!["titles".to_string()]]
    );
    assert_eq!(applied(fixture.apply(plan)).forced, forecast.forced);
}

/// **Refused and interrupted forced plans carry valid rule-set citations**
/// for every violation they list.
#[test]
fn refused_and_interrupted_forced_plans_cite_their_rule_sets() {
    let mut fixture = Fixture::with_schema(TASKS, &[("a.md", "---\ntitle: A\ntype: task\n---\n")]);
    let mut plan = fixture.plan(vec![setting("a.md", "status", text("someday"))]);
    plan.force = true;
    fixture.foreign("a.md", "---\ntitle: A\ntype: task\nnote: foreign\n---\n");
    let envelope = fixture
        .apply(plan)
        .into_wire()
        .expect("a refusal is answered")
        .expect_err("a refusal");
    let ErrorDetail::PlanRefused {
        checks,
        rule_sets,
        forecast,
        ..
    } = envelope.detail()
    else {
        panic!("a refusal: {envelope:?}");
    };
    let forecast = forecast.as_ref().expect("a full answer");
    let forced: Vec<&SchemaViolation> = forecast.forced.iter().collect();
    assert_eq!(
        cited(&forced, &forecast.rule_sets),
        [vec!["tasks".to_string()]]
    );
    let held = |id: u64, table: &[RuleSet]| table.iter().any(|set| set.id == id);
    for check in checks {
        if let RefusedCheck::SchemaViolation { violation, .. } = check {
            assert!(
                violation.rule_set.is_none_or(|id| held(id, rule_sets)),
                "{violation:?} cites a set absent from {rule_sets:?}"
            );
        }
    }
    for violation in &forecast.forced {
        assert!(
            violation
                .rule_set
                .is_none_or(|id| held(id, &forecast.rule_sets)),
            "{violation:?} cites a set absent from {:?}",
            forecast.rule_sets
        );
    }

    let mut fixture = Fixture::with_schema(TASKS, &[("e.md", "---\ntitle: E\n---\ndraft\n")]);
    let mut plan = fixture.plan(vec![
        creating("n.md", "---\ntype: note\n---\n"),
        editing("e.md", "draft", "final"),
    ]);
    plan.force = true;
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::write(anchor.join("e.md"), "---\ntitle: E\n---\nforeign\n")
            .expect("another writer changes the edit's target");
        true
    };
    let applier = crate::applier::Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let envelope = applier
        .apply(plan, &std::cell::RefCell::new(&mut fixture.store))
        .into_wire()
        .expect("an interruption is answered")
        .expect_err("the apply stops after its create");
    let ErrorDetail::PlanInterrupted {
        landed,
        forced,
        rule_sets,
        ..
    } = envelope.detail()
    else {
        panic!("an interruption: {envelope:?}");
    };
    assert_eq!(*landed, vec![path("n.md")]);
    assert_eq!(
        forced.iter().map(summary).collect::<Vec<_>>(),
        [violation(
            "n.md",
            FindingKind::RequiredMissing,
            "title",
            None
        )]
    );
    assert_eq!(
        cited(&forced.iter().collect::<Vec<_>>(), rule_sets),
        [vec!["every".to_string()]]
    );
}

/// A schema with a field declared single, a rule forbidding `scratch`, and
/// two rules requiring and forbidding `owner` at once on a document of area
/// `y` and kind `x`.
const WHOLE_VALUES: &str = "version: 1
fields:
  rank: { type: number, shape: single }
rules:
  bans: { forbidden: { scratch: } }
  needs: { match: { frontmatter: { area: y } }, required: { owner: } }
  never: { match: { frontmatter: { kind: x } }, forbidden: { owner: } }
";

/// A document standing in every whole-value violation [`WHOLE_VALUES`]
/// states: a forbidden `scratch: a`, a misshaped `rank: [1, 2]` and a
/// conflicted `owner: ana`.
const STANDING_WHOLE_VALUES: &str =
    "---\ntitle: A\nscratch: a\nrank: [1, 2]\narea: y\nkind: x\nowner: ana\n---\n";

/// A schema closing a number and a list of tags, each to a set a standing
/// document's value lies outside. A closed set never holds a wikilink, so no
/// link is closed here.
const RESPELLED: &str = "version: 1
fields:
  rank: { type: number, shape: single }
  topics: { type: tags, shape: list }
rules:
  closed:
    one_of:
      rank: { values: [1] }
      topics: { values: [project] }
";

/// **A standing violation respelled under its equality key introduces
/// nothing, and one under another key does**: numbers, closed-set tags, and
/// undeclared tags keep their identity under equivalent spellings/cases.
#[test]
fn a_standing_violation_respelled_under_its_equality_key_introduces_nothing() {
    let mut fixture =
        Fixture::with_schema(super::TAG_SCHEMA, &[("a.md", "---\ntags: [stray]\n---\n")]);
    let landed =
        applied(fixture.apply(fixture.plan(vec![setting("a.md", "tags", list(&["STRAY"]))])));
    assert!(landed.forced.is_empty());
    assert_eq!(
        fixture.read("a.md").as_deref(),
        Some("---\ntags: [STRAY]\n---\n")
    );

    let float = |number: f64| AuthoredValue::float(number).expect("a finite number");
    let cases: [(&str, &str, &str, AuthoredValue, Option<&str>); 4] = [
        (
            "a number under another spelling",
            "rank: 2",
            "rank",
            float(2.0),
            None,
        ),
        (
            "a number under another value",
            "rank: 2",
            "rank",
            float(3.0),
            Some("3.0"),
        ),
        (
            "a tag under another case",
            "topics: [Stray]",
            "topics",
            list(&["stray"]),
            None,
        ),
        (
            "a tag with another tag pushed",
            "topics: [Stray]",
            "topics",
            list(&["stray", "other"]),
            Some("other"),
        ),
    ];
    for (name, held, field, value, introduced) in cases {
        let content = format!("---\n{held}\n---\n");
        let mut fixture = Fixture::with_schema(RESPELLED, &[("a.md", content.as_str())]);
        let outcome = fixture.apply(fixture.plan(vec![setting("a.md", field, value)]));
        match introduced {
            None => assert!(applied(outcome).forced.is_empty(), "{name}"),
            Some(offending) => assert_eq!(
                violations(&refused_for(outcome)),
                [violation(
                    "a.md",
                    FindingKind::NotOneOf,
                    field,
                    Some(offending)
                )],
                "{name}"
            ),
        }
    }
}

/// **A standing link violation respelled under its link key introduces
/// nothing, and another link does**: a link value's identity is its target
/// and fragment, the alias dropped, so a length violation keeps its identity
/// when only an alias changes or a duplicate alias is added, while another
/// fragment or another target is a violation the write introduces.
#[test]
fn a_standing_link_violation_respelled_under_its_link_key_introduces_nothing() {
    let schema = "version: 1\nfields:\n  project: {type: link, shape: single}\n  related: {type: link, shape: list}\nrules:\n  limited:\n    max_length: {project: 2, related: 2}\n";
    let cases = [
        (
            "an alias changed",
            "project: \"[[beta|One]]\"",
            "project",
            text("[[beta|Two]]"),
            None,
        ),
        (
            "a fragment added",
            "project: \"[[beta|One]]\"",
            "project",
            text("[[beta#Plan]]"),
            Some("[[beta#Plan]]"),
        ),
        (
            "the same target under another alias",
            "related: [\"[[beta|One]]\"]",
            "related",
            list(&["[[beta]]", "[[beta|Three]]"]),
            None,
        ),
        (
            "another target pushed",
            "related: [\"[[beta|One]]\"]",
            "related",
            list(&["[[beta|One]]", "[[gamma|G]]"]),
            Some("[[gamma|G]]"),
        ),
    ];
    for (name, held, field, value, introduced) in cases {
        let content = format!("---\n{held}\n---\n");
        let mut fixture = Fixture::with_schema(schema, &[("a.md", content.as_str())]);
        let outcome = fixture.apply(fixture.plan(vec![setting("a.md", field, value)]));
        match introduced {
            None => assert!(applied(outcome).forced.is_empty(), "{name}"),
            Some(offending) => assert_eq!(
                violations(&refused_for(outcome)),
                [violation(
                    "a.md",
                    FindingKind::TooLong,
                    field,
                    Some(offending)
                )],
                "{name}"
            ),
        }
    }
}
