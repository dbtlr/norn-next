//! Rule judgment: what one document's path and frontmatter breach under the
//! field declarations and the combined constraint of the rules selecting it.

use norn_config::schema::{Breach, CaseFold, FindingIdentity, RuleFinding, VaultSchema};
use norn_wire::{AuthoredValue, Severity, ValueMap};

fn schema(bytes: &str) -> VaultSchema {
    VaultSchema::parse(bytes.as_bytes()).expect("a schema that reads")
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

fn list(items: &[&str]) -> AuthoredValue {
    AuthoredValue::list(items.iter().map(|item| text(item)))
}

fn judged(schema: &VaultSchema, path: &str, entries: &[(&str, AuthoredValue)]) -> Vec<RuleFinding> {
    schema
        .judge(path, &frontmatter(entries), CaseFold::Exact)
        .into_findings()
}

type Summary = (Breach, Option<String>, Option<String>, Vec<String>);

fn summary(finding: &RuleFinding) -> Summary {
    (
        finding.breach(),
        finding.field().map(str::to_string),
        finding
            .value()
            .map(|value| value.scalar_text().unwrap_or_else(|| format!("{value:?}"))),
        finding.rules().to_vec(),
    )
}

fn summaries(findings: &[RuleFinding]) -> Vec<Summary> {
    findings.iter().map(summary).collect()
}

fn names(rules: &[&str]) -> Vec<String> {
    rules.iter().map(|rule| rule.to_string()).collect()
}

fn identity_of(
    schema: &VaultSchema,
    path: &str,
    entries: &[(&str, AuthoredValue)],
    breach: Breach,
) -> FindingIdentity {
    let findings = judged(schema, path, entries);
    let mut of_breach = findings.iter().filter(|finding| finding.breach() == breach);
    let finding = of_breach
        .next()
        .unwrap_or_else(|| panic!("a {breach:?} finding at {path}: {findings:?}"));
    assert!(
        of_breach.next().is_none(),
        "one {breach:?} finding: {findings:?}"
    );
    finding.identity().clone()
}

#[test]
fn list_and_undeclared_shape_element_judging_and_deduplication() {
    let shaped = schema(
        "version: 1
fields:
  status: { type: text, shape: list }
  n: { type: number, shape: list }
rules:
  task: { one_of: { status: { values: [todo, done] } }, max_length: { status: 5 } }
",
    );
    let findings = judged(
        &shaped,
        "a.md",
        &[
            (
                "status",
                list(&["todo", "bogus", "done", "bogus", "overlong"]),
            ),
            ("n", list(&["four", "1", "four"])),
        ],
    );
    assert_eq!(
        summaries(&findings),
        [
            (
                Breach::TypeMismatch,
                Some("n".to_string()),
                Some("four".to_string()),
                Vec::new()
            ),
            (
                Breach::NotOneOf,
                Some("status".to_string()),
                Some("bogus".to_string()),
                names(&["task"])
            ),
            (
                Breach::NotOneOf,
                Some("status".to_string()),
                Some("overlong".to_string()),
                names(&["task"])
            ),
            (
                Breach::TooLong,
                Some("status".to_string()),
                Some("overlong".to_string()),
                names(&["task"])
            ),
        ]
    );

    let unshaped =
        schema("version: 1\nrules:\n  task: { one_of: { status: { values: [todo, done] } } }\n");
    let listed = judged(&unshaped, "a.md", &[("status", list(&["todo", "x", "y"]))]);
    assert_eq!(
        listed
            .iter()
            .map(|f| f.value().and_then(AuthoredValue::scalar_text))
            .collect::<Vec<_>>(),
        [Some("x".to_string()), Some("y".to_string())]
    );
    assert_eq!(
        summaries(&judged(&unshaped, "a.md", &[("status", text("x"))])),
        [(
            Breach::NotOneOf,
            Some("status".to_string()),
            Some("x".to_string()),
            names(&["task"])
        )]
    );
    assert!(judged(&unshaped, "a.md", &[("status", text("todo"))]).is_empty());
}

#[test]
fn co_selecting_rules_and_per_breach_citation_and_severity() {
    let co = schema(
        "version: 1
rules:
  wide: { one_of: { status: { values: [todo, doing, done] } } }
  task: { severity: error, match: { frontmatter: { type: task } }, one_of: { status: { values: [todo, done, open] } } }
",
    );
    let findings = judged(
        &co,
        "a.md",
        &[("type", text("task")), ("status", text("doing"))],
    );
    assert_eq!(
        summaries(&findings),
        [(
            Breach::NotOneOf,
            Some("status".to_string()),
            Some("doing".to_string()),
            names(&["task", "wide"])
        )]
    );
    assert_eq!(findings[0].severity(), Severity::Error);
    let alone = judged(&co, "a.md", &[("status", text("open"))]);
    assert_eq!(
        (alone[0].rules(), alone[0].severity()),
        (names(&["wide"]).as_slice(), Severity::Warning)
    );

    let per_kind = schema(
        "version: 1
rules:
  needs: { severity: error, required: { owner: } }
  bans: { forbidden: { scratch: remove } }
  long: { max_length: { title: 10 } }
  short: { max_length: { title: 20 } }
  closed: { one_of: { status: { values: [todo] } } }
  placed: { allowed_paths: { paths: ['tasks/**'] } }
",
    );
    let cited: Vec<_> = judged(
        &per_kind,
        "notes/a.md",
        &[
            ("scratch", text("x")),
            ("title", text("a title past ten")),
            ("status", text("open")),
        ],
    )
    .iter()
    .map(|f| (f.breach(), f.rules().to_vec(), f.severity()))
    .collect();
    assert_eq!(
        cited,
        [
            (Breach::RequiredMissing, names(&["needs"]), Severity::Error),
            (Breach::Forbidden, names(&["bans"]), Severity::Warning),
            (Breach::NotOneOf, names(&["closed"]), Severity::Warning),
            (
                Breach::TooLong,
                names(&["long", "short"]),
                Severity::Warning
            ),
            (Breach::Misplaced, names(&["placed"]), Severity::Warning),
        ]
    );

    let unselected = schema(
        "version: 1\nrules:\n  task: { match: { frontmatter: { kind: task } }, required: { status: } }\n",
    );
    let judgment = unselected.judge("a.md", &frontmatter(&[]), CaseFold::Exact);
    assert!(judgment.findings().is_empty());
    assert_eq!(
        (
            judgment.work().rules_evaluated,
            judgment.work().rules_selected
        ),
        (1, 0)
    );
}

#[test]
fn type_and_shape_mismatches_cite_no_rule_and_gate_value_constraints() {
    let fields_only = schema(
        "version: 1
fields:
  rating: { type: number }
  kind: { type: text, shape: single }
  listy: { type: text, shape: list }
",
    );
    let findings = judged(
        &fields_only,
        "a.md",
        &[
            (
                "rating",
                AuthoredValue::list([text("high"), AuthoredValue::Integer(3)]),
            ),
            ("kind", list(&["a", "b"])),
        ],
    );
    assert_eq!(
        summaries(&findings),
        [
            (
                Breach::ShapeMismatch,
                Some("kind".to_string()),
                Some(format!("{:?}", list(&["a", "b"]))),
                Vec::new()
            ),
            (
                Breach::TypeMismatch,
                Some("rating".to_string()),
                Some("high".to_string()),
                Vec::new()
            ),
        ]
    );
    assert!(findings.iter().all(|f| f.severity() == Severity::Warning));
    assert!(judged(&fields_only, "a.md", &[("other", list(&["x"]))]).is_empty());

    // A map under any declared field (text or list-shaped) is a TypeMismatch naming the whole map.
    let map = AuthoredValue::map([("name".to_string(), text("me"))]).unwrap();
    let map_schema = schema(
        "version: 1
fields:
  owner: { type: text }
  listy: { type: text, shape: list }
rules:
  r: { one_of: { owner: { values: [me] } }, max_length: { owner: 2 } }
",
    );
    assert_eq!(
        judged(
            &map_schema,
            "a.md",
            &[("owner", map.clone()), ("listy", map.clone())]
        )
        .iter()
        .map(|f| (
            f.breach(),
            f.field().map(str::to_string),
            f.value().cloned()
        ))
        .collect::<Vec<_>>(),
        [
            (
                Breach::TypeMismatch,
                Some("listy".to_string()),
                Some(map.clone())
            ),
            (Breach::TypeMismatch, Some("owner".to_string()), Some(map)),
        ]
    );

    // Wrong type/shape suppresses one_of and max_length, while forbidden still applies.
    let gated = schema(
        "version: 1
fields:
  rating: { type: number }
  kind: { type: text, shape: single }
  tagsy: { type: text, shape: list }
rules:
  r: { forbidden: { kind: }, one_of: { rating: { values: [1, 2] }, kind: { values: [a] }, tagsy: { values: [a] } }, max_length: { rating: 1, kind: 1, tagsy: 1 } }
",
    );
    let gated_findings = judged(
        &gated,
        "a.md",
        &[
            (
                "rating",
                AuthoredValue::list([text("high"), AuthoredValue::Integer(3)]),
            ),
            ("kind", list(&["long", "b"])),
            ("tagsy", text("zz")),
        ],
    );
    assert_eq!(
        gated_findings
            .iter()
            .map(|f| (f.breach(), f.field().map(str::to_string)))
            .collect::<Vec<_>>(),
        [
            (Breach::ShapeMismatch, Some("kind".to_string())),
            (Breach::Forbidden, Some("kind".to_string())),
            (Breach::TypeMismatch, Some("rating".to_string())),
            (Breach::NotOneOf, Some("rating".to_string())),
            (Breach::ShapeMismatch, Some("tagsy".to_string())),
        ]
    );
    assert_eq!(
        gated_findings[3]
            .value()
            .and_then(AuthoredValue::scalar_text)
            .as_deref(),
        Some("3")
    );
}

#[test]
fn required_forbidden_null_and_tag_carrier_semantics() {
    let presence =
        schema("version: 1\nrules:\n  r: { required: { owner: }, forbidden: { scratch: } }\n");
    assert_eq!(
        summaries(&judged(
            &presence,
            "a.md",
            &[("owner", text("me")), ("scratch", AuthoredValue::Null)]
        )),
        [(
            Breach::Forbidden,
            Some("scratch".to_string()),
            None,
            names(&["r"])
        )]
    );
    for (owner, missing) in [
        (None, true),
        (Some(AuthoredValue::Null), true),
        (Some(text("")), false),
        (Some(AuthoredValue::list([])), false),
    ] {
        let entries: Vec<_> = owner.into_iter().map(|v| ("owner", v)).collect();
        assert_eq!(
            judged(&presence, "a.md", &entries)
                .iter()
                .any(|f| f.breach() == Breach::RequiredMissing),
            missing,
            "{entries:?}"
        );
    }

    // Null is no value to type, one_of, or max_length.
    let nulls = schema(
        "version: 1
fields:
  rating: { type: number }
rules:
  r: { one_of: { status: { values: [todo] }, rating: { values: [1] } }, max_length: { status: 4 } }
",
    );
    assert!(
        judged(
            &nulls,
            "a.md",
            &[
                (
                    "status",
                    AuthoredValue::list([text("todo"), AuthoredValue::Null])
                ),
                (
                    "rating",
                    AuthoredValue::list([AuthoredValue::Null, AuthoredValue::Integer(1)])
                ),
            ],
        )
        .is_empty()
    );
    assert!(judged(&nulls, "a.md", &[("rating", AuthoredValue::Null)]).is_empty());

    // Tag carrier compares under the tag fold, `#` optional.
    let tags = schema("version: 1\nrules:\n  r: { one_of: { tags: { values: [work] } } }\n");
    assert!(judged(&tags, "a.md", &[("tags", list(&["Work", "#WORK"]))]).is_empty());
    assert_eq!(
        judged(&tags, "a.md", &[("tags", list(&["Work", "play"]))])[0]
            .value()
            .and_then(AuthoredValue::scalar_text)
            .as_deref(),
        Some("play")
    );
}

#[test]
fn required_and_forbidden_field_rules_conflict_interactions() {
    let basic = schema(
        "version: 1
rules:
  needs: { match: { frontmatter: { kind: x } }, required: { owner: }, one_of: { owner: { values: [me] } } }
  bans: { severity: error, match: { path: 'notes/**' }, forbidden: { owner: } }
",
    );
    for (entries, value) in [
        (vec![("kind", text("x"))], None),
        (
            vec![("kind", text("x")), ("owner", text("someone"))],
            Some("someone".to_string()),
        ),
    ] {
        let findings = judged(&basic, "notes/a.md", &entries);
        assert_eq!(
            summaries(&findings),
            [(
                Breach::FieldRulesConflict,
                Some("owner".to_string()),
                value,
                names(&["bans", "needs"])
            )]
        );
        assert_eq!(findings[0].severity(), Severity::Error);
    }

    // max_length still judges a conflicted field.
    let with_len = schema(
        "version: 1
rules:
  needs: { match: { frontmatter: { kind: x } }, required: { f: }, max_length: { f: 2 } }
  bans: { match: { path: 'n/**' }, forbidden: { f: } }
",
    );
    assert_eq!(
        summaries(&judged(
            &with_len,
            "n/a.md",
            &[("kind", text("x")), ("f", text("abc"))]
        )),
        [
            (
                Breach::FieldRulesConflict,
                Some("f".to_string()),
                Some("abc".to_string()),
                names(&["bans", "needs"])
            ),
            (
                Breach::TooLong,
                Some("f".to_string()),
                Some("abc".to_string()),
                names(&["needs"])
            ),
        ]
    );

    // Non-conflicting one_of rule is not cited in required-vs-forbidden conflict.
    let unrelated = schema(
        "version: 1
rules:
  a: { match: { frontmatter: { k: x } }, required: { f: } }
  b: { match: { path: 'n/**' }, forbidden: { f: } }
  c: { severity: error, one_of: { f: { values: [z] } } }
",
    );
    let findings = judged(&unrelated, "n/a.md", &[("k", text("x")), ("f", text("q"))]);
    assert_eq!(
        summaries(&findings),
        [(
            Breach::FieldRulesConflict,
            Some("f".to_string()),
            Some("q".to_string()),
            names(&["a", "b"])
        )]
    );
    assert_eq!(findings[0].severity(), Severity::Warning);
}

#[test]
fn empty_closed_set_conflict_on_required_unrequired_and_mistyped_fields() {
    let required = schema(
        "version: 1
rules:
  a: { match: { frontmatter: { kind: x } }, required: { status: }, one_of: { status: { values: [todo] } } }
  b: { match: { path: 'notes/**' }, one_of: { status: { values: [open] } } }
",
    );
    for entries in [
        vec![("kind", text("x"))],
        vec![("kind", text("x")), ("status", text("todo"))],
    ] {
        assert_eq!(
            judged(&required, "notes/a.md", &entries)
                .iter()
                .map(|f| (f.breach(), f.rules().to_vec()))
                .collect::<Vec<_>>(),
            [(Breach::FieldRulesConflict, names(&["a", "b"]))]
        );
    }

    let unrequired = schema(
        "version: 1
rules:
  a: { match: { frontmatter: { kind: x } }, one_of: { status: { values: [todo] } } }
  b: { match: { path: 'notes/**' }, one_of: { status: { values: [open] } } }
",
    );
    assert!(judged(&unrequired, "notes/a.md", &[("kind", text("x"))]).is_empty());
    assert!(
        judged(
            &unrequired,
            "notes/a.md",
            &[("kind", text("x")), ("status", AuthoredValue::Null)]
        )
        .is_empty()
    );
    assert!(
        judged(
            &unrequired,
            "notes/a.md",
            &[("kind", text("x")), ("status", list(&[]))]
        )
        .is_empty()
    );
    assert_eq!(
        summaries(&judged(
            &unrequired,
            "notes/a.md",
            &[("kind", text("x")), ("status", list(&["todo", "open"]))]
        )),
        [(
            Breach::FieldRulesConflict,
            Some("status".to_string()),
            Some(format!("{:?}", list(&["todo", "open"]))),
            names(&["a", "b"])
        )]
    );

    // Forbidden still breaches beside an unrequired empty closed set.
    let with_forbid = schema(
        "version: 1
rules:
  a: { match: { frontmatter: { k: x } }, one_of: { f: { values: [a] } } }
  b: { match: { path: 'n/**' }, one_of: { f: { values: [b] } } }
  c: { severity: error, forbidden: { f: } }
",
    );
    assert_eq!(
        judged(
            &with_forbid,
            "n/a.md",
            &[("k", text("x")), ("f", text("a"))]
        )
        .iter()
        .map(|f| (f.breach(), f.rules().to_vec(), f.severity()))
        .collect::<Vec<_>>(),
        [
            (Breach::Forbidden, names(&["c"]), Severity::Error),
            (
                Breach::FieldRulesConflict,
                names(&["a", "b"]),
                Severity::Warning
            ),
        ]
    );

    // Mistyped/misshaped values alone do not mint an unrequired empty closed-set conflict.
    let typed = schema(
        "version: 1
fields:
  n: { type: number }
  s: { type: text, shape: single }
rules:
  a: { match: { frontmatter: { k: x } }, one_of: { n: { values: [1] }, s: { values: [a] } } }
  b: { match: { path: 'n/**' }, one_of: { n: { values: [2] }, s: { values: [b] } } }
",
    );
    let breaches = |entries: &[(&str, AuthoredValue)]| -> Vec<(Breach, Option<String>)> {
        judged(&typed, "n/a.md", entries)
            .iter()
            .map(|f| (f.breach(), f.field().map(str::to_string)))
            .collect()
    };
    let sel = ("k", text("x"));
    assert_eq!(
        breaches(&[sel.clone(), ("n", text("abc")), ("s", list(&["a"]))]),
        [
            (Breach::TypeMismatch, Some("n".to_string())),
            (Breach::ShapeMismatch, Some("s".to_string()))
        ]
    );
    assert_eq!(
        breaches(&[sel, ("n", list(&["abc", "3"]))]),
        [
            (Breach::TypeMismatch, Some("n".to_string())),
            (Breach::FieldRulesConflict, Some("n".to_string()))
        ]
    );
}

#[test]
fn disjoint_and_overlapping_allowed_paths_judgment() {
    let s = schema(
        "version: 1
rules:
  tasks: { match: { frontmatter: { kind: task } }, allowed_paths: { paths: ['tasks/**'] } }
  notes: { match: { frontmatter: { area: notes } }, allowed_paths: { paths: ['notes/**'] } }
  wide: { match: { frontmatter: { area: work } }, allowed_paths: { paths: ['**'] } }
",
    );
    let disjoint = [("kind", text("task")), ("area", text("notes"))];
    for at in ["tasks/a.md", "notes/a.md", "elsewhere/a.md"] {
        assert_eq!(
            judged(&s, at, &disjoint)
                .iter()
                .map(|f| (f.breach(), f.field(), f.rules().to_vec()))
                .collect::<Vec<_>>(),
            [(
                Breach::DocumentRulesConflict,
                None,
                names(&["notes", "tasks"])
            )],
            "at {at}"
        );
    }
    let overlapping = [("kind", text("task")), ("area", text("work"))];
    assert!(judged(&s, "tasks/a.md", &overlapping).is_empty());
    assert_eq!(
        summaries(&judged(&s, "notes/a.md", &overlapping)),
        [(Breach::Misplaced, None, None, names(&["tasks", "wide"]))]
    );
}

#[test]
fn each_finding_names_the_value_its_kind_states() {
    let s = schema(
        "version: 1
fields:
  rating: { type: number }
  kind: { type: text, shape: single }
rules:
  r: { required: { owner: }, forbidden: { scratch: }, one_of: { status: { values: [todo] } }, max_length: { title: 3 }, allowed_paths: { paths: ['tasks/**'] } }
",
    );
    let scratch = AuthoredValue::list([text("a"), AuthoredValue::Integer(2)]);
    let values: Vec<_> = judged(
        &s,
        "notes/a.md",
        &[
            ("scratch", scratch.clone()),
            ("status", list(&["todo", "open"])),
            ("title", text("long")),
            ("rating", list(&["4", "four"])),
            ("kind", list(&["a"])),
        ],
    )
    .iter()
    .map(|f| (f.breach(), f.value().cloned()))
    .collect();
    assert_eq!(
        values,
        [
            (Breach::ShapeMismatch, Some(list(&["a"]))),
            (Breach::RequiredMissing, None),
            (Breach::TypeMismatch, Some(text("four"))),
            (Breach::Forbidden, Some(scratch)),
            (Breach::NotOneOf, Some(text("open"))),
            (Breach::TooLong, Some(text("long"))),
            (Breach::Misplaced, None),
        ]
    );
}

#[test]
fn placement_verdict_memoization_and_concurrency() {
    let bytes = "version: 1
rules:
  tasks: { match: { frontmatter: { kind: task } }, allowed_paths: { paths: ['tasks/**'] } }
  notes: { match: { frontmatter: { area: notes } }, allowed_paths: { paths: ['notes/**'] } }
";
    let s = schema(bytes);
    let both = frontmatter(&[("kind", text("task")), ("area", text("notes"))]);
    let first = s.judge("a.md", &both, CaseFold::Exact).work();
    assert_eq!(
        (first.placement_walks, first.placement_verdicts_reused),
        (1, 0)
    );
    assert!(first.placement_weight > 0);
    let second = s.judge("b.md", &both, CaseFold::Exact).work();
    assert_eq!(
        (
            second.placement_walks,
            second.placement_weight,
            second.placement_verdicts_reused
        ),
        (0, 0, 1)
    );
    assert_eq!(
        s.judge("c.md", &both, CaseFold::Ascii)
            .work()
            .placement_walks,
        1
    );

    let alone = s.judge(
        "a.md",
        &frontmatter(&[("kind", text("task"))]),
        CaseFold::Exact,
    );
    assert_eq!(
        summaries(alone.findings()),
        [(Breach::Misplaced, None, None, names(&["tasks"]))]
    );
    assert_eq!(
        (
            alone.work().placement_walks,
            alone.work().placement_weight,
            alone.work().placement_verdicts_reused
        ),
        (0, 0, 0)
    );

    // Concurrent judgments share the memo safely and leave schema equality intact.
    let shared = schema(bytes);
    let breaches: Vec<Vec<Breach>> = std::thread::scope(|scope| {
        (0..8)
            .map(|at| {
                let (shared, both) = (&shared, &both);
                scope.spawn(move || {
                    shared
                        .judge(&format!("{at}.md"), both, CaseFold::Exact)
                        .findings()
                        .iter()
                        .map(RuleFinding::breach)
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect()
    });
    assert!(
        breaches
            .iter()
            .all(|b| *b == [Breach::DocumentRulesConflict])
    );
    assert_eq!(shared, schema(bytes));
    assert_eq!(shared.clone(), shared);
}

#[test]
fn offending_value_equality_key_deduplication() {
    let s = schema(
        "version: 1
fields:
  n: { type: number }
  b: { type: boolean }
rules:
  r: { one_of: { tags: { values: [work] }, n: { values: [1] }, f: { values: [z] } }, max_length: { tags: 4 } }
",
    );
    let written_map =
        AuthoredValue::map([("b".to_string(), text("2")), ("a".to_string(), text("1"))]).unwrap();
    let reordered_map =
        AuthoredValue::map([("a".to_string(), text("1")), ("b".to_string(), text("2"))]).unwrap();

    let findings = judged(
        &s,
        "a.md",
        &[
            ("n", list(&["2", "2.0", "02"])),
            ("tags", list(&["play", "#play", "#PLAY"])),
            (
                "f",
                AuthoredValue::list([
                    AuthoredValue::Integer(1),
                    text("1"),
                    written_map.clone(),
                    reordered_map,
                ]),
            ),
            (
                "b",
                AuthoredValue::list([AuthoredValue::Integer(7), text("7")]),
            ),
        ],
    );
    let pairs: Vec<(Breach, Option<&str>, Option<AuthoredValue>)> = findings
        .iter()
        .map(|f| (f.breach(), f.field(), f.value().cloned()))
        .collect();
    assert_eq!(
        pairs,
        [
            (
                Breach::TypeMismatch,
                Some("b"),
                Some(AuthoredValue::Integer(7))
            ),
            (Breach::NotOneOf, Some("f"), Some(AuthoredValue::Integer(1))),
            (Breach::NotOneOf, Some("f"), Some(written_map)),
            (Breach::NotOneOf, Some("n"), Some(text("2"))),
            (Breach::NotOneOf, Some("tags"), Some(text("play"))),
            (Breach::TooLong, Some("tags"), Some(text("#play"))),
        ]
    );
}

#[test]
fn work_accounting_constraints_and_declaration_bytes() {
    let judged_count = |bytes: &str, entries: &[(&str, AuthoredValue)]| {
        schema(bytes)
            .judge("tasks/a.md", &frontmatter(entries), CaseFold::Exact)
            .work()
            .constraints_judged
    };
    assert_eq!(
        judged_count(
            "version: 1\nfields:\n  kind: { type: text, shape: single }\n",
            &[("kind", text("a"))]
        ),
        2
    );
    assert_eq!(
        judged_count(
            "version: 1\nfields:\n  kind: { type: text }\n",
            &[("kind", text("a"))]
        ),
        1
    );
    assert_eq!(
        judged_count(
            "version: 1\nrules:\n  r: { allowed_paths: { paths: ['tasks/**'] } }\n",
            &[]
        ),
        1
    );
    assert_eq!(
        judged_count(
            "version: 1\nrules:\n  r: { required: { owner: } }\n",
            &[("owner", text("me"))]
        ),
        1
    );
    assert_eq!(
        judged_count(
            "version: 1\nrules:\n  a: { match: { frontmatter: { kind: x } }, required: { owner: } }\n  b: { match: { path: 'tasks/**' }, forbidden: { owner: } }\n",
            &[("kind", text("x")), ("owner", text("me"))],
        ),
        1
    );

    let closing = |member: &str| {
        schema(&format!(
            "version: 1\nrules:\n  r: {{ match: {{ frontmatter: {{ kind: x }} }}, one_of: {{ status: {{ values: ['{member}'] }} }} }}\n"
        ))
    };
    let doc = frontmatter(&[("kind", text("x")), ("status", text("other"))]);
    let small = closing("a").judge("a.md", &doc, CaseFold::Exact);
    let large = closing(&"a".repeat(257)).judge("a.md", &doc, CaseFold::Exact);
    assert_eq!(summaries(small.findings()), summaries(large.findings()));
    assert_eq!(small.work().declaration_bytes, 4 + 1 + 1);
    assert_eq!(large.work().declaration_bytes, 4 + 1 + 257);
    assert_eq!(
        closing(&"a".repeat(257))
            .judge(
                "a.md",
                &frontmatter(&[("kind", text("y"))]),
                CaseFold::Exact
            )
            .work()
            .declaration_bytes,
        4 + 1
    );
    let declared_bytes = |decl: &str| {
        schema(&format!("version: 1\nrules:\n  r: {{ {decl} }}\n"))
            .judge("a.md", &frontmatter(&[]), CaseFold::Exact)
            .work()
            .declaration_bytes
    };
    assert_eq!(declared_bytes("forbidden: { scratch: }"), 7);
    assert_eq!(declared_bytes("max_length: { title: 3 }"), 5);
}

#[test]
fn finding_identities_across_constraints_values_and_rules() {
    // Second rule stating the same requirement leaves identity unchanged.
    let req = schema(
        "version: 1
rules:
  every: { required: { status: } }
  chores: { match: { frontmatter: { type: chore } }, required: { status: } }
",
    );
    let alone = judged(&req, "a.md", &[]);
    let beside = judged(&req, "a.md", &[("type", text("chore"))]);
    assert_eq!(
        (alone[0].rules(), beside[0].rules()),
        (
            names(&["every"]).as_slice(),
            names(&["chores", "every"]).as_slice()
        )
    );
    assert_eq!(alone[0].identity(), beside[0].identity());

    // Closed set identity is its intersection; order and rule names do not matter.
    let closed = schema(
        "version: 1
rules:
  open: { match: { path: 'open/**' }, one_of: { status: { values: [todo] } } }
  shut: { match: { path: 'shut/**' }, one_of: { status: { values: [done] } } }
  left: { match: { path: 'left/**' }, one_of: { status: { values: [todo, doing] } } }
  right: { match: { path: 'right/**' }, one_of: { status: { values: [doing, todo] } } }
",
    );
    let unknown = [("status", text("unknown"))];
    assert_ne!(
        identity_of(&closed, "open/a.md", &unknown, Breach::NotOneOf),
        identity_of(&closed, "shut/a.md", &unknown, Breach::NotOneOf)
    );
    assert_eq!(
        identity_of(&closed, "left/a.md", &unknown, Breach::NotOneOf),
        identity_of(&closed, "right/a.md", &unknown, Breach::NotOneOf)
    );

    // Offending value identity uses equality key and ignores list neighbours.
    let vals = schema(
        "version: 1\nrules:\n  closed: { one_of: { tags: { values: [work] }, status: { values: [done] } } }\n",
    );
    assert_eq!(
        identity_of(
            &vals,
            "a.md",
            &[("tags", list(&["#Play"]))],
            Breach::NotOneOf
        ),
        identity_of(
            &vals,
            "a.md",
            &[("tags", list(&["play"]))],
            Breach::NotOneOf
        )
    );
    let bogus = |before: &[&str]| {
        judged(&vals, "a.md", &[("status", list(before))])
            .into_iter()
            .find(|f| f.value().and_then(AuthoredValue::scalar_text).as_deref() == Some("bogus"))
            .unwrap()
            .identity()
            .clone()
    };
    assert_eq!(bogus(&["complete", "bogus"]), bogus(&["done", "bogus"]));
    assert_ne!(
        identity_of(
            &vals,
            "a.md",
            &[("status", text("bogus"))],
            Breach::NotOneOf
        ),
        identity_of(
            &vals,
            "a.md",
            &[("status", text("other"))],
            Breach::NotOneOf
        )
    );

    // Length limit and allowed_paths identities.
    let limits = schema(
        "version: 1
rules:
  wide: { match: { path: 'wide/**' }, max_length: { title: 10 } }
  narrow: { match: { path: 'narrow/**' }, max_length: { title: 5 } }
  also: { match: { path: 'also/**' }, max_length: { title: 10 } }
  tasks: { match: { frontmatter: { kind: task } }, allowed_paths: { paths: ['tasks/**', 'work/**'] } }
  jobs: { match: { frontmatter: { kind: job } }, allowed_paths: { paths: ['work/**', 'tasks/**'] } }
  notes: { match: { frontmatter: { kind: note } }, allowed_paths: { paths: ['notes/**'] } }
",
    );
    let title = [("title", text("a long title"))];
    assert_ne!(
        identity_of(&limits, "wide/a.md", &title, Breach::TooLong),
        identity_of(&limits, "narrow/a.md", &title, Breach::TooLong)
    );
    assert_eq!(
        identity_of(&limits, "wide/a.md", &title, Breach::TooLong),
        identity_of(&limits, "also/a.md", &title, Breach::TooLong)
    );
    let placed = |k: &str| identity_of(&limits, "x/a.md", &[("kind", text(k))], Breach::Misplaced);
    assert_eq!(placed("task"), placed("job"));
    assert_ne!(placed("task"), placed("note"));

    // Whole-value identities (forbidden, shape mismatch, field conflict), map order normalized.
    let whole = schema(
        "version: 1
fields:
  tags: { type: tags, shape: list }
rules:
  bans: { forbidden: { scratch: } }
  needs: { match: { frontmatter: { area: y } }, required: { owner: } }
  never: { match: { frontmatter: { kind: x } }, forbidden: { owner: } }
",
    );
    let forbidden = |v: AuthoredValue| {
        identity_of(
            &whole,
            "a.md",
            &[("scratch", v), ("owner", text("o"))],
            Breach::Forbidden,
        )
    };
    assert_ne!(forbidden(text("a")), forbidden(text("b")));
    assert_ne!(forbidden(text("a")), forbidden(AuthoredValue::Null));
    assert_eq!(forbidden(text("a")), forbidden(text("a")));
    let mk_map = |entries: &[(&str, &str)]| {
        AuthoredValue::Map(
            ValueMap::new(entries.iter().map(|(k, v)| ((*k).to_string(), text(v)))).unwrap(),
        )
    };
    assert_eq!(
        forbidden(mk_map(&[("x", "1"), ("y", "2")])),
        forbidden(mk_map(&[("y", "2"), ("x", "1")]))
    );
    assert_ne!(
        identity_of(
            &whole,
            "a.md",
            &[("tags", text("a")), ("owner", text("o"))],
            Breach::ShapeMismatch
        ),
        identity_of(
            &whole,
            "a.md",
            &[("tags", text("b")), ("owner", text("o"))],
            Breach::ShapeMismatch
        )
    );
    let conflicted = |owner: &str| {
        identity_of(
            &whole,
            "a.md",
            &[
                ("area", text("y")),
                ("kind", text("x")),
                ("owner", text(owner)),
            ],
            Breach::FieldRulesConflict,
        )
    };
    assert_ne!(conflicted("ana"), conflicted("bo"));
    assert_eq!(conflicted("ana"), conflicted("ana"));
}

#[test]
fn schema_reads_document_paths_only_through_path_parts() {
    for (bytes, reads) in [
        ("version: 1\n", false),
        (
            "version: 1\nrules:\n  r: { match: { frontmatter: { kind: x } }, required: { owner: } }\n",
            false,
        ),
        (
            "version: 1\nrules:\n  r: { match: { path: 'a/**' } }\n",
            true,
        ),
        (
            "version: 1\nrules:\n  r: { exclude: { path: ['a/**'] } }\n",
            true,
        ),
        (
            "version: 1\nrules:\n  r: { allowed_paths: { paths: ['a/**'] } }\n",
            true,
        ),
    ] {
        assert_eq!(schema(bytes).reads_document_paths(), reads, "{bytes}");
    }
}
