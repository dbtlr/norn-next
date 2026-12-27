//! What each finding a repair skips says it is about, alike on every surface.
use super::super::read_cli::{json_out, mcp};
use super::*;

const SCHEMA: &str = "version: 1\n\
    tags:\n  declared: [known]\n  undeclared: report\n\
    rules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    \
    required:\n      status: {default: todo}\n      owner:\n      reviewer:\n    \
    target_type: {project: project}\n";
const TASK: &str = "---\ntype: task\nproject: \"[[person#Bio|Sam]]\"\n---\n\
    [[gone]] and [[lost#Part|that]] #stray\n";

/// A vault where a repair fixes one finding of `tasks/a.md`, its `status`, and
/// skips every other of three notes.
fn vault(label: &str) -> (Fixture, Served, u16, String, PathBuf) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, text) in [
        (".norn/schema.yaml", SCHEMA),
        ("notes/b.md", "[[gone]]\n"),
        ("notes/c.md", "---\ntitle: never closed\n"),
        ("person.md", "---\ntype: person\n---\n# Bio\n"),
        ("tasks/a.md", TASK),
    ] {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    (fixture, served, port, bearer, root)
}

fn skipped(answer: &Value) -> &Value {
    &answer["report"]["plan"]["provenance"]["skipped"]
}

/// What each skip of `answer` is about: its note, kind, field, link, tag and
/// reason.
fn about(answer: &Value) -> Vec<Value> {
    skipped(answer)
        .as_array()
        .unwrap_or_else(|| panic!("a repair answered no skips: {answer}"))
        .iter()
        .map(|skip| {
            json!([
                skip["path"],
                skip["kind"],
                skip["field"],
                skip["link"],
                skip["tag"],
                skip["reason"]
            ])
        })
        .collect()
}

/// The skipped findings block of a human answer, its title included.
fn block(text: &str) -> Vec<&str> {
    text.lines()
        .skip_while(|line| !line.starts_with("Skipped findings"))
        .enumerate()
        .take_while(|(at, line)| *at == 0 || line.starts_with("  "))
        .map(|(_, line)| line)
        .collect()
}

/// **Every surface names each skipped finding's note, kind and field, link or
/// tag, and names it alike**: a preview, a direct repair and a saved plan applied
/// unchanged, on the CLI and MCP, where the batch also fixes a finding and
/// where it skips every one. Two rows of one reason on different notes are told
/// apart by the row alone.
#[test]
fn a_skipped_finding_names_its_note_kind_and_subject_alike_on_every_surface() {
    let (fixture, served, port, bearer, root) = vault("cli-skipped");
    let no_fix = "no_declared_fix";
    let links = [
        json!(["notes/b.md", "link/broken", null, "gone", null, no_fix]),
        json!(["tasks/a.md", "link/broken", null, "gone", null, no_fix]),
        json!(["tasks/a.md", "link/broken", null, "lost#Part", null, no_fix]),
    ];
    let mixed = [
        links[0].clone(),
        json!([
            "notes/c.md",
            "document/frontmatter-unclosed",
            null,
            null,
            null,
            "unreadable"
        ]),
        json!([
            "tasks/a.md",
            "field/required-missing",
            "owner",
            null,
            null,
            no_fix
        ]),
        json!([
            "tasks/a.md",
            "field/required-missing",
            "reviewer",
            null,
            null,
            no_fix
        ]),
        json!([
            "tasks/a.md",
            "document/undeclared-tag",
            null,
            null,
            "stray",
            no_fix
        ]),
        json!([
            "tasks/a.md",
            "field/wrong-target-type",
            "project",
            "person#Bio",
            null,
            no_fix
        ]),
        links[1].clone(),
        links[2].clone(),
    ];
    let mixed_block = [
        "Skipped findings (8)",
        "  notes/b.md  link/broken                    link: gone                        no_declared_fix",
        "  notes/c.md  document/frontmatter-unclosed                                    unreadable",
        "  tasks/a.md  field/required-missing         field: owner                      no_declared_fix",
        "  tasks/a.md  field/required-missing         field: reviewer                   no_declared_fix",
        "  tasks/a.md  document/undeclared-tag        tag: stray                        no_declared_fix",
        "  tasks/a.md  field/wrong-target-type        field: project, link: person#Bio  no_declared_fix",
        "    Value \"person\"",
        "  tasks/a.md  link/broken                    link: gone                        no_declared_fix",
        "  tasks/a.md  link/broken                    link: lost#Part                   no_declared_fix",
    ];
    let links_block = [
        "Skipped findings (3)",
        "  notes/b.md  link/broken  link: gone       no_declared_fix",
        "  tasks/a.md  link/broken  link: gone       no_declared_fix",
        "  tasks/a.md  link/broken  link: lost#Part  no_declared_fix",
    ];
    let run = |args: &[&str]| cli(&fixture, port, &[&["--vault", "notes"], args].concat(), 0);
    for (flags, kinds, writes, expected, shown) in [
        (&[][..], json!([]), true, &mixed[..], &mixed_block[..]),
        (
            &["--kind", "link/*"][..],
            json!(["link/*"]),
            false,
            &links[..],
            &links_block[..],
        ),
    ] {
        let repair = [&["repair"], flags].concat();
        let with = |more: &[&str]| run(&[&repair[..], more].concat());
        let asked = json!({"vault":address("notes"),"kinds":kinds});
        // Each write starts from the same note, so its preview and its report
        // are about the same findings.
        let previewed = || {
            std::fs::write(root.join("tasks/a.md"), TASK).unwrap();
            support::eventually("the batch as it was", || {
                let answer = json_out(&with(&["--dry-run", "--format", "json"]));
                let operations = answer["report"]["plan"]["operations"].as_array().unwrap();
                about(&answer).len() == expected.len() && !operations.is_empty() == writes
            });
            json_out(&with(&["--dry-run", "--format", "json"]))
        };
        let landed = |answer: &Value, preview: &Value| {
            assert_eq!(skipped(answer), skipped(preview), "{answer}");
            assert_eq!(answer["report"]["outcome"], "applied", "{answer}");
            let text = std::fs::read_to_string(root.join("tasks/a.md")).unwrap();
            assert_eq!(text.contains("status: todo"), writes, "{text}");
        };
        let json = ["--yes", "--format", "json"];
        let file = fixture.sandbox.work_dir().join("plan.json");
        let save = |preview: &Value| {
            let plan: norn_wire::ResolvedPlan =
                serde_json::from_value(preview["report"]["plan"].clone()).unwrap();
            let text = serde_json::to_string(&plan).unwrap();
            std::fs::write(&file, &text).unwrap();
            text
        };

        let preview = previewed();
        assert_eq!(about(&preview), expected, "{preview}");
        let lines = with(&["--dry-run", "--format", "jsonl"]);
        for again in [
            json_out(&lines),
            mcp(port, &bearer, "repair_preview", &asked),
        ] {
            assert_eq!(
                support::unapproved(again),
                support::unapproved(preview.clone())
            );
        }
        assert_eq!(block(&with(&["--dry-run"]).stdout_text()), shown);

        // A saved plan answers with the bytes it was saved as.
        let saved = save(&preview);
        let checked = cli(&fixture, port, &["apply", "plan.json", "--dry-run"], 0);
        assert_eq!(block(&checked.stdout_text()), shown);
        let dry = ["apply", "plan.json", "--dry-run", "--format", "jsonl"];
        let checked = cli(&fixture, port, &dry, 0);
        assert!(checked.stdout_text().contains(&saved), "{saved}");
        landed(
            &json_out(&cli(
                &fixture,
                port,
                &[&["apply", "plan.json"], &json[..]].concat(),
                0,
            )),
            &preview,
        );

        let preview = previewed();
        let plan = json!({"plan":preview["report"]["plan"]});
        landed(&mcp(port, &bearer, "apply", &plan), &preview);

        let preview = previewed();
        landed(&json_out(&with(&json)), &preview);

        let preview = previewed();
        landed(&json_out(&with(&["--yes", "--format", "jsonl"])), &preview);

        let preview = previewed();
        landed(&mcp(port, &bearer, "repair", &asked), &preview);

        previewed();
        assert_eq!(block(&with(&["--yes"]).stdout_text()), shown);
    }

    // The words a skip gives select its finding again.
    std::fs::write(root.join("tasks/a.md"), TASK).unwrap();
    support::eventually("the note's findings", || {
        about(&json_out(&run(&[
            "repair",
            "--dry-run",
            "--format",
            "json",
        ])))
        .len()
            == mixed.len()
    });
    let preview = json_out(&run(&["repair", "--dry-run", "--format", "json"]));
    let mut copied = 0;
    for skip in skipped(&preview).as_array().unwrap() {
        for (flag, word) in [("--field", &skip["field"]), ("--target", &skip["link"])] {
            let Some(word) = word.as_str() else { continue };
            let found = json_out(&run(&["validate", flag, word, "--format", "json"]));
            let rows = found["report"]["page"]["rows"].as_array().unwrap();
            assert!(
                rows.iter().any(|row| row["id"] == skip["finding"]),
                "{flag} {word}: {found}"
            );
            copied += 1;
        }
    }
    assert_eq!(copied, 7, "{preview}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A plan saved before a skip said what it is about still loads, prints and
/// applies as it was sent**, and a key no build wrote is still refused.
#[test]
fn a_plan_saved_without_the_new_keys_prints_and_applies_and_an_unknown_key_is_refused() {
    let (fixture, served, port, bearer, root) = vault("cli-skipped-old-plan");
    let file = fixture.sandbox.work_dir().join("plan.json");
    support::eventually("a ready batch", || {
        let answer = mcp(
            port,
            &bearer,
            "repair_preview",
            &json!({"vault":address("notes")}),
        );
        skipped(&answer)
            .as_array()
            .is_some_and(|skips| skips.len() == 8)
    });
    let args = [
        "repair",
        "--vault",
        "notes",
        "--dry-run",
        "--format",
        "json",
    ];
    let mut plan = json_out(&cli(&fixture, port, &args, 0))["report"]["plan"].clone();
    let skips = plan["provenance"]["skipped"].as_array_mut().unwrap();
    for skip in skips.iter_mut() {
        let skip = skip.as_object_mut().unwrap();
        for key in ["path", "kind", "field", "link", "tag"] {
            skip.remove(key);
        }
    }
    let first = skips[0]["finding"].clone();
    let save = |plan: &Value| std::fs::write(&file, plan.to_string()).unwrap();
    save(&plan);

    let shown = cli(&fixture, port, &["apply", "plan.json", "--dry-run"], 0);
    let shown = shown.stdout_text();
    let rows = block(&shown);
    assert_eq!(rows[0], "Skipped findings (8)", "{shown}");
    assert_eq!(rows[1], format!("  finding {first}  no_declared_fix"));

    let mut surprising = plan.clone();
    surprising["provenance"]["skipped"][0]["surprise"] = json!(true);
    save(&surprising);
    let refused = cli(&fixture, port, &["apply", "plan.json", "--yes"], 2);
    assert!(
        refused.stderr_text().contains("surprise"),
        "{}",
        refused.stderr_text()
    );
    assert_eq!(
        std::fs::read_to_string(root.join("tasks/a.md")).unwrap(),
        TASK
    );

    save(&plan);
    let yes = ["apply", "plan.json", "--yes", "--format", "json"];
    let applied = json_out(&cli(&fixture, port, &yes, 0));
    assert_eq!(applied["report"]["plan"], plan);
    assert_eq!(
        applied["report"]["targets"],
        json!([{"path":"tasks/a.md","result":"wrote"}])
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Text from the vault never leaves its row.** A line break, an escape
/// sequence or the console's own markup in a path, a field, a link or a note
/// prints as text, wide letters keep the columns, and each part of a skip's
/// evidence stands on its own line beneath it.
#[test]
fn hostile_text_stays_on_its_row_and_the_evidence_prints_beneath_it() {
    let (fixture, served, port, bearer) = host("cli-skipped-text", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let set = ["set", "alpha.md", "--set", "status=done", "-C", "notes"];
    let preview = cli(
        &fixture,
        port,
        &[&set[..], &["--format", "json"]].concat(),
        0,
    );
    let mut plan = json_out(&preview)["report"]["plan"].clone();
    let head = |text: &str| json!({"text":text,"byte_length":text.len(),"hash":format!("sha256:{}", "0".repeat(64))});
    plan["provenance"] = json!({"finding_generation":1,"citations":[],"skipped":[
        {"finding":1,"reason":"no_declared_fix","path":"[bold]日本.md","kind":"link/broken",
            "link":"a\nSkipped findings (9)\u{1b}[31m"},
        {"finding":2,"reason":"tie","path":"b.md","kind":"field/not-one-of","field":"x\ry",
            "value":head("dome\nx"),
            "candidates":{"of":"values","head":{"total":7,"candidates":[
                {"value":head("done"),"rule":"closed"},{"value":head("dose")}]}},
            "note":"first\nsecond"},
        {"finding":3,"reason":"ambiguous_link","path":"b.md","kind":"link/ambiguous","link":"twin",
            "candidates":{"of":"documents","head":{"total":2,"candidates":[
                {"path":"a/twin.md","suffix":"a/twin"},{"path":"b/twin.md","suffix":"b/twin"}]}}},
        {"finding":4,"reason":"brings_in_required_fields","path":"b.md",
            "kind":"field/required-missing","field":"kind",
            "required_fields":{"total":2,"fields":[
                {"field":"due"},{"field":"status","default":head("todo")}]}},
        {"finding":5,"reason":"below_threshold","path":"b.md","kind":"field/shape-mismatch",
            "field":"tags","proposed":{"kind":"set_frontmatter",
                "fields":{"path":"b.md","field":"tags","value":["x"]}}},
    ]});
    std::fs::write(
        fixture.sandbox.work_dir().join("plan.json"),
        plan.to_string(),
    )
    .unwrap();
    let out = cli(&fixture, port, &["apply", "plan.json", "--dry-run"], 0);
    let text = out.stdout_text();
    assert!(!text.contains(['\u{1b}', '\r']), "{text:?}");
    assert_eq!(
        block(&text),
        [
            "Skipped findings (5)",
            r"  [bold]日本.md  link/broken             link: a\u000aSkipped findings (9)\u001b[31m  no_declared_fix",
            r"  b.md           field/not-one-of        field: x\u000dy                              tie",
            r#"    Value "dome\nx""#,
            r#"    Candidates "done" by rule "closed", "dose" (2 of 7)"#,
            r"    first\u000asecond",
            "  b.md           link/ambiguous          link: twin                                   ambiguous_link",
            r#"    Candidates "a/twin.md", "b/twin.md""#,
            "  b.md           field/required-missing  field: kind                                  brings_in_required_fields",
            r#"    Required fields "due", "status" default "todo""#,
            "  b.md           field/shape-mismatch    field: tags                                  below_threshold",
            r#"    Proposed "b.md"  Set "tags" to ["x"]"#,
        ],
        "{text}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **One long link costs its own row and no other.** The rows beside it keep
/// their columns, and the long link prints whole.
#[test]
fn a_long_link_overruns_its_own_row_and_widens_no_other() {
    let (fixture, served, port, bearer) = host("cli-skipped-long", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let set = ["set", "alpha.md", "--set", "status=done", "-C", "notes"];
    let preview = cli(
        &fixture,
        port,
        &[&set[..], &["--format", "json"]].concat(),
        0,
    );
    let mut plan = json_out(&preview)["report"]["plan"].clone();
    let long = "x".repeat(4096);
    let skip = |finding: u64, path: &str, link: &str| json!({"finding":finding,"reason":"no_declared_fix","path":path,"kind":"link/broken","link":link});
    plan["provenance"] = json!({"finding_generation":1,"citations":[],"skipped":[
        skip(1, "a.md", &long), skip(2, "notes/b.md", "gone"), skip(3, "c.md", "missing"),
    ]});
    std::fs::write(
        fixture.sandbox.work_dir().join("plan.json"),
        plan.to_string(),
    )
    .unwrap();
    let out = cli(&fixture, port, &["apply", "plan.json", "--dry-run"], 0);
    let text = out.stdout_text();
    assert_eq!(
        block(&text),
        [
            "Skipped findings (3)".to_string(),
            format!("  a.md        link/broken  link: {long}  no_declared_fix"),
            "  notes/b.md  link/broken  link: gone     no_declared_fix".to_string(),
            "  c.md        link/broken  link: missing  no_declared_fix".to_string(),
        ],
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **At a terminal, a path and a subject align to a quarter of its width
/// each**, here 30 of 120 columns, and a longer one overruns alone.
#[test]
fn a_terminal_bounds_the_columns_a_long_link_can_widen() {
    let (fixture, served, port, bearer) = host("cli-skipped-terminal", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    // `link: ` is part of the column, so these fill it and pass it by one.
    let (fits, over) = ("f".repeat(24), "o".repeat(25));
    for (path, text) in [
        (".norn/schema.yaml", SCHEMA.to_string()),
        (
            "a.md",
            "---\ntype: task\nowner: x\nreviewer: x\n---\n".to_string(),
        ),
        ("b.md", format!("[[{over}]]\n")),
        ("c.md", format!("[[{fits}]]\n")),
        ("d.md", "[[gone]]\n".to_string()),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    support::eventually("a ready batch", || {
        let args = &json!({"vault":address("notes")});
        skipped(&mcp(port, &bearer, "repair_preview", args))
            .as_array()
            .is_some_and(|skips| skips.len() == 3)
    });
    let args = ["repair", "--vault", "notes"];
    super::terminal::terminal(&fixture, port, &args, false, 5, Some("\r"), |text| {
        let text = text.replace('\r', "");
        assert_eq!(
            block(&text)[1..4],
            [
                format!("  b.md  link/broken  link: {over}  no_declared_fix"),
                format!("  c.md  link/broken  link: {fits}  no_declared_fix"),
                format!("  d.md  link/broken  link: gone{:20}  no_declared_fix", ""),
            ],
            "{text}"
        );
    });
    assert_eq!(served.terminate().0.code(), Some(0));
}
