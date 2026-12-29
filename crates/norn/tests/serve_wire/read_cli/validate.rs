//! `validate` through the installed CLI: the filtered error verdict and the
//! exit it decides, compared with the same host's native and MCP answers.
use super::{from_lines, json_out, mcp, mcp_preview};
use crate::cli::cli;
use crate::rebuild_cli::cli_past_held;
use crate::*;
use norn_wire::FindParams;

/// Two rules filed under one kind at two severities, and a broken link: the
/// findings in `(kind, path)` order are a warning at `a-note.md`, one at
/// `b-note.md`, the only error at `z-task.md`, then a broken-link warning at
/// `c-link.md`. So with a bound of one, the first page holds no error and a
/// later one does, and the last page holds none while an earlier one does.
const SCHEMA: &str = "version: 1\nrules:\n  notes:\n    severity: warning\n    match: \
    {frontmatter: {type: note}}\n    required:\n      status:\n  tasks:\n    severity: error\n    \
    match: {frontmatter: {type: task}}\n    required:\n      status:\n";

pub(super) fn served_findings(label: &str) -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), SCHEMA).unwrap();
    for (path, text) in [
        ("a-note.md", "---\ntype: note\n---\n# A\nRelease plan\n"),
        ("b-note.md", "---\ntype: note\n---\n# B\n"),
        ("z-task.md", "---\ntype: task\n---\n# Z\nRelease task\n"),
        ("c-link.md", "---\ntype: page\n---\nSee [[nowhere]].\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let every = validating(json!([]));
    support::eventually("every finding to stand on a Ready vault", || {
        let answer = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &every,
        ));
        answer["reading"]["trust"]["state"] == "ready"
            && answer["report"]["page"]["rows"].as_array().map(Vec::len) == Some(4)
    });
    (fixture, served, port, bearer)
}

/// The params a validate of `predicates` sends, every other part unset.
fn validating(predicates: Value) -> Value {
    json!({"vault":address("notes"),"predicates":predicates,"kinds":[],"severity":null,
        "rule":null,"summary":false,"limit":null,"after":null})
}

#[test]
fn the_filtered_verdict_decides_exits_zero_three_and_four_with_both_facts_kept() {
    let (fixture, served, port, bearer) = served_findings("cli-validate");
    let with = |patch: Value| {
        let mut body = validating(json!([]));
        for (key, value) in patch.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    // Each invocation, the params it must send, its exit, and its verdict.
    let cases: Vec<(Vec<&str>, Value, i32, bool)> = vec![
        (vec!["validate"], with(json!({})), 4, true),
        (
            vec!["validate", "--summary"],
            with(json!({"summary":true})),
            4,
            true,
        ),
        // The error stands outside the selection: another rule, another
        // document's fields, another kind, or no finding at all.
        (
            vec!["validate", "--rule", "notes"],
            with(json!({"rule":"notes"})),
            0,
            false,
        ),
        (
            vec!["validate", "--rule", "notes", "--summary"],
            with(json!({"rule":"notes","summary":true})),
            0,
            false,
        ),
        (
            vec!["validate", "--eq", "type:note"],
            validating(json!([{"op":"eq","key":"type","value":"note"}])),
            0,
            false,
        ),
        (
            vec!["validate", "--kind", "link/broken", "--severity", "warning"],
            with(json!({"kinds":["link/broken"],"severity":"warning"})),
            0,
            false,
        ),
        (
            vec!["validate", "--severity", "warning"],
            with(json!({"severity":"warning"})),
            0,
            false,
        ),
        (
            vec!["validate", "--severity", "warning", "--summary"],
            with(json!({"severity":"warning","summary":true})),
            0,
            false,
        ),
        (
            vec!["validate", "--path", "none/**"],
            validating(json!([{"op":"path","glob":"none/**"}])),
            0,
            false,
        ),
        (
            vec!["validate", "--path", "z-*", "--severity", "error"],
            with(json!({"predicates":[{"op":"path","glob":"z-*"}],"severity":"error"})),
            4,
            true,
        ),
        // An unsatisfied part alone, then beside errors: 3 either way, and
        // the verdict still says whether errors stand.
        (
            vec!["validate", "--eq", "tpye:note"],
            validating(json!([{"op":"eq","key":"tpye","value":"note"}])),
            3,
            false,
        ),
        (
            vec!["validate", "--resolves", "z-task"],
            validating(json!([{"op":"resolves","target":"z-task"}])),
            3,
            true,
        ),
        (
            vec!["validate", "--resolves", "z-task", "--summary"],
            with(json!({"predicates":[{"op":"resolves","target":"z-task"}],"summary":true})),
            3,
            true,
        ),
    ];
    for (args, body, exit, has_errors) in &cases {
        let native = json_of(&call::<ValidateParams>(port, &bearer, Verb::Validate, body));
        assert_eq!(
            native["report"]["has_errors"], *has_errors,
            "{args:?}: {native}"
        );
        assert_eq!(
            native["unsatisfied"].as_array().unwrap().is_empty(),
            *exit != 3,
            "{args:?}: {native}"
        );
        assert_eq!(mcp(port, &bearer, "validate", body), native, "{args:?}");
        let mut argv = vec!["--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        assert_eq!(
            json_out(&cli(&fixture, port, &argv, *exit)),
            native,
            "{args:?}"
        );
    }

    // Every page of a bound of one: the first holds a warning and the error
    // stands later, the last holds a warning and the error stood earlier.
    let run = |args: &[&str], exit| {
        let mut argv = vec!["--vault", "notes", "--format", "jsonl"];
        argv.extend_from_slice(args);
        cli(&fixture, port, &argv, exit)
    };
    let mut pages = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = vec!["validate", "--limit", "1"];
        if let Some(cursor) = &cursor {
            args.extend(["--cursor", cursor.as_str()]);
        }
        let (page, rows) = from_lines(&run(&args, 4), &["report", "page"]);
        assert_eq!(rows, 1);
        assert_eq!(page["report"]["has_errors"], true, "{page}");
        cursor = page["report"]["page"]["next"].as_str().map(str::to_owned);
        pages.push(page["report"]["page"]["rows"][0].clone());
        if cursor.is_none() {
            break;
        }
    }
    let read: Vec<(&str, &str)> = pages
        .iter()
        .map(|row| {
            (
                row["path"].as_str().unwrap(),
                row["severity"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            ("a-note.md", "warning"),
            ("b-note.md", "warning"),
            ("z-task.md", "error"),
            ("c-link.md", "warning"),
        ]
    );
    // An empty page and an unsatisfied one still end with their meta line,
    // and a summary is one line.
    let (empty, rows) = from_lines(
        &run(&["validate", "--path", "none/**"], 0),
        &["report", "page"],
    );
    assert_eq!(
        (rows, empty["report"]["has_errors"].clone()),
        (0, json!(false))
    );
    let (_, rows) = from_lines(
        &run(&["validate", "--eq", "tpye:note"], 3),
        &["report", "page"],
    );
    assert_eq!(rows, 0);
    let summary = run(&["validate", "--summary"], 4);
    assert_eq!(summary.stdout_text().lines().count(), 1);
    assert_eq!(
        json_out(&summary),
        mcp(port, &bearer, "validate", &with(json!({"summary":true})))
    );

    // The human views say what stands, beside the rows or tallies.
    let human = |args: &[&str], exit| {
        let mut argv = vec!["--vault", "notes"];
        argv.extend_from_slice(args);
        cli(&fixture, port, &argv, exit).stdout_text()
    };
    let first = human(&["validate", "--limit", "1"], 4);
    for expected in [
        "a-note.md",
        "field/required-missing",
        "Verdict: at least one matching error was found.",
        "More rows. Continue with --cursor",
    ] {
        assert!(first.contains(expected), "{expected}: {first}");
    }
    assert!(!first.contains("z-task.md"), "{first}");
    let tallies = human(&["validate", "--summary", "--rule", "notes"], 0);
    assert!(
        tallies.contains("field/required-missing")
            && tallies.contains('2')
            && tallies.contains("Verdict: no matching errors."),
        "{tallies}"
    );
    let both = human(&["validate", "--resolves", "z-task"], 3);
    assert!(
        both.contains("Unsatisfied:") && both.contains("Verdict: at least one matching error"),
        "{both}"
    );
    let summary = human(&["validate", "--summary"], 4);
    assert!(
        summary.contains("Verdict: at least one matching error was found."),
        "{summary}"
    );
    // A page past the error holds none. The earlier error still determines
    // the verdict for the full selection.
    let (through_error, _) =
        from_lines(&run(&["validate", "--limit", "3"], 4), &["report", "page"]);
    let after = through_error["report"]["page"]["next"].as_str().unwrap();
    let (past, rows) = from_lines(
        &run(&["validate", "--cursor", after], 4),
        &["report", "page"],
    );
    assert!(rows > 0, "{past}");
    assert!(
        past["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["severity"] != "error"),
        "{past}"
    );
    assert_eq!(past["report"]["has_errors"], true);
    assert_eq!(
        human(&["validate", "--path", "none/**"], 0),
        "0 records\nVerdict: no matching errors.\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn malformed_validate_selections_exit_two_before_any_dispatch() {
    let fixture = Fixture::new("cli-validate-syntax");
    let port = free_port().to_string();
    for args in [
        vec!["validate", "--kind", "nope"],
        vec!["validate", "--severity", "fatal"],
        vec!["validate", "--rule", ""],
        vec!["validate", "--field", ""],
        vec!["validate", "--target", ""],
        vec!["validate", "--summary", "--limit", "2"],
        vec!["validate", "--summary", "--cursor", "abc"],
        vec!["validate", "--fields", "rows"],
    ] {
        let mut argv = vec!["--port", &port, "--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        let output = norn_testkit::process::Run::new(&fixture.sandbox, &fixture.binary)
            .args(&argv)
            .wait()
            .unwrap();
        assert_eq!(
            output.status,
            norn_testkit::process::RunStatus::Exited(2),
            "{args:?}: {}",
            output.stderr_text()
        );
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(output.stderr_text().lines().count(), 1, "{args:?}");
    }
    for (args, expected) in [
        (vec!["validate", "-h"], "Report the findings"),
        (vec!["validate", "--help"], "Exit 4"),
    ] {
        let output = norn_testkit::process::Run::new(&fixture.sandbox, &fixture.binary)
            .args(&args)
            .wait()
            .unwrap();
        assert_eq!(output.status, norn_testkit::process::RunStatus::Exited(0));
        let text = output.stdout_text();
        assert!(text.contains(expected), "{args:?}: {text}");
        assert!(!text.contains("--fields"), "{args:?}: {text}");
    }
    assert!(!fixture.tokens_file().exists());
}

#[cfg(feature = "counters")]
#[test]
fn a_validate_on_a_ready_host_dispatches_once_whatever_its_verdict() {
    let (fixture, served, port, bearer) = served_findings("cli-validate-once");
    for (args, exit) in [
        (vec!["validate", "--limit", "1"], 4),
        (vec!["validate", "--summary"], 4),
        (vec!["validate", "--rule", "notes"], 0),
        (vec!["validate", "--resolves", "z-task"], 3),
    ] {
        let before = counted::counters(port, &bearer);
        let mut argv = vec!["--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        cli(&fixture, port, &argv, exit);
        let after = counted::counters(port, &bearer);
        assert_eq!(
            counted::delta(&before, &after, "serve.dispatches"),
            1,
            "{args:?}"
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A field only a schema rule names answers every read on both surfaces before
/// a note carries it, and follows the active rules: a refused reload keeps the
/// last good ones, and an accepted one adds and drops their fields.
#[test]
fn a_field_only_a_rule_names_is_known_while_the_rule_is_active() {
    let (fixture, served, port, bearer) = host("cli-rule-fields", "");
    let root = fixture.sandbox.work_dir().join("notes");
    let schema = root.join(".norn/schema.yaml");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        &schema,
        "version: 1\nrules:\n  owned:\n    severity: error\n    required:\n      owner:\n  \
         tasks:\n    severity: warning\n    match: {frontmatter: {type: task}}\n    \
         required:\n      assignee:\n",
    )
    .unwrap();
    for (name, kind) in [
        ("a", "note"),
        ("b", "note"),
        ("c", "note"),
        ("d", "task"),
        ("e", "task"),
    ] {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\ntype: {kind}\n---\nA body.\n"),
        )
        .unwrap();
    }
    let every = ["a.md", "b.md", "c.md", "d.md", "e.md"];
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    support::eventually("every finding to stand on a Ready vault", || {
        let body = validating(json!([]));
        let answer = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &body,
        ));
        answer["reading"]["trust"]["state"] == "ready"
            && answer["report"]["page"]["rows"].as_array().map(Vec::len) == Some(7)
    });

    // Each read over the CLI, equal to the tool's over the same predicates.
    let read = |tool: &str, filters: &[&str], predicates: Value, exit: i32| {
        let args = [&["--vault", "notes", "--format", "json", tool], filters].concat();
        let answer = json_out(&cli(&fixture, port, &args, exit));
        let body = match tool {
            "validate" => validating(predicates),
            "count" => json!({"vault":address("notes"),"predicates":predicates,"by":[],
                "limit":null,"after":null}),
            _ => json!({"vault":address("notes"),"predicates":predicates,"sort":null,
                "columns":[],"limit":null,"after":null}),
        };
        assert_eq!(answer, mcp(port, &bearer, tool, &body), "{args:?}");
        answer
    };
    let paths = |answer: &Value| -> Vec<String> {
        answer["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let missing = |key: &str| json!([{"op":"missing","key":key}]);

    let unowned = ["--missing", "owner"];
    assert_eq!(paths(&read("find", &unowned, missing("owner"), 0)), every);
    let counted = read("count", &unowned, missing("owner"), 0);
    assert_eq!(counted["report"]["rows"][0]["count"], 5);
    let findings = read("validate", &unowned, missing("owner"), 4);
    assert_eq!(findings["report"]["has_errors"], true);
    assert_eq!(
        paths(&findings).len(),
        7,
        "five errors, and the two warnings that stand on the same notes"
    );
    let has = read(
        "find",
        &["--has", "owner"],
        json!([{"op":"has","key":"owner"}]),
        0,
    );
    assert!(paths(&has).is_empty());
    assert_eq!(has["unsatisfied"], json!([]));

    // Knowing a scoped rule's field narrows nothing to the notes it selects.
    assert_eq!(
        paths(&read(
            "find",
            &["--missing", "assignee"],
            missing("assignee"),
            0
        )),
        every
    );
    assert_eq!(
        paths(&read(
            "find",
            &["--missing", "assignee", "--eq", "type:task"],
            json!([{"op":"missing","key":"assignee"},{"op":"eq","key":"type","value":"task"}]),
            0,
        )),
        ["d.md", "e.md"]
    );
    let typo = read("find", &["--missing", "ownre"], missing("ownre"), 3);
    assert!(paths(&typo).is_empty());
    assert_eq!(typo["unsatisfied"][0]["did_you_mean"], json!(["owner"]));

    // A filtered write selects the same notes, and its preview names them.
    let set = [
        "--vault",
        "notes",
        "set",
        "--missing",
        "owner",
        "--set",
        "owner=me",
        "--dry-run",
    ];
    let preview = cli(&fixture, port, &set, 0).stdout_text();
    for path in every {
        assert!(preview.contains(path), "{path}: {preview}");
    }

    let reload = |text: &str, exit| {
        std::fs::write(&schema, text).unwrap();
        cli_past_held(
            &fixture,
            port,
            &["vault", "reload", "--vault", "notes"],
            exit,
        )
    };
    reload("version: 1\nrules: [\n", 25);
    assert_eq!(paths(&read("find", &unowned, missing("owner"), 0)), every);

    reload(
        "version: 1\nrules:\n  reviewed:\n    required:\n      reviewer:\n",
        0,
    );
    let dropped = read("find", &unowned, missing("owner"), 3);
    assert_eq!(dropped["unsatisfied"][0]["key"], "owner");
    assert_eq!(
        paths(&read(
            "find",
            &["--missing", "reviewer"],
            missing("reviewer"),
            0
        )),
        every
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Presence reads agree with the required rule: a key that is absent or holds
/// null, a blank line and a float no projection can spell among them, is
/// missing, and any other value is present.
/// The agreement holds through edits, a reload, pages, a count, a write
/// preview and both surfaces, and an unreadable document stays unknown.
#[test]
fn missing_selects_what_the_required_rule_reports_and_has_selects_the_rest() {
    let (fixture, served, port, bearer) = host("cli-null-presence", "");
    let root = fixture.sandbox.work_dir().join("notes");
    let schema = root.join(".norn/schema.yaml");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    let owned = "version: 1\nrules:\n  owned:\n    required:\n      status:\n";
    std::fs::write(&schema, owned).unwrap();
    for (name, line) in [
        ("absent", ""),
        ("blank", "status:\n"),
        ("explicit", "status: null\n"),
        ("infinite", "status: -.inf\n"),
        ("not-a-number", "status: .nan\n"),
        ("empty-text", "status: \"\"\n"),
        ("empty-list", "status: []\n"),
        ("empty-map", "status: {}\n"),
        ("zero", "status: 0\n"),
        ("false", "status: false\n"),
        ("quoted-null", "status: \"null\"\n"),
        ("null-list", "status: [null]\n"),
        ("open", "status: open\n"),
    ] {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\nkind: note\n{line}---\nA body.\n"),
        )
        .unwrap();
    }
    // Known by name, with content nothing can read.
    let unreadable = root.join("unreadable.md");
    std::fs::write(&unreadable, "---\nkind: note\n---\nA body.\n").unwrap();
    std::fs::set_permissions(
        &unreadable,
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let unset = [
        "absent.md",
        "blank.md",
        "explicit.md",
        "infinite.md",
        "not-a-number.md",
    ];
    let set = [
        "empty-list.md",
        "empty-map.md",
        "empty-text.md",
        "false.md",
        "null-list.md",
        "open.md",
        "quoted-null.md",
        "zero.md",
    ];

    // The CLI's answer, held equal to the MCP tool's over the same predicates.
    let read = |tool: &str, filters: &[&str], predicates: Value, exit: i32| {
        let args = [&["--vault", "notes", "--format", "json", tool], filters].concat();
        let answer = json_out(&cli(&fixture, port, &args, exit));
        let body = match tool {
            "validate" => validating(predicates),
            "count" => json!({"vault":address("notes"),"predicates":predicates,"by":[],
                "limit":null,"after":null}),
            _ => json!({"vault":address("notes"),"predicates":predicates,"sort":null,
                "columns":[],"limit":null,"after":null}),
        };
        assert_eq!(answer, mcp(port, &bearer, tool, &body), "{args:?}");
        answer
    };
    let paths = |answer: &Value| -> Vec<String> {
        answer["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let predicate = |op: &str| json!([{"op":op,"key":"status"}]);
    // Every page of two, one after another, as one list.
    let paged = |op: &str| {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let flag = format!("--{op}");
            let mut args = vec![
                "--vault", "notes", "--format", "json", "find", &flag, "status", "--limit", "2",
            ];
            if let Some(cursor) = &cursor {
                args.extend(["--cursor", cursor]);
            }
            let answer = json_out(&cli(&fixture, port, &args, 0));
            all.extend(paths(&answer));
            match answer["report"]["page"]["next"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => return all,
            }
        }
    };
    let answers = |unset: &[&str], set: &[&str]| {
        for (op, expected) in [("missing", unset), ("has", set)] {
            let flag = format!("--{op}");
            let filter = [flag.as_str(), "status"];
            assert_eq!(
                paths(&read("find", &filter, predicate(op), 0)),
                expected,
                "{op}"
            );
            let counted = read("count", &filter, predicate(op), 0);
            assert_eq!(
                counted["report"]["rows"][0]["count"],
                expected.len(),
                "{op}"
            );
            assert_eq!(paged(op), expected, "{op}");
        }
        let mut required: Vec<String> = Vec::new();
        let answer = read("validate", &[], json!([]), 4);
        for row in answer["report"]["page"]["rows"].as_array().unwrap() {
            if row["kind"] == "field/required-missing" {
                required.push(row["path"].as_str().unwrap().to_owned());
            }
        }
        required.sort();
        assert_eq!(required, unset, "the required rule");
    };
    let settles = |unset: &[&str]| {
        support::eventually("the reads to reach the edit", || {
            let body = json!({"vault":address("notes"),"predicates":predicate("missing"),
                "sort":null,"columns":[],"limit":null,"after":null});
            let answer = json_of(&call::<FindParams>(port, &bearer, Verb::Find, &body));
            answer["reading"]["trust"]["state"] == "ready" && paths(&answer) == unset
        });
    };
    settles(&unset);
    answers(&unset, &set);
    let every = read("find", &[], json!([]), 0);
    assert!(paths(&every).contains(&"unreadable.md".to_string()));

    let unknown = read(
        "find",
        &["--missing", "stauts"],
        json!([{"op":"missing","key":"stauts"}]),
        3,
    );
    assert!(paths(&unknown).is_empty());
    assert_eq!(unknown["unsatisfied"][0]["did_you_mean"], json!(["status"]));

    // A write selecting what is missing names the blank field's note.
    let preview = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "set",
            "--missing",
            "status",
            "--set",
            "status=new",
            "--dry-run",
        ],
        0,
    )
    .stdout_text();
    for path in unset {
        assert!(preview.contains(path), "{path}: {preview}");
    }
    for path in set {
        assert!(!preview.contains(path), "{path}: {preview}");
    }

    // A value turned to null and back.
    let open = root.join("open.md");
    std::fs::write(&open, "---\nkind: note\nstatus:\n---\nA body.\n").unwrap();
    let nulled = [
        "absent.md",
        "blank.md",
        "explicit.md",
        "infinite.md",
        "not-a-number.md",
        "open.md",
    ];
    settles(&nulled);
    let left: Vec<&str> = set.iter().copied().filter(|p| *p != "open.md").collect();
    answers(&nulled, &left);
    std::fs::write(&open, "---\nkind: note\nstatus: open\n---\nA body.\n").unwrap();
    settles(&unset);
    answers(&unset, &set);

    std::fs::write(
        &schema,
        format!("{owned}  kinds:\n    required:\n      kind:\n"),
    )
    .unwrap();
    cli_past_held(&fixture, port, &["vault", "reload", "--vault", "notes"], 0);
    settles(&unset);
    answers(&unset, &set);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A link to a heading its document lacks and one to a block it lacks are two
/// kinds, and `link/missing-anchor` selects both.** Over one note linking to a
/// heading and a block its target holds and to one of each it lacks, every
/// spelling of the selection answers the same findings once each by the CLI,
/// MCP and the wire: as rows, as a summary, paged on one cursor, as a filter of
/// documents and as a repair preview. `link/*` answers what naming each link
/// kind does, and filters a change as the shorthand does. No answer names the
/// shorthand, and a word that is no selector is refused by all three with
/// nothing written.
#[test]
fn missing_headings_and_blocks_are_selected_apart_or_together_by_every_surface() {
    let (fixture, served, port, bearer) = host("cli-missing-kinds", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    for (path, text) in [
        ("target.md", "# Here\n\nA paragraph. ^here\n"),
        (
            "note.md",
            "[[target#Here]] [[target#Gone]] [[target#^here]] [[target#^gone]]\n",
        ),
        ("other.md", "[[target#^gone]] and [[nowhere]]\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    support::eventually("every finding to stand on a Ready vault", || {
        let answer = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &validating(json!([])),
        ));
        answer["reading"]["trust"]["state"] == "ready"
            && answer["report"]["page"]["rows"].as_array().map(Vec::len) == Some(4)
    });
    let run = |args: &[&str], exit| {
        let argv = [&["--vault", "notes", "--format", "json"], args].concat();
        cli(&fixture, port, &argv, exit)
    };
    let heading = json!(["link/missing-heading", "note.md", "target#Gone"]);
    let of_note = json!(["link/missing-block", "note.md", "target#^gone"]);
    let of_other = json!(["link/missing-block", "other.md", "target#^gone"]);
    let both = vec![of_note.clone(), of_other.clone(), heading.clone()];
    for (kinds, expected) in [
        (vec!["link/missing-heading"], vec![heading.clone()]),
        (
            vec!["link/missing-block"],
            vec![of_note.clone(), of_other.clone()],
        ),
        (vec!["link/missing-anchor"], both.clone()),
        (
            vec!["link/missing-heading", "link/missing-block"],
            both.clone(),
        ),
        (
            vec![
                "link/missing-block",
                "link/missing-anchor",
                "link/missing-anchor",
            ],
            both.clone(),
        ),
    ] {
        let named = |answer: &Value| -> Vec<Value> {
            assert!(!answer.to_string().contains("link/missing-anchor"));
            answer["report"]["page"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| json!([row["kind"], row["path"], row["target"]]))
                .collect()
        };
        let flags: Vec<&str> = kinds.iter().flat_map(|kind| ["--kind", kind]).collect();
        let validate = [&["validate"], &flags[..]].concat();
        let mut body = validating(json!([]));
        body["kinds"] = json!(kinds);

        let native = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &body,
        ));
        assert_eq!(named(&native), expected, "{kinds:?}");
        assert_eq!(mcp(port, &bearer, "validate", &body), native, "{kinds:?}");
        assert_eq!(json_out(&run(&validate, 0)), native, "{kinds:?}");

        let mut paged = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut args = [&validate[..], &["--limit", "1"]].concat();
            if let Some(cursor) = &cursor {
                args.extend(["--cursor", cursor.as_str()]);
            }
            let page = json_out(&run(&args, 0));
            assert_eq!(page["report"]["page"]["moved"], json!([]));
            paged.extend(named(&page));
            cursor = page["report"]["page"]["next"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(paged, expected, "{kinds:?} paged");

        let tallies: Vec<Value> = ["link/missing-block", "link/missing-heading"]
            .into_iter()
            .map(|kind| (kind, expected.iter().filter(|row| row[0] == kind).count()))
            .filter(|(_, count)| *count > 0)
            .map(|(kind, count)| json!({"kind":kind,"severity":"warning","count":count}))
            .collect();
        body["summary"] = json!(true);
        let summary = json_out(&run(&[&validate[..], &["--summary"]].concat(), 0));
        assert_eq!(summary["report"]["by_kind"], json!(tallies), "{kinds:?}");
        assert_eq!(mcp(port, &bearer, "validate", &body), summary);

        let repair = [&["repair"], &flags[..], &["--dry-run"]].concat();
        let preview = json_out(&run(&repair, 0));
        let skipped = preview["report"]["plan"]["provenance"]["skipped"]
            .as_array()
            .unwrap();
        assert_eq!(skipped.len(), expected.len(), "{kinds:?}: {preview}");
        assert!(!preview.to_string().contains("link/missing-anchor"));
        let called = mcp_preview(
            port,
            &bearer,
            "repair",
            &json!({"vault":address("notes"),"kinds":kinds}),
        );
        assert_eq!(
            called["report"]["plan"]["provenance"]["skipped"],
            json!(skipped),
            "{kinds:?}"
        );
    }

    for (kind, paths) in [
        ("link/missing-heading", vec!["note.md"]),
        ("link/missing-block", vec!["note.md", "other.md"]),
        ("link/missing-anchor", vec!["note.md", "other.md"]),
    ] {
        let found = json_out(&run(&["find", "--has-finding", kind], 0));
        let answered: Vec<&str> = found["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap())
            .collect();
        assert_eq!(answered, paths, "{kind}");
        let called = mcp(
            port,
            &bearer,
            "find",
            &json!({"vault":address("notes"),"predicates":[{"op":"has_finding","kind":kind}],
                "sort":null,"columns":[],"limit":null,"after":null}),
        );
        assert_eq!(
            called["report"]["page"]["rows"],
            found["report"]["page"]["rows"]
        );
        let counted = json_out(&run(&["count", "--has-finding", kind], 0));
        assert_eq!(
            counted["report"]["rows"][0]["count"],
            json!(paths.len()),
            "{kind}: {counted}"
        );
    }

    // A family answers what naming each of its kinds does, on every surface.
    let exactly: Vec<&str> = norn_wire::FindingKind::ALL
        .iter()
        .map(norn_wire::FindingKind::as_str)
        .filter(|kind| kind.starts_with("link/"))
        .collect();
    let answers = |kinds: &[&str]| -> Vec<Value> {
        let flags: Vec<&str> = kinds.iter().flat_map(|kind| ["--kind", kind]).collect();
        let validate = [&["validate"], &flags[..]].concat();
        let mut body = validating(json!([]));
        body["kinds"] = json!(kinds);
        let native = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &body,
        ));
        assert_eq!(mcp(port, &bearer, "validate", &body), native, "{kinds:?}");
        assert_eq!(json_out(&run(&validate, 0)), native, "{kinds:?}");
        let summary = json_out(&run(&[&validate[..], &["--summary"]].concat(), 0));
        let preview = json_out(&run(&[&["repair"], &flags[..], &["--dry-run"]].concat(), 0));
        let called = mcp_preview(
            port,
            &bearer,
            "repair",
            &json!({"vault":address("notes"),"kinds":kinds}),
        );
        assert_eq!(
            called["report"]["plan"]["provenance"],
            preview["report"]["plan"]["provenance"]
        );
        vec![
            native["report"].clone(),
            summary["report"].clone(),
            preview["report"]["plan"].clone(),
        ]
    };
    let of_family = answers(&["link/*"]);
    assert_eq!(of_family, answers(&exactly));
    assert_eq!(
        of_family,
        answers(&["link/*", "link/missing-anchor", "link/broken"])
    );
    assert_eq!(of_family[0]["page"]["rows"].as_array().unwrap().len(), 4);
    let found = json_out(&run(&["find", "--has-finding", "link/*"], 0));
    assert_eq!(
        found["report"]["page"]["rows"],
        json_out(&run(&["find", "--has-finding", "link/missing-anchor"], 0))["report"]["page"]["rows"]
    );
    let filtered = |kind: &str| {
        let args = [
            "set",
            "--has-finding",
            kind,
            "--set",
            "seen=true",
            "--dry-run",
        ];
        json_out(&run(&args, 0))["report"]["plan"]["operations"].clone()
    };
    assert_eq!(filtered("link/*").as_array().map(Vec::len), Some(2));
    assert_eq!(filtered("link/*"), filtered("link/missing-anchor"));
    let empty = json_out(&run(&["validate", "--kind", "field/*"], 0));
    assert_eq!(empty["report"]["page"]["rows"], json!([]));

    let before = std::fs::read_to_string(root.join("note.md")).unwrap();
    for unknown in [
        "link/missing",
        "*",
        "*/*",
        "link/",
        "link",
        "link/b*",
        "LINK/*",
        "tag/*",
        "link-anchor-missing",
    ] {
        for args in [
            vec!["validate", "--kind", unknown],
            vec!["repair", "--dry-run", "--kind", unknown],
            vec!["repair", "--yes", "--kind", unknown],
            vec![
                "set",
                "--has-finding",
                unknown,
                "--set",
                "seen=true",
                "--yes",
            ],
            vec!["find", "--has-finding", unknown],
        ] {
            let refused = cli(
                &fixture,
                port,
                &[&["--vault", "notes"], &args[..]].concat(),
                2,
            );
            assert!(
                refused.stderr_text().contains("Unknown finding kind"),
                "{args:?}: {}",
                refused.stderr_text()
            );
        }
        let mut body = validating(json!([]));
        body["kinds"] = json!([unknown]);
        let refused = exchange(
            port,
            "POST",
            "/v1/wire/validate",
            Some(&bearer),
            &serde_json::to_vec(&body).unwrap(),
        );
        assert_ne!(refused.status, 200, "{}", refused.body_text());
        let answered = mcp(port, &bearer, "validate", &body);
        assert!(answered.get("report").is_none(), "{answered}");
    }
    assert_eq!(
        std::fs::read_to_string(root.join("note.md")).unwrap(),
        before
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A wrong target type answers alike on every surface.** One finding stands
/// for each link that reaches a note of another type, of another case, of a
/// listed type, or with no type or a null one, at the highest severity of the
/// rules it cites, and none for a right one. Rows, a summary and each filter
/// answer the same from the CLI, MCP and the wire. The type found is the
/// finding's value, and a note with none leaves the value null, apart from a
/// type spelled `null` or `missing`. `describe` reports the constraint as the
/// schema writes it, and a repair skips every finding.
#[test]
fn a_wrong_target_type_answers_alike_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-target-type", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    for (path, text) in [
        (
            ".norn/schema.yaml",
            "version: 1\nrules:\n  filed:\n    match: {path: 'y*'}\n    severity: error\n    \
             target_type: {parent: [initiative, phase]}\n  task:\n    match: {frontmatter: {type: \
             task}}\n    target_type: {project: project, parent: [phase, initiative]}\n",
        ),
        (
            "x.md",
            "---\ntype: task\nproject:\n  - \"[[right]]\"\n  - \"[[case]]\"\n  - \"[[list]]\"\n  - \
             \"[[null]]\"\n  - \"see [[none#Gone|that]]\"\n  - \"[[word]]\"\n  - \"[[gone]]\"\n---\n",
        ),
        ("y.md", "---\ntype: task\nparent: \"[[right]]\"\n---\n"),
        ("right.md", "---\ntype: project\n---\n"),
        ("case.md", "---\ntype: Project\n---\n"),
        ("list.md", "---\ntype: [project]\n---\n"),
        ("null.md", "---\ntype:\n---\n"),
        ("none.md", "# None\n"),
        ("word.md", "---\ntype: \"null\"\n---\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let run = |args: &[&str], exit| {
        let argv = [&["--vault", "notes", "--format", "json"], args].concat();
        json_out(&cli(&fixture, port, &argv, exit))
    };
    support::eventually("every finding to stand on a Ready vault", || {
        let answer = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &validating(json!([])),
        ));
        answer["reading"]["trust"]["state"] == "ready"
            && answer["report"]["page"]["rows"].as_array().map(Vec::len) == Some(8)
    });
    let kind = "field/wrong-target-type";
    let about = |row: &Value| {
        json!([
            row["path"],
            row["target"],
            row["target_type"]["link"],
            row["head"]["candidates"][0]["path"],
            row["value"]["text"],
            row["severity"]
        ])
    };
    let of_x = [
        json!(["x.md", "project", "case", "case.md", "Project", "warning"]),
        json!([
            "x.md",
            "project",
            "list",
            "list.md",
            "[\"project\"]",
            "warning"
        ]),
        json!(["x.md", "project", "null", "null.md", null, "warning"]),
        json!(["x.md", "project", "none#Gone", "none.md", null, "warning"]),
        json!(["x.md", "project", "word", "word.md", "null", "warning"]),
    ];
    let of_y = [json!([
        "y.md", "parent", "right", "right.md", "project", "error"
    ])];
    let all = [&of_x[..], &of_y[..]].concat();
    for (flags, patch, exit, expected) in [
        (vec!["--kind", kind], json!({"kinds":[kind]}), 4, &all[..]),
        (
            vec!["--rule", "task", "--kind", kind],
            json!({"rule":"task","kinds":[kind]}),
            4,
            &all[..],
        ),
        (
            vec!["--rule", "filed"],
            json!({"rule":"filed"}),
            4,
            &of_y[..],
        ),
        (
            vec!["--severity", "error"],
            json!({"severity":"error"}),
            4,
            &of_y[..],
        ),
        (
            vec!["--severity", "warning", "--kind", kind],
            json!({"severity":"warning","kinds":[kind]}),
            0,
            &of_x[..],
        ),
        (
            vec!["--has-finding", kind, "--kind", kind],
            json!({"predicates":[{"op":"has_finding","kind":kind}],"kinds":[kind]}),
            4,
            &all[..],
        ),
    ] {
        let mut body = validating(json!([]));
        for (key, value) in patch.as_object().unwrap() {
            body[key] = value.clone();
        }
        let validate = [&["validate"], &flags[..]].concat();
        let native = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &body,
        ));
        let rows = native["report"]["page"]["rows"].as_array().unwrap();
        assert_eq!(
            rows.iter().map(about).collect::<Vec<_>>(),
            expected,
            "{flags:?}"
        );
        assert_eq!(mcp(port, &bearer, "validate", &body), native, "{flags:?}");
        assert_eq!(run(&validate, exit), native, "{flags:?}");
        for row in rows.iter().filter(|row| row["path"] == "y.md") {
            assert_eq!(
                row["target_type"]["allowed"],
                json!({"types":["initiative","phase"],"total":2})
            );
        }

        body["summary"] = json!(true);
        let summary = run(&[&validate[..], &["--summary"]].concat(), exit);
        assert_eq!(mcp(port, &bearer, "validate", &body), summary, "{flags:?}");
        let counted: u64 = summary["report"]["by_kind"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|tally| tally["kind"] == kind)
            .map(|tally| tally["count"].as_u64().unwrap())
            .sum();
        assert_eq!(counted, expected.len() as u64, "{flags:?}: {summary}");
    }

    let found = run(&["find", "--has-finding", kind], 0);
    let paths: Vec<&Value> = found["report"]["page"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["path"])
        .collect();
    assert_eq!(paths, ["x.md", "y.md"]);

    let described = run(&["describe", "--facets", "rule"], 0);
    let called = mcp(
        port,
        &bearer,
        "describe",
        &json!({"vault":address("notes"),"facets":["rule"]}),
    );
    assert_eq!(called["report"], described["report"]);
    let rules = described.to_string();
    assert!(
        rules.contains(r#""target_type":{"parent":["phase","initiative"],"project":["project"]}"#),
        "{rules}"
    );

    let preview = run(&["repair", "--kind", kind, "--dry-run"], 0);
    let skipped = preview["report"]["plan"]["provenance"]["skipped"]
        .as_array()
        .unwrap();
    assert_eq!(skipped.len(), all.len(), "{preview}");
    for skip in skipped {
        assert_eq!(skip["reason"], "no_declared_fix", "{preview}");
    }

    let text = cli(
        &fixture,
        port,
        &["--vault", "notes", "validate", "--kind", kind],
        4,
    );
    assert!(
        text.stdout_text().contains("names a note with no type"),
        "{}",
        text.stdout_text()
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A field and a written link select the findings about them, alike on the
/// CLI, MCP and the wire**: as rows, on one cursor, as a summary and as the
/// repair they plan. `--missing owner` selects documents, `--field owner`
/// findings, and `--eq` still compares a frontmatter field called `field` or
/// `target`. An unknown field exits 21 with the field it may have meant, a text
/// that is no link exits 2, and neither writes. A repair of one field writes
/// that field alone, and a rebuilt index answers the same findings after it.
#[test]
fn findings_are_selected_by_field_and_link_target_alike_on_every_surface() {
    const NOTE: &str = "---\ntype: task\n---\n[[gone#Part|Lost]] [[gone]] [[other]] [[Gone]]\n";
    let (fixture, served, port, bearer) = host("cli-finding-subjects", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nrules:\n  tasks:\n    severity: error\n    match: {frontmatter: {type: task}}\n    \
         required:\n      owner: {default: sam}\n  states:\n    severity: warning\n    match: \
         {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n",
    )
    .unwrap();
    std::fs::write(root.join("a.md"), NOTE).unwrap();
    std::fs::write(
        root.join("b.md"),
        "---\ntype: page\nfield: x\ntarget: y\n---\n[[gone]]\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let settled = || {
        support::eventually("every finding to stand on a Ready vault", || {
            let answer = json_of(&call::<ValidateParams>(
                port,
                &bearer,
                Verb::Validate,
                &validating(json!([])),
            ));
            answer["reading"]["trust"]["state"] == "ready"
                && answer["report"]["page"]["rows"]
                    .as_array()
                    .is_some_and(|rows| rows.len() >= 6)
        });
    };
    settled();
    let run = |args: &[&str], exit| {
        let argv = [&["--vault", "notes", "--format", "json"], args].concat();
        cli(&fixture, port, &argv, exit)
    };
    let named = |answer: &Value| -> Vec<Value> {
        answer["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| json!([row["path"], row["target"]]))
            .collect()
    };
    let missing = json!([{"op":"missing","key":"owner"}]);
    // The flags, the fields, targets and predicates they send, the findings
    // answered in order, and the exit of the verdict.
    type Case<'a> = (&'a [&'a str], Value, Value, Value, Vec<Value>, i32);
    let cases: Vec<Case<'_>> = vec![
        (
            &["--field", "owner"],
            json!(["owner"]),
            json!([]),
            json!([]),
            vec![json!(["a.md", "owner"])],
            4,
        ),
        // The verdict is of the field asked about, on one host.
        (
            &["--field", "status"],
            json!(["status"]),
            json!([]),
            json!([]),
            vec![json!(["a.md", "status"])],
            0,
        ),
        (
            &["--field", "status", "--field", "owner"],
            json!(["status", "owner"]),
            json!([]),
            json!([]),
            vec![json!(["a.md", "owner"]), json!(["a.md", "status"])],
            4,
        ),
        (
            &["--target", "gone"],
            json!([]),
            json!(["gone"]),
            json!([]),
            vec![
                json!(["a.md", "gone#Part"]),
                json!(["a.md", "gone"]),
                json!(["b.md", "gone"]),
            ],
            0,
        ),
        (
            &["--target", "[[gone#Part|Any]]", "--target", "other"],
            json!([]),
            json!(["[[gone#Part|Any]]", "other"]),
            json!([]),
            vec![json!(["a.md", "gone#Part"]), json!(["a.md", "other"])],
            0,
        ),
        (
            &["--missing", "owner", "--target", "gone"],
            json!([]),
            json!(["gone"]),
            missing.clone(),
            vec![
                json!(["a.md", "gone#Part"]),
                json!(["a.md", "gone"]),
                json!(["b.md", "gone"]),
            ],
            0,
        ),
        // Every finding of the documents with no owner.
        (
            &["--missing", "owner"],
            json!([]),
            json!([]),
            missing,
            vec![
                json!(["a.md", "owner"]),
                json!(["a.md", "status"]),
                json!(["a.md", "gone#Part"]),
                json!(["a.md", "gone"]),
                json!(["a.md", "other"]),
                json!(["a.md", "Gone"]),
                json!(["b.md", "gone"]),
            ],
            4,
        ),
        // Frontmatter equality on fields of these names.
        (
            &["--eq", "field:x", "--eq", "target:y"],
            json!([]),
            json!([]),
            json!([{"op":"eq","key":"field","value":"x"},{"op":"eq","key":"target","value":"y"}]),
            vec![json!(["b.md", "gone"])],
            0,
        ),
        (
            &["--field", "owner", "--target", "gone"],
            json!(["owner"]),
            json!(["gone"]),
            json!([]),
            vec![],
            0,
        ),
    ];
    for (flags, fields, targets, predicates, expected, exit) in &cases {
        let mut body = validating(predicates.clone());
        body["fields"] = fields.clone();
        body["targets"] = targets.clone();
        let native = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &body,
        ));
        assert_eq!(&named(&native), expected, "{flags:?}");
        let validate = [&["validate"], *flags].concat();
        assert_eq!(json_out(&run(&validate, *exit)), native, "{flags:?}");
        assert_eq!(mcp(port, &bearer, "validate", &body), native, "{flags:?}");

        let (mut paged, mut cursor) = (Vec::new(), None::<String>);
        loop {
            let mut args = [&validate[..], &["--limit", "1"]].concat();
            if let Some(cursor) = &cursor {
                args.extend(["--cursor", cursor.as_str()]);
            }
            let page = json_out(&run(&args, *exit));
            paged.extend(named(&page));
            cursor = page["report"]["page"]["next"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(&paged, expected, "{flags:?} paged");

        body["summary"] = json!(true);
        let summary = json_out(&run(&[&validate[..], &["--summary"]].concat(), *exit));
        let counted: u64 = summary["report"]["by_kind"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tally| tally["count"].as_u64().unwrap())
            .sum();
        assert_eq!(counted, expected.len() as u64, "{flags:?}");
        assert_eq!(mcp(port, &bearer, "validate", &body), summary, "{flags:?}");

        let preview = json_out(&run(&[&["repair"], *flags, &["--dry-run"]].concat(), 0));
        let called = mcp_preview(
            port,
            &bearer,
            "repair",
            &json!({"vault":address("notes"),"predicates":predicates,"fields":fields,
                "targets":targets}),
        );
        let plan = |answer: &Value| answer["report"]["plan"].clone();
        assert_eq!(plan(&called), plan(&preview), "{flags:?}");
        let source = &preview["report"]["plan"]["provenance"];
        let cited: usize = source["citations"].as_array().map_or(0, |citations| {
            citations
                .iter()
                .map(|citation| citation["findings"].as_array().unwrap().len())
                .sum()
        });
        let skipped = source["skipped"].as_array().map_or(0, Vec::len);
        assert_eq!(cited + skipped, expected.len(), "{flags:?}: {preview}");
    }

    // Elsewhere an undeclared `--field` is still an equality.
    let found = json_out(&run(&["find", "--field", "x"], 0));
    assert_eq!(found["report"]["page"]["rows"][0]["path"], "b.md");

    for (flag, value, exit, says) in [
        ("--field", "onwer", 21, "did you mean `owner`?"),
        ("--target", "[[gone", 2, "names no link"),
    ] {
        for args in [
            vec!["validate", flag, value],
            vec!["validate", flag, value, "--summary"],
            vec!["repair", flag, value, "--dry-run"],
            vec!["repair", flag, value, "--yes"],
        ] {
            let argv = [&["--vault", "notes"], &args[..]].concat();
            let refused = cli(&fixture, port, &argv, exit);
            let said = refused.stderr_text();
            assert!(said.contains(says), "{args:?}: {said}");
        }
    }
    let answered = mcp_preview(port, &bearer, "repair", &{
        json!({"vault":address("notes"),"fields":["onwer"]})
    });
    assert!(answered.get("report").is_none(), "{answered}");
    assert!(answered.to_string().contains("owner"), "{answered}");
    assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), NOTE);

    run(&["repair", "--field", "owner", "--yes"], 0);
    assert_eq!(
        std::fs::read_to_string(root.join("a.md")).unwrap(),
        NOTE.replace("type: task\n", "type: task\nowner: sam\n")
    );
    let everything = |exit| named(&json_out(&run(&["validate"], exit)));
    let left = everything(0);
    assert_eq!(left.len(), 6, "{left:?}");
    assert!(!left.contains(&json!(["a.md", "owner"])), "{left:?}");
    assert!(left.contains(&json!(["a.md", "status"])), "{left:?}");
    run(&["vault", "rebuild"], 0);
    settled();
    assert_eq!(everything(0), left);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **`--severity` selects one severity and no other, alike on the CLI, MCP and
/// the wire**: `warning` leaves out an error of the same kind on the same note,
/// from the rows, the summary, the verdict and the repair. `error` still exits
/// 4, and no severity selects both. A repair writes the fixes of the severity
/// it names and leaves the other finding standing.
#[test]
fn a_severity_selects_itself_alone_on_every_surface() {
    const NOTE: &str = "---\ntype: task\n---\n[[gone]]\n";
    let (fixture, served, port, bearer) = host("cli-exact-severity", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nrules:\n  owned:\n    severity: error\n    match: {frontmatter: {type: task}}\n    \
         required:\n      owner: {default: sam}\n  states:\n    severity: warning\n    match: \
         {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n",
    )
    .unwrap();
    for name in ["a.md", "b.md", "c.md"] {
        std::fs::write(root.join(name), NOTE).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let standing = |count: usize| {
        support::eventually("the findings to stand on a Ready vault", || {
            let answer = json_of(&call::<ValidateParams>(
                port,
                &bearer,
                Verb::Validate,
                &validating(json!([])),
            ));
            answer["reading"]["trust"]["state"] == "ready"
                && answer["report"]["page"]["rows"].as_array().map(Vec::len) == Some(count)
        });
    };
    standing(9);
    let run = |args: &[&str], exit| {
        let argv = [&["--vault", "notes", "--format", "json"], args].concat();
        cli(&fixture, port, &argv, exit)
    };
    let rows = |answer: &Value| -> Vec<(String, String)> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        answer["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (text(&row["target"]), text(&row["severity"])))
            .collect()
    };
    let field = ["--kind", "field/required-missing"];
    // The flags, the severity they send, the fields found missing on each of
    // the three notes, and the exit.
    for (flags, severity, missing, exit) in [
        (
            &["--severity", "warning"][..],
            json!("warning"),
            vec![("status", "warning")],
            0,
        ),
        (
            &["--severity", "error"],
            json!("error"),
            vec![("owner", "error")],
            4,
        ),
        (
            &[],
            Value::Null,
            vec![("owner", "error"), ("status", "warning")],
            4,
        ),
    ] {
        let mut body = validating(json!([]));
        body["severity"] = severity.clone();
        body["kinds"] = json!(["field/required-missing"]);
        let validate = [&["validate"], flags, &field].concat();
        let native = json_of(&call::<ValidateParams>(
            port,
            &bearer,
            Verb::Validate,
            &body,
        ));
        assert_eq!(json_out(&run(&validate, exit)), native, "{flags:?}");
        assert_eq!(mcp(port, &bearer, "validate", &body), native, "{flags:?}");
        let expected: Vec<(String, String)> = std::iter::repeat_n(&missing, 3)
            .flatten()
            .map(|(target, severity)| (target.to_string(), severity.to_string()))
            .collect();
        assert_eq!(rows(&native), expected, "{flags:?}");

        // Every page carries the whole selection's verdict, and none names a
        // finding of the other severity.
        let (mut paged, mut cursor) = (Vec::new(), None::<String>);
        loop {
            let mut args = [&validate[..], &["--limit", "1"]].concat();
            if let Some(cursor) = &cursor {
                args.extend(["--cursor", cursor.as_str()]);
            }
            let page = json_out(&run(&args, exit));
            paged.extend(rows(&page));
            cursor = page["report"]["page"]["next"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(paged, expected, "{flags:?} paged");

        let summary = json_out(&run(&[&validate[..], &["--summary"]].concat(), exit));
        let tallies: Vec<Value> = missing
            .iter()
            .map(|(_, severity)| json!({"kind":"field/required-missing","severity":severity,"count":3}))
            .collect();
        assert_eq!(summary["report"]["by_kind"], json!(tallies), "{flags:?}");

        let preview = json_out(&run(
            &[&["repair"], flags, &field, &["--dry-run"]].concat(),
            0,
        ));
        let called = mcp_preview(
            port,
            &bearer,
            "repair",
            &json!({"vault":address("notes"),"severity":severity,"kinds":["field/required-missing"]}),
        );
        assert_eq!(
            called["report"]["plan"], preview["report"]["plan"],
            "{flags:?}"
        );
        assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), NOTE);
    }

    // An unsatisfied part still takes precedence over the verdict.
    run(&["validate", "--severity", "error", "--resolves", "a"], 3);
    run(&["validate", "--severity", "warning", "--resolves", "a"], 3);

    let repair = |severity: &str, note: &str| {
        run(
            &["repair", "--severity", severity, "--path", note, "--yes"],
            0,
        );
        std::fs::read_to_string(root.join(note)).unwrap()
    };
    assert_eq!(
        repair("warning", "a.md"),
        NOTE.replace("type: task\n", "type: task\nstatus: todo\n")
    );
    assert_eq!(
        repair("error", "b.md"),
        NOTE.replace("type: task\n", "type: task\nowner: sam\n")
    );
    run(&["repair", "--path", "c.md", "--yes"], 0);
    assert_eq!(
        std::fs::read_to_string(root.join("c.md")).unwrap(),
        NOTE.replace("type: task\n", "type: task\nowner: sam\nstatus: todo\n")
    );
    standing(5);
    let left = rows(&json_out(&run(&["validate", field[0], field[1]], 4)));
    let finding = |target: &str, severity: &str| (target.to_owned(), severity.to_owned());
    assert_eq!(
        left,
        [finding("owner", "error"), finding("status", "warning")]
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
