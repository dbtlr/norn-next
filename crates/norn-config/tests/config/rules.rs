//! Schema rules: grammar, read-time refusals, captures, placement ceiling,
//! static conflicts, selection, and combined constraints.

use std::collections::BTreeSet;

use norn_config::schema::{
    CaseFold, CreationProblem, ElementProblem, FieldType, FillError, FillRefusal, ForbiddenFix,
    GlobProblem, PLACEMENT_CEILING, PathBindings, RuleProblem, RuleWork, RulesConflict, Shape,
    TemplateError, TypedValue, UnsafeValue, VaultSchema, VaultSchemaError,
};
use norn_wire::{AuthoredValue, DocumentPath, PathProblem, Severity, ValueMap};

const TASK: &[u8] = b"version: 1
fields:
  status: { type: text, shape: single }
  due: { type: date }
rules:
  task:
    description: A tracked task
    severity: error
    match:
      frontmatter: { type: [task, chore] }
      path: 'projects/<project>/**'
    exclude:
      path: ['projects/*/archive/**']
    required:
      status: { default: todo }
      title:
    forbidden:
      due_date: { rename_to: due }
      scratch: remove
      legacy:
    one_of:
      status: { values: [todo, doing, done], synonyms: { complete: done } }
    max_length: { title: 120 }
    allowed_paths:
      paths: ['projects/*/tasks/**']
      route: 'projects/{{path.project}}/tasks/'
";

const SELECTING: &[u8] = b"version: 1
fields:
  topics: { type: tags }
  priority: { type: number }
  due: { type: date }
  kind: { type: text, shape: single }
rules:
  every: { severity: warning, required: { title: } }
  area: { match: { path: 'projects/<project>/**' }, exclude: { path: ['projects/*/archive/**'] } }
  tagged: { match: { frontmatter: { topics: Work } } }
  urgent: { match: { frontmatter: { priority: [1, 2] } } }
  dated: { match: { frontmatter: { due: '2026-10-01' } } }
  kinded: { match: { frontmatter: { kind: task } } }
  typed: { match: { frontmatter: { type: [task, chore] } }, severity: error }
";

fn refused(bytes: &[u8]) -> VaultSchemaError {
    VaultSchema::parse(bytes).expect_err("a schema refused at read")
}

fn rule_problem(bytes: &[u8]) -> (String, RuleProblem) {
    match refused(bytes) {
        VaultSchemaError::Rule { at, problem } => (at, problem),
        other => panic!("a rule refusal: {other}"),
    }
}

fn glob_problem(bytes: &[u8]) -> (String, String, GlobProblem) {
    match refused(bytes) {
        VaultSchemaError::Glob { at, glob, problem } => (at, glob, problem),
        other => panic!("a glob refusal: {other}"),
    }
}

fn conflict(bytes: &[u8]) -> RulesConflict {
    match refused(bytes) {
        VaultSchemaError::RulesConflict { conflict } => conflict,
        other => panic!("a rules conflict: {other}"),
    }
}

fn frontmatter(entries: &[(&str, AuthoredValue)]) -> ValueMap {
    ValueMap::new(entries.iter().map(|(k, v)| (k.to_string(), v.clone()))).unwrap()
}

fn text(value: &str) -> AuthoredValue {
    AuthoredValue::string(value)
}

fn selected(schema: &VaultSchema, path: &str, entries: &[(&str, AuthoredValue)]) -> Vec<String> {
    schema
        .selecting_rules(
            path,
            &frontmatter(entries),
            CaseFold::Exact,
            &mut RuleWork::default(),
        )
        .iter()
        .map(|rule| rule.name().to_string())
        .collect()
}

fn glob_of(prefix: &str, length: usize) -> String {
    format!("{prefix}/{}.md", "x".repeat(length - prefix.len() - 4))
}

fn disjoint_rules(type_declaration: &str) -> String {
    let mut bytes = format!("version: 1\nfields:\n  type: {type_declaration}\nrules:\n");
    for at in 0..50 {
        bytes.push_str(&format!(
            "  r{at:02}: {{ match: {{ frontmatter: {{ type: t{at:02} }} }}, allowed_paths: {{ paths: ['{}'] }} }}\n",
            glob_of(&format!("t{at:02}"), 999)
        ));
    }
    bytes
}

fn twelve_kind_rules(declaration: &str) -> String {
    let mut bytes = format!("version: 1\nfields:\n  kind: {declaration}\nrules:\n");
    for letter in 'a'..='l' {
        bytes.push_str(&format!(
            "  {letter}: {{ match: {{ frontmatter: {{ kind: {letter} }} }}, allowed_paths: {{ paths: ['**'] }} }}\n"
        ));
    }
    bytes
}

#[test]
fn admits_declaration_matches_schema_parse() {
    let cases = [
        (
            "selector value",
            "zz_count",
            FieldType::Number,
            Some(Shape::Single),
            "  existing: { match: { frontmatter: { zz_count: word } } }\n",
            false,
        ),
        (
            "closed-set member",
            "zz_count",
            FieldType::Number,
            Some(Shape::Single),
            "  existing: { one_of: { zz_count: { values: [word] } } }\n",
            false,
        ),
        (
            "synonym target",
            "tags",
            FieldType::Boolean,
            Some(Shape::Single),
            "  existing: { one_of: { tags: { values: ['true'], synonyms: { yes: '#true' } } } }\n",
            false,
        ),
        (
            "default element",
            "zz_count",
            FieldType::Number,
            Some(Shape::Single),
            "  existing: { required: { zz_count: { default: word } } }\n",
            false,
        ),
        (
            "default shape",
            "zz_count",
            FieldType::Number,
            Some(Shape::Single),
            "  existing: { required: { zz_count: { default: [1] } } }\n",
            false,
        ),
        (
            "selector class",
            "zz_count",
            FieldType::Number,
            Some(Shape::Single),
            "  required: { match: { frontmatter: { zz_count: '1' } }, required: { other: null } }\n  forbidden: { match: { frontmatter: { zz_count: '1.0' } }, forbidden: { other: null } }\n",
            false,
        ),
        (
            "readable rule statements",
            "zz_count",
            FieldType::Number,
            Some(Shape::Single),
            "  existing: { match: { frontmatter: { zz_count: 42 } }, one_of: { zz_count: { values: [42], synonyms: { forty_two: 42 } } }, required: { zz_count: { default: 42 } } }\n",
            true,
        ),
    ];
    for (name, key, kind, shape, rules, admitted) in cases {
        let schema = VaultSchema::parse(format!("version: 1\nrules:\n{rules}").as_bytes()).unwrap();
        assert_eq!(
            schema.admits_declaration(key, kind, shape),
            admitted,
            "{name}"
        );
        let declared = format!(
            "version: 1\nfields:\n  {key}: {{ type: {}, shape: single }}\nrules:\n{rules}",
            kind.as_str()
        );
        let read = VaultSchema::parse(declared.as_bytes());
        assert_eq!(read.is_ok(), admitted, "{name}: {read:?}");
        if let Err(error) = read {
            let source_matches = matches!(
                (name, error),
                (
                    "selector value",
                    VaultSchemaError::Rule {
                        problem: RuleProblem::SelectorValue { .. },
                        ..
                    }
                ) | (
                    "closed-set member",
                    VaultSchemaError::Rule {
                        problem: RuleProblem::Member {
                            problem: ElementProblem::NotType(_),
                            ..
                        },
                        ..
                    }
                ) | (
                    "synonym target",
                    VaultSchemaError::Rule {
                        problem: RuleProblem::SynonymTarget {
                            problem: ElementProblem::NotType(_),
                            ..
                        },
                        ..
                    }
                ) | (
                    "default element",
                    VaultSchemaError::Rule {
                        problem: RuleProblem::Default {
                            problem: ElementProblem::NotType(_),
                            ..
                        },
                        ..
                    }
                ) | (
                    "default shape",
                    VaultSchemaError::Rule {
                        problem: RuleProblem::DefaultShape { .. },
                        ..
                    }
                ) | ("selector class", VaultSchemaError::RulesConflict { .. })
            );
            assert!(source_matches, "{name}");
        }
    }
}

#[test]
fn rule_grammar_defaults_and_field_shapes() {
    let schema = VaultSchema::parse(TASK).unwrap();
    assert_eq!(
        schema.rules().map(|r| r.name()).collect::<Vec<_>>(),
        ["task"]
    );
    let task = schema.rule("task").unwrap();
    assert_eq!(
        (task.description(), task.severity()),
        (Some("A tracked task"), Severity::Error)
    );
    assert_eq!(
        task.selector()
            .frontmatter()
            .map(|(k, v)| (k, v.iter().map(String::as_str).collect::<Vec<_>>()))
            .collect::<Vec<_>>(),
        [("type", vec!["task", "chore"])]
    );
    let path = task.selector().path().unwrap();
    assert_eq!(path.as_str(), "projects/<project>/**");
    assert_eq!(path.captures().collect::<Vec<_>>(), ["project"]);
    assert_eq!(
        task.selector()
            .exclude()
            .iter()
            .map(|g| g.as_str())
            .collect::<Vec<_>>(),
        ["projects/*/archive/**"]
    );
    assert!(!task.selector().is_selectorless());
    assert_eq!(
        task.required()
            .map(|(f, d)| (f, d.map(|v| v.source())))
            .collect::<Vec<_>>(),
        [("status", Some(text("todo"))), ("title", None)]
    );
    assert_eq!(
        task.forbidden().collect::<Vec<_>>(),
        [
            ("due_date", &ForbiddenFix::RenameTo("due".to_string())),
            ("legacy", &ForbiddenFix::Unfixed),
            ("scratch", &ForbiddenFix::Remove),
        ]
    );
    let (field, status) = task.one_of().next().unwrap();
    assert_eq!(field, "status");
    assert_eq!(status.values(), ["todo", "doing", "done"]);
    assert_eq!(
        status.synonyms().collect::<Vec<_>>(),
        [("complete", "done")]
    );
    assert_eq!(task.max_length().collect::<Vec<_>>(), [("title", 120)]);
    let allowed = task.allowed_paths().unwrap();
    assert_eq!(
        allowed
            .paths()
            .iter()
            .map(|g| g.as_str())
            .collect::<Vec<_>>(),
        ["projects/*/tasks/**"]
    );
    assert_eq!(
        allowed.route().map(|r| r.as_str()),
        Some("projects/{{path.project}}/tasks/")
    );
    assert_eq!(
        task.placement_weight(),
        "projects/*/tasks/**".len() as u64 + 1
    );

    // Default warning severity and empty/selectorless rules.
    let bare =
        VaultSchema::parse(b"version: 1\nrules:\n  quiet:\n  noted: { description: x }\n").unwrap();
    for name in ["quiet", "noted"] {
        let r = bare.rule(name).unwrap();
        assert_eq!(
            (
                r.severity(),
                r.selector().is_selectorless(),
                r.required().count(),
                r.placement_weight()
            ),
            (Severity::Warning, true, 0, 0)
        );
    }

    // Field shapes and refusal of unknown shape.
    let shapes = VaultSchema::parse(
        b"version: 1\nfields:\n  one: { type: text, shape: single }\n  many: { type: tags, shape: list }\n  either: { type: number }\n",
    )
    .unwrap();
    assert_eq!(shapes.field("one").unwrap().shape(), Some(Shape::Single));
    assert_eq!(shapes.field("many").unwrap().shape(), Some(Shape::List));
    assert_eq!(shapes.field("either").unwrap().shape(), None);
    for s in ["single", "list"] {
        assert_eq!(Shape::named(s).map(Shape::as_str), Some(s));
    }
    assert_eq!(
        refused(b"version: 1\nfields:\n  status: { shape: many }\n"),
        VaultSchemaError::Section {
            at: "fields.status.shape".to_string(),
            wanted: "`single` or `list`",
            found: "a string".to_string(),
        }
    );
}

#[test]
fn rule_name_unknown_keys_and_wrong_shape_refusals() {
    let dup = refused(b"version: 1\nrules:\n  task:\n    required: { status: }\n  task:\n    forbidden: { status: }\n");
    assert!(
        matches!(&dup, VaultSchemaError::NotYaml { .. }) && dup.to_string().contains("\"task\"")
    );

    assert_eq!(
        rule_problem(b"version: 1\nrules:\n  'two words': {}\n"),
        (
            "rules".to_string(),
            RuleProblem::Name {
                name: "two words".to_string()
            }
        )
    );

    for (bytes, section, key) in [
        (
            &b"version: 1\nrules:\n  t: { requires: {} }\n"[..],
            "rules.t",
            "requires",
        ),
        (
            b"version: 1\nrules:\n  t: { match: { tags: x } }\n",
            "rules.t.match",
            "tags",
        ),
        (
            b"version: 1\nrules:\n  t: { exclude: { glob: [] } }\n",
            "rules.t.exclude",
            "glob",
        ),
        (
            b"version: 1\nrules:\n  t: { required: { a: { value: 1 } } }\n",
            "rules.t.required.a",
            "value",
        ),
        (
            b"version: 1\nrules:\n  t: { forbidden: { a: { move_to: b } } }\n",
            "rules.t.forbidden.a",
            "move_to",
        ),
        (
            b"version: 1\nrules:\n  t: { one_of: { a: { values: [x], aliases: {} } } }\n",
            "rules.t.one_of.a",
            "aliases",
        ),
        (
            b"version: 1\nrules:\n  t: { allowed_paths: { paths: [a], fix: b/ } }\n",
            "rules.t.allowed_paths",
            "fix",
        ),
    ] {
        let VaultSchemaError::UnknownKey {
            section: s, key: k, ..
        } = refused(bytes)
        else {
            panic!("expected UnknownKey for {section}.{key}");
        };
        assert_eq!((s.as_str(), k.as_str()), (section, key));
    }

    let shape_cases: &[(&[u8], &str)] = &[
        (b"version: 1\nrules: [task]\n", "rules"),
        (b"version: 1\nrules:\n  t: [a]\n", "rules.t"),
        (
            b"version: 1\nrules:\n  t: { description: 3 }\n",
            "rules.t.description",
        ),
        (
            b"version: 1\nrules:\n  t: { severity: fatal }\n",
            "rules.t.severity",
        ),
        (
            b"version: 1\nrules:\n  t: { required: [status] }\n",
            "rules.t.required",
        ),
        (
            b"version: 1\nrules:\n  t: { required: { status: todo } }\n",
            "rules.t.required.status",
        ),
        (
            b"version: 1\nrules:\n  t: { required: { status: { default: null } } }\n",
            "rules.t.required.status.default",
        ),
        (
            b"version: 1\nrules:\n  t: { required: { status: { default: { a: 1 } } } }\n",
            "rules.t.required.status.default",
        ),
        (
            b"version: 1\nrules:\n  t: { required: { status: { default: [[a]] } } }\n",
            "rules.t.required.status.default.0",
        ),
        (
            b"version: 1\nrules:\n  t: { forbidden: [status] }\n",
            "rules.t.forbidden",
        ),
        (
            b"version: 1\nrules:\n  t: { forbidden: { status: drop } }\n",
            "rules.t.forbidden.status",
        ),
        (
            b"version: 1\nrules:\n  t: { forbidden: { status: { rename_to: '' } } }\n",
            "rules.t.forbidden.status.rename_to",
        ),
        (
            b"version: 1\nrules:\n  t: { one_of: { status: [a, b] } }\n",
            "rules.t.one_of.status",
        ),
        (
            b"version: 1\nrules:\n  t: { one_of: { status: { values: [] } } }\n",
            "rules.t.one_of.status.values",
        ),
        (
            b"version: 1\nrules:\n  t: { one_of: { status: { synonyms: { a: b } } } }\n",
            "rules.t.one_of.status.values",
        ),
        (
            b"version: 1\nrules:\n  t: { one_of: { status: { values: [a], synonyms: [a] } } }\n",
            "rules.t.one_of.status.synonyms",
        ),
        (
            b"version: 1\nrules:\n  t: { max_length: { title: 0 } }\n",
            "rules.t.max_length.title",
        ),
        (
            b"version: 1\nrules:\n  t: { max_length: { title: -3 } }\n",
            "rules.t.max_length.title",
        ),
        (
            b"version: 1\nrules:\n  t: { max_length: { title: '120' } }\n",
            "rules.t.max_length.title",
        ),
        (
            b"version: 1\nrules:\n  t: { allowed_paths: { route: a/ } }\n",
            "rules.t.allowed_paths.paths",
        ),
        (
            b"version: 1\nrules:\n  t: { allowed_paths: { paths: [] } }\n",
            "rules.t.allowed_paths.paths",
        ),
        (
            b"version: 1\nrules:\n  t: { allowed_paths: { paths: a } }\n",
            "rules.t.allowed_paths.paths",
        ),
        (
            b"version: 1\nrules:\n  t: { exclude: { path: 'a/**' } }\n",
            "rules.t.exclude.path",
        ),
        (
            b"version: 1\nrules:\n  t: { match: { frontmatter: { type: [] } } }\n",
            "rules.t.match.frontmatter.type",
        ),
        (
            b"version: 1\nrules:\n  t: { match: { frontmatter: { type: null } } }\n",
            "rules.t.match.frontmatter.type",
        ),
        (
            b"version: 1\nrules:\n  t: { match: { frontmatter: { type: { a: 1 } } } }\n",
            "rules.t.match.frontmatter.type",
        ),
        (
            b"version: 1\nrules:\n  t: { match: { path: '' } }\n",
            "rules.t.match.path",
        ),
    ];
    for (bytes, node) in shape_cases {
        let error = refused(bytes);
        let VaultSchemaError::Section { at, .. } = &error else {
            panic!("{node}: {error}");
        };
        assert_eq!(at, node, "{error}");
        assert!(error.to_string().contains(node), "{error}");
    }

    assert_eq!(
        rule_problem(b"version: 1\nfields:\n  priority: { type: number }\nrules:\n  t: { match: { frontmatter: { priority: [1, high] } } }\n"),
        ("rules.t.match.frontmatter.priority".to_string(), RuleProblem::SelectorValue { value: "high".to_string(), declared: FieldType::Number })
    );
}

#[test]
fn glob_captures_and_empty_segments() {
    for (glob, name) in [("<2x>/**", "2x"), ("<a b>/**", "a b"), ("<>/**", "")] {
        let bytes = format!("version: 1\nrules:\n  t: {{ match: {{ path: '{glob}' }} }}\n");
        let (at, written, problem) = glob_problem(bytes.as_bytes());
        assert_eq!(
            (at.as_str(), written.as_str()),
            ("rules.t.match.path", glob)
        );
        assert_eq!(
            problem,
            GlobProblem::CaptureName {
                name: name.to_string()
            }
        );
    }
    for (glob, segment) in [
        ("tasks/p-<id>.md", "p-<id>.md"),
        ("a/<x>y", "<x>y"),
        ("a/b>", "b>"),
    ] {
        let bytes = format!("version: 1\nrules:\n  t: {{ match: {{ path: '{glob}' }} }}\n");
        assert_eq!(
            glob_problem(bytes.as_bytes()).2,
            GlobProblem::CaptureNotWholeSegment {
                segment: segment.to_string()
            }
        );
    }
    assert_eq!(
        glob_problem(b"version: 1\nrules:\n  t: { match: { path: '<a>/x/<a>/**' } }\n").2,
        GlobProblem::CaptureTwice {
            name: "a".to_string()
        }
    );
    for (bytes, node) in [
        (
            &b"version: 1\nrules:\n  t: { exclude: { path: ['<a>/**'] } }\n"[..],
            "rules.t.exclude.path",
        ),
        (
            b"version: 1\nrules:\n  t: { allowed_paths: { paths: ['<a>/**'] } }\n",
            "rules.t.allowed_paths.paths",
        ),
        (
            b"version: 1\nrules:\n  t: { allowed_paths: { paths: ['a/b>/*.md'] } }\n",
            "rules.t.allowed_paths.paths",
        ),
    ] {
        let (at, _, problem) = glob_problem(bytes);
        assert_eq!(
            (at.as_str(), problem),
            (node, GlobProblem::CaptureOutsideMatch)
        );
    }
    let wild = VaultSchema::parse(b"version: 1\nrules:\n  t: { exclude: { path: ['?x?/**'] } }\n")
        .unwrap();
    assert!(!wild.selects(
        wild.rule("t").unwrap(),
        "<x>/a.md",
        &frontmatter(&[]),
        CaseFold::Exact
    ));

    let literal = VaultSchema::parse(
        b"version: 1\ntags:\n  patterns: ['<a>/**']\npaths:\n  ambiguity_ignore: ['<a>/**']\n",
    )
    .unwrap();
    assert!(literal.ambiguity_ignore()[0].matches("<a>/x.md", CaseFold::Exact));
    assert!(!literal.ambiguity_ignore()[0].matches("b/x.md", CaseFold::Exact));
    assert_eq!(literal.ambiguity_ignore()[0].captures().count(), 0);

    for glob in ["/a/**", "a//b", "a/"] {
        for node in [
            "match: { path: 'GLOB' }",
            "exclude: { path: ['GLOB'] }",
            "allowed_paths: { paths: ['GLOB'] }",
        ] {
            let bytes = format!(
                "version: 1\nrules:\n  t: {{ {} }}\n",
                node.replace("GLOB", glob)
            );
            assert_eq!(
                glob_problem(bytes.as_bytes()).2,
                GlobProblem::EmptySegment,
                "{bytes}"
            );
        }
    }
}

#[test]
fn rule_template_tokens_captures_and_creation_path_capture_refusal() {
    for (token, spelled) in [
        ("{{seq}}", "seq"),
        ("{{var.project}}", "var.project"),
        ("{{var.project|slug}}", "var.project|slug"),
        ("{{seq | upper|lower}}", "seq|upper|lower"),
        ("{{title}}", "title"),
        ("{{title | slug}}", "title|slug"),
    ] {
        let def = format!(
            "version: 1\nrules:\n  t: {{ required: {{ status: {{ default: 'x-{token}' }} }} }}\n"
        );
        assert_eq!(
            rule_problem(def.as_bytes()),
            (
                "rules.t.required.status.default".to_string(),
                RuleProblem::InadmissibleToken {
                    token: spelled.to_string()
                }
            )
        );
        let route = format!(
            "version: 1\nrules:\n  t: {{ allowed_paths: {{ paths: ['**'], route: 'a/{token}/' }} }}\n"
        );
        assert_eq!(
            rule_problem(route.as_bytes()),
            (
                "rules.t.allowed_paths.route".to_string(),
                RuleProblem::InadmissibleRouteToken {
                    token: spelled.to_string()
                }
            )
        );
    }

    for bytes in [
        &b"version: 1\nrules:\n  t: { required: { project: { default: '{{path.project}}' } } }\n"[..],
        b"version: 1\nrules:\n  t: { match: { path: 'p/<area>/**' }, required: { project: { default: '{{path.project}}' } } }\n",
        b"version: 1\nrules:\n  o: { match: { path: '<project>/**' } }\n  t: { required: { project: { default: [a, '{{path.project}}'] } } }\n",
        b"version: 1\nrules:\n  t: { match: { path: 'p/<area>/**' }, allowed_paths: { paths: ['**'], route: '{{path.project}}/' } }\n",
    ] {
        assert_eq!(rule_problem(bytes).1, RuleProblem::UndefinedCapture { name: "project".to_string() });
    }
    VaultSchema::parse(b"version: 1\nrules:\n  t: { match: { path: 'p/<project>/**' }, required: { project: { default: '[[{{path.project|slug}}]]' } } }\n").unwrap();

    for (bytes, node) in [
        (&b"version: 1\ncreatable:\n  task:\n    target: 'tasks/{{path.project}}.md'\n"[..], "creatable.task.target"),
        (b"version: 1\ncreatable:\n  task:\n    target: 'tasks/a.md'\n    body: '{{path.project}}'\n", "creatable.task.body"),
        (b"version: 1\ncreatable:\n  task:\n    target: 'tasks/a.md'\n    frontmatter_defaults: { project: '{{path.project}}' }\n", "creatable.task.frontmatter_defaults.project"),
        (b"version: 1\ninbox:\n  target: 'inbox/{{path.project}}-{{seq}}.md'\n", "inbox.target"),
    ] {
        assert_eq!(
            refused(bytes),
            VaultSchemaError::Creation {
                at: node.to_string(),
                problem: CreationProblem::PathCapture { name: "project".to_string() },
            }
        );
    }
}

#[test]
fn default_value_validation_templated_defaults_and_list_shape() {
    let cases: &[(&[u8], RuleProblem)] = &[
        (b"version: 1\nfields:\n  priority: { type: number }\nrules:\n  t: { required: { priority: { default: high } } }\n", RuleProblem::Default { value: "high".to_string(), problem: ElementProblem::NotType(FieldType::Number) }),
        (b"version: 1\nfields:\n  done: { type: boolean }\nrules:\n  t: { required: { done: { default: 1 } } }\n", RuleProblem::Default { value: "1".to_string(), problem: ElementProblem::NotType(FieldType::Boolean) }),
        (b"version: 1\nfields:\n  status: { shape: single }\nrules:\n  t: { required: { status: { default: [todo] } } }\n", RuleProblem::DefaultShape { declared: Shape::Single }),
        (b"version: 1\nfields:\n  owners: { shape: list }\nrules:\n  t: { required: { owners: { default: drew } } }\n", RuleProblem::DefaultShape { declared: Shape::List }),
        (b"version: 1\nfields:\n  owners: { shape: list }\nrules:\n  t: { required: { owners: { default: '{{date}}' } } }\n", RuleProblem::DefaultShape { declared: Shape::List }),
        (b"version: 1\nrules:\n  t: { required: { status: { default: open } }, one_of: { status: { values: [todo, done] } } }\n", RuleProblem::Default { value: "open".to_string(), problem: ElementProblem::OutsideOneOf }),
        (b"version: 1\nrules:\n  t: { required: { title: { default: untitled } }, max_length: { title: 5 } }\n", RuleProblem::Default { value: "untitled".to_string(), problem: ElementProblem::TooLong(5) }),
        (b"version: 1\nrules:\n  t: { required: { status: { default: [todo, open] } }, one_of: { status: { values: [todo, done] } } }\n", RuleProblem::Default { value: "open".to_string(), problem: ElementProblem::OutsideOneOf }),
    ];
    for (bytes, expected) in cases {
        let (at, problem) = rule_problem(bytes);
        assert!(
            at.ends_with(".default") && &problem == expected,
            "{at}: {problem:?}"
        );
    }

    VaultSchema::parse(b"version: 1\nfields:\n  due: { type: date }\nrules:\n  t: { required: { due: { default: '{{date}}' }, title: { default: '{{now}} and more' } }, max_length: { title: 4 } }\n").unwrap();
    VaultSchema::parse("version: 1\nrules:\n  t: { required: { title: { default: 'café' } }, max_length: { title: 4 } }\n".as_bytes()).unwrap();

    let list_schema = VaultSchema::parse(
        b"version: 1\nfields:\n  status: { type: text, shape: list }\nrules:\n  t:\n    required:\n      status: { default: [todo, done] }\n    one_of:\n      status: { values: [todo, done], synonyms: { complete: done } }\n",
    )
    .unwrap();
    let (_, default) = list_schema.rule("t").unwrap().required().next().unwrap();
    assert_eq!(
        default.unwrap().source(),
        AuthoredValue::list([text("todo"), text("done")])
    );
}

#[test]
fn one_of_members_synonyms_and_wikilink_refusals() {
    let cases: &[(&[u8], &str, RuleProblem)] = &[
        (b"version: 1\nfields:\n  priority: { type: number }\nrules:\n  t: { one_of: { priority: { values: [1, 2, high] } } }\n", "rules.t.one_of.priority.values", RuleProblem::Member { value: "high".to_string(), problem: ElementProblem::NotType(FieldType::Number) }),
        (b"version: 1\nrules:\n  t: { one_of: { status: { values: [todo, finished] } }, max_length: { status: 4 } }\n", "rules.t.one_of.status.values", RuleProblem::Member { value: "finished".to_string(), problem: ElementProblem::TooLong(4) }),
        (b"version: 1\nrules:\n  t: { one_of: { status: { values: [todo, done], synonyms: { complete: finished } } } }\n", "rules.t.one_of.status.synonyms", RuleProblem::SynonymTarget { value: "finished".to_string(), problem: ElementProblem::OutsideOneOf }),
        (b"version: 1\nfields:\n  priority: { type: number }\nrules:\n  t: { one_of: { priority: { values: [1, 2], synonyms: { high: top } } } }\n", "rules.t.one_of.priority.synonyms", RuleProblem::SynonymTarget { value: "top".to_string(), problem: ElementProblem::NotType(FieldType::Number) }),
        (b"version: 1\nfields:\n  priority: { type: number }\nrules:\n  t: { one_of: { priority: { values: [1, 2], synonyms: { top: '1.00' } } }, max_length: { priority: 2 } }\n", "rules.t.one_of.priority.synonyms", RuleProblem::SynonymTarget { value: "1.00".to_string(), problem: ElementProblem::TooLong(2) }),
        (b"version: 1\nrules:\n  t: { one_of: { status: { values: [todo, done], synonyms: { '[[done]]': done } } } }\n", "rules.t.one_of.status.synonyms", RuleProblem::SynonymWritten { value: "[[done]]".to_string(), problem: ElementProblem::HoldsWikilink }),
        (b"version: 1\nrules:\n  t: { one_of: { status: { values: [todo, done], synonyms: { complete: '[[done]]' } } } }\n", "rules.t.one_of.status.synonyms", RuleProblem::SynonymTarget { value: "[[done]]".to_string(), problem: ElementProblem::HoldsWikilink }),
    ];
    for (bytes, node, expected) in cases {
        assert_eq!(rule_problem(bytes), (node.to_string(), expected.clone()));
    }

    for values in ["['[[alpha]]']", "[alpha]"] {
        let bytes = format!(
            "version: 1\nfields:\n  project: {{ type: link }}\nrules:\n  t: {{ one_of: {{ project: {{ values: {values} }} }} }}\n"
        );
        assert_eq!(
            rule_problem(bytes.as_bytes()),
            (
                "rules.t.one_of.project".to_string(),
                RuleProblem::LinkFieldClosed
            )
        );
    }
    for value in [
        "[[alpha]]",
        "[[alpha|Alpha]]",
        "see [[alpha]]",
        "![[alpha]]",
    ] {
        let bytes = format!(
            "version: 1\nrules:\n  t: {{ one_of: {{ status: {{ values: [todo, '{value}'] }} }} }}\n"
        );
        assert_eq!(
            rule_problem(bytes.as_bytes()),
            (
                "rules.t.one_of.status.values".to_string(),
                RuleProblem::Member {
                    value: value.to_string(),
                    problem: ElementProblem::HoldsWikilink
                }
            )
        );
    }

    let plain = VaultSchema::parse(b"version: 1\nrules:\n  t:\n    one_of:\n      status: { values: ['[x]', 'a]]b', '[[', '[[]]', done], synonyms: { '[y]': 'a]]b' } }\n").unwrap();
    assert_eq!(
        plain.rule("t").unwrap().one_of().next().unwrap().1.values(),
        ["[x]", "a]]b", "[[", "[[]]", "done"]
    );
}

#[test]
fn route_validation_case_weight_and_capture_filling() {
    for route in [
        "archive/",
        "projects/norn/",
        "projects/norn/tasks/done/x/",
        "{{path.p}}/tasks/",
    ] {
        let bytes = format!(
            "version: 1\nrules:\n  t:\n    match: {{ path: '<p>/**' }}\n    allowed_paths: {{ paths: ['projects/*/tasks/*.md'], route: '{route}' }}\n"
        );
        assert_eq!(
            rule_problem(bytes.as_bytes()),
            (
                "rules.t.allowed_paths.route".to_string(),
                RuleProblem::RouteOutsideAllowedPaths
            ),
            "{route}"
        );
    }
    for route in ["projects/norn/tasks/", "projects/{{path.p}}/tasks/"] {
        let bytes = format!(
            "version: 1\nrules:\n  t:\n    match: {{ path: 'projects/<p>/**' }}\n    allowed_paths: {{ paths: ['projects/*/tasks/*.md'], route: '{route}' }}\n"
        );
        VaultSchema::parse(bytes.as_bytes()).unwrap();
    }

    // Route case mismatch is refused; matching case loads.
    assert_eq!(
        rule_problem(b"version: 1\nrules:\n  r: { allowed_paths: { paths: ['notes/**'], route: 'Notes/' } }\n"),
        ("rules.r.allowed_paths.route".to_string(), RuleProblem::RouteOutsideAllowedPaths)
    );
    VaultSchema::parse(
        b"version: 1\nrules:\n  r: { allowed_paths: { paths: ['notes/**'], route: 'notes/' } }\n",
    )
    .unwrap();
    // Repeated capture tokens are judged independently at read time.
    VaultSchema::parse(b"version: 1\nrules:\n  r:\n    match: { path: '<p>/**' }\n    allowed_paths: { paths: ['red/blue/*.md'], route: '{{path.p}}/{{path.p}}/' }\n").unwrap();

    // Folder/character/clock-colon route refusals + slugged control.
    for (route, expected) in [
        ("tasks", RuleProblem::RouteNamesNoPlace),
        ("tasks/a.txt", RuleProblem::RouteNamesNoPlace),
        ("/tasks/", RuleProblem::RoutePath(PathProblem::Absolute)),
        ("a/../b/", RuleProblem::RoutePath(PathProblem::DotSegment)),
        ("a//b/", RuleProblem::RoutePath(PathProblem::EmptySegment)),
        ("a:b/", RuleProblem::RouteCharacter { character: ':' }),
        ("a*/", RuleProblem::RouteCharacter { character: '*' }),
        (
            "log/{{time}}/",
            RuleProblem::RouteClockWithColon {
                token: "time".to_string(),
            },
        ),
    ] {
        let bytes = format!(
            "version: 1\nrules:\n  t: {{ allowed_paths: {{ paths: ['**'], route: '{route}' }} }}\n"
        );
        assert_eq!(
            rule_problem(bytes.as_bytes()),
            ("rules.t.allowed_paths.route".to_string(), expected),
            "{route}"
        );
    }
    VaultSchema::parse(b"version: 1\nrules:\n  t: { allowed_paths: { paths: ['**'], route: 'log/{{date}}-{{time|slug}}/' } }\n").unwrap();

    // Route capture filling refuses unsafe colon and empty-after-slug captures.
    let fill_schema = VaultSchema::parse(
        b"version: 1\nrules:\n  r:\n    match: { path: '<area>/**' }\n    allowed_paths: { paths: ['*/tasks/**'], route: '{{path.area|slug}}/tasks/' }\n  s:\n    match: { path: '<area>/**' }\n    allowed_paths: { paths: ['*/tasks/**'], route: '{{path.area}}/tasks/' }\n",
    )
    .unwrap();
    let filled = |name: &str, path: &str| {
        fill_schema
            .rule(name)
            .unwrap()
            .fill_route(
                path,
                &mut || panic!("no field"),
                CaseFold::Exact,
                &mut || panic!("no clock"),
                &mut || panic!("no format"),
                &mut PathBindings::default(),
                &mut RuleWork::default(),
            )
            .unwrap()
            .map_err(|r| match r {
                FillRefusal::Unfillable(e) => e,
                other => panic!("{other}"),
            })
    };
    assert_eq!(
        filled("s", "work/a.md"),
        Ok(DocumentPath::new("work/tasks/a.md").unwrap())
    );
    assert!(matches!(
        filled("s", "a:b/a.md"),
        Err(FillError::UnsafeValue {
            problem: UnsafeValue::Colon,
            ..
        })
    ));
    assert!(matches!(
        filled("r", "!!!/a.md"),
        Err(FillError::UnsafeValue {
            problem: UnsafeValue::Empty,
            ..
        })
    ));

    // Route weight past PLACEMENT_CEILING is refused without walking.
    let route = "a/".repeat(50);
    let heavy = format!("{}b/*.md", "**/".repeat(20_000));
    let started = std::time::Instant::now();
    let (at, problem) = rule_problem(format!("version: 1\nrules:\n  r: {{ allowed_paths: {{ paths: ['{heavy}'], route: '{route}' }} }}\n").as_bytes());
    let route_weight = u64::try_from(route.len() + "*.md".len() + 1).unwrap();
    let paths_weight = u64::try_from(heavy.len() + 1).unwrap();
    assert_eq!(
        (at.as_str(), problem),
        (
            "rules.r.allowed_paths.route",
            RuleProblem::RouteWeight {
                weight: route_weight * paths_weight
            }
        )
    );
    assert!(route_weight * paths_weight > PLACEMENT_CEILING);
    let light = format!("{}*.md", "**/".repeat(100));
    VaultSchema::parse(format!("version: 1\nrules:\n  r: {{ allowed_paths: {{ paths: ['{light}'], route: '{route}' }} }}\n").as_bytes()).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn forbidden_rename_self_and_duplicate_target_refusals() {
    assert_eq!(
        rule_problem(b"version: 1\nrules:\n  t: { forbidden: { due_date: { rename_to: deadline }, deadline: remove } }\n"),
        ("rules.t.forbidden.due_date.rename_to".to_string(), RuleProblem::RenameOntoForbidden { target: "deadline".to_string() })
    );
    assert_eq!(
        rule_problem(b"version: 1\nrules:\n  t: { forbidden: { a: { rename_to: a } } }\n").1,
        RuleProblem::RenameOntoForbidden {
            target: "a".to_string()
        }
    );
    assert_eq!(
        rule_problem(b"version: 1\nrules:\n  t: { forbidden: { due_date: { rename_to: due }, deadline: { rename_to: due } } }\n"),
        ("rules.t.forbidden.due_date.rename_to".to_string(), RuleProblem::RenameTwice { target: "due".to_string(), other: "deadline".to_string() })
    );
    VaultSchema::parse(b"version: 1\nrules:\n  t: { forbidden: { due_date: { rename_to: due } } }\n  u: { match: { frontmatter: { kind: x } }, forbidden: { due: remove } }\n").unwrap();
}

#[test]
fn placement_ceiling_single_co_selecting_and_disjoint_selectors() {
    let length = usize::try_from(PLACEMENT_CEILING).unwrap();
    let over = format!(
        "version: 1\nrules:\n  wide: {{ allowed_paths: {{ paths: ['{}'] }} }}\n",
        glob_of("a", length)
    );
    let err = refused(over.as_bytes());
    assert_eq!(
        err,
        VaultSchemaError::PlacementCeiling {
            rule: "wide".to_string(),
            rules: vec!["wide".to_string()],
            weight: PLACEMENT_CEILING + 1
        }
    );
    assert!(err.to_string().contains("`wide`"));
    VaultSchema::parse(
        format!(
            "version: 1\nrules:\n  wide: {{ allowed_paths: {{ paths: ['{}'] }} }}\n",
            glob_of("a", length - 1)
        )
        .as_bytes(),
    )
    .unwrap();

    let mut three = String::from("version: 1\nrules:\n");
    for (name, area) in [("alpha", "a"), ("beta", "b"), ("gamma", "c")] {
        three.push_str(&format!(
            "  {name}: {{ match: {{ path: '{area}/**' }}, allowed_paths: {{ paths: ['{}'] }} }}\n",
            glob_of("**", 100)
        ));
    }
    assert_eq!(
        refused(three.as_bytes()),
        VaultSchemaError::PlacementCeiling {
            rule: "alpha".to_string(),
            rules: vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()],
            weight: 101 * 101 * 101
        }
    );

    // Disjoint single-shaped selectors load; unshaped or list-shaped are weighed together.
    let single_50 =
        VaultSchema::parse(disjoint_rules("{ type: text, shape: single }").as_bytes()).unwrap();
    assert_eq!(single_50.rules().count(), 50);
    assert!(single_50.rules().all(|r| r.placement_weight() == 1000));
    for decl in ["{ type: text }", "{ type: text, shape: list }"] {
        assert!(
            matches!(refused(disjoint_rules(decl).as_bytes()), VaultSchemaError::PlacementCeiling { rule, rules, .. } if rule == "r00" && rules.len() == 50)
        );
    }

    let single_12 =
        VaultSchema::parse(twelve_kind_rules("{ type: text, shape: single }").as_bytes()).unwrap();
    assert_eq!(single_12.rules().count(), 12);
    assert!(matches!(
        refused(twelve_kind_rules("{ type: text }").as_bytes()),
        VaultSchemaError::PlacementCeiling { rule, rules, weight } if rule == "a" && rules.len() == 12 && weight == 3u64.pow(12)
    ));
}

#[test]
fn static_conflicts_required_forbidden_and_selector_normalization() {
    let err = refused(b"version: 1\nrules:\n  zeta: { required: { status: } }\n  alpha: { match: { frontmatter: { type: task } }, forbidden: { status: remove } }\n  middle: { match: { path: 'tasks/**' }, required: { status: } }\n");
    assert_eq!(
        err,
        VaultSchemaError::RulesConflict {
            conflict: RulesConflict::RequiredAndForbidden {
                field: "status".to_string(),
                rules: vec!["alpha".to_string(), "zeta".to_string()]
            }
        }
    );
    assert!(err.to_string().contains("`alpha`, `zeta`"));

    assert_eq!(
        conflict(b"version: 1\nrules:\n  t: { match: { frontmatter: { type: task } }, required: { status: }, forbidden: { status: } }\n"),
        RulesConflict::RequiredAndForbidden { field: "status".to_string(), rules: vec!["t".to_string()] }
    );
    assert_eq!(
        conflict(b"version: 1\nrules:\n  a: { match: { path: '**' }, required: { status: } }\n  b: { match: { frontmatter: { kind: x } }, forbidden: { status: } }\n"),
        RulesConflict::RequiredAndForbidden { field: "status".to_string(), rules: vec!["a".to_string(), "b".to_string()] }
    );

    let normal_forms: &[(&str, &str, &str, &str, bool)] = &[
        (
            "any-of order and repeats",
            "",
            "match: { frontmatter: { k: [a, b] } }",
            "match: { frontmatter: { k: [b, a, a] } }",
            true,
        ),
        (
            "capture names, empty frontmatter",
            "",
            "match: { path: 'p/<a>/**' }",
            "match: { path: 'p/<b>/**', frontmatter: {} }",
            true,
        ),
        (
            "number spellings",
            "  k: { type: number }",
            "match: { frontmatter: { k: 1 } }",
            "match: { frontmatter: { k: 1.0 } }",
            true,
        ),
        (
            "number set spellings",
            "  k: { type: number }",
            "match: { frontmatter: { k: [1, 2] } }",
            "match: { frontmatter: { k: [2.0, 1] } }",
            true,
        ),
        (
            "path ** is absent",
            "",
            "match: { frontmatter: { k: v }, path: '**' }",
            "match: { frontmatter: { k: v } }",
            true,
        ),
        (
            "tag fold and marker",
            "  area: { type: tags }",
            "match: { frontmatter: { area: Foo } }",
            "match: { frontmatter: { area: '#foo' } }",
            true,
        ),
        (
            "tags carrier fold",
            "",
            "match: { frontmatter: { tags: Project } }",
            "match: { frontmatter: { tags: project } }",
            true,
        ),
        (
            "excluded globs as set",
            "",
            "exclude: { path: ['x/**', 'y/**'] }",
            "exclude: { path: ['y/**', 'x/**', 'x/**'] }",
            true,
        ),
        (
            "selectorless ** and empty exclude",
            "",
            "match: { path: '**' }, exclude: { path: [] }",
            "match: { frontmatter: {} }",
            true,
        ),
        (
            "subset is not identical",
            "",
            "match: { frontmatter: { k: a } }",
            "match: { frontmatter: { k: [a, b] } }",
            false,
        ),
        (
            "capture is not star",
            "",
            "match: { path: 'p/<a>/**' }",
            "match: { path: 'p/*/**' }",
            false,
        ),
    ];
    for (name, fields, left, right, identical) in normal_forms {
        let bytes = format!(
            "version: 1\nfields:\n  zz: {{ type: text }}\n{fields}\nrules:\n  ra: {{ {left}, required: {{ x: }} }}\n  rb: {{ {right}, forbidden: {{ x: }} }}\n"
        );
        let read = VaultSchema::parse(bytes.as_bytes());
        assert_eq!(
            matches!(read, Err(VaultSchemaError::RulesConflict { .. })),
            *identical,
            "{name}: {read:?}"
        );
    }
}

#[test]
fn static_conflicts_placement_and_empty_one_of() {
    assert_eq!(
        conflict(b"version: 1\nrules:\n  b: { match: { frontmatter: { type: task } }, allowed_paths: { paths: ['tasks/**'] } }\n  a: { allowed_paths: { paths: ['notes/**', 'journal/*.md'] } }\n"),
        RulesConflict::DisjointPlacement { rules: vec!["a".to_string(), "b".to_string()] }
    );
    VaultSchema::parse(b"version: 1\nrules:\n  b: { match: { frontmatter: { type: task } }, allowed_paths: { paths: ['Tasks/*.md'] } }\n  a: { allowed_paths: { paths: ['tasks/**', 'notes/**'] } }\n").unwrap();

    for allowed in ["'*.txt'", "shared", "'area/../*.md'"] {
        let bytes = format!(
            "version: 1\nrules:\n  q: {{ match: {{ frontmatter: {{ kind: x }} }}, allowed_paths: {{ paths: ['**'] }} }}\n  r: {{ match: {{ frontmatter: {{ kind: x }} }}, allowed_paths: {{ paths: [{allowed}] }} }}\n"
        );
        let err = refused(bytes.as_bytes());
        assert_eq!(
            err,
            VaultSchemaError::RulesConflict {
                conflict: RulesConflict::DisjointPlacement {
                    rules: vec!["r".to_string()]
                }
            }
        );
        assert!(
            err.to_string()
                .contains("the allowed paths of the rule `r` admit no document path")
        );
    }
    VaultSchema::parse(b"version: 1\nrules:\n  r: { match: { frontmatter: { kind: x } }, allowed_paths: { paths: ['*.txt', 'shared', 'notes/*.md'] } }\n").unwrap();

    for (left, right) in [
        ("['a/*.md', 'shared']", "['b/*.md', 'shared']"),
        ("['a/.?/x.md']", "['a/?./x.md']"),
    ] {
        let bytes = format!(
            "version: 1\nrules:\n  left: {{ allowed_paths: {{ paths: {left} }} }}\n  right: {{ allowed_paths: {{ paths: {right} }} }}\n"
        );
        assert_eq!(
            conflict(bytes.as_bytes()),
            RulesConflict::DisjointPlacement {
                rules: vec!["left".to_string(), "right".to_string()]
            }
        );
    }

    assert_eq!(
        conflict(b"version: 1\nrules:\n  b: { one_of: { status: { values: [todo] } } }\n  a: { match: { frontmatter: { type: task } }, one_of: { status: { values: [open] } } }\n  c: { match: { frontmatter: { type: task } }, required: { status: } }\n"),
        RulesConflict::EmptyOneOf { field: "status".to_string(), required: true, rules: vec!["a".to_string(), "b".to_string(), "c".to_string()] }
    );
    VaultSchema::parse(b"version: 1\nrules:\n  b: { one_of: { status: { values: [todo] } } }\n  a: { match: { frontmatter: { type: task } }, one_of: { status: { values: [open] } } }\n").unwrap();

    for (left, right) in [
        (
            "match: { frontmatter: { type: task } }",
            "match: { frontmatter: { type: note } }",
        ),
        (
            "match: { path: 'tasks/**' }",
            "match: { frontmatter: { type: task } }",
        ),
        ("match: { path: 'a/**' }", "exclude: { path: ['b/**'] }"),
        (
            "match: { frontmatter: { type: task } }",
            "match: { frontmatter: { type: task }, path: 'x/**' }",
        ),
    ] {
        let bytes = format!(
            "version: 1\nrules:\n  a: {{ {left}, required: {{ status: }}, allowed_paths: {{ paths: ['a/**'] }} }}\n  b: {{ {right}, forbidden: {{ status: }}, allowed_paths: {{ paths: ['b/**'] }} }}\n"
        );
        VaultSchema::parse(bytes.as_bytes()).unwrap();
    }
}

#[test]
fn selection_path_fold_and_defaults_fixpoint_parity() {
    let sel = VaultSchema::parse(SELECTING).unwrap();
    assert_eq!(selected(&sel, "notes/a.md", &[]), ["every"]);
    assert_eq!(selected(&sel, "projects/norn/a.md", &[]), ["area", "every"]);
    assert_eq!(selected(&sel, "projects/norn/archive/a.md", &[]), ["every"]);
    assert_eq!(selected(&sel, "projects", &[]), ["every"]);
    let area = sel.rule("area").unwrap();
    assert!(!sel.selects(
        area,
        "Projects/norn/a.md",
        &ValueMap::default(),
        CaseFold::Exact
    ));
    assert!(sel.selects(
        area,
        "Projects/norn/a.md",
        &ValueMap::default(),
        CaseFold::Ascii
    ));

    let parity = VaultSchema::parse(
        b"version: 1
fields:
  kind: { type: text, shape: single }
rules:
  area: { match: { path: 'projects/<project>/**' }, exclude: { path: ['projects/*/archive/**'] }, required: { status: { default: todo } } }
  elsewhere: { match: { path: '**' }, exclude: { path: ['projects/**'] }, required: { status: { default: done } } }
  kinded: { match: { frontmatter: { kind: task } }, required: { owner: { default: me } } }
",
    )
    .unwrap();
    let task = [("kind", text("task"))];
    for (path, entries, expected) in [
        ("projects/norn/a.md", &[][..], &["area"][..]),
        ("projects/norn/archive/a.md", &[], &[]),
        ("notes/a.md", &[], &["elsewhere"]),
        ("projects.md", &[], &["elsewhere"]),
        ("notes/a.md", &task, &["elsewhere", "kinded"]),
        ("projects/norn/a.md", &task, &["area", "kinded"]),
    ] {
        let selection = selected(&parity, path, entries);
        assert_eq!(selection, expected, "{path}");
        let breached: BTreeSet<String> = parity
            .judge(path, &frontmatter(entries), CaseFold::Exact)
            .into_findings()
            .into_iter()
            .flat_map(|f| f.rules().to_vec())
            .collect();
        assert_eq!(
            breached,
            selection.iter().cloned().collect(),
            "judge {path}"
        );
        let filled: BTreeSet<String> = parity
            .fill_rule_defaults(
                &frontmatter(entries),
                path,
                &mut || unreachable!(),
                &mut || panic!("no format"),
                CaseFold::Exact,
                &mut RuleWork::default(),
            )
            .unwrap()
            .into_iter()
            .map(|(f, _)| f)
            .collect();
        let expected_fields: BTreeSet<String> = selection
            .iter()
            .map(|r| if r == "kinded" { "owner" } else { "status" }.to_string())
            .collect();
        assert_eq!(filled, expected_fields, "defaults {path}");
    }
}

#[test]
fn frontmatter_selector_equality_and_list_shape_semantics() {
    let sel = VaultSchema::parse(SELECTING).unwrap();
    let at = "notes/a.md";
    assert!(selected(&sel, at, &[("topics", text("work"))]).contains(&"tagged".to_string()));
    assert!(selected(&sel, at, &[("topics", text("WORK"))]).contains(&"tagged".to_string()));
    assert!(!selected(&sel, at, &[("topics", text("wörk"))]).contains(&"tagged".to_string()));
    assert!(
        selected(
            &sel,
            at,
            &[("priority", AuthoredValue::float(2.0).unwrap())]
        )
        .contains(&"urgent".to_string())
    );
    assert!(selected(&sel, at, &[("priority", text("1"))]).contains(&"urgent".to_string()));
    assert!(
        !selected(&sel, at, &[("priority", AuthoredValue::Integer(3))])
            .contains(&"urgent".to_string())
    );
    assert!(selected(&sel, at, &[("due", text("2026-10-01"))]).contains(&"dated".to_string()));
    assert!(!selected(&sel, at, &[("due", text("2026-10-02"))]).contains(&"dated".to_string()));
    assert!(selected(&sel, at, &[("type", text("chore"))]).contains(&"typed".to_string()));
    assert!(!selected(&sel, at, &[("type", text("Task"))]).contains(&"typed".to_string()));
    assert!(!selected(&sel, at, &[("type", AuthoredValue::Null)]).contains(&"typed".to_string()));
    assert!(!selected(&sel, at, &[]).contains(&"typed".to_string()));
    assert_eq!(
        sel.equality_key("topics", "Work"),
        Some(TypedValue::Text("work".to_string()))
    );
    assert_eq!(sel.equality_key("priority", "high"), None);

    // List/map under single, scalar under list, list under unshaped.
    let listed = AuthoredValue::list([text("note"), text("task")]);
    assert!(selected(&sel, at, &[("type", listed.clone())]).contains(&"typed".to_string()));
    assert!(!selected(&sel, at, &[("kind", listed)]).contains(&"kinded".to_string()));
    assert!(selected(&sel, at, &[("kind", text("task"))]).contains(&"kinded".to_string()));

    let single =
        VaultSchema::parse(twelve_kind_rules("{ type: text, shape: single }").as_bytes()).unwrap();
    assert!(
        selected(
            &single,
            "a.md",
            &[("kind", AuthoredValue::list([text("a"), text("b")]))]
        )
        .is_empty()
    );
    assert!(
        selected(
            &single,
            "a.md",
            &[("kind", AuthoredValue::list([text("a")]))]
        )
        .is_empty()
    );
    assert!(
        selected(
            &single,
            "a.md",
            &[(
                "kind",
                AuthoredValue::map([("a".to_string(), text("a"))]).unwrap()
            )]
        )
        .is_empty()
    );
    assert_eq!(selected(&single, "a.md", &[("kind", text("a"))]), ["a"]);

    let list_key = VaultSchema::parse(b"version: 1\nfields:\n  kind: { type: text, shape: list }\nrules:\n  a: { match: { frontmatter: { kind: a } } }\n  b: { match: { frontmatter: { kind: b } } }\n").unwrap();
    assert!(selected(&list_key, "a.md", &[("kind", text("a"))]).is_empty());
    assert_eq!(
        selected(
            &list_key,
            "a.md",
            &[("kind", AuthoredValue::list([text("a")]))]
        ),
        ["a"]
    );

    let unshaped = VaultSchema::parse(b"version: 1\nfields:\n  kind: { type: text }\nrules:\n  a: { match: { frontmatter: { kind: a } } }\n  b: { match: { frontmatter: { kind: b } } }\n  c: { match: { frontmatter: { kind: c } } }\n").unwrap();
    assert_eq!(
        selected(
            &unshaped,
            "a.md",
            &[("kind", AuthoredValue::list([text("a"), text("c")]))]
        ),
        ["a", "c"]
    );
}

#[test]
fn tag_carrier_and_tags_type_selection_folding_and_disjointness() {
    let declared_tags = VaultSchema::parse(b"version: 1\nfields:\n  area: { type: tags }\nrules:\n  r: { match: { frontmatter: { area: foo } } }\n").unwrap();
    for w in ["Foo", "FOO", "#foo", "#Foo"] {
        assert_eq!(
            selected(&declared_tags, "a.md", &[("area", text(w))]),
            ["r"],
            "{w}"
        );
    }
    assert!(selected(&declared_tags, "a.md", &[("area", text("föo"))]).is_empty());

    let carrier = VaultSchema::parse(
        b"version: 1\nrules:\n  r: { match: { frontmatter: { tags: project } } }\n",
    )
    .unwrap();
    assert_eq!(
        selected(
            &carrier,
            "a.md",
            &[("tags", AuthoredValue::list([text("Project"), text("work")]))]
        ),
        ["r"]
    );
    assert_eq!(
        selected(&carrier, "a.md", &[("tags", text("#PROJECT"))]),
        ["r"]
    );
    assert_eq!(
        carrier.equality_key("tags", "#Project"),
        Some(TypedValue::Text("project".to_string()))
    );
    assert_eq!(
        carrier.equality_key("topic", "#Project"),
        Some(TypedValue::Text("#Project".to_string()))
    );

    let cmp = VaultSchema::parse(b"version: 1\nfields:\n  title: {type: text}\n  topics: {type: tags}\n  n: {type: number}\n  up: {type: link}\n").unwrap();
    assert!(cmp.compares_as_text("title") && cmp.compares_as_text("topic"));
    for f in ["tags", "topics", "n", "up"] {
        assert!(!cmp.compares_as_text(f), "{f}");
    }

    // Disjointness reads the tag fold.
    let heavy = |name: &str, value: &str| {
        format!(
            "  {name}: {{ match: {{ frontmatter: {{ tags: {value} }} }}, allowed_paths: {{ paths: ['{}'] }} }}\n",
            glob_of(name, 999)
        )
    };
    let two = |fields: &str, left: &str, right: &str| {
        format!(
            "version: 1\nfields:\n{fields}\nrules:\n{}{}",
            heavy("left", left),
            heavy("right", right)
        )
    };
    for fields in [
        "  tags: { shape: single }",
        "  tags: { type: tags, shape: single }",
    ] {
        assert!(
            matches!(refused(two(fields, "a", "A").as_bytes()), VaultSchemaError::PlacementCeiling { rules, .. } if rules.len() == 2)
        );
        VaultSchema::parse(two(fields, "a", "b").as_bytes()).unwrap();
    }
    assert!(
        matches!(refused(two("  other: { type: text }", "a", "b").as_bytes()), VaultSchemaError::PlacementCeiling { rules, .. } if rules.len() == 2)
    );
}

#[test]
fn combined_constraint_and_runtime_conflicts() {
    let s = VaultSchema::parse(
        b"version: 1
rules:
  wide: { required: { status: }, one_of: { status: { values: [todo, doing, done] } }, max_length: { title: 80 }, allowed_paths: { paths: ['**'] } }
  task: { severity: error, match: { frontmatter: { type: task } }, forbidden: { scratch: remove }, one_of: { status: { values: [done, todo, open] } }, max_length: { title: 40 }, allowed_paths: { paths: ['tasks/**'] } }
",
    )
    .unwrap();
    let rules = s.selecting_rules(
        "tasks/a.md",
        &frontmatter(&[("type", text("task"))]),
        CaseFold::Exact,
        &mut RuleWork::default(),
    );
    let combined = s.combined(&rules);
    assert_eq!(
        combined
            .rules()
            .iter()
            .map(|r| r.name())
            .collect::<Vec<_>>(),
        ["task", "wide"]
    );
    assert_eq!(combined.severity(), Severity::Error);
    let status = combined.field("status").unwrap();
    assert!(status.is_required());
    let intersection = status.one_of().unwrap();
    assert_eq!(intersection.members().collect::<Vec<_>>(), ["done", "todo"]);
    assert!(
        intersection.admits(&TypedValue::Text("todo".to_string()))
            && !intersection.admits(&TypedValue::Text("doing".to_string()))
    );
    assert!(combined.field("scratch").unwrap().is_forbidden());
    assert_eq!(
        combined.field("title").and_then(|t| t.max_length()),
        Some(40)
    );
    let mut work = RuleWork::default();
    assert!(combined.admits_path("tasks/a.md", CaseFold::Exact, &mut work));
    assert!(!combined.admits_path("notes/a.md", CaseFold::Exact, &mut work));
    assert!(combined.conflicts(CaseFold::Exact).is_empty());
    assert_eq!(
        s.combined(&[s.rule("wide").unwrap()]).severity(),
        Severity::Warning
    );

    let conflicting = VaultSchema::parse(
        b"version: 1
rules:
  a: { match: { frontmatter: { type: task } }, one_of: { status: { values: [todo] } }, allowed_paths: { paths: ['tasks/**'] } }
  b: { match: { path: 'notes/**' }, one_of: { status: { values: [open] } }, forbidden: { title: }, allowed_paths: { paths: ['notes/**'] } }
  c: { match: { frontmatter: { kind: x } }, required: { title: } }
",
    )
    .unwrap();
    let all: Vec<_> = conflicting.rules().collect();
    assert_eq!(
        conflicting.combined(&all).conflicts(CaseFold::Exact),
        [
            RulesConflict::EmptyOneOf {
                field: "status".to_string(),
                required: false,
                rules: vec!["a".to_string(), "b".to_string()]
            },
            RulesConflict::RequiredAndForbidden {
                field: "title".to_string(),
                rules: vec!["b".to_string(), "c".to_string()]
            },
            RulesConflict::DisjointPlacement {
                rules: vec!["a".to_string(), "b".to_string()]
            },
        ]
    );
}

#[test]
fn rule_defaults_and_routes_read_filter_chains() {
    for (route, token) in [
        ("log/{{now|upper}}/", "now|upper"),
        ("log/{{time | unsep}}/", "time|unsep"),
    ] {
        let bytes = format!(
            "version: 1\nrules:\n  t: {{ allowed_paths: {{ paths: ['**'], route: '{route}' }} }}\n"
        );
        assert_eq!(
            rule_problem(bytes.as_bytes()).1,
            RuleProblem::RouteClockWithColon {
                token: token.to_string()
            },
            "{route}"
        );
    }
    assert!(matches!(
        rule_problem(
            b"version: 1\nrules:\n  t: { required: { a: { default: '{{date|slugify}}' } } }\n"
        )
        .1,
        RuleProblem::Template(TemplateError::UnknownFilter { .. })
    ));

    let schema = VaultSchema::parse(
        b"version: 1\nrules:\n  r:\n    match: { path: '<area>/**' }\n    required:\n      area: { default: '{{path.area | unsep | titlecase}}' }\n      meta: { default: ['{{path.area|upper}}'] }\n    allowed_paths: { paths: ['*/tasks/**'], route: '{{path.area|strip_date_prefix|lower}}/tasks/' }\n",
    )
    .unwrap();
    let rule = schema.rule("r").unwrap();
    let path = "2026-05-17-My_Area/a.md";
    let mut clock = || panic!("no clock");
    let mut bindings = PathBindings::default();
    let mut work = RuleWork::default();
    for (field, expected) in [
        ("area", AuthoredValue::string("2026 05 17 My Area")),
        (
            "meta",
            AuthoredValue::list([AuthoredValue::string("2026-05-17-MY_AREA")]),
        ),
    ] {
        let default = rule
            .fill_default(
                field,
                path,
                CaseFold::Exact,
                &mut clock,
                &mut || panic!("no format"),
                &mut bindings,
                &mut work,
            )
            .unwrap();
        assert!(matches!(default, Ok(value) if value == expected), "{field}");
    }
    assert!(matches!(
        rule.fill_route(
            path,
            &mut || panic!("no field"),
            CaseFold::Exact,
            &mut clock,
            &mut || panic!("no format"),
            &mut bindings,
            &mut work
        ),
        Some(Ok(to)) if to.as_str() == "my_area/tasks/a.md"
    ));
    assert!(matches!(
        rule.fill_route(
            "2026-05-17-/a.md",
            &mut || panic!("no field"),
            CaseFold::Exact,
            &mut clock,
            &mut || panic!("no format"),
            &mut PathBindings::default(),
            &mut work
        ),
        Some(Err(FillRefusal::Unfillable(FillError::UnsafeValue {
            problem: UnsafeValue::Empty,
            ..
        })))
    ));
}

#[test]
fn the_refusal_of_a_title_in_a_rule_lists_what_is_allowed() {
    // A route's own refusal is held in `routes`.
    let schema = "version: 1\nrules:\n  t: { required: { status: { default: '{{title}}' } } }\n";
    {
        let error = VaultSchema::parse(schema.as_bytes()).expect_err("title is refused");
        let message = error.to_string();
        assert!(
            message.ends_with(
                "holds `{{title}}`, and a rule's default admits only `{{now}}`, `{{date}}`, `{{time}}` and `{{path.NAME}}`"
            ),
            "{message}"
        );
    }
}
