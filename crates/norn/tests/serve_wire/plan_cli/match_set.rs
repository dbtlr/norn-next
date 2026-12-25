//! Match-set conditions through the shipped CLI: a preview and an apply, by
//! verb and by plan, refuse a claimant the caller did not name, and a saved
//! plan finishes what it started.
use super::*;
use std::fs;

const SCHEMA: &str = "version: 1\nfields:\n  owner: { type: link }\ncreatable:\n  task:\n    target: \"tasks/T-{{seq}}.md\"\n    frontmatter_defaults:\n      status: todo\n";

/// Two tasks, one claiming the id `T-1`, and a log no match set names.
fn a_task_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("notes");
    for (at, content) in [
        (".norn/schema.yaml", SCHEMA),
        (
            "tasks/T-1.md",
            "---\nid: T-1\nowner: \"[[Ada]]\"\n---\n# One\n",
        ),
        ("tasks/T-2.md", "---\nid: T-2\n---\n# Two\n"),
        ("log.md", "draft\n"),
    ] {
        fs::create_dir_all(root.join(at).parent().unwrap()).unwrap();
        fs::write(root.join(at), content).unwrap();
    }
    root
}

/// Every note of the vault with its bytes.
fn contents(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut held = Vec::new();
    for folder in ["", "tasks", "archive"] {
        let Ok(entries) = fs::read_dir(root.join(folder)) else {
            continue;
        };
        for at in entries.map(|entry| entry.unwrap().path()) {
            if at.is_file() {
                held.push((at.clone(), fs::read(&at).unwrap()));
            }
        }
    }
    held.sort();
    held
}

fn checks(output: &norn_testkit::process::Outcome) -> Vec<Value> {
    plan_error(output, "vault/plan-refused")["error"]["detail"]["checks"]
        .as_array()
        .unwrap()
        .clone()
}

/// **A second claimant refuses a write in a preview and in an apply**, by
/// field, by link field, by stem and by a number a creation rule allocates,
/// with every note as it was; the same writes go through while the set is
/// unchanged.
#[test]
fn a_second_claimant_refuses_each_surface_before_any_write() {
    let (fixture, served, port, bearer) = host("cli-match-set", "");
    let root = a_task_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let by_id = r#"{"condition":"match_set","match":{"by":"fields","eq":[{"key":"id","value":"T-1"}]},"expected":["tasks/T-1.md"]}"#;
    let by_link = r#"{"condition":"match_set","match":{"by":"fields","eq":[{"key":"owner","value":"Ada"}]},"expected":["tasks/T-1.md"]}"#;
    let by_stem = r#"{"condition":"match_set","match":{"by":"stem","stem":"t-1"},"expected":["tasks/T-1.md"]}"#;
    let created = r#"{"condition":"match_set","match":{"by":"created_stem"},"expected":[]}"#;
    let set = ["set", "tasks/T-1.md", "--set", "status=done"];
    let new = ["new", "--as", "task"];
    let run = |write: &[&str], condition: &str, mode: &str, exit: i32| {
        let args = [
            write,
            &[
                "--vault",
                "notes",
                "--condition",
                condition,
                "--format",
                "json",
                mode,
            ],
        ]
        .concat();
        cli(&fixture, port, &args, exit)
    };
    let cases = [
        (&set[..], by_id),
        (&set[..], by_link),
        (&set[..], by_stem),
        (&new[..], created),
    ];
    for (write, condition) in cases {
        let out = run(write, condition, "--dry-run", 0);
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        let recorded = &answer["report"]["plan"]["conditions"][0];
        assert_eq!(recorded["condition"], "match_set", "{answer}");
        if condition == created {
            assert_eq!(recorded["match"], json!({"by":"stem","stem":"T-3"}));
        }
    }

    fs::create_dir(root.join("archive")).unwrap();
    fs::write(
        root.join("archive/copy.md"),
        "---\nid: T-1\nowner: \"[[Ada]]\"\n---\n",
    )
    .unwrap();
    fs::write(root.join("archive/t-1.md"), "a second name\n").unwrap();
    fs::write(root.join("archive/T-3.md"), "a number taken elsewhere\n").unwrap();
    let before = contents(&root);
    for ((write, condition), unexpected) in cases.into_iter().zip([
        "archive/copy.md",
        "archive/copy.md",
        "archive/t-1.md",
        "archive/T-3.md",
    ]) {
        for mode in ["--yes", "--dry-run"] {
            // The apply takes in a save the watcher still holds. A preview
            // answers what a read answers, once the entry has indexed it.
            let refused = checks(&run(write, condition, mode, 22));
            assert_eq!(refused.len(), 1, "{refused:?}");
            assert_eq!(refused[0]["check"], "match_set_differs", "{refused:?}");
            assert_eq!(
                refused[0]["unexpected"],
                json!({"paths":[unexpected],"total":1})
            );
        }
        assert_eq!(contents(&root), before);
    }

    // The words a person reads name the condition and both sets.
    let words = cli(
        &fixture,
        port,
        &[
            &set[..],
            &["--vault", "notes", "--condition", by_id, "--yes"],
        ]
        .concat(),
        22,
    );
    let words = words.stderr_text().to_string();
    for part in [
        r#"that have "id" "T-1""#,
        r#"Expected "tasks/T-1.md""#,
        r#"Unexpected: "archive/copy.md""#,
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }

    let typo = by_id.replace(r#""key":"id""#, r#""key":"idd""#);
    let unknown = checks(&run(&set, &typo, "--yes", 22));
    assert_eq!(unknown[0]["check"], "match_set_unknown", "{unknown:?}");
    assert!(unknown[0]["detail"].as_str().unwrap().contains("idd"));
    assert_eq!(contents(&root), before);

    fs::remove_dir_all(root.join("archive")).unwrap();
    // A note whose fields are unknown refuses a match on fields, by name.
    fs::write(root.join("bad.md"), "---\nid: T-1\nbad: [\n---\n").unwrap();
    let before = contents(&root);
    for mode in ["--yes", "--dry-run"] {
        let unknown = checks(&run(&set, by_id, mode, 22));
        assert_eq!(unknown[0]["check"], "match_set_unknown", "{unknown:?}");
        let detail = unknown[0]["detail"].as_str().unwrap();
        assert!(detail.contains("`bad.md`"), "{detail}");
        run(&set, by_stem, "--dry-run", 0);
    }
    assert_eq!(contents(&root), before);
    fs::remove_file(root.join("bad.md")).unwrap();
    for (write, condition) in cases {
        run(write, condition, "--yes", 0);
    }
    assert!(root.join("tasks/T-3.md").is_file());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A reviewed plan keeps its match set and finishes what it began.** One
/// creation and the note that logs it: the plan part landed goes on to its
/// end, a second send finds it whole, and a foreign claimant refuses the
/// send in between.
#[test]
fn a_saved_plan_is_checked_again_and_finishes_its_own_part_landing() {
    let (fixture, served, port, bearer) = host("cli-match-set-replay", "");
    let root = a_task_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let saved = fixture.sandbox.work_dir().join("plan.json");
    let authored = json!({"plan":"operations","vault":address("notes"),"operations":[
        {"kind":"create_by_rule","fields":{"rule":"task"},"id":"new-task"},
        {"kind":"str_replace","fields":{"path":"log.md","old_str":"draft","new_str":"logged"},
         "conditions":[{"condition":"match_set",
            "match":{"by":"created_stem","operation":"new-task"},"expected":[]}]},
    ]});
    fs::write(&saved, authored.to_string()).unwrap();
    let apply = |mode: &str, exit: i32| {
        cli(
            &fixture,
            port,
            &["apply", "plan.json", mode, "--format", "json"],
            exit,
        )
    };
    let preview: Value = serde_json::from_slice(&apply("--dry-run", 0).stdout).unwrap();
    let plan = &preview["report"]["plan"];
    fs::write(&saved, plan.to_string()).unwrap();

    // The creation landed and the log did not, as an interruption leaves it.
    let created = plan["operations"][0]["fields"].clone();
    assert_eq!(created["path"], "tasks/T-3.md");
    fs::write(
        root.join("tasks/T-3.md"),
        created["content"].as_str().unwrap(),
    )
    .unwrap();
    fs::write(root.join("t-3.md"), "another writer\n").unwrap();
    let before = contents(&root);
    let refused = checks(&apply("--yes", 22));
    assert_eq!(
        refused[0]["unexpected"],
        json!({"paths":["t-3.md"],"total":1}),
        "the plan's own note is no difference: {refused:?}"
    );
    assert_eq!(contents(&root), before);

    fs::remove_file(root.join("t-3.md")).unwrap();
    for results in [["wrote", "found"], ["found", "found"]] {
        let out: Value = serde_json::from_slice(&apply("--yes", 0).stdout).unwrap();
        assert_eq!(
            out["report"]["targets"],
            json!([
                {"path":"log.md","result":results[0]},
                {"path":"tasks/T-3.md","result":results[1]},
            ])
        );
    }
    assert_eq!(fs::read_to_string(root.join("log.md")).unwrap(), "logged\n");

    // A stem of an operation that creates nothing is a fault of the plan.
    let mut wrong = authored;
    wrong["operations"][1]["conditions"][0]["match"] = json!({"by":"created_stem"});
    fs::write(&saved, wrong.to_string()).unwrap();
    let fault = plan_error(&apply("--yes", 2), "request/plan-invalid");
    assert_eq!(
        fault["error"]["detail"]["fault"],
        json!({"kind":"uncreated_stem","position":1})
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
