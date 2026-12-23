//! The defaults fixpoint: rule defaults for missing required fields on creation.

use norn_config::schema::{
    CaseFold, LocalTimestamp, NotALocalTimestamp, RuleDefaultsRefusal, RuleWork, VaultSchema,
};
use norn_wire::{AuthoredValue, ValueMap};

fn at() -> LocalTimestamp {
    LocalTimestamp::new(2026, 10, 6, 9, 30, 15, 120).expect("a local timestamp")
}

fn text(value: &str) -> AuthoredValue {
    AuthoredValue::string(value)
}

fn frontmatter(entries: &[(&str, AuthoredValue)]) -> ValueMap {
    ValueMap::new(entries.iter().map(|(k, v)| (k.to_string(), v.clone()))).unwrap()
}

fn fill_counted(
    schema: &[u8],
    path: &str,
    entries: &[(&str, AuthoredValue)],
) -> (
    Result<Vec<(String, AuthoredValue)>, RuleDefaultsRefusal>,
    RuleWork,
) {
    let mut work = RuleWork::default();
    let filled = VaultSchema::parse(schema).unwrap().fill_rule_defaults(
        &frontmatter(entries),
        path,
        &mut || Ok(at()),
        &mut || panic!("no format"),
        CaseFold::Exact,
        &mut work,
    );
    (filled, work)
}

fn fill(
    schema: &[u8],
    path: &str,
    entries: &[(&str, AuthoredValue)],
) -> Result<Vec<(String, AuthoredValue)>, RuleDefaultsRefusal> {
    fill_counted(schema, path, entries).0
}

fn filled(entries: &[(&str, AuthoredValue)]) -> Vec<(String, AuthoredValue)> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

type Conflicts = Vec<(String, Vec<(AuthoredValue, Vec<String>)>)>;

fn conflicts(refusal: &RuleDefaultsRefusal) -> Conflicts {
    let RuleDefaultsRefusal::Conflict { fields } = refusal else {
        panic!("a conflict: {refusal}");
    };
    fields
        .iter()
        .map(|c| {
            (
                c.field().to_string(),
                c.candidates()
                    .iter()
                    .map(|cand| (cand.value().clone(), cand.rules().to_vec()))
                    .collect(),
            )
        })
        .collect()
}

fn conflict(field: &str, candidates: &[(AuthoredValue, &[&str])]) -> Conflicts {
    vec![(
        field.to_string(),
        candidates
            .iter()
            .map(|(v, rules)| (v.clone(), rules.iter().map(|r| r.to_string()).collect()))
            .collect(),
    )]
}

#[test]
fn fixpoint_cascade_absent_only_and_caller_precedence() {
    let cascade = b"version: 1
rules:
  every: { required: { kind: { default: task } } }
  task: { match: { frontmatter: { kind: task } }, required: { priority: { default: normal } } }
";
    assert_eq!(
        fill(cascade, "notes/a.md", &[]),
        Ok(filled(&[
            ("kind", text("task")),
            ("priority", text("normal"))
        ]))
    );
    assert_eq!(
        fill(cascade, "notes/a.md", &[("kind", text("note"))]),
        Ok(Vec::new())
    );

    // Caller value wins even if selecting rules disagree.
    let caller = b"version: 1
rules:
  every: { required: { status: { default: todo } } }
  task: { match: { frontmatter: { kind: task } }, required: { status: { default: done } } }
";
    assert_eq!(
        fill(
            caller,
            "notes/a.md",
            &[("kind", text("task")), ("status", text("open"))]
        ),
        Ok(Vec::new())
    );

    // Only absent fields fill; held null/empty/list stand; undetailed required stays missing.
    let single =
        b"version: 1\nrules:\n  every: { required: { title: , status: { default: todo } } }\n";
    assert_eq!(
        fill(single, "a.md", &[]),
        Ok(filled(&[("status", text("todo"))]))
    );
    for held in [AuthoredValue::Null, text(""), AuthoredValue::list([])] {
        assert_eq!(fill(single, "a.md", &[("status", held)]), Ok(Vec::new()));
    }
}

#[test]
fn fixpoint_conflicts_same_round_late_round_pick_and_number_types() {
    let late = b"version: 1
rules:
  every: { required: { kind: { default: task }, status: { default: todo } } }
  task: { match: { frontmatter: { kind: task } }, required: { status: { default: done } } }
";
    let refusal = fill(late, "notes/a.md", &[]).unwrap_err();
    assert_eq!(
        conflicts(&refusal),
        conflict(
            "status",
            &[(text("todo"), &["every"]), (text("done"), &["task"])]
        )
    );
    let said = refusal.to_string();
    assert!(
        said.contains("`status`") && said.contains("todo") && said.contains("done"),
        "{said}"
    );

    let same_round = b"version: 1
rules:
  a: { required: { status: { default: todo }, owner: { default: drew } } }
  b: { match: { path: 'tasks/**' }, required: { status: { default: open }, owner: { default: drew } } }
";
    assert_eq!(
        conflicts(&fill(same_round, "tasks/a.md", &[]).unwrap_err()),
        conflict("status", &[(text("todo"), &["a"]), (text("open"), &["b"])])
    );
    assert_eq!(
        fill(same_round, "notes/a.md", &[]),
        Ok(filled(&[("owner", text("drew")), ("status", text("todo"))]))
    );

    // Round-one disagreement refuses before picking a value that brings in more rules.
    let no_pick = b"version: 1
rules:
  a: { required: { kind: { default: task } } }
  b: { required: { kind: { default: note } } }
  t1: { match: { frontmatter: { kind: task } }, required: { owner: { default: drew } } }
  t2: { match: { frontmatter: { kind: task } }, required: { owner: { default: sam } } }
";
    assert_eq!(
        conflicts(&fill(no_pick, "notes/a.md", &[]).unwrap_err()),
        conflict("kind", &[(text("task"), &["a"]), (text("note"), &["b"])])
    );

    // Integer 1 and float 1.0 write different bytes and conflict.
    let int_float = b"version: 1
fields:
  n: { type: number }
rules:
  a: { required: { n: { default: 1 } } }
  b: { required: { n: { default: 1.0 } } }
";
    assert_eq!(
        conflicts(&fill(int_float, "a.md", &[]).unwrap_err()),
        conflict(
            "n",
            &[
                (AuthoredValue::Integer(1), &["a"]),
                (
                    AuthoredValue::Float(norn_wire::FiniteFloat::new(1.0).unwrap()),
                    &["b"]
                ),
            ]
        )
    );
}

#[test]
fn ambiguous_and_unique_path_captures_in_defaults() {
    let ambig = b"version: 1\nrules:\n  area: { match: { path: '**/<area>/**' }, required: { area: { default: '{{path.area}}' } } }\n";
    let refusal = fill(ambig, "red/blue/a.md", &[]).unwrap_err();
    let RuleDefaultsRefusal::AmbiguousCapture {
        rule,
        field,
        bindings,
    } = &refusal
    else {
        panic!("{refusal}");
    };
    assert_eq!((rule.as_str(), field.as_str()), ("area", "area"));
    assert_eq!(
        bindings.iter().map(|c| c.get("area")).collect::<Vec<_>>(),
        [Some("red"), Some("blue")]
    );
    assert!(refusal.to_string().contains("area=red") && refusal.to_string().contains("area=blue"));

    let anchored = b"version: 1\nrules:\n  area: { match: { path: '<area>/**' }, required: { area: { default: '{{path.area}}' } } }\n";
    assert_eq!(
        fill(anchored, "red/blue/a.md", &[]),
        Ok(filled(&[("area", text("red"))]))
    );

    let plain = b"version: 1\nrules:\n  area: { match: { path: '**/<area>/**' }, required: { kind: { default: note } } }\n";
    assert_eq!(
        fill(plain, "red/blue/a.md", &[]),
        Ok(filled(&[("kind", text("note"))]))
    );
}

#[test]
fn clock_reading_single_call_conflict_and_unreadable_clock() {
    const CLOCK_AGAINST_LITERAL: &[u8] = b"version: 1
rules:
  stamped: { required: { created: { default: '{{now}}' } } }
  pinned: { required: { created: { default: '2020-01-01' } } }
";
    assert_eq!(
        conflicts(&fill(CLOCK_AGAINST_LITERAL, "notes/a.md", &[]).unwrap_err()),
        conflict(
            "created",
            &[
                (text("2020-01-01"), &["pinned"]),
                (text("2026-10-06T09:30:15+02:00"), &["stamped"])
            ]
        )
    );

    let mut calls = 0;
    let refusal = VaultSchema::parse(CLOCK_AGAINST_LITERAL)
        .unwrap()
        .fill_rule_defaults(
            &frontmatter(&[]),
            "notes/a.md",
            &mut || {
                calls += 1;
                Err(NotALocalTimestamp)
            },
            &mut || panic!("no format"),
            CaseFold::Exact,
            &mut RuleWork::default(),
        )
        .unwrap_err();
    assert_eq!(
        refusal,
        RuleDefaultsRefusal::NoClockReading(NotALocalTimestamp)
    );
    assert!(refusal.to_string().contains("clock") && calls == 1);

    let stamped = b"version: 1
rules:
  stamped:
    match: { path: 'projects/<project>/**' }
    required:
      created: { default: '{{now}}' }
      day: { default: '{{date}}' }
      clock: { default: '{{time}}' }
      project: { default: '[[{{path.project}}]]' }
      log: { default: ['{{date}}', fixed, 3] }
";
    let mut readings = 0;
    let fills = VaultSchema::parse(stamped).unwrap().fill_rule_defaults(
        &frontmatter(&[]),
        "projects/norn/a.md",
        &mut || {
            readings += 1;
            Ok(at())
        },
        &mut || panic!("no format"),
        CaseFold::Exact,
        &mut RuleWork::default(),
    );
    assert_eq!(readings, 1);
    assert_eq!(
        fills,
        Ok(filled(&[
            ("clock", text("09:30")),
            ("created", text("2026-10-06T09:30:15+02:00")),
            ("day", text("2026-10-06")),
            (
                "log",
                AuthoredValue::list([text("2026-10-06"), text("fixed"), AuthoredValue::Integer(3)])
            ),
            ("project", text("[[norn]]")),
        ]))
    );
}

#[test]
fn fixpoint_tallies_rounds_fills_and_captures() {
    let schema = b"version: 1
rules:
  every: { required: { kind: { default: note } } }
  notes: { match: { frontmatter: { kind: note } }, required: { area: { default: general } } }
  places: { match: { path: '<place>/**' }, required: { place: { default: '{{path.place}}' } } }
";
    let (filled_now, work) = fill_counted(schema, "home/a.md", &[]);
    assert_eq!(
        filled_now,
        Ok(filled(&[
            ("kind", text("note")),
            ("place", text("home")),
            ("area", text("general"))
        ]))
    );
    assert_eq!(
        (
            work.defaults_rounds,
            work.defaults_filled,
            work.captures_bound,
            work.rules_evaluated,
            work.rules_selected
        ),
        (3, 3, 1, 12, 11)
    );
}
