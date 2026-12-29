//! Repair plans keep the host's selection, provenance and exact targets.
use super::*;

const TASK: &str = "---\ntype: task\n---\n# Task\n";

fn tasks(label: &str) -> (Fixture, Served, u16, String, PathBuf) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\nrules:\n  tasks:\n    severity: error\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n      owner:\n").unwrap();
    std::fs::create_dir(root.join("later")).unwrap();
    for path in ["a.md", "b.md", "later/c.md"] {
        std::fs::write(root.join(path), TASK).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    (fixture, served, port, bearer, root)
}

#[test]
fn approval_and_landing_show_the_value_cited_for_a_repair() {
    let (fixture, served, port, bearer) = host("cli-repair-citation", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n").unwrap();
    let path = root.join("a.md");
    std::fs::write(&path, "---\ntype: task\nstatus: complete\n---\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let cited = |text: &str| {
        let text = terminal::plain(text);
        assert!(
            text.contains("Citations:")
                && text.contains("confidence  declared")
                && text.contains("value       \"complete\""),
            "{text}"
        );
    };
    let (landing, _) = terminal::terminal(
        &fixture,
        port,
        &["-C", "notes", "repair"],
        false,
        0,
        Some("y\r"),
        cited,
    );
    cited(&landing);
    assert!(
        std::fs::read_to_string(path)
            .unwrap()
            .contains("status: done")
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn one_repair_batch_keeps_whole_documents_and_the_native_continuation() {
    let (fixture, served, port, bearer, root) = tasks("cli-repair");
    let args = [
        "repair",
        "--vault",
        "notes",
        "--where",
        "type=task",
        "--kind",
        "field/required-missing",
        "--rule",
        "tasks",
        "--severity",
        "error",
        "--threshold",
        "declared",
        "--limit",
        "1",
    ];
    let native = json_of(&call::<RepairParams>(
        port,
        &bearer,
        Verb::Repair,
        &json!({
            "vault":address("notes"),"mode":"preview","predicates":[{"op":"eq","key":"type","value":"task"}],
            "kinds":["field/required-missing"],"rule":"tasks","severity":"error","threshold":"declared","limit":1
        }),
    ));
    assert_eq!(native["report"]["outcome"], "previewed", "{native}");
    let plan = &native["report"]["plan"];
    assert_eq!(plan["transitions"][0]["path"], "a.md", "{plan}");
    assert_eq!(plan["provenance"]["remaining"], 4);
    assert_eq!(plan["provenance"]["skipped"].as_array().unwrap().len(), 1);
    for format in ["json", "jsonl"] {
        let output = cli(
            &fixture,
            port,
            &[&args[..], &["--format", format]].concat(),
            0,
        );
        assert_eq!(
            support::unapproved(serde_json::from_slice(&output.stdout).unwrap()),
            support::unapproved(native.clone())
        );
    }
    let cursor = plan["provenance"]["cursor"].as_str().unwrap();
    let next = cli(
        &fixture,
        port,
        &[
            &args[..],
            &["--cursor", cursor, "--yes", "--format", "json"],
        ]
        .concat(),
        0,
    );
    let answer: Value = serde_json::from_slice(&next.stdout).unwrap();
    assert_eq!(
        answer["report"]["targets"],
        json!([{"path":"b.md","result":"wrote"}])
    );
    assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), TASK);
    assert!(
        std::fs::read_to_string(root.join("b.md"))
            .unwrap()
            .contains("status: todo")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("later/c.md")).unwrap(),
        TASK
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn the_prompt_shows_skips_and_continuation_and_approval_never_reselects() {
    let (fixture, served, port, _, root) = tasks("cli-repair-confirm");
    let args = ["-C", "notes", "repair", "--limit", "1", "--path", "**/*.md"];
    let (declined, _) = terminal::terminal(&fixture, port, &args, false, 5, Some("\r"), |text| {
        let text = terminal::plain(text);
        for part in [
            "Preview",
            "a.md",
            "status",
            "todo",
            "declared",
            "Skipped",
            "no_declared_fix",
            "remaining           4",
            "--cursor",
            "advisories omitted",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    });
    assert!(declined.contains("Preview"));
    let mut plan = Value::Null;
    assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), TASK);
    let args = [&args[..], &["--format", "jsonl"]].concat();
    let (applied, _) = terminal::terminal(&fixture, port, &args, false, 0, Some("y\r"), |text| {
        let preview: Value = text
            .lines()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or_else(|| panic!("missing preview in {text}"));
        plan = preview["report"]["plan"].clone();
        assert_eq!(plan["vault"]["by"], "resolved");
        // This new first match would displace a.md in a newly planned batch.
        cli(
            &fixture,
            port,
            &[
                "-C",
                "notes",
                "new",
                "0.md",
                "--content",
                "# Task\n",
                "--yes",
            ],
            0,
        );
        cli(
            &fixture,
            port,
            &[
                "-C",
                "notes",
                "set",
                "0.md",
                "--set",
                "type=task",
                "--force",
                "--yes",
            ],
            0,
        );
    });
    let after: Value = serde_json::from_str(&applied).unwrap();
    assert_eq!(after["report"]["plan"], plan);
    assert_eq!(
        after["report"]["targets"],
        json!([{"path":"a.md","result":"wrote"}])
    );
    assert!(
        !std::fs::read_to_string(root.join("0.md"))
            .unwrap()
            .contains("status")
    );
    assert_eq!(std::fs::read_to_string(root.join("b.md")).unwrap(), TASK);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_suggestion_needs_consent_and_both_address_conditions_still_hold_at_apply() {
    let (fixture, served, port, bearer) = host("cli-repair-suggestion", "[endpoint]\nbogus=1\n");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nrules:\n  stale:\n    match: {path: 'drafts/**'}\n    required: {title: {}}\n",
    )
    .unwrap();
    let holder = root.join("holder.md");
    let original = "See [[abcdefghix]].\n";
    std::fs::write(&holder, original).unwrap();
    std::fs::write(root.join("abcdefghij.md"), "# Target\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = ["repair", "--vault", "notes", "--kind", "link/broken"];
    let (text, _) = terminal::terminal(&fixture, port, &args, false, 0, None, |_| {});
    for part in [
        "Preview",
        "Nothing to change",
        "below_threshold",
        "similarity",
        "Repair advisories",
        "rule_matches_nothing",
        "stale",
    ] {
        assert!(text.contains(part), "{text}");
    }
    let suggested = [&args[..], &["--threshold", "suggested"]].concat();
    let preview = cli(
        &fixture,
        port,
        &[&suggested[..], &["--format", "json", "--dry-run"]].concat(),
        0,
    );
    let warning: Value = serde_json::from_slice(&preview.stderr).unwrap();
    assert_eq!(warning["type"], "warning");
    let answer: Value = serde_json::from_slice(&preview.stdout).unwrap();
    let plan = &answer["report"]["plan"];
    assert_eq!(
        plan["provenance"]["citations"][0]["findings"][0]["confidence"],
        "suggested"
    );
    assert!(plan["provenance"]["advisories"]["computed"]["items"].as_array().unwrap().contains(
        &json!({"kind":"schema_hygiene","hygiene":{"case":"rule_matches_nothing","rule":"stale"}})
    ));
    let conditions: Vec<norn_wire::PlanCondition> =
        serde_json::from_value(plan["conditions"].clone()).unwrap();
    for (address, resolution) in [
        ("abcdefghix", norn_wire::Resolves::none()),
        (
            "abcdefghij",
            norn_wire::Resolves::one(norn_wire::DocumentPath::new("abcdefghij.md").unwrap()),
        ),
    ] {
        assert!(
            conditions.contains(&norn_wire::PlanCondition::address_resolution(
                norn_wire::LinkKey::new(
                    norn_wire::DocumentPath::new("holder.md").unwrap(),
                    norn_wire::LinkFamily::Wikilink,
                    address
                ),
                resolution
            ))
        );
    }
    let (out, err) =
        terminal::terminal(&fixture, port, &suggested, false, 22, Some("y\r"), |text| {
            for part in [
                "Preview",
                "suggested",
                "similarity",
                "Planning condition",
                "abcdefghix",
                "abcdefghij",
            ] {
                assert!(text.contains(part), "{text}");
            }
            cli(
                &fixture,
                port,
                &[
                    "--vault",
                    "notes",
                    "new",
                    "abcdefghix.md",
                    "--content",
                    "# Now matches",
                    "--yes",
                ],
                0,
            );
        });
    assert!(out.is_empty());
    assert!(
        err.contains("condition_failed") && err.contains("fresh proposal"),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&holder).unwrap(), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn invalid_repair_input_stops_locally_and_an_unknown_filter_cannot_broaden_a_write() {
    let fixture = Fixture::new("cli-repair-usage");
    let port = free_port();
    for options in [
        ["--threshold", "any"],
        ["--limit", "0"],
        ["--kind", "invalid"],
        ["--severity", "any"],
        ["--dry-run", "--yes"],
        ["--force", "--yes"],
        ["--condition", "{}"],
        ["--rule", ""],
    ] {
        cli(&fixture, port, &["repair", options[0], options[1]], 2);
    }
    let (fixture, served, port, _, root) = tasks("cli-repair-unsatisfied");
    let out = cli(
        &fixture,
        port,
        &[
            "-C",
            "notes",
            "repair",
            "--yes",
            "--where",
            "typo=task",
            "--format",
            "jsonl",
        ],
        2,
    );
    let error = plan_error(&out, "request/unsatisfied");
    assert!(error["error"]["detail"].to_string().contains("typo"));
    assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), TASK);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn an_interruption_keeps_the_repair_plan_for_explicit_recovery() {
    let (fixture, served, port, _, root) = tasks("cli-repair-recovery");
    let args = ["repair", "--vault", "notes", "--format", "json"];
    let preview = cli(&fixture, port, &args, 0);
    let before: Value = serde_json::from_slice(&preview.stdout).unwrap();
    let locked = root.join("later");
    set_mode(&locked, 0o555);
    let interrupted = cli(&fixture, port, &[&args[..], &["--yes"]].concat(), 6);
    set_mode(&locked, 0o755);
    let error = plan_error(&interrupted, "vault/plan-interrupted");
    let detail = &error["error"]["detail"];
    assert_eq!(detail["plan"], before["report"]["plan"]);
    assert_eq!(detail["landed"], json!(["a.md", "b.md"]));
    assert_eq!(detail["cause"]["kind"], "io_failure");
    assert_eq!(std::fs::read_to_string(locked.join("c.md")).unwrap(), TASK);
    std::fs::write(
        fixture.sandbox.work_dir().join("recovery.json"),
        detail["plan"].to_string(),
    )
    .unwrap();
    let applied = cli(
        &fixture,
        port,
        &["apply", "recovery.json", "--yes", "--format", "jsonl"],
        0,
    );
    let after: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(after["report"]["plan"], detail["plan"]);
    assert_eq!(
        after["report"]["targets"],
        json!([
            {"path":"a.md","result":"found"}, {"path":"b.md","result":"found"},
            {"path":"later/c.md","result":"wrote"}
        ])
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **The preview says what a repair writes, alike on the CLI and MCP, and each
/// applies exactly that**: a list item, a renamed field, and a skip where a
/// comment could not stay.
#[test]
fn a_repair_of_commented_fields_previews_and_applies_alike_on_every_surface() {
    use super::super::read_cli::{json_out, mcp_in_full, mcp_preview};
    const BEFORE: &str = "---\ntype: task\nold: \"x\"  # agreed with Kim\nlabels: # ask Sam\n  - crimson # audit\n  - 'blue' # keep\n  - | # why\n    navy\n---\n";
    const AFTER: &str = "---\ntype: task\nnew: \"x\"  # agreed with Kim\nlabels: # ask Sam\n  - red # audit\n  - 'blue' # keep\n  - | # why\n    navy\n---\n";
    let (fixture, served, port, bearer) = host("cli-repair-comments", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\nfields:\n  labels: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      labels: {values: [red, blue], synonyms: {crimson: red}}\n    forbidden:\n      old: {rename_to: new}\n").unwrap();
    let path = root.join("a.md");
    std::fs::write(&path, BEFORE).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let run = |args: &[&str]| cli(&fixture, port, &[&["--vault", "notes"], args].concat(), 0);
    let asked = json!({"vault":address("notes")});
    let previewed = || {
        std::fs::write(&path, BEFORE).unwrap();
        support::eventually("the note as it was", || {
            let answer = json_out(&run(&["repair", "--dry-run", "--format", "json"]));
            answer["report"]["plan"]["operations"]
                .as_array()
                .is_some_and(|operations| operations.len() == 2)
        });
        json_out(&run(&["repair", "--dry-run", "--format", "json"]))
    };

    let preview = previewed();
    assert_eq!(
        support::unapproved(mcp_preview(port, &bearer, "repair", &asked)),
        support::unapproved(preview.clone())
    );
    let shown = run(&["repair", "--dry-run"]).stdout_text();
    for said in [
        "  ~ rename field  \"a.md\"      \"old\" → \"new\"\n",
        "  ~ set field     \"a.md\"      \"labels\": ",
        "\n\nSkipped findings:\n",
        "\n\n1 record\n",
    ] {
        assert!(shown.contains(said), "{said}: {shown}");
    }
    let recorded = &preview["report"]["plan"]["transitions"];
    let applied = |answer: &Value| {
        assert_eq!(answer["report"]["outcome"], "applied", "{answer}");
        assert_eq!(
            &answer["report"]["plan"]["transitions"], recorded,
            "{answer}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), AFTER);
    };
    applied(&json_out(&run(&["repair", "--yes", "--format", "json"])));
    previewed();
    applied(&mcp_in_full(port, &bearer, "repair", &asked));
    let preview = previewed();
    applied(&mcp_in_full(
        port,
        &bearer,
        "apply",
        &json!({"plan":preview["report"]["plan"]}),
    ));
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A route by a note's own fields moves and renames it alike on the CLI and
/// MCP**, links in both syntaxes following; a note without the field stays, its
/// row naming why, and a field edited after the preview refuses the reviewed
/// plan.
#[test]
fn a_route_by_fields_previews_and_applies_alike_on_every_surface() {
    use super::super::read_cli::{json_out, mcp, mcp_in_full, mcp_preview};
    const NOTE: &str = "---\nproject: Rail\ntitle: Spring Launch\n---\n# Plan\n";
    const HOLDER: &str = "[[Untitled#Plan|plan]] [p](./inbox/Untitled.md#plan)\n";
    let (fixture, served, port, bearer) = host("cli-repair-fields", "");
    let root = fixture.sandbox.work_dir().join("notes");
    for folder in [".norn", "inbox"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\nrules:\n  inbox:\n    match: {path: 'inbox/**'}\n    allowed_paths:\n      paths: ['projects/**']\n      route: 'projects/{{frontmatter.project}}/{{frontmatter.title | slug}}.md'\n").unwrap();
    let from = root.join("inbox/Untitled.md");
    let to = root.join("projects/Rail/spring-launch.md");
    let holder = root.join("h.md");
    std::fs::write(root.join("inbox/none.md"), "---\ntitle: x\n---\n").unwrap();
    std::fs::write(&from, NOTE).unwrap();
    std::fs::write(&holder, HOLDER).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let run = |args: &[&str]| cli(&fixture, port, &[&["--vault", "notes"], args].concat(), 0);
    let asked = json!({"vault":address("notes")});
    let previewed = || {
        let _ = std::fs::remove_file(&to);
        std::fs::write(&from, NOTE).unwrap();
        std::fs::write(&holder, HOLDER).unwrap();
        let mut answer = Value::Null;
        support::eventually("the note as it was", || {
            answer = json_out(&run(&["repair", "--dry-run", "--format", "json"]));
            answer["report"]["plan"]["operations"][0]["cascade"]
                .as_array()
                .is_some_and(|links| links.len() == 2)
        });
        answer
    };
    let preview = previewed();
    assert_eq!(
        support::unapproved(mcp_preview(port, &bearer, "repair", &asked)),
        support::unapproved(preview.clone())
    );
    let shown = run(&["repair", "--dry-run"]).stdout_text();
    for said in [
        "projects/Rail/spring-launch.md",
        "route_field_unusable",
        "reads the field `project`, which the note does not hold",
    ] {
        assert!(shown.contains(said), "{said}: {shown}");
    }
    let recorded = &preview["report"]["plan"]["transitions"];
    let applied = |answer: &Value| {
        assert_eq!(answer["report"]["outcome"], "applied", "{answer}");
        assert_eq!(
            &answer["report"]["plan"]["transitions"], recorded,
            "{answer}"
        );
        assert_eq!(std::fs::read_to_string(&to).unwrap(), NOTE);
        assert!(!from.exists() && root.join("inbox/none.md").exists());
        assert_eq!(
            std::fs::read_to_string(&holder).unwrap(),
            "[[spring-launch#Plan|plan]] [p](./projects/Rail/spring-launch.md#plan)\n"
        );
    };
    applied(&json_out(&run(&["repair", "--yes", "--format", "json"])));
    previewed();
    applied(&mcp_in_full(port, &bearer, "repair", &asked));
    let preview = previewed();
    let edited = NOTE.replace("Rail", "Sea");
    std::fs::write(&from, &edited).unwrap();
    let refused = mcp(
        port,
        &bearer,
        "apply",
        &json!({"plan":preview["report"]["plan"]}),
    );
    assert!(
        refused.to_string().contains("vault/plan-refused"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&from).unwrap(), edited);
    assert!(!to.exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}
