//! `validate` through the installed CLI: the filtered error verdict and the
//! exit it decides, compared with the same host's native and MCP answers.
use super::{from_lines, json_out, mcp};
use crate::cli::cli;
use crate::*;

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
    // A cursor just past the error leaves no rows when narrowed to errors.
    // The earlier error still determines the verdict for the full selection.
    let (through_error, _) =
        from_lines(&run(&["validate", "--limit", "3"], 4), &["report", "page"]);
    let after = through_error["report"]["page"]["next"].as_str().unwrap();
    let empty = human(&["validate", "--severity", "error", "--cursor", after], 4);
    assert!(empty.contains("No findings on this page."), "{empty}");
    assert!(
        empty.contains("Verdict: at least one matching error was found."),
        "{empty}"
    );
    assert!(human(&["validate", "--path", "none/**"], 0).contains("No findings on this page."));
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
