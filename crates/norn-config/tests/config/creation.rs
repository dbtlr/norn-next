//! Creation rules and the inbox: the schema sections that say how a new
//! document is made.

use norn_config::schema::{
    CreationProblem, Template, TemplateError, VaultSchema, VaultSchemaError,
};
use norn_wire::{AuthoredValue, PathProblem, ValueMap};

const CREATING: &[u8] = b"version: 1
creatable:
  task:
    target: \"tasks/{{var.project}}-{{seq}}.md\"
    variables: [project, title]
    frontmatter_defaults:
      status: todo
      created: \"{{now}}\"
      rank: 3
      meta:
        owner: \"{{var.project|slug}}\"
        tags: [work, \"{{date}}\"]
    body: \"# {{var.title}}\\n\"
  note:
    target: \"notes/{{date}}.md\"
inbox:
  target: \"inbox/{{date}}-{{seq}}.md\"
";

fn map(entries: Vec<(&str, AuthoredValue)>) -> AuthoredValue {
    AuthoredValue::map(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value)),
    )
    .expect("each key once")
}

fn creation_refusal(bytes: &[u8]) -> (String, CreationProblem, String) {
    let error = VaultSchema::parse(bytes).expect_err("a refused creation section");
    let message = error.to_string();
    let VaultSchemaError::Creation { at, problem } = error else {
        panic!("not a creation refusal: {message}");
    };
    (at, problem, message)
}

fn task_targeting(target: &str) -> Vec<u8> {
    format!("version: 1\ncreatable:\n  task:\n    target: \"{target}\"\n    variables: [project]\n")
        .into_bytes()
}

fn task_with(extra: &str) -> Vec<u8> {
    format!(
        "version: 1\ncreatable:\n  task:\n    target: \"tasks/{{{{seq}}}}.md\"\n    variables: [project]\n{extra}"
    )
    .into_bytes()
}

#[test]
fn schema_reads_creation_rules_inbox_absent_and_no_rederive() {
    let schema = VaultSchema::parse(CREATING).unwrap();
    assert!(!schema.rederives_documents());
    assert_eq!(
        schema
            .creation_rules()
            .map(|r| r.name())
            .collect::<Vec<_>>(),
        ["note", "task"]
    );

    let task = schema.creation_rule("task").unwrap();
    assert_eq!(task.target().as_str(), "tasks/{{var.project}}-{{seq}}.md");
    assert_eq!(task.variables(), ["project", "title"]);
    assert_eq!(task.body().map(|b| b.as_str()), Some("# {{var.title}}\n"));
    let AuthoredValue::Map(expected) = map(vec![
        ("status", AuthoredValue::string("todo")),
        ("created", AuthoredValue::string("{{now}}")),
        ("rank", AuthoredValue::Integer(3)),
        (
            "meta",
            map(vec![
                ("owner", AuthoredValue::string("{{var.project|slug}}")),
                (
                    "tags",
                    AuthoredValue::list([
                        AuthoredValue::string("work"),
                        AuthoredValue::string("{{date}}"),
                    ]),
                ),
            ]),
        ),
    ]) else {
        unreachable!()
    };
    assert_eq!(task.frontmatter_defaults(), expected);

    let note = schema.creation_rule("note").unwrap();
    assert_eq!(note.target().as_str(), "notes/{{date}}.md");
    assert!(note.variables().is_empty() && note.body().is_none());
    assert_eq!(note.frontmatter_defaults(), ValueMap::default());
    assert_eq!(
        schema.inbox().map(|i| i.target().as_str()),
        Some("inbox/{{date}}-{{seq}}.md")
    );

    let bare = VaultSchema::parse(b"version: 1\n").unwrap();
    assert_eq!(bare.creation_rules().count(), 0);
    assert!(bare.creation_rule("task").is_none() && bare.inbox().is_none());
}

#[test]
fn unknown_keys_duplicate_and_invalid_rule_names_and_missing_target() {
    for (bytes, section, key) in [
        (task_with("    templat: x\n"), "creatable.task", "templat"),
        (
            b"version: 1\ninbox:\n  target: \"inbox/{{seq}}.md\"\n  variables: [x]\n".to_vec(),
            "inbox",
            "variables",
        ),
    ] {
        let error = VaultSchema::parse(&bytes).unwrap_err();
        let VaultSchemaError::UnknownKey {
            section: refused,
            key: refused_key,
            ..
        } = &error
        else {
            panic!("{error}");
        };
        assert_eq!((refused.as_str(), refused_key.as_str()), (section, key));
    }

    let dup = VaultSchema::parse(
        b"version: 1\ncreatable:\n  task:\n    target: \"a/{{seq}}.md\"\n  task:\n    target: \"b/{{seq}}.md\"\n",
    )
    .unwrap_err();
    assert!(matches!(&dup, VaultSchemaError::NotYaml { message } if message.contains("duplicate")));

    let (at, problem, message) = creation_refusal(
        b"version: 1\ncreatable:\n  \"my task\":\n    target: \"tasks/{{seq}}.md\"\n",
    );
    assert_eq!(at, "creatable");
    assert_eq!(
        problem,
        CreationProblem::RuleName {
            name: "my task".to_string()
        }
    );
    assert!(message.contains("`my task`"), "{message}");

    let missing_target =
        VaultSchema::parse(b"version: 1\ncreatable:\n  task:\n    variables: [x]\n").unwrap_err();
    assert_eq!(
        missing_target,
        VaultSchemaError::Section {
            at: "creatable.task.target".to_string(),
            wanted: "a target path",
            found: "absent".to_string(),
        }
    );
}

#[test]
fn target_path_structural_refusals_and_controls() {
    for (target, expected) in [
        ("tasks/{{seq}}.txt", CreationProblem::NotMarkdown),
        ("tasks/{{seq}}", CreationProblem::NotMarkdown),
        ("tasks/{{var.project}}", CreationProblem::NotMarkdown),
        ("tasks/.md", CreationProblem::FileNameEmpty),
        (
            "/tasks/{{seq}}.md",
            CreationProblem::Path(PathProblem::Absolute),
        ),
        (
            "../tasks/{{seq}}.md",
            CreationProblem::Path(PathProblem::DotSegment),
        ),
        (
            "tasks/../../{{seq}}.md",
            CreationProblem::Path(PathProblem::DotSegment),
        ),
        (
            "./tasks/{{seq}}.md",
            CreationProblem::Path(PathProblem::DotSegment),
        ),
        (
            "tasks//{{seq}}.md",
            CreationProblem::Path(PathProblem::EmptySegment),
        ),
        ("tasks/", CreationProblem::Path(PathProblem::EmptySegment)),
        ("", CreationProblem::Path(PathProblem::Empty)),
        (
            "tasks\\\\{{seq}}.md",
            CreationProblem::Path(PathProblem::Backslash),
        ),
    ] {
        let (at, problem, message) = creation_refusal(&task_targeting(target));
        assert_eq!(
            (at.as_str(), problem),
            ("creatable.task.target", expected),
            "{target}"
        );
        if target == "/tasks/{{seq}}.md" {
            assert_eq!(
                message,
                "`creatable.task.target` names no document path: it is absolute, and a vault path is relative to the vault root"
            );
        }
    }

    for valid in ["tasks/..x/{{seq}}.md", "tasks/{{var.project}}../{{seq}}.md"] {
        VaultSchema::parse(&task_targeting(valid)).expect(valid);
    }
}

#[test]
fn target_colon_clock_and_store_path_refusals_and_controls() {
    for target in ["C:/x.md", "C:x.md", "x/a:b.md"] {
        assert_eq!(
            creation_refusal(&task_targeting(target)).1,
            CreationProblem::Colon,
            "{target}"
        );
    }
    for (target, token) in [("x/{{now}}.md", "now"), ("x/{{time}}.md", "time")] {
        let (_, problem, message) = creation_refusal(&task_targeting(target));
        assert_eq!(
            problem,
            CreationProblem::ClockWithColon {
                token: token.to_string()
            }
        );
        assert!(message.contains("|slug"), "{message}");
    }
    let (at, problem, _) =
        creation_refusal(b"version: 1\ninbox:\n  target: \"in/{{now}}-{{seq}}.md\"\n");
    assert_eq!(
        (at.as_str(), problem),
        (
            "inbox.target",
            CreationProblem::ClockWithColon {
                token: "now".to_string()
            }
        )
    );

    for target in ["x/..md", "x/...md"] {
        assert_eq!(
            creation_refusal(&task_targeting(target)).1,
            CreationProblem::Path(PathProblem::DotStem),
            "{target}"
        );
    }
    for target in ["x/\\x01{{seq}}.md", "x/\\t{{seq}}.md", "x\\x7f/{{seq}}.md"] {
        assert_eq!(
            creation_refusal(&task_targeting(target)).1,
            CreationProblem::Path(PathProblem::ControlCharacter),
            "{target}"
        );
    }

    for valid in [
        "x/{{now|slug}}-{{seq}}.md",
        "x/{{time|slug}}.md",
        "x/{{date}}.md",
        "x/.a.md",
        "x/a...md",
        "x/..{{seq}}.md",
        "x/.{{var.project}}.md",
    ] {
        VaultSchema::parse(&task_targeting(valid)).expect(valid);
    }
}

#[test]
fn seq_placement_restrictions() {
    assert_eq!(
        creation_refusal(&task_targeting("tasks/{{seq}}-{{seq}}.md")).1,
        CreationProblem::SeqTwice
    );
    let (_, problem, message) = creation_refusal(&task_targeting("tasks/{{seq}}/note.md"));
    assert_eq!(problem, CreationProblem::SeqOutsideFileName);
    assert!(message.contains("{{seq}}"), "{message}");

    for (extra, at) in [
        ("    body: \"No. {{seq}}\"\n", "creatable.task.body"),
        (
            "    frontmatter_defaults:\n      id: \"{{seq}}\"\n",
            "creatable.task.frontmatter_defaults.id",
        ),
        (
            "    frontmatter_defaults:\n      meta:\n        ids: [a, \"{{seq|slug}}\"]\n",
            "creatable.task.frontmatter_defaults.meta.ids.1",
        ),
    ] {
        let (refused, problem, _) = creation_refusal(&task_with(extra));
        assert_eq!(
            (refused.as_str(), problem),
            (at, CreationProblem::SeqOutsideTarget)
        );
    }
}

#[test]
fn variable_declaration_validation() {
    for (bytes, at, name) in [
        (
            task_targeting("tasks/{{var.owner}}-{{seq}}.md"),
            "creatable.task.target",
            "owner",
        ),
        (
            task_with("    body: \"# {{var.title}}\\n\"\n"),
            "creatable.task.body",
            "title",
        ),
        (
            task_with("    frontmatter_defaults:\n      who: [\"{{var.owner|slug}}\"]\n"),
            "creatable.task.frontmatter_defaults.who.0",
            "owner",
        ),
    ] {
        let (refused, problem, message) = creation_refusal(&bytes);
        assert_eq!(
            (refused.as_str(), problem),
            (
                at,
                CreationProblem::UndeclaredVariable {
                    name: name.to_string()
                }
            )
        );
        assert!(message.contains(name), "{message}");
    }

    for name in ["1st", "a.b", "has space"] {
        let bytes = format!(
            "version: 1\ncreatable:\n  task:\n    target: \"t/{{{{seq}}}}.md\"\n    variables: [\"{name}\"]\n"
        );
        let (at, problem, _) = creation_refusal(bytes.as_bytes());
        assert_eq!(
            (at.as_str(), problem),
            (
                "creatable.task.variables",
                CreationProblem::VariableName {
                    name: name.to_string()
                }
            )
        );
    }

    let (_, problem, _) = creation_refusal(
        b"version: 1\ncreatable:\n  task:\n    target: \"t/{{seq}}.md\"\n    variables: [a, a]\n",
    );
    assert_eq!(
        problem,
        CreationProblem::VariableTwice {
            name: "a".to_string()
        }
    );
}

#[test]
fn frontmatter_default_key_validation_and_controls() {
    for (key, problem) in [
        ("\"\"", CreationProblem::EmptyDefaultKey),
        ("<<", CreationProblem::MergeDefaultKey),
        ("\"<<\"", CreationProblem::MergeDefaultKey),
        (
            "\"{{var.project}}\"",
            CreationProblem::TemplatedDefaultKey {
                key: "{{var.project}}".to_string(),
            },
        ),
    ] {
        for (extra, at) in [
            (
                format!("    frontmatter_defaults:\n      {key}: x\n"),
                "creatable.task.frontmatter_defaults",
            ),
            (
                format!("    frontmatter_defaults:\n      meta:\n        {key}: x\n"),
                "creatable.task.frontmatter_defaults.meta",
            ),
            (
                format!("    frontmatter_defaults:\n      list: [{{{key}: x}}]\n"),
                "creatable.task.frontmatter_defaults.list.0",
            ),
        ] {
            let (refused, refused_problem, _) = creation_refusal(&task_with(&extra));
            assert_eq!(
                (refused.as_str(), refused_problem),
                (at, problem.clone()),
                "{extra}"
            );
        }
    }

    VaultSchema::parse(&task_with(
        "    frontmatter_defaults:\n      \"{a}\": x\n      \"<<a\": y\n      \"a}}\": z\n",
    ))
    .expect("keys that are field names");
}

#[test]
fn inbox_target_constraints() {
    assert_eq!(
        creation_refusal(b"version: 1\ninbox:\n  target: \"inbox/{{date}}.md\"\n").1,
        CreationProblem::InboxWithoutSeq
    );
    assert_eq!(
        creation_refusal(b"version: 1\ninbox:\n  target: \"inbox/{{var.who}}-{{seq}}.md\"\n").1,
        CreationProblem::InboxVariable {
            name: "who".to_string()
        }
    );
    let (at, problem, _) = creation_refusal(b"version: 1\ninbox:\n  target: \"../{{seq}}.md\"\n");
    assert_eq!(
        (at.as_str(), problem),
        (
            "inbox.target",
            CreationProblem::Path(PathProblem::DotSegment)
        )
    );
}

#[test]
fn template_grammar_refusals_and_valid_tokens() {
    for (body, expected) in [
        (
            "{{name}}",
            TemplateError::UnknownToken {
                token: "name".to_string(),
            },
        ),
        (
            "{{ now }}",
            TemplateError::UnknownToken {
                token: " now ".to_string(),
            },
        ),
        (
            "{{now|nope}}",
            TemplateError::UnknownFilter {
                token: "now|nope".to_string(),
                filter: "nope".to_string(),
            },
        ),
        (
            "{{date|slug|slugify}}",
            TemplateError::UnknownFilter {
                token: "date|slug|slugify".to_string(),
                filter: "slugify".to_string(),
            },
        ),
        (
            "{{var.project|}}",
            TemplateError::UnknownFilter {
                token: "var.project|".to_string(),
                filter: String::new(),
            },
        ),
        (
            "{{var.project||slug}}",
            TemplateError::UnknownFilter {
                token: "var.project||slug".to_string(),
                filter: String::new(),
            },
        ),
        (
            "{{var.project | | slug}}",
            TemplateError::UnknownFilter {
                token: "var.project | | slug".to_string(),
                filter: String::new(),
            },
        ),
        (
            "{{var.project|upper }}",
            TemplateError::UnknownFilter {
                token: "var.project|upper ".to_string(),
                filter: "upper ".to_string(),
            },
        ),
        (
            "{{var.project }}",
            TemplateError::VariableName {
                name: "project ".to_string(),
            },
        ),
        (
            "{{ var.project|slug}}",
            TemplateError::UnknownToken {
                token: " var.project|slug".to_string(),
            },
        ),
        (
            "{{var.a b}}",
            TemplateError::VariableName {
                name: "a b".to_string(),
            },
        ),
        (
            "{{path.a b}}",
            TemplateError::CaptureName {
                name: "a b".to_string(),
            },
        ),
        ("x {{date", TemplateError::Unclosed { at: 2 }),
    ] {
        let (at, problem, message) =
            creation_refusal(&task_with(&format!("    body: \"{body}\"\n")));
        assert_eq!(at, "creatable.task.body");
        assert_eq!(problem, CreationProblem::Template(expected), "{body}");
        assert!(message.starts_with("`creatable.task.body` "), "{message}");
    }

    let template =
        Template::parse("{{seq}} {{var.a_b-1}} {{now}} {{date|slug}} {{time}} }} { x }").unwrap();
    assert_eq!(template.variables().collect::<Vec<_>>(), ["a_b-1"]);
    assert_eq!(template.seq_count(), 1);
}

#[test]
fn creation_section_shape_refusals() {
    for (bytes, at, wanted) in [
        (
            b"version: 1\ncreatable: [task]\n".to_vec(),
            "creatable",
            "a mapping of rule name to rule",
        ),
        (
            b"version: 1\ninbox: inbox/\n".to_vec(),
            "inbox",
            "a mapping",
        ),
        (
            task_with("    body: [a]\n"),
            "creatable.task.body",
            "a string",
        ),
        (
            task_with("    frontmatter_defaults: [a]\n"),
            "creatable.task.frontmatter_defaults",
            "a mapping",
        ),
        (
            task_with("    frontmatter_defaults:\n      when: !custom x\n"),
            "creatable.task.frontmatter_defaults.when",
            "a frontmatter value",
        ),
        (
            task_with("    frontmatter_defaults:\n      big: 18446744073709551615\n"),
            "creatable.task.frontmatter_defaults.big",
            "an integer that fits a signed 64-bit integer",
        ),
        (
            task_with("    frontmatter_defaults:\n      odd: .nan\n"),
            "creatable.task.frontmatter_defaults.odd",
            "a finite number",
        ),
    ] {
        let error = VaultSchema::parse(&bytes).unwrap_err();
        let VaultSchemaError::Section {
            at: refused,
            wanted: refused_wanted,
            ..
        } = &error
        else {
            panic!("{error}");
        };
        assert_eq!((refused.as_str(), *refused_wanted), (at, wanted));
    }
}

#[test]
fn frontmatter_defaults_keep_their_types_and_order() {
    let schema = VaultSchema::parse(&task_with(
        "    frontmatter_defaults:\n      z: 1.5\n      a: true\n      m: ~\n      n: [2, \"{{date}}\", {k: v}]\n",
    ))
    .unwrap();
    let defaults = schema.creation_rule("task").unwrap().frontmatter_defaults();
    let expected = vec![
        ("z".to_string(), AuthoredValue::float(1.5).unwrap()),
        ("a".to_string(), AuthoredValue::Bool(true)),
        ("m".to_string(), AuthoredValue::Null),
        (
            "n".to_string(),
            AuthoredValue::list([
                AuthoredValue::Integer(2),
                AuthoredValue::string("{{date}}"),
                map(vec![("k", AuthoredValue::string("v"))]),
            ]),
        ),
    ];
    assert_eq!(defaults.entries(), expected.as_slice());
}

#[test]
fn filter_refusals_name_the_bad_filter_and_the_valid_ones() {
    let valid = [
        "slug",
        "titlecase",
        "sentencecase",
        "lower",
        "upper",
        "unsep",
        "strip_date_prefix",
    ];
    for (body, said) in [
        ("{{var.project|nope}}", "`nope`"),
        ("{{var.project|slugify}}", "`slug`, not `slugify`"),
        ("{{var.project|}}", "empty filter"),
        ("{{var.project||slug}}", "empty filter"),
    ] {
        let (_, _, message) = creation_refusal(&task_with(&format!("    body: \"{body}\"\n")));
        assert!(message.contains(body), "{message}");
        assert!(message.contains(said), "{message}");
        for filter in valid {
            assert!(message.contains(&format!("`{filter}`")), "{message}");
        }
    }
}

#[test]
fn a_clock_token_stands_in_a_target_only_where_its_chain_slugs() {
    for (target, token) in [
        ("x/{{now|upper}}.md", "now|upper"),
        ("x/{{time | unsep | titlecase}}.md", "time|unsep|titlecase"),
        ("x/{{time|strip_date_prefix}}.md", "time|strip_date_prefix"),
    ] {
        let (_, problem, message) = creation_refusal(&task_targeting(target));
        assert_eq!(
            problem,
            CreationProblem::ClockWithColon {
                token: token.to_string()
            },
            "{target}"
        );
        assert!(
            message.contains(&format!("{{{{{token}|slug}}}}")),
            "{message}"
        );
    }
    for target in [
        "x/{{now|upper|slug}}.md",
        "x/{{time|slug|upper}}.md",
        "x/{{date|unsep}}.md",
    ] {
        VaultSchema::parse(&task_targeting(target)).expect(target);
    }
}

#[test]
fn a_target_cannot_hold_the_title_it_would_name() {
    let message = |at: &str| {
        format!(
            "`{at}` holds `{{{{title}}}}`, which is the file's own name, and a file cannot be named after its own name; a creation rule takes a title from the caller as `{{{{var.title}}}}`"
        )
    };
    for (bytes, at, token) in [
        (
            task_targeting("{{title}}.md"),
            "creatable.task.target",
            "title",
        ),
        (
            task_targeting("{{title|slug}}/x.md"),
            "creatable.task.target",
            "title|slug",
        ),
        (
            b"version: 1\ninbox:\n  target: \"inbox/{{title}}-{{seq}}.md\"\n".to_vec(),
            "inbox.target",
            "title",
        ),
    ] {
        let (refused_at, problem, said) = creation_refusal(&bytes);
        assert_eq!(refused_at, at);
        assert_eq!(
            problem,
            CreationProblem::TitleInTarget {
                token: token.to_string()
            }
        );
        if token == "title" {
            assert_eq!(said, message(at));
        }
    }
}

#[test]
fn the_unknown_token_refusal_lists_title() {
    let (_, _, message) = creation_refusal(&task_with("    body: \"{{name}}\"\n"));
    assert!(message.contains("`{{title}}`"), "{message}");
}
