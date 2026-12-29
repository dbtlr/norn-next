//! Exercise the document commands over the same verified host as the native requests.
use super::super::read_cli::{mcp, mcp_preview};
use super::*;
use std::fs;

#[test]
fn refusals_describe_the_unresolved_document_operation() {
    let (fixture, served, port, bearer) = host("cli-doc-refusal", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/a.md"), "abc abc\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    for (args, expected) in [
        (
            &["move", "sub", "sub/inner"][..],
            "Move folder \"sub\" to \"sub/inner\"",
        ),
        (
            &["new", "alpha.md", "--content", "hi"],
            "Create \"alpha.md\"",
        ),
        (
            &["edit", "sub/a.md", "--replace", "abc", "--content", "X"],
            "\"sub/a.md\"  Replace \"abc\" with \"X\"",
        ),
    ] {
        let text = cli(
            &fixture,
            port,
            &[&["--vault", "notes"][..], args].concat(),
            22,
        )
        .stderr_text();
        assert!(
            text.contains(expected) && !text.contains("Unresolved {"),
            "{text}"
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn new_keeps_literal_text_and_the_selected_registration() {
    let (fixture, served, port, bearer) = host("cli-new", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let path = root.join("-new.md");
    let args = ["-C", "notes", "new", "--content=-", "--", "-new.md"];
    let output = cli(&fixture, port, &args, 0).stdout_text();
    assert!(
        output.contains("  + create document  \"-new.md\"      \"-\"\n"),
        "{output}"
    );
    assert!(!path.exists());
    let out = cli(
        &fixture,
        port,
        &[&args[..3], &["--format", "jsonl", "--yes"], &args[3..]].concat(),
        0,
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["report"]["plan"]["vault"]["by"], "resolved");
    assert_eq!(
        report["report"]["targets"],
        json!([{"path":"-new.md","result":"wrote"}])
    );
    assert_eq!(fs::read(&path).unwrap(), b"-");
    assert_eq!(served.terminate().0.code(), Some(0));
}

fn piped(fixture: &Fixture, port: u16, text: &str, args: &[&str]) -> Value {
    let out = norn_testkit::process::Run::new(&fixture.sandbox, "/bin/sh")
        .args([
            "-c",
            r#"input=$1; shift; printf '%s' "$input" | "$@""#,
            "sh",
            text,
        ])
        .arg(&fixture.binary)
        .args([
            "--port",
            &port.to_string(),
            "--vault",
            "notes",
            "--format",
            "jsonl",
        ])
        .args(args)
        .wait()
        .unwrap();
    out.assert_success();
    assert_eq!(out.stdout_text().lines().count(), 1);
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn piped_new_is_explicit_and_preserves_document_bytes() {
    let (fixture, served, port, bearer) = host("cli-new-pipe", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let content = "---\r\nid: 13\r\n---\r\n# Café\r\n\r\n";
    let expected = json_of(&call::<NewParams>(
        port,
        &bearer,
        Verb::New,
        &json!({
            "vault":address("notes"),"mode":"preview","path":"a.md","content":content
        }),
    ));
    let preview = piped(&fixture, port, content, &["new", "a.md", "--stdin"]);
    assert_eq!(
        support::unapproved(preview.clone()),
        support::unapproved(expected)
    );
    assert!(!root.join("a.md").exists());
    let applied = piped(
        &fixture,
        port,
        content,
        &["new", "a.md", "--stdin", "--yes"],
    );
    assert_eq!(applied["report"]["plan"], preview["report"]["plan"]);
    assert_eq!(fs::read(root.join("a.md")).unwrap(), content.as_bytes());
    piped(
        &fixture,
        port,
        "ignored",
        &["new", "b.md", "--content=-literal", "--yes"],
    );
    assert_eq!(fs::read(root.join("b.md")).unwrap(), b"-literal");
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn new_leaves_rule_expansion_and_inbox_capture_to_the_host() {
    let (fixture, served, port, bearer) = host("cli-new-rule", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join(".norn")).unwrap();
    fs::write(
        root.join(".norn/schema.yaml"),
        r##"version: 1
creatable:
  task:
    target: "tasks/{{var.project}}-{{seq}}.md"
    variables: [project, title]
    frontmatter_defaults: {status: draft}
    body: "# {{var.title}}\n"
inbox:
  target: "inbox/{{seq}}.md"
"##,
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "new",
        "--as",
        "task",
        "--var",
        "project=p",
        "--var",
        "title=-test=1",
        "--set-json",
        "done=true",
        "--set-json",
        "rank=2",
        "--vault",
        "notes",
    ];
    let preview = cli(&fixture, port, &args, 0).stdout_text();
    assert!(
        preview.contains("tasks/p-1.md") && preview.contains("# -test=1"),
        "{preview}"
    );
    assert!(!root.join("tasks").exists());
    let applied = cli(&fixture, port, &[&args[..], &["--yes"]].concat(), 0).stdout_text();
    assert!(
        applied.contains("  + created         \"tasks/p-1.md\"\n"),
        "{applied}"
    );
    assert_eq!(
        fs::read_to_string(root.join("tasks/p-1.md")).unwrap(),
        "---\nstatus: draft\ndone: true\nrank: 2\n---\n# -test=1\n"
    );
    let body = "---\nextra: no\n---\nCapture.";
    piped(
        &fixture,
        port,
        body,
        &["new", "--stdin", "--set", "status=-open", "--yes"],
    );
    assert_eq!(
        fs::read_to_string(root.join("inbox/1.md")).unwrap(),
        format!("---\nstatus: -open\n---\n{body}")
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn new_rejects_mixed_forms_before_connecting_and_teaches_explicit_stdin() {
    let fixture = Fixture::new("cli-new-usage");
    let port = free_port();
    for args in [
        &["new", "a.md"][..],
        &["new", "a.md", "--as", "task", "--content", "text"],
        &["new", "a.md", "--content", "text", "--set", "a=b"],
        &["new", "--var", "project=notes"],
        &["new", "--as", "task", "--var", "a=b", "--var", "a=c"],
        &["new", "--set", "x=a", "--set", "x=b"],
        &["new", "--set", "x=a", "--set-json", "b=3"],
        &["new", "--set-json", "x=not-json"],
        &["new", "--stdin", "--content=-"],
    ] {
        cli(&fixture, port, args, 2);
    }
    let help = cli(&fixture, port, &["new", "--help"], 0).stdout_text();
    assert!(
        help.contains("new --stdin") && !help.contains("| norn new\n"),
        "{help}"
    );
}

#[test]
fn edit_composes_in_order_and_shows_each_operation_before_approval() {
    let (fixture, served, port, bearer) = host("cli-edit-batch", "");
    let root = a_vault(&fixture, "notes");
    let path = root.join("alpha.md");
    let before = fs::read(&path).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "edit",
        "alpha.md",
        "--vault",
        "notes",
        "--edit",
        r##"{"edit":"replace_body","content":"# First\nold\n# Last\ngone\n"}"##,
        "--edit",
        r#"{"edit":"str_replace","old_str":"First","new_str":"Next"}"#,
        "--edit",
        r#"{"edit":"replace_section","heading":"Next","content":"step\n"}"#,
        "--edit",
        r#"{"edit":"append_to_section","heading":"Next","content":"end\n"}"#,
        "--edit",
        r#"{"edit":"insert_before_heading","heading":"Next","content":"intro\n"}"#,
        "--edit",
        r#"{"edit":"insert_after_heading","heading":"Next","content":"start\n"}"#,
        "--edit",
        r#"{"edit":"delete_section","heading":"Last"}"#,
    ];
    let preview = cli(&fixture, port, &args, 0).stdout_text();
    assert_eq!(
        preview,
        r##"Preview for notes. Nothing written.

  ~ replace body           "alpha.md"      "# First\nold\n# Last\ngone\n"
  ~ replace text           "alpha.md"      "First" → "Next"
  ~ replace section        "alpha.md"      "Next" "step\n"
  + append to section      "alpha.md"      "Next" "end\n"
  + insert before heading  "alpha.md"      "Next" "intro\n"
  + insert after heading   "alpha.md"      "Next" "start\n"
  - delete section         "alpha.md"      "Last"

7 changes
"##
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    cli(&fixture, port, &[&args[..], &["--yes"]].concat(), 0);
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "---\nstatus: draft\n---\nintro\n# Next\nstart\nstep\nend\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn single_edit_flags_match_native_edits_and_stdin_keeps_the_frontmatter() {
    let (fixture, served, port, bearer) = host("cli-edit-text", "");
    let root = a_vault(&fixture, "notes");
    let before = "---\nstatus: draft\n---\n# -A\n-old\n";
    let path = root.join("-note.md");
    fs::write(&path, before).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    for (flag, edit) in [
        (
            "--replace=-old",
            json!({"edit":"str_replace","old_str":"-old","new_str":"-new"}),
        ),
        (
            "--replace-body",
            json!({"edit":"replace_body","content":"-new"}),
        ),
        (
            "--replace-section=-A",
            json!({"edit":"replace_section","heading":"-A","content":"-new"}),
        ),
        (
            "--append-to-section=-A",
            json!({"edit":"append_to_section","heading":"-A","content":"-new"}),
        ),
        (
            "--insert-before-heading=-A",
            json!({"edit":"insert_before_heading","heading":"-A","content":"-new"}),
        ),
        (
            "--insert-after-heading=-A",
            json!({"edit":"insert_after_heading","heading":"-A","content":"-new"}),
        ),
        (
            "--delete-section=-A",
            json!({"edit":"delete_section","heading":"-A"}),
        ),
    ] {
        let native = json_of(&call::<EditParams>(
            port,
            &bearer,
            Verb::Edit,
            &json!({
                "vault":address("notes"), "mode":"preview","path":"-note.md","edits":[edit]
            }),
        ));
        let mut args = vec!["edit", "--vault", "notes", flag, "--format", "json"];
        if flag != "--delete-section=-A" {
            args.push("--content=-new");
        }
        args.extend(["--", "-note.md"]);
        let out = cli(&fixture, port, &args, 0);
        assert_eq!(
            support::unapproved(serde_json::from_slice(&out.stdout).unwrap()),
            support::unapproved(native),
            "{flag}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }
    let body = "-keep\r\n\r\n";
    let report = piped(
        &fixture,
        port,
        body,
        &[
            "edit",
            "--replace-body",
            "--stdin",
            "--yes",
            "--",
            "-note.md",
        ],
    );
    assert_eq!(report["report"]["outcome"], "applied");
    assert_eq!(
        report["report"]["plan"]["operations"][0]["fields"]["content"],
        body
    );
    // The native edit uses the document's line endings.
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "---\nstatus: draft\n---\n-keep\n\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn edit_rejects_mixed_operations_and_never_guesses_at_an_anchor() {
    let (fixture, served, port, bearer) = host("cli-edit-refusal", "");
    let root = a_vault(&fixture, "notes");
    let before = "# Same\nold\n# Same\nold\n";
    let path = root.join("repeat.md");
    fs::write(&path, before).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let base = [
        "edit",
        "repeat.md",
        "--vault",
        "notes",
        "--yes",
        "--format",
        "json",
    ];
    let delete = r#"{"edit":"delete_section","heading":"Same"}"#;
    for invalid in [
        &["--edit", delete, "--replace-body", "--content", "new"][..],
        &["--replace", "old", "--replace-body", "--content", "new"],
        &["--delete-section", "Same", "--content", "ignored"],
        &["--edit", delete, "--stdin"],
        &[
            "--edit",
            r#"{"edit":"replace_body","content":"ok","extra":true}"#,
        ],
        &["--content", "none"],
        &["--replace-body"],
        &["--replace-body", "--stdin", "--content", "literal"],
    ] {
        cli(&fixture, port, &[&base[..], invalid].concat(), 2);
    }
    for conflict in [
        &["--edit", delete][..],
        &["--replace", "old", "--content", "new"],
    ] {
        let out = cli(&fixture, port, &[&base[..], conflict].concat(), 22);
        let refusal = plan_error(&out, "vault/plan-refused");
        let detail = &refusal["error"]["detail"];
        assert_eq!(
            detail["unresolved"][0]["operation"]["fields"]["path"],
            "repeat.md"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn every_document_command_waits_for_consent_and_submits_the_shown_registration_and_plan() {
    let (fixture, served, port, bearer) = host("cli-document-consent", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    for (args, one, two) in [
        (&["new", "one.md", "--content", "[[beta]]"][..], None, None),
        (
            &["edit", "one.md", "--replace", "beta", "--content", "alpha"],
            Some("[[beta]]"),
            None,
        ),
        (&["move", "one.md", "two.md"], Some("[[alpha]]"), None),
        (
            &["rewrite-wikilink", "alpha", "beta"],
            None,
            Some("[[alpha]]"),
        ),
        (&["delete", "two.md"], None, Some("[[beta]]")),
    ] {
        let args = [&["-C", "notes", "--format", "jsonl"][..], args].concat();
        let mut shown = Value::Null;
        let (out, _) =
            terminal::terminal(&fixture, port, &args, false, 0, Some("yes\r"), |preview| {
                let answer = preview
                    .lines()
                    .find_map(|line| serde_json::from_str::<Value>(line).ok())
                    .unwrap();
                assert_eq!(answer["report"]["outcome"], "previewed");
                shown = answer["report"]["plan"].clone();
                assert_eq!(
                    shown["vault"],
                    json!({"by":"resolved","registration":{
                        "name":"notes","root":root,"schema_source":null,"poll_backend":null
                    }})
                );
                for (file, expected) in [("one.md", one), ("two.md", two)] {
                    let path = root.join(file);
                    if let Some(text) = expected {
                        assert_eq!(fs::read_to_string(path).unwrap(), text);
                    } else {
                        assert!(!path.exists());
                    }
                }
            });
        let answer: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(answer["report"]["outcome"], "applied");
        assert_eq!(answer["report"]["plan"], shown);
    }
    assert!(!root.join("one.md").exists() && !root.join("two.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn document_guards_preserve_defaults_and_do_not_bypass_other_checks() {
    let (fixture, served, port, bearer) = host("cli-new-guards", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join(".norn")).unwrap();
    fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1
rules:
  every: { required: { status: { default: draft } } }
tags:
  declared: [known]
  undeclared: report
",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let path = root.join("draft.md");
    let create = [
        "new",
        "draft.md",
        "--content",
        "#stray\n",
        "--vault",
        "notes",
        "--format",
        "json",
    ];
    let refused = cli(&fixture, port, &[&create[..], &["--yes"]].concat(), 22);
    let refusal = plan_error(&refused, "vault/plan-refused");
    assert_eq!(
        refusal["error"]["detail"]["checks"][0]["check"],
        "schema_violation"
    );
    let out = cli(&fixture, port, &[&create[..], &["--force"]].concat(), 0);
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        answer["report"]["forecast"]["forced"][0]["path"],
        "draft.md"
    );
    assert!(!path.exists());
    let out = cli(
        &fixture,
        port,
        &[&create[..], &["--force", "--yes"]].concat(),
        0,
    );
    let applied: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        applied["report"]["forced"],
        answer["report"]["forecast"]["forced"]
    );
    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(after, "---\nstatus: draft\n---\n#stray\n");
    let occupied = cli(
        &fixture,
        port,
        &[&create[..], &["--force", "--yes"]].concat(),
        22,
    );
    plan_error(&occupied, "vault/plan-refused");
    let condition = r#"{"condition":"expected_value","path":"draft.md","field":"status","expect":{"state":"present","value":"done"}}"#;
    let out = cli(
        &fixture,
        port,
        &[
            "edit",
            "draft.md",
            "--replace-body",
            "--content",
            "new",
            "--condition",
            condition,
            "--force",
            "--yes",
            "--vault",
            "notes",
            "--format",
            "json",
        ],
        22,
    );
    let refusal = plan_error(&out, "vault/plan-refused");
    assert_eq!(
        refusal["error"]["detail"]["unresolved"][0]["operation"]["conditions"][0]["field"],
        "status"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), after);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn stdin_distinguishes_empty_text_from_invalid_utf8_and_a_terminal() {
    use norn_testkit::process::{Run, RunStatus};
    let (fixture, served, port, bearer) = host("cli-edit-stdin", "");
    let root = a_vault(&fixture, "notes");
    let before = fs::read(root.join("alpha.md")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "edit",
        "alpha.md",
        "--replace-body",
        "--stdin",
        "--yes",
        "--vault",
        "notes",
    ];
    let (_, err) = terminal::terminal(&fixture, port, &args, false, 2, None, |_| {});
    assert!(err.contains("Pipe text"), "{err}");
    let out = Run::new(&fixture.sandbox, "/bin/sh")
        .args(["-c", r#"printf '\377' | "$@""#, "sh"])
        .arg(&fixture.binary)
        .args(["--port", &port.to_string()])
        .args(args)
        .wait()
        .unwrap();
    assert_eq!(out.status, RunStatus::Exited(2));
    assert!(out.stderr_text().contains("UTF-8"), "{}", out.stderr_text());
    assert_eq!(fs::read(root.join("alpha.md")).unwrap(), before);
    piped(
        &fixture,
        port,
        "",
        &["edit", "alpha.md", "--replace-body", "--stdin", "--yes"],
    );
    assert_eq!(
        fs::read(root.join("alpha.md")).unwrap(),
        b"---\nstatus: draft\n---\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A preview through either interface holds exactly the bytes that applying
/// it writes, with filtered tokens in the target, the defaults and the body.
#[test]
fn a_filtered_creation_previews_the_bytes_it_creates() {
    let (fixture, served, port, bearer) = host("cli-new-filters", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join(".norn")).unwrap();
    fs::write(
        root.join(".norn/schema.yaml"),
        r##"version: 1
creatable:
  note:
    target: "notes/{{var.title | strip_date_prefix | slug}}-{{seq}}.md"
    variables: [title]
    frontmatter_defaults:
      title: "{{var.title|strip_date_prefix|sentencecase}}"
      meta: {shout: ["{{var.title|upper}}"]}
    body: "# {{var.title | strip_date_prefix | titlecase}}\n{{var.title|unsep|lower}}\n"
"##,
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let title = "2026-05-17-straße_{{var.title}}";
    let created = "---\ntitle: Straße {{var.title}}\nmeta:\n  shout:\n    - 2026-05-17-STRASSE_{{VAR.TITLE}}\n---\n# Straße {{var.title}}\n2026 05 17 straße {{var.title}}\n";

    let arguments = json!({"vault":address("notes"),"as":"note","variables":{"title":title}});
    let previewed = mcp_preview(port, &bearer, "new", &arguments);
    let plan = previewed["report"]["plan"].clone();
    let operation = &plan["operations"][0]["fields"];
    let at = operation["path"].as_str().unwrap().to_string();
    assert_eq!(at, "notes/straße-var-title-1.md", "{previewed}");
    let content = operation["content"].as_str().unwrap().to_string();

    let var = format!("title={title}");
    let shown = piped(
        &fixture,
        port,
        "",
        &["new", "--as", "note", "--var", &var, "--dry-run"],
    );
    assert_eq!(shown["report"]["plan"], plan);
    assert!(!root.join("notes").exists());

    let applied = mcp(port, &bearer, "apply", &json!({"plan":plan}));
    assert_eq!(applied["report"]["outcome"], "written", "{applied}");
    let written = fs::read(root.join(&at)).unwrap();
    assert_eq!(written, content.as_bytes());
    assert_eq!(String::from_utf8(written).unwrap(), created);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// `{{title}}` is the numbered file's name and `{{var.title}}` the supplied
/// title, previewed alike through either interface and written as previewed.
#[test]
fn a_creation_titled_by_its_file_name_previews_the_bytes_it_creates() {
    let (fixture, served, port, bearer) = host("cli-new-title", "");
    let root = a_vault(&fixture, "notes");
    fs::create_dir(root.join(".norn")).unwrap();
    fs::write(
        root.join(".norn/schema.yaml"),
        r##"version: 1
creatable:
  task:
    target: "tasks/task-{{seq}}.md"
    variables: [title]
    frontmatter_defaults: {id: "{{title}}", title: "{{var.title}}"}
    body: "# {{var.title}}\n\nFile: {{title}}\n"
"##,
    )
    .unwrap();
    fs::create_dir(root.join("tasks")).unwrap();
    fs::write(root.join("tasks/task-41.md"), "41\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let created = "---\nid: task-42\ntitle: Spring Launch\n---\n# Spring Launch\n\nFile: task-42\n";

    let arguments =
        json!({"vault":address("notes"),"as":"task","variables":{"title":"Spring Launch"}});
    let previewed = mcp_preview(port, &bearer, "new", &arguments);
    let plan = previewed["report"]["plan"].clone();
    let operation = &plan["operations"][0]["fields"];
    assert_eq!(operation["path"], "tasks/task-42.md", "{previewed}");
    assert_eq!(operation["content"], created, "{previewed}");

    let shown = piped(
        &fixture,
        port,
        "",
        &[
            "new",
            "--as",
            "task",
            "--var",
            "title=Spring Launch",
            "--dry-run",
        ],
    );
    assert_eq!(shown["report"]["plan"], plan);
    assert!(!root.join("tasks/task-42.md").exists());

    let applied = mcp(port, &bearer, "apply", &json!({"plan":plan}));
    assert_eq!(applied["report"]["outcome"], "written", "{applied}");
    assert_eq!(
        fs::read(root.join("tasks/task-42.md")).unwrap(),
        created.as_bytes()
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A host whose environment names `lang` as its locale.
fn host_in(fixture: &Fixture, lang: &str) -> (Served, u16, String) {
    let port = free_port();
    let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
        command.env("LANG", lang);
    });
    assert_eq!(served.listening_port(), port);
    (served, port, fixture.default_bearer())
}

/// Formatted clock tokens preview alike through either interface and are
/// written as previewed, under a schema naming a `locale` and under the
/// host's, even where the host's locale changes before the apply.
#[test]
fn a_formatted_creation_previews_the_bytes_it_creates_in_its_locale() {
    const GERMAN: [&str; 12] = [
        "januar",
        "februar",
        "märz",
        "april",
        "mai",
        "juni",
        "juli",
        "august",
        "september",
        "oktober",
        "november",
        "dezember",
    ];
    const FRENCH: [&str; 12] = [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ];
    for (label, locale, months) in [
        ("cli-new-host-locale", "", GERMAN),
        ("cli-new-named-locale", "locale: fr\n", FRENCH),
    ] {
        let fixture = Fixture::new(label);
        fixture.write_settings("");
        let (served, port, bearer) = host_in(&fixture, "de_DE.UTF-8");
        let root = a_vault(&fixture, "notes");
        fs::create_dir(root.join(".norn")).unwrap();
        fs::write(
            root.join(".norn/schema.yaml"),
            format!(
                "version: 1\n{locale}creatable:\n  log:\n    target: \"log/{{{{date:MMMM | lower}}}}-{{{{var.by}}}}-{{{{time:HH:mm | slug}}}}.md\"\n    variables: [by]\n    frontmatter_defaults:\n      month: \"{{{{date:MMMM | lower}}}}\"\n    body: \"{{{{date:dddd, LL}}}} {{{{time:LTS}}}} {{{{time:x}}}}\\n\"\n"
            ),
        )
        .unwrap();
        assert_eq!(register(port, &bearer, "notes", &root).status, 200);

        let arguments = json!({"vault":address("notes"),"as":"log","variables":{"by":"mcp"}});
        let by_mcp = mcp_preview(port, &bearer, "new", &arguments)["report"]["plan"].clone();
        let shown = piped(
            &fixture,
            port,
            "",
            &["new", "--as", "log", "--var", "by=cli", "--dry-run"],
        );
        let by_cli = shown["report"]["plan"].clone();
        assert!(!root.join("log").exists());
        let written = |plan: &Value| {
            let operation = &plan["operations"][0]["fields"];
            (
                operation["path"].as_str().unwrap().to_string(),
                operation["content"].as_str().unwrap().to_string(),
            )
        };
        let previews = [written(&by_mcp), written(&by_cli)];
        let (at, content) = previews[0].clone();
        let month = months
            .iter()
            .find(|month| at.starts_with(&format!("log/{month}-")))
            .unwrap_or_else(|| panic!("{label}: {at}"));
        assert!(
            content.starts_with(&format!("---\nmonth: {month}\n---\n")),
            "{label}: {content}"
        );
        assert_eq!(served.terminate().0.code(), Some(0));
        let (served, port, bearer) = host_in(&fixture, "ja_JP.UTF-8");
        for (plan, (at, content)) in [by_mcp, by_cli].into_iter().zip(previews) {
            let applied = mcp(port, &bearer, "apply", &json!({"plan":plan}));
            assert_eq!(applied["report"]["outcome"], "written", "{applied}");
            assert_eq!(fs::read(root.join(&at)).unwrap(), content.as_bytes());
        }
        assert_eq!(served.terminate().0.code(), Some(0));
    }
}
