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
        // Zero-width joiners and non-joiners never break, start or end a word.
        ("බ්\u{200d}රහස්පතින්දා", "බ්රහස්පතින්දා"),
        ("می\u{200c}روم", "میروم"),
        ("\u{200c}a\u{200d} \u{200d}b\u{200c}", "a-b"),
        ("cafe\u{200d}\u{301}", "café"),
        ("\u{200c}\u{200d}", ""),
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
        .fill_frontmatter_defaults(&values(&[("project", "Norn Core")]), &|_| false)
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
            .fill_frontmatter_defaults(&values(&[]), &|_| false),
        Err(FillError::MissingVariable {
            name: "who".to_string()
        })
    );
    assert_eq!(
        task("t/{{seq}}.md")
            .creation_rule("task")
            .unwrap()
            .fill_frontmatter_defaults(&values(&[]), &|_| false),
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
            rule.fill_frontmatter_defaults(&vals, &|_| false),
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

fn filtered(filter: &str, value: &str) -> String {
    filled(&format!("{{{{var.x|{filter}}}}}"), &values(&[("x", value)])).expect("a filled template")
}

#[test]
fn case_and_separator_filters_known_answers() {
    // input, titlecase, sentencecase, lower, upper, unsep
    for (input, title, sentence, lower, upper, unsep) in [
        (
            "hello-world_foo bar",
            "Hello World Foo Bar",
            "Hello world foo bar",
            "hello-world_foo bar",
            "HELLO-WORLD_FOO BAR",
            "hello world foo bar",
        ),
        (
            "the END of o'neil's API",
            "The END Of O'neil's API",
            "The end of o'neil's api",
            "the end of o'neil's api",
            "THE END OF O'NEIL'S API",
            "the END of o'neil's API",
        ),
        (
            "élan straße ĳsland",
            "Élan Straße Ĳsland",
            "Élan straße ĳsland",
            "élan straße ĳsland",
            "ÉLAN STRASSE ĲSLAND",
            "élan straße ĳsland",
        ),
        (
            "a--b__c  d",
            "A B C D",
            "A  b  c  d",
            "a--b__c  d",
            "A--B__C  D",
            "a  b  c  d",
        ),
        (" -x- ", "X", "  x  ", " -x- ", " -X- ", "  x  "),
        (
            "HELLO. next one",
            "HELLO. Next One",
            "Hello. next one",
            "hello. next one",
            "HELLO. NEXT ONE",
            "HELLO. next one",
        ),
        (
            "NRN-42 foo/bar",
            "NRN 42 Foo/bar",
            "Nrn 42 foo/bar",
            "nrn-42 foo/bar",
            "NRN-42 FOO/BAR",
            "NRN 42 foo/bar",
        ),
        // Sentencecase lowercases the whole text first, so a final sigma is
        // read against the first letter too.
        ("ΟΣ", "ΟΣ", "Ος", "ος", "ΟΣ", "ΟΣ"),
        ("ẞA", "ẞA", "SSa", "ßa", "ẞA", "ẞA"),
        ("ǅA", "ǄA", "Ǆa", "ǆa", "ǄA", "ǅA"),
        ("ǆungla", "Ǆungla", "Ǆungla", "ǆungla", "ǄUNGLA", "ǆungla"),
        ("", "", "", "", "", ""),
        (
            "2026-05-17-",
            "2026 05 17",
            "2026 05 17 ",
            "2026-05-17-",
            "2026-05-17-",
            "2026 05 17 ",
        ),
        (
            "ΟΔΟΣ ΣΑΣ",
            "ΟΔΟΣ ΣΑΣ",
            "Οδος σας",
            "οδος σας",
            "ΟΔΟΣ ΣΑΣ",
            "ΟΔΟΣ ΣΑΣ",
        ),
        (
            "İSTANBUL",
            "İSTANBUL",
            "I\u{307}stanbul",
            "i\u{307}stanbul",
            "İSTANBUL",
            "İSTANBUL",
        ),
        (
            "cafe\u{301} E\u{301}LAN",
            "Cafe\u{301} E\u{301}LAN",
            "Cafe\u{301} e\u{301}lan",
            "cafe\u{301} e\u{301}lan",
            "CAFE\u{301} E\u{301}LAN",
            "cafe\u{301} E\u{301}LAN",
        ),
        (
            "ﬁne ŉa",
            "FIne ʼNa",
            "FIne ŉa",
            "ﬁne ŉa",
            "FINE ʼNA",
            "ﬁne ŉa",
        ),
        (
            "(hello) \"world\"",
            "(hello) \"world\"",
            "(hello) \"world\"",
            "(hello) \"world\"",
            "(HELLO) \"WORLD\"",
            "(hello) \"world\"",
        ),
        ("x—y–z", "X—y–z", "X—y–z", "x—y–z", "X—Y–Z", "x—y–z"),
        (
            "tab\there",
            "Tab Here",
            "Tab\there",
            "tab\there",
            "TAB\tHERE",
            "tab\there",
        ),
        (
            "em\u{2003}sp-a",
            "Em Sp A",
            "Em\u{2003}sp a",
            "em\u{2003}sp-a",
            "EM\u{2003}SP-A",
            "em\u{2003}sp a",
        ),
        (
            "nb\u{a0}sp",
            "Nb Sp",
            "Nb\u{a0}sp",
            "nb\u{a0}sp",
            "NB\u{a0}SP",
            "nb\u{a0}sp",
        ),
        (
            "日本語 テスト",
            "日本語 テスト",
            "日本語 テスト",
            "日本語 テスト",
            "日本語 テスト",
            "日本語 テスト",
        ),
        ("-", "", " ", "-", "-", " "),
        ("___", "", "   ", "___", "___", "   "),
        ("a.b_c", "A.b C", "A.b c", "a.b_c", "A.B_C", "a.b c"),
        (
            "1st place",
            "1st Place",
            "1st place",
            "1st place",
            "1ST PLACE",
            "1st place",
        ),
    ] {
        assert_eq!(filtered("titlecase", input), title, "titlecase {input:?}");
        assert_eq!(
            filtered("sentencecase", input),
            sentence,
            "sentencecase {input:?}"
        );
        assert_eq!(filtered("lower", input), lower, "lower {input:?}");
        assert_eq!(filtered("upper", input), upper, "upper {input:?}");
        assert_eq!(filtered("unsep", input), unsep, "unsep {input:?}");
    }
}

#[test]
fn strip_date_prefix_removes_one_leading_ascii_date_shape() {
    for (input, expected) in [
        ("2026-05-17-my-note", "my-note"),
        ("2026-05-17 my note", "2026-05-17 my note"),
        ("2026-05-17_x", "2026-05-17_x"),
        ("20260517-x", "20260517-x"),
        ("2026-05-17", "2026-05-17"),
        ("2026-13-45-x", "x"),
        ("2026-05-my-note", "2026-05-my-note"),
        ("hello-world", "hello-world"),
        ("", ""),
        ("2026-05-17-", ""),
        ("2026-05-17--x", "-x"),
        ("٢٠٢٦-٠٥-١٧-x", "٢٠٢٦-٠٥-١٧-x"),
        (" 2026-05-17-x", " 2026-05-17-x"),
        ("2026-05-17-2026-05-18-x", "2026-05-18-x"),
    ] {
        assert_eq!(filtered("strip_date_prefix", input), expected, "{input:?}");
    }
}

#[test]
fn filters_chain_left_to_right_and_allow_spaces_around_the_bar() {
    let note = "2026-05-17-my-note";
    for (chain, input, expected) in [
        ("strip_date_prefix|titlecase", note, "My Note"),
        // Order matters: titlecase first leaves no date shape to strip.
        ("titlecase|strip_date_prefix", note, "2026 05 17 My Note"),
        (" strip_date_prefix | titlecase", note, "My Note"),
        ("  upper", "a b", "A B"),
        ("upper|lower", "Ab", "ab"),
        ("unsep|slug", "a_b c", "a-b-c"),
        ("slug|unsep|upper", "a_b c", "A B C"),
        ("slug|slug", "A B", "a-b"),
    ] {
        assert_eq!(filtered(chain, input), expected, "{chain}");
    }
    let spaced = filled("{{var.x  |  upper  |  lower}}", &values(&[("x", "Ab")]));
    assert_eq!(spaced.as_deref(), Ok("ab"));
    // A supplied value is literal, never read as a template.
    assert_eq!(filtered("lower", "{{VAR.X}}"), "{{var.x}}");
}

#[test]
fn filters_apply_to_every_token_kind() {
    assert_eq!(
        filled(
            "{{now|upper}} {{date|unsep}} {{time|titlecase}} {{seq|sentencecase}}",
            &values(&[]).with_seq(7)
        )
        .as_deref(),
        Ok("2026-10-01T19:00:05+02:00 2026 10 01 19:00 7")
    );
}

#[test]
fn filters_in_targets_defaults_and_bodies_are_applied_before_the_path_is_judged() {
    let schema = VaultSchema::parse(
        b"version: 1
creatable:
  task:
    target: \"{{var.title | strip_date_prefix | titlecase}}/{{now|upper|slug}}-{{seq|upper}}.md\"
    variables: [title]
    frontmatter_defaults:
      name: \"{{var.title|strip_date_prefix|sentencecase}}\"
      meta:
        shout: [\"{{var.title|upper}}\"]
    body: \"# {{var.title | strip_date_prefix | titlecase}}\"
inbox:
  target: \"{{date|unsep}}-{{seq}}.md\"
",
    )
    .unwrap();
    let rule = schema.creation_rule("task").unwrap();
    let vals = values(&[("title", "2026-05-17-my_note")]).with_seq(4);
    assert_eq!(
        rule.target().fill(&vals).as_ref().map(DocumentPath::as_str),
        Ok("My Note/2026-10-01t19-00-05-02-00-4.md")
    );
    let defaults = rule.fill_frontmatter_defaults(&vals, &|_| false).unwrap();
    assert_eq!(
        defaults.entries(),
        [
            ("name".to_string(), AuthoredValue::string("My note")),
            (
                "meta".to_string(),
                map(vec![(
                    "shout",
                    AuthoredValue::list([AuthoredValue::string("2026-05-17-MY_NOTE")])
                )])
            ),
        ]
    );
    assert_eq!(
        rule.body().map(|body| body.fill(&vals)),
        Some(Ok("# My Note".to_string()))
    );
    assert_eq!(
        schema
            .inbox()
            .unwrap()
            .target()
            .fill(&vals)
            .as_ref()
            .map(DocumentPath::as_str),
        Ok("2026 10 01-4.md")
    );
}

#[test]
fn a_filtered_value_that_empties_or_breaks_a_target_is_refused_with_its_chain() {
    for (chain, value, unsafe_value, filled_to) in [
        ("strip_date_prefix", "2026-05-17-", UnsafeValue::Empty, ""),
        ("titlecase", "-_-", UnsafeValue::Empty, ""),
        ("upper|lower", "a/b", UnsafeValue::Separator, "a/b"),
        ("titlecase", "a:b", UnsafeValue::Colon, "A:b"),
        (
            "strip_date_prefix",
            "2026-05-17-..",
            UnsafeValue::DotSegment,
            "..",
        ),
    ] {
        let target = format!("tasks/{{{{var.project|{chain}}}}}.md");
        let refused = filled_target(&target, &values(&[("project", value)])).unwrap_err();
        assert_eq!(
            refused,
            FillError::UnsafeValue {
                token: format!("var.project|{chain}"),
                value: filled_to.to_string(),
                problem: unsafe_value,
            },
            "{chain} {value:?}"
        );
        assert!(
            refused
                .to_string()
                .contains(&format!("{{{{var.project|{chain}}}}}")),
            "{refused}"
        );
    }
}

/// Values for a document written at `path`: what `{{title}}` is read from.
fn titled(variables: &[(&str, &str)], path: &str) -> TemplateValues {
    values(variables).titled_by(&DocumentPath::new(path).expect("a document path"))
}

#[test]
fn title_is_the_file_name_without_its_folder_and_final_extension() {
    for (path, expected) in [
        ("tasks/task-42.md", "task-42"),
        ("task-42.md", "task-42"),
        ("notes/v1.2.md", "v1.2"),
        ("a.b/c/.hidden.md", ".hidden"),
        (
            "notes/Stra\u{df}e \u{c9}t\u{e9}.md",
            "Stra\u{df}e \u{c9}t\u{e9}",
        ),
        ("notes/cafe\u{301}.md", "cafe\u{301}"),
    ] {
        assert_eq!(
            filled("{{title}}", &titled(&[], path)).as_deref(),
            Ok(expected),
            "{path}"
        );
    }
    assert_eq!(
        filled(
            "{{title|unsep|upper}} {{title | strip_date_prefix | titlecase}}",
            &titled(&[], "notes/2026-05-17-my_note.md")
        )
        .as_deref(),
        Ok("2026 05 17 MY NOTE My Note")
    );
    assert_eq!(filled("{{title}}", &values(&[])), Err(FillError::NoTitle));
}

#[test]
fn title_fills_bodies_and_nested_defaults_beside_the_variable_of_that_name() {
    let schema = VaultSchema::parse(
        b"version: 1
creatable:
  task:
    target: \"tasks/{{var.title | slug}}.md\"
    variables: [title]
    frontmatter_defaults:
      id: \"{{title}}\"
      meta:
        seen: [\"{{title|upper}} is {{var.title}}\"]
    body: \"# {{var.title}} ({{title}})\"
  bare:
    target: \"bare.md\"
    body: \"{{title}}\"
",
    )
    .expect("title stands in a body and every default");
    let rule = schema.creation_rule("task").unwrap();
    let supplied = [("title", "Spring {{title}}")];
    let path = rule.target().fill(&values(&supplied)).unwrap();
    assert_eq!(path.as_str(), "tasks/spring-title.md");
    let vals = values(&supplied).titled_by(&path);
    assert_eq!(
        rule.fill_frontmatter_defaults(&vals, &|_| false)
            .unwrap()
            .entries(),
        [
            ("id".to_string(), AuthoredValue::string("spring-title")),
            (
                "meta".to_string(),
                map(vec![(
                    "seen",
                    AuthoredValue::list([AuthoredValue::string(
                        "SPRING-TITLE is Spring {{title}}"
                    )])
                )])
            ),
        ]
    );
    assert_eq!(
        rule.body().map(|body| body.fill(&vals)),
        Some(Ok("# Spring {{title}} (spring-title)".to_string()))
    );
    let bare = schema.creation_rule("bare").unwrap();
    assert!(bare.variables().is_empty());
    assert_eq!(
        bare.body().map(|body| body.fill(&titled(&[], "bare.md"))),
        Some(Ok("bare".to_string()))
    );
}
