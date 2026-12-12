//! Filling a creation rule's templates: tokens, slugging, target path safety,
//! sequence slots, frontmatter defaults, and timestamp bounds.

use std::collections::BTreeMap;

use norn_config::schema::{
    FillError, LocalTimestamp, NotALocalTimestamp, Template, TemplateValues, UnsafeValue,
    VaultSchema,
};
use norn_wire::{AuthoredValue, DocumentPath, PathProblem, ValueMap};

fn evening() -> LocalTimestamp {
    LocalTimestamp::new(2026, 10, 1, 19, 0, 5, 120).expect("a local timestamp")
}

fn values(variables: &[(&str, &str)]) -> TemplateValues {
    TemplateValues::new(
        variables
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect::<BTreeMap<_, _>>(),
        evening(),
    )
}

fn filled(source: &str, values: &TemplateValues) -> Result<String, FillError> {
    Template::parse(source).expect("a template").fill(values)
}

fn task(target: &str) -> VaultSchema {
    VaultSchema::parse(
        format!(
            "version: 1\ncreatable:\n  task:\n    target: \"{target}\"\n    variables: [project]\n"
        )
        .as_bytes(),
    )
    .expect("a schema with a task rule")
}

fn filled_target(target: &str, values: &TemplateValues) -> Result<String, FillError> {
    task(target)
        .creation_rule("task")
        .unwrap()
        .target()
        .fill(values)
        .map(|path| path.as_str().to_string())
}

fn map(entries: Vec<(&str, AuthoredValue)>) -> AuthoredValue {
    AuthoredValue::map(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value)),
    )
    .expect("each key once")
}

#[test]
fn tokens_offsets_and_seq_filling() {
    let vals = values(&[("title", "Plan the week")]).with_seq(42);
    for (source, expected) in [
        ("{{now}}", "2026-10-01T19:00:05+02:00"),
        ("{{date}}", "2026-10-01"),
        ("{{time}}", "19:00"),
        ("{{seq}}", "42"),
        ("{{var.title}}", "Plan the week"),
        (
            "# {{var.title}} ({{date}} {{time}})\n",
            "# Plan the week (2026-10-01 19:00)\n",
        ),
        ("no tokens at all }}", "no tokens at all }}"),
    ] {
        assert_eq!(filled(source, &vals).as_deref(), Ok(expected), "{source}");
    }

    for (offset, expected) in [
        (-330, "2026-01-02T03:04:05-05:30"),
        (0, "2026-01-02T03:04:05+00:00"),
        (765, "2026-01-02T03:04:05+12:45"),
    ] {
        let at = LocalTimestamp::new(2026, 1, 2, 3, 4, 5, offset).unwrap();
        let tv = TemplateValues::new(BTreeMap::new(), at);
        assert_eq!(filled("{{now}}", &tv).as_deref(), Ok(expected));
        assert_eq!(
            filled("{{date}} {{time}}", &tv).as_deref(),
            Ok("2026-01-02 03:04")
        );
    }

    for (seq, expected) in [(0, "0"), (7, "7"), (1000, "1000")] {
        assert_eq!(
            filled("{{seq}}", &values(&[]).with_seq(seq)).as_deref(),
            Ok(expected)
        );
    }
}

#[test]
fn slug_filter_ascii_unicode_combining_marks_empty_and_all_tokens() {
    for (title, expected) in [
        ("Plan the week", "plan-the-week"),
        ("  Hello,   World!  ", "hello-world"),
        ("Ünïcode — Straße 42", "ünïcode-straße-42"),
        ("日本語 テキスト", "日本語-テキスト"),
        ("a/b\\c..d", "a-b-c-d"),
        ("ALL CAPS", "all-caps"),
        ("already-a-slug", "already-a-slug"),
        ("cafe\u{301}", "café"),
        ("café", "café"),
        ("Cafe\u{301} Noir", "café-noir"),
        ("हिन्दी", "हिन्दी"),
        ("हिन्दी भाषा", "हिन्दी-भाषा"),
        ("İstanbul", "i\u{307}stanbul"),
        ("a \u{301}b", "a-b"),
        ("\u{301}a", "a"),
    ] {
        assert_eq!(
            filled("{{var.title|slug}}", &values(&[("title", title)])).as_deref(),
            Ok(expected),
            "{title}"
        );
    }

    assert_eq!(
        filled("[{{var.title|slug}}]", &values(&[("title", " !?— ")])).as_deref(),
        Ok("[]")
    );
    assert_eq!(
        filled(
            "{{now|slug}} {{date|slug}} {{time|slug}} {{seq|slug}}",
            &values(&[]).with_seq(3)
        )
        .as_deref(),
        Ok("2026-10-01t19-00-05-02-00 2026-10-01 19-00 3")
    );
}

#[test]
fn missing_variable_missing_seq_and_unrestricted_body() {
    assert_eq!(
        filled("# {{var.title}}", &values(&[("project", "norn")])),
        Err(FillError::MissingVariable {
            name: "title".to_string()
        })
    );
    assert_eq!(filled("{{seq}}", &values(&[])), Err(FillError::NoSeq));
    assert_eq!(
        filled(
            "{{var.a}}|{{var.b}}|{{var.c}}",
            &values(&[("a", "../x/y"), ("b", ""), ("c", "\\")])
        )
        .as_deref(),
        Ok("../x/y||\\")
    );
}

#[test]
fn target_filling_and_safe_dot_controls() {
    assert_eq!(
        filled_target(
            "tasks/{{var.project|slug}}/{{date}}-{{seq}}.md",
            &values(&[("project", "Norn Core")]).with_seq(12)
        )
        .as_deref(),
        Ok("tasks/norn-core/2026-10-01-12.md")
    );
    assert_eq!(
        filled_target("tasks/{{var.project}}.md", &values(&[("project", "v1..2")])).as_deref(),
        Ok("tasks/v1..2.md")
    );
    assert_eq!(
        filled_target(
            "tasks/{{var.project|slug}}.md",
            &values(&[("project", "a/b")])
        )
        .as_deref(),
        Ok("tasks/a-b.md")
    );
}

#[test]
fn target_refuses_unsafe_values_colons_and_dot_joining() {
    for (target, project, unsafe_value) in [
        ("tasks/{{var.project}}.md", "a/b", UnsafeValue::Separator),
        ("tasks/{{var.project}}.md", "a\\b", UnsafeValue::Separator),
        ("tasks/{{var.project}}/x.md", "..", UnsafeValue::DotSegment),
        ("tasks/{{var.project}}/x.md", ".", UnsafeValue::DotSegment),
        ("tasks/{{var.project}}.md", "", UnsafeValue::Empty),
        ("tasks/{{var.project|slug}}.md", "?!", UnsafeValue::Empty),
        ("..{{var.project}}/x.md", "", UnsafeValue::Empty),
        ("tasks/{{var.project}}.md", "a:b", UnsafeValue::Colon),
        ("tasks/{{var.project}}.md", "C:", UnsafeValue::Colon),
        ("tasks/{{var.project}}.md", ":", UnsafeValue::Colon),
    ] {
        let refused = filled_target(target, &values(&[("project", project)])).unwrap_err();
        let FillError::UnsafeValue {
            token,
            value,
            problem,
        } = &refused
        else {
            panic!("{refused}");
        };
        assert_eq!(problem, &unsafe_value, "{target} / {project:?}");
        assert!(token.starts_with("var.project"), "{token}");
        assert!(refused.to_string().contains("var.project"), "{refused}");
        let expected_value = if target.contains("slug") { "" } else { project };
        assert_eq!(value, expected_value);
    }

    for target in [".{{var.project}}/x.md", "x/.{{var.project}}.md"] {
        filled_target(target, &values(&[("project", ".")])).expect_err("joins dots into `..`");
    }
}

#[test]
fn target_refuses_non_document_path_control_chars() {
    for (target, project, path) in [
        ("tasks/{{var.project}}.md", "a\0b", "tasks/a\0b.md"),
        ("tasks/{{var.project}}.md", "a\u{7f}", "tasks/a\u{7f}.md"),
        (
            "tasks/{{var.project}}-{{seq}}.md",
            "a\tb",
            "tasks/a\tb-{{seq}}.md",
        ),
    ] {
        let refused =
            filled_target(target, &values(&[("project", project)]).with_seq(3)).unwrap_err();
        assert_eq!(
            refused,
            FillError::NotADocumentPath {
                path: path.to_string(),
                problem: PathProblem::ControlCharacter,
            },
            "{target}"
        );
    }
}

#[test]
fn seq_slot_folder_prefix_suffix_root_none_and_unsafe_refusal() {
    let schema = task("tasks/{{var.project|slug}}/{{date}}-{{seq}}-x.md");
    let target = schema.creation_rule("task").unwrap().target();
    let vals = values(&[("project", "Norn")]);
    let slot = target.seq_slot(&vals).unwrap().unwrap();
    assert_eq!(
        (slot.folder(), slot.prefix(), slot.suffix()),
        ("tasks/norn", "2026-10-01-", "-x.md")
    );
    assert_eq!(slot.path(7), "tasks/norn/2026-10-01-7-x.md");
    assert_eq!(
        target
            .fill(&vals.clone().with_seq(7))
            .as_ref()
            .map(DocumentPath::as_str),
        Ok(slot.path(7).as_str())
    );

    let root_slot = task("{{seq}}.md")
        .creation_rule("task")
        .unwrap()
        .target()
        .seq_slot(&values(&[]))
        .unwrap()
        .unwrap();
    assert_eq!(
        (root_slot.folder(), root_slot.prefix(), root_slot.suffix()),
        ("", "", ".md")
    );
    assert_eq!(root_slot.path(1), "1.md");

    assert_eq!(
        task("notes/{{date}}.md")
            .creation_rule("task")
            .unwrap()
            .target()
            .seq_slot(&values(&[])),
        Ok(None)
    );

    assert!(matches!(
        task("tasks/{{var.project}}/{{seq}}.md")
            .creation_rule("task")
            .unwrap()
            .target()
            .seq_slot(&values(&[("project", "..")])),
        Err(FillError::UnsafeValue {
            problem: UnsafeValue::DotSegment,
            ..
        })
    ));
}

#[test]
fn frontmatter_defaults_filling_missing_var_empty_and_single_instant() {
    let schema = VaultSchema::parse(
        b"version: 1
creatable:
  task:
    target: \"tasks/{{seq}}.md\"
    variables: [project]
    frontmatter_defaults:
      status: todo
      created: \"{{now}}\"
      rank: 3
      done: false
      due: ~
      meta:
        project: \"{{var.project|slug}}\"
        days: [\"{{date}}\", 1.5, [\"{{time}}\"]]
",
    )
    .unwrap();
    let filled = schema
        .creation_rule("task")
        .unwrap()
        .fill_frontmatter_defaults(&values(&[("project", "Norn Core")]))
        .unwrap();
    let AuthoredValue::Map(expected) = map(vec![
        ("status", AuthoredValue::string("todo")),
        (
            "created",
            AuthoredValue::string("2026-10-01T19:00:05+02:00"),
        ),
        ("rank", AuthoredValue::Integer(3)),
        ("done", AuthoredValue::Bool(false)),
        ("due", AuthoredValue::Null),
        (
            "meta",
            map(vec![
                ("project", AuthoredValue::string("norn-core")),
                (
                    "days",
                    AuthoredValue::list([
                        AuthoredValue::string("2026-10-01"),
                        AuthoredValue::float(1.5).unwrap(),
                        AuthoredValue::list([AuthoredValue::string("19:00")]),
                    ]),
                ),
            ]),
        ),
    ]) else {
        unreachable!()
    };
    assert_eq!(filled, expected);

    let missing_var = VaultSchema::parse(
        b"version: 1\ncreatable:\n  task:\n    target: \"t/{{seq}}.md\"\n    variables: [who]\n    frontmatter_defaults:\n      owner: [\"{{var.who}}\"]\n",
    )
    .unwrap();
    assert_eq!(
        missing_var
            .creation_rule("task")
            .unwrap()
            .fill_frontmatter_defaults(&values(&[])),
        Err(FillError::MissingVariable {
            name: "who".to_string()
        })
    );
    assert_eq!(
        task("t/{{seq}}.md")
            .creation_rule("task")
            .unwrap()
            .fill_frontmatter_defaults(&values(&[])),
        Ok(ValueMap::default())
    );

    // One set of values fills to one instant across target, defaults, and body.
    let instant_schema = VaultSchema::parse(
        b"version: 1\ncreatable:\n  task:\n    target: \"t/{{now|slug}}-{{seq}}.md\"\n    frontmatter_defaults:\n      created: \"{{now}}\"\n    body: \"{{now}}\"\n",
    )
    .unwrap();
    let rule = instant_schema.creation_rule("task").unwrap();
    let vals = values(&[]).with_seq(1);
    let fill = || {
        (
            rule.target().fill(&vals),
            rule.fill_frontmatter_defaults(&vals),
            rule.body().map(|b| b.fill(&vals)),
        )
    };
    let first = fill();
    assert_eq!(first, fill());
    let (target, defaults, body) = first;
    assert_eq!(
        target.as_ref().map(DocumentPath::as_str),
        Ok("t/2026-10-01t19-00-05-02-00-1.md")
    );
    assert_eq!(
        defaults.unwrap().entries(),
        [(
            "created".to_string(),
            AuthoredValue::string("2026-10-01T19:00:05+02:00")
        )]
    );
    assert_eq!(body, Some(Ok("2026-10-01T19:00:05+02:00".to_string())));
}

#[test]
fn local_timestamp_calendar_and_offset_bounds() {
    for (year, month, day, hour, minute, second, offset) in [
        (2026, 13, 1, 0, 0, 0, 0),
        (2026, 0, 1, 0, 0, 0, 0),
        (2026, 2, 29, 0, 0, 0, 0),
        (2026, 4, 31, 0, 0, 0, 0),
        (2026, 1, 0, 0, 0, 0, 0),
        (2026, 1, 1, 24, 0, 0, 0),
        (2026, 1, 1, 0, 60, 0, 0),
        (2026, 1, 1, 0, 0, 60, 0),
        (2026, 1, 1, 0, 0, 0, 1440),
        (2026, 1, 1, 0, 0, 0, -1440),
        (10_000, 1, 1, 0, 0, 0, 0),
        (-1, 1, 1, 0, 0, 0, 0),
    ] {
        assert_eq!(
            LocalTimestamp::new(year, month, day, hour, minute, second, offset),
            Err(NotALocalTimestamp),
            "{year}-{month}-{day} {hour}:{minute}:{second} {offset}"
        );
    }
    LocalTimestamp::new(2028, 2, 29, 23, 59, 59, -1439).expect("a leap day, at its last second");
}
