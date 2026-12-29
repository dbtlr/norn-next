//! `find`, `get`, `describe` and full `count` through the installed CLI,
//! compared with the same host's native and MCP answers.
use super::cli::cli;
use super::*;
use norn_testkit::process::{Outcome, Run, RunStatus};

#[path = "read_cli/cat.rs"]
mod cat;
#[path = "read_cli/content_hash.rs"]
mod content_hash;
#[path = "read_cli/count.rs"]
mod count;
#[path = "read_cli/cursor_query.rs"]
mod cursor_query;
#[path = "read_cli/on_day.rs"]
mod on_day;
#[path = "read_cli/partial_match.rs"]
mod partial_match;
#[path = "read_cli/sections.rs"]
mod sections;
#[path = "read_cli/several.rs"]
mod several;
#[path = "read_cli/tag_tree.rs"]
mod tag_tree;
#[path = "read_cli/validate.rs"]
mod validate;

/// A vault with a literal `"null"`, an absent field, a list value, a
/// leading-hyphen name, a section, a block, a body past the row ceiling and
/// more tags than a row carries.
fn reading_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    let files = [
        (
            "alpha.md",
            "---\nstatus: draft\ntopic: [guide, reference]\n---\n# Alpha\n\n## Intro\n\nIntro text, see [[beta]].\n\n## Later\n\nA marked line. ^blk1\n"
                .to_owned(),
        ),
        ("beta.md", "---\nstatus: 'null'\ntopic: guide\n---\n# Beta\n".to_owned()),
        ("-dash.md", "---\nstatus: -x\n---\nDash body\n".to_owned()),
        ("long.md", format!("# Long\n\n{}\n", "word ".repeat(14_000))),
        (
            "tagged.md",
            (0..300).map(|n| format!("#t{n:03} ")).collect::<String>(),
        ),
    ];
    for (path, text) in files {
        std::fs::write(root.join(path), text).unwrap();
    }
    root
}

fn served_vault(label: &str) -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = reading_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let ready = json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":[],
        "limit":null,"after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer)
}

pub(super) fn mcp(port: u16, bearer: &str, tool: &str, arguments: &Value) -> Value {
    let reply = support::exchange_with(
        port,
        "POST",
        "/mcp",
        Some(bearer),
        &[("MCP-Protocol-Version", "2025-11-25")],
        &serde_json::to_vec(&json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":tool, "arguments":arguments}}))
        .unwrap(),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(reply.status, 200, "{}", reply.body_text());
    json_of(&reply)["result"]["structuredContent"].clone()
}

/// The full preview of `action` over MCP, which holds the plan a command shows.
pub(super) fn mcp_preview(port: u16, bearer: &str, action: &str, arguments: &Value) -> Value {
    let asked = json!({"action":action, "answer":"full", "arguments":arguments});
    mcp(port, bearer, "preview", &asked)
}

/// A write over MCP that answers in full, as a command does.
pub(super) fn mcp_in_full(port: u16, bearer: &str, tool: &str, arguments: &Value) -> Value {
    let mut arguments = arguments.clone();
    arguments["answer"] = json!("full");
    mcp(port, bearer, tool, &arguments)
}

pub(super) fn json_out(out: &Outcome) -> Value {
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The answer a JSON Lines page reassembles to: every row line, then exactly
/// one final meta line, which puts the rows back at `rows_at`.
pub(super) fn from_lines(out: &Outcome, rows_at: &[&str]) -> (Value, usize) {
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    let mut frames: Vec<Value> = out
        .stdout_text()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let last = frames.pop().expect("a final metadata line");
    assert_eq!(last["type"], "meta", "{last}");
    let mut answer = last["meta"].clone();
    let mut slot = &mut answer;
    for key in rows_at {
        slot = &mut slot[*key];
    }
    assert!(slot.get("rows").is_none(), "the meta line repeats its rows");
    let rows: Vec<Value> = frames
        .into_iter()
        .map(|mut frame| {
            assert_eq!(frame["type"], "row");
            frame["row"].take()
        })
        .collect();
    let count = rows.len();
    slot["rows"] = rows.into();
    (answer, count)
}

#[test]
fn find_explains_mixed_date_offsets_and_keeps_the_advisory_in_machine_output() {
    let (fixture, served, port, bearer) = host("cli-read-offsets", "");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nfields:\n  due: {type: date}\n",
    )
    .unwrap();
    for (path, date) in [
        ("alpha.md", "2026-03-01T00:00:00Z"),
        ("beta.md", "2026-03-02"),
    ] {
        std::fs::write(root.join(path), format!("---\ndue: \"{date}\"\n---\n")).unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = &["find", "--vault", "notes", "--sort", "due"][..];
    let text = cli(&fixture, port, args, 0).stdout_text();
    let warning = text
        .lines()
        .find(|line| line.starts_with("Warning:"))
        .unwrap();
    for part in ["Sorting", "\"due\"", "UTC", "Specify"] {
        assert!(warning.contains(part), "{text}");
    }
    assert!(!warning.contains("mixed_offset"), "{text}");

    let machine = |format| cli(&fixture, port, &[args, &["--format", format]].concat(), 0);
    let json: Value = serde_json::from_slice(&machine("json").stdout).unwrap();
    assert_eq!(
        json["advisories"],
        json!([{"advisory": "mixed_offset", "key": "due", "compared_by": "sort"}])
    );
    // The host can finish settling the vault between the two reads.
    let but_trust = |mut answer: Value| {
        answer["reading"]["trust"].take();
        answer
    };
    let lines = from_lines(&machine("jsonl"), &["report", "page"]).0;
    assert_eq!(but_trust(lines), but_trust(json));
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn find_get_describe_and_count_match_the_native_and_mcp_answers() {
    let (fixture, served, port, bearer) = served_vault("cli-reads");
    let notes = address("notes");
    // Each CLI invocation beside the params it must send.
    let cases: Vec<(Verb, &str, Vec<&str>, Value)> = vec![
        (
            Verb::Find,
            "find",
            vec![
                "find",
                "--eq",
                "topic:guide",
                "--col",
                "status",
                "--col",
                "topic",
                "--sort",
                "status",
                "--desc",
            ],
            json!({"vault":notes,"predicates":[{"op":"eq","key":"topic","value":"guide"}],
                "sort":{"key":{"by":"field","key":"status"},"direction":"descending"},
                "columns":[{"col":"field","key":"status"},{"col":"field","key":"topic"}],
                "limit":null,"after":null}),
        ),
        (
            Verb::Find,
            "find",
            vec!["find", "--eq", "status:-x", "--matches=Dash", "--all-cols"],
            json!({"vault":notes,"predicates":[{"op":"eq","key":"status","value":"-x"},
                {"op":"matches","query":"Dash"}],"sort":null,
                "columns":[{"col":"fields"},{"col":"body"},{"col":"links"},{"col":"headings"},
                    {"col":"blocks"},{"col":"tags"},{"col":"findings"},{"col":"content_hash"}],
                "limit":null,"after":null}),
        ),
        (
            Verb::Get,
            "get",
            vec!["get", "alpha"],
            json!({"vault":notes,"target":"alpha","columns":[],"collection":null,
                "limit":null,"after":null}),
        ),
        (
            Verb::Get,
            "get",
            vec!["get", "alpha#Intro"],
            json!({"vault":notes,"target":"alpha#Intro","columns":[],"collection":null,
                "limit":null,"after":null}),
        ),
        (
            Verb::Get,
            "get",
            vec!["get", "alpha#^blk1"],
            json!({"vault":notes,"target":"alpha#^blk1","columns":[],"collection":null,
                "limit":null,"after":null}),
        ),
        (
            Verb::Get,
            "get",
            vec!["get", "long", "--col", "body"],
            json!({"vault":notes,"target":"long","columns":[{"col":"body"}],
                "collection":null,"limit":null,"after":null}),
        ),
        (
            Verb::Get,
            "get",
            vec!["get", "--", "-dash"],
            json!({"vault":notes,"target":"-dash","columns":[],"collection":null,
                "limit":null,"after":null}),
        ),
        (
            Verb::Describe,
            "describe",
            vec!["describe", "--facets", "observed_field"],
            json!({"vault":notes,"facets":["observed_field"],"limit":null,"after":null}),
        ),
        (
            Verb::Count,
            "count",
            vec!["count", "--by", "topic", "--by", "status"],
            json!({"vault":notes,"predicates":[],
                "by":[{"by":"field","key":"topic"},{"by":"field","key":"status"}],
                "limit":null,"after":null}),
        ),
        (
            Verb::Count,
            "count",
            vec!["count", "--eq", "topic:guide"],
            json!({"vault":notes,"predicates":[{"op":"eq","key":"topic","value":"guide"}],
                "by":[],"limit":null,"after":null}),
        ),
    ];
    for (verb, tool, args, body) in &cases {
        let native = json_of(&match verb {
            Verb::Find => call::<FindParams>(port, &bearer, *verb, body),
            Verb::Get => call::<GetParams>(port, &bearer, *verb, body),
            Verb::Describe => call::<DescribeParams>(port, &bearer, *verb, body),
            _ => call::<CountParams>(port, &bearer, *verb, body),
        });
        assert_eq!(mcp(port, &bearer, tool, body), native, "{args:?}");
        let mut argv = vec!["--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        let output = cli(&fixture, port, &argv, 0);
        assert_eq!(json_out(&output), native, "{args:?}");
    }

    // The answers themselves keep what the contract names.
    let get = |args: &[&str]| {
        let mut argv = vec!["--vault", "notes", "get"];
        argv.extend_from_slice(args);
        cli(&fixture, port, &argv, 0).stdout_text()
    };
    let record = get(&["alpha"]);
    for expected in [
        "alpha.md",
        "\"draft\"",
        "[\"guide\", \"reference\"]",
        "Body:",
        "Intro text",
    ] {
        assert!(record.contains(expected), "{expected}: {record}");
    }
    let section = get(&["alpha#Intro"]);
    assert!(
        section.contains("## Intro") && section.contains("Intro text"),
        "{section}"
    );
    assert!(!section.contains("A marked line"), "{section}");
    let block = get(&["alpha#^blk1"]);
    assert!(
        block.contains("^blk1") && block.contains("A marked line"),
        "{block}"
    );
    let long = get(&["long", "--col", "body"]);
    assert!(long.contains("Body truncated: showing 65536 of"), "{long}");
    let tags = get(&["tagged", "--col", "tags"]);
    assert!(tags.contains("(256 of 300 shown)"), "{tags}");
    let truncated = json_out(&cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "--format", "json", "get", "tagged", "--col", "tags",
        ],
        0,
    ));
    let collection = &truncated["report"]["document"]["tags"]["value"];
    assert_eq!(collection["total"], 300);
    assert_eq!(collection["items"].as_array().unwrap().len(), 256);

    let find = cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "find", "--col", "status", "--col", "topic",
        ],
        0,
    )
    .stdout_text();
    for expected in ["alpha.md", "-dash.md", "\"draft\"", "\"null\"", "(absent)"] {
        assert!(find.contains(expected), "{expected}: {find}");
    }
    // Two keys, one per column; alpha's two topics put it in two groups, and
    // no total is printed beside them.
    let grouped = cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "count", "--by", "topic", "--by", "status",
        ],
        0,
    )
    .stdout_text();
    assert!(
        grouped.contains("topic") && grouped.contains("status"),
        "{grouped}"
    );
    assert!(
        grouped.contains("\"reference\"") && grouped.contains("(missing)"),
        "{grouped}"
    );
    assert!(!grouped.to_lowercase().contains("total"), "{grouped}");
    let total = cli(&fixture, port, &["--vault", "notes", "count"], 0).stdout_text();
    assert!(total.contains("5 documents matched."), "{total}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// `describe --facets folder` lists the folders that directly hold notes: the
/// vault root as `.`, nested folders once each, and none for a folder with
/// only attachments, an empty folder or one holding notes only beneath it.
/// The CLI, the MCP tool and the native verb answer the same pages.
#[test]
fn describe_folders_match_across_the_cli_the_native_verb_and_mcp() {
    let (fixture, served, port, bearer) = host("cli-describe-folders", "");
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, bytes) in [
        ("home.md", "# Home\n"),
        ("projects/alpha.md", "# Alpha\n"),
        ("projects/beta.md", "# Beta\n"),
        ("projects/archive/old/one.md", "# One\n"),
        ("media/pic.png", "not a note"),
        ("empty/.keep", ""),
    ] {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    std::fs::create_dir_all(root.join("hollow")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let ready = json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":[],
        "limit":null,"after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    let expected = [".", "projects", "projects/archive/old"];
    let names = |answer: &Value| -> Vec<String> {
        answer["report"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                assert_eq!(row["facet"], "folder");
                row["path"].as_str().unwrap().to_owned()
            })
            .collect()
    };

    // Page at 1 through every surface, following each surface's own cursor.
    let mut cursor: Option<String> = None;
    let mut seen = Vec::new();
    loop {
        let body = json!({"vault":address("notes"),"facets":["folder"],"limit":1,
            "after":cursor});
        let native = json_of(&call::<DescribeParams>(
            port,
            &bearer,
            Verb::Describe,
            &body,
        ));
        assert_eq!(mcp(port, &bearer, "describe", &body), native);
        let mut argv = vec![
            "--vault", "notes", "--format", "json", "describe", "--facets", "folder", "--limit",
            "1",
        ];
        if let Some(after) = cursor.as_deref() {
            argv.extend(["--cursor", after]);
        }
        assert_eq!(json_out(&cli(&fixture, port, &argv, 0)), native);
        seen.extend(names(&native));
        match native["report"]["next"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(seen, expected);

    // One page answers all of them, and an ordinary describe lists none.
    let all = json!({"vault":address("notes"),"facets":["folder"],"limit":null,"after":null});
    assert_eq!(names(&mcp(port, &bearer, "describe", &all)), expected);
    let ordinary = json!({"vault":address("notes"),"facets":[],"limit":null,"after":null});
    assert!(
        !mcp(port, &bearer, "describe", &ordinary)
            .to_string()
            .contains("\"folder\""),
    );
    let human = cli(
        &fixture,
        port,
        &["--vault", "notes", "describe", "--facets", "folder"],
        0,
    )
    .stdout_text();
    assert!(human.contains("projects/archive/old"), "{human}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn tag_groups_and_a_field_named_tag_have_distinct_labels() {
    let (fixture, served, port, bearer) = host("cli-tag-groups", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(
        root.join("both.md"),
        "---\ntag: category\nbody: short\n---\n#inline\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "--vault",
        "notes",
        "count",
        "--by",
        "tag",
        "--by",
        "field:tag",
    ];
    let tally = cli(&fixture, port, &args, 0).stdout_text();
    assert!(tally.starts_with("  by tag, field:tag\n"), "{tally}");
    assert!(
        tally.contains("\"inline\" · \"category\"  ··········  1\n"),
        "{tally}"
    );
    let projected = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "find",
            "--col",
            "body",
            "--col",
            "field:body",
        ],
        0,
    )
    .stdout_text();
    assert!(
        projected.contains("field:body") && projected.contains("\"short\""),
        "{projected}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn an_ambiguous_get_preserves_the_host_refusal_and_both_candidates() {
    let (fixture, served, port, bearer) = host("cli-ambiguous-get", "");
    let root = a_vault(&fixture, "notes");
    for folder in ["work", "archive"] {
        std::fs::create_dir(root.join(folder)).unwrap();
        std::fs::write(root.join(folder).join("plan.md"), "# Plan\n").unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = json!({"vault":address("notes"),"target":"plan","columns":[],
        "collection":null,"limit":null,"after":null});
    let reply = call::<GetParams>(port, &bearer, Verb::Get, &body);
    assert_eq!(
        reply.code(),
        "vault/ambiguous-target",
        "{}",
        reply.body_text()
    );
    let refusal = json!({"error":json_of(&reply),"class":"conflict"});
    assert_eq!(refusal["error"]["detail"]["head"]["total"], 2);
    assert_eq!(refusal, mcp(port, &bearer, "get", &body));
    let out = cli(
        &fixture,
        port,
        &["--vault", "notes", "get", "plan", "--format", "json"],
        22,
    );
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr_text().lines().count(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap(),
        refusal
    );
    let human = cli(&fixture, port, &["--vault", "notes", "get", "plan"], 22).stderr_text();
    for word in ["work/plan", "archive/plan", "Use"] {
        assert!(human.contains(word), "{human}");
    }
    let links = cli(
        &fixture,
        port,
        &["--vault", "notes", "find", "--links-to", "plan"],
        3,
    )
    .stdout_text();
    assert!(
        links.contains("work/plan") && links.contains("archive/plan"),
        "{links}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn incomplete_reads_describe_the_problem_and_how_to_correct_it() {
    let (fixture, served, port, _) = served_vault("cli-read-guidance");
    for (args, subject, step) in [
        (
            vec!["find", "--col", "stauts", "--limit", "1"],
            "stauts",
            "Did you mean \"status\"?",
        ),
        (
            vec!["find", "--sort", "stauts"],
            "stauts",
            "Did you mean \"status\"?",
        ),
        (vec!["get", "alpha#Nope"], "Nope", "--collection headings"),
        (vec!["get", "alpha#^gone"], "gone", "--collection blocks"),
        (
            vec!["find", "--matches", "\"unclosed"],
            "unclosed",
            "double quotes",
        ),
        (
            vec!["count", "--resolves", "beta"],
            "beta",
            "find --resolves",
        ),
    ] {
        let mut argv = vec!["--vault", "notes"];
        argv.extend(args);
        let text = cli(&fixture, port, &argv, 3).stdout_text();
        assert!(
            text.contains(subject) && text.contains(step) && !text.contains("{part:"),
            "{text}"
        );
    }
    let partial = cli(
        &fixture,
        port,
        &["--vault", "notes", "get", "alpha", "--col", "stauts"],
        3,
    )
    .stdout_text();
    assert!(
        partial.contains("\nFields:\n(none)\n\nUnsatisfied: "),
        "{partial}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn human_reads_keep_line_breaks_and_quote_full_text_terms() {
    let (fixture, served, port, bearer) = host("cli-read-text", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(
        root.join("win.md"),
        "# Win\r\nline one\r\nline two\r\n-draft\r\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = cli(&fixture, port, &["--vault", "notes", "get", "win#Win"], 0).stdout_text();
    assert!(body.contains("line one\nline two\n-draft\n"), "{body}");
    let matched = cli(
        &fixture,
        port,
        &["--vault", "notes", "count", r#"--matches="-draft""#],
        0,
    )
    .stdout_text();
    assert!(matched.contains("1 document matched."), "{matched}");
    for verb in ["count", "find"] {
        let help = cli(&fixture, port, &[verb, "--help"], 0).stdout_text();
        assert!(help.contains(r#"--matches='"-draft"'"#), "{help}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn pages_carry_complete_metadata_and_report_a_moved_continuation() {
    let (fixture, served, port, bearer) = served_vault("cli-read-pages");
    let root = fixture.sandbox.work_dir().join("notes");
    let run = |args: &[&str], exit| {
        let mut argv = vec!["--vault", "notes", "--format", "jsonl"];
        argv.extend_from_slice(args);
        cli(&fixture, port, &argv, exit)
    };
    // A paged find: one row line per row, then the meta line with the cursor.
    let (first, rows) = from_lines(&run(&["find", "--limit", "2"], 0), &["report", "page"]);
    assert_eq!(rows, 2);
    let cursor = first["report"]["page"]["next"].as_str().unwrap().to_owned();
    let body = json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":[],
        "limit":2,"after":null});
    assert_eq!(
        first,
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &body))
    );
    let (second, _) = from_lines(
        &run(&["find", "--limit", "2", "--cursor", &cursor], 0),
        &["report", "page"],
    );
    assert_ne!(
        first["report"]["page"]["rows"],
        second["report"]["page"]["rows"]
    );
    assert_eq!(second["report"]["page"]["moved"], json!([]));

    // An empty page and an unsatisfied one still end with their meta line.
    let (empty, rows) = from_lines(
        &run(&["find", "--eq", "status:none"], 0),
        &["report", "page"],
    );
    assert_eq!((rows, empty["unsatisfied"].clone()), (0, json!([])));
    let out = run(&["find", "--eq", "stauts:draft"], 3);
    let (unsatisfied, rows) = from_lines(&out, &["report", "page"]);
    assert_eq!(rows, 0);
    assert_eq!(unsatisfied["unsatisfied"][0]["key"], "stauts");
    let human = cli(
        &fixture,
        port,
        &["--vault", "notes", "find", "--eq", "stauts:draft"],
        3,
    );
    assert!(
        human.stdout_text().contains("Did you mean \"status\"?"),
        "{}",
        human.stdout_text()
    );
    let (_, rows) = from_lines(
        &run(&["count", "--by", "nosuch", "--eq", "status:none"], 3),
        &["report"],
    );
    assert_eq!(rows, 0);

    // A collection page through get, and a record as one line.
    let (tags, rows) = from_lines(
        &run(
            &["get", "tagged", "--collection", "tags", "--limit", "2"],
            0,
        ),
        &["report", "page", "page", "value"],
    );
    assert_eq!(rows, 2);
    let tag_cursor = tags["report"]["page"]["page"]["value"]["next"]
        .as_str()
        .unwrap()
        .to_owned();
    let record = run(&["get", "alpha"], 0);
    assert_eq!(record.stdout_text().lines().count(), 1);
    assert_eq!(json_out(&record)["report"]["shape"], "record");
    let (described, _) = from_lines(&run(&["describe", "--limit", "1"], 0), &["report"]);
    assert!(described["report"]["next"].is_string());

    // A write between pages: the continuation says what moved.
    std::fs::write(root.join("aaa-new.md"), "---\nstatus: draft\n---\n").unwrap();
    let mut moved = Value::Null;
    support::eventually("the continuation to report movement", || {
        let (page, _) = from_lines(
            &run(&["find", "--limit", "2", "--cursor", &cursor], 0),
            &["report", "page"],
        );
        moved = page["report"]["page"]["moved"].clone();
        moved != json!([])
    });
    let human = cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "find", "--limit", "2", "--cursor", &cursor,
        ],
        0,
    )
    .stdout_text();
    assert!(
        human.contains("Warning: The source changed between pages"),
        "{human}"
    );
    assert!(human.contains("Continue with --cursor '"), "{human}");
    // The one draft note past the cursor stops being one. The page can
    // truthfully say it is empty even though the selection is not.
    let (drafts, _) = from_lines(
        &run(&["find", "--eq", "status:draft", "--limit", "1"], 0),
        &["report", "page"],
    );
    let after = drafts["report"]["page"]["next"].as_str().unwrap();
    std::fs::write(root.join("alpha.md"), "---\nstatus: final\n---\n").unwrap();
    support::eventually("the second draft to stop being one", || {
        let empty = cli(
            &fixture,
            port,
            &[
                "--vault",
                "notes",
                "find",
                "--eq",
                "status:draft",
                "--cursor",
                after,
            ],
            0,
        )
        .stdout_text();
        empty.starts_with("0 records\n")
    });
    let human = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "get",
            "tagged",
            "--collection",
            "tags",
            "--limit",
            "2",
            "--cursor",
            &tag_cursor,
        ],
        0,
    )
    .stdout_text();
    assert!(human.contains("Tags of tagged.md:"), "{human}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn bad_read_syntax_exits_two_before_any_dispatch_and_help_needs_no_host() {
    let fixture = Fixture::new("cli-read-syntax");
    let port = free_port().to_string();
    #[cfg(feature = "counters")]
    let counter_file = fixture.sandbox.work_dir().join("client-counters.jsonl");
    let bad: Vec<Vec<&str>> = vec![
        vec!["--fields", "rows", "find"],
        vec!["find", "--fields", "rows"],
        vec!["--fields=rows", "validate"],
        vec!["count", "--fields=rows"],
        vec!["--type", "note", "find"],
        vec!["find", "--type"],
        vec!["count", "--type", "--by", "status"],
        vec!["search", "alpha", "--type", "--"],
        vec!["validate", "--type", "-draft"],
        vec!["find", "--=note"],
        vec!["find", "---type=note"],
        vec!["find", "--bad key=note"],
        vec!["find", "--type:bad=note"],
        vec!["find", "--bad\u{1b}[1m=note"],
        vec!["find", "-z", "note"],
        vec!["get", "alpha", "--type", "note"],
        vec!["describe", "--type=note"],
        vec!["set", "--type", "note", "--set", "a=b", "--dry-run"],
        vec!["repair", "--type=note", "--dry-run"],
        vec!["get", "alpha", "--fields", "rows"],
        vec!["describe", "--fields", "rows"],
        vec!["find", "--eq", "nocolon"],
        vec!["find", "--not-eq", ":x"],
        vec!["find", "--on", "due"],
        vec!["count", "--on", "due:2026-02-30"],
        vec!["find", "--starts-with", "title"],
        vec!["count", "--ends-with", ":x"],
        vec!["set", "--contains", "title:", "--set", "a=b"],
        vec!["set", "--on", "due:yesterday", "--set", "a=b"],
        vec!["find", "--col", "status", "--all-cols"],
        vec!["find", "--col", "field:"],
        vec!["find", "--has-finding", "nope"],
        vec!["find", "--limit", "0"],
        vec!["find", "--cursor", "not-a-cursor"],
        vec!["find", "--where", "status=[]"],
        vec!["find", "--matches", "-word"],
        vec!["get"],
        vec!["get", "alpha", "--limit", "2"],
        vec!["get", "alpha", "--collection", "rows"],
        vec!["get", "alpha", "--collection", "tags", "--col", "status"],
        vec!["describe", "--facets", "fields"],
        vec!["count", "--by", ""],
    ];
    for args in &bad {
        let run = Run::new(&fixture.sandbox, &fixture.binary);
        #[cfg(feature = "counters")]
        let run = run.env("NORN_CLIENT_COUNTERS", &counter_file);
        let mut argv = vec!["--port", &port, "--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        let output = run.args(&argv).wait().unwrap();
        assert_eq!(
            output.status,
            RunStatus::Exited(2),
            "{args:?}: {}",
            output.stderr_text()
        );
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(output.stderr_text().lines().count(), 1, "{args:?}");
        let diagnostic: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(diagnostic["error"]["exitCode"], 2, "{args:?}");
    }
    #[cfg(feature = "counters")]
    {
        let log = std::fs::read_to_string(&counter_file).unwrap();
        assert_eq!(log.lines().count(), bad.len());
        for line in log.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["client"]["connection_attempts"], 0, "{line}");
        }
    }
    for (args, expected) in [
        (vec!["find", "-h"], "Find documents"),
        (vec!["find", "--help"], "--not-eq"),
        (vec!["set", "--help"], "FIELD:today"),
        (vec!["get", "--help"], "--collection"),
        (vec!["describe", "--help"], "--facets"),
        (vec!["count", "--help"], "--by"),
        (vec!["--help"], "find"),
    ] {
        let output = Run::new(&fixture.sandbox, &fixture.binary)
            .args(&args)
            .wait()
            .unwrap();
        assert_eq!(output.status, RunStatus::Exited(0), "{args:?}");
        let text = output.stdout_text();
        assert!(text.contains(expected), "{args:?}: {text}");
        assert!(!text.contains("--fields"), "{args:?}: {text}");
    }
    assert!(!fixture.tokens_file().exists());
}

#[cfg(feature = "counters")]
#[test]
fn a_named_read_on_a_ready_host_dispatches_once() {
    let (fixture, served, port, bearer) = served_vault("cli-read-once");
    for args in [
        vec!["find", "--eq", "status:draft"],
        vec!["get", "alpha"],
        vec!["get", "alpha", "beta", "long", "--col", "status"],
        vec!["describe"],
        vec!["count", "--by", "status", "--by", "tag"],
    ] {
        let before = counted::counters(port, &bearer);
        let mut argv = vec!["--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        cli(&fixture, port, &argv, 0);
        let after = counted::counters(port, &bearer);
        assert_eq!(
            counted::delta(&before, &after, "serve.dispatches"),
            1,
            "{args:?}"
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Selection is an admission condition. It does not change the grouping
/// or fork a retained count into two unrelated cursor histories.
#[test]
fn a_named_and_directory_count_share_one_retained_result() {
    let (fixture, served, port, _) = served_vault("cli-count-selection");
    let first = |selection: &[&str]| {
        let mut args = selection.to_vec();
        args.extend([
            "count", "--by", "topic", "--by", "status", "--limit", "1", "--format", "json",
        ]);
        json_out(&cli(&fixture, port, &args, 0))
    };
    let named = first(&["--vault", "notes"]);
    assert!(named["report"]["next"].is_string());
    assert_eq!(first(&["-C", "notes"]), named);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Assert that the native verb, the MCP tool and the CLI refuse one request
/// whose cursor another request minted, in the same words, and that a person
/// reads how to start again.
fn assert_cursor_refused(
    (fixture, port, bearer): (&Fixture, u16, &str),
    native: &support::Reply,
    (tool, body): (&str, &Value),
    args: &[&str],
    differs: &str,
) {
    assert_eq!(native.code(), "request/cursor-not-taken", "{args:?}");
    let refusal = json!({"error":json_of(native),"class":"request"});
    let message = refusal["error"]["message"].as_str().unwrap();
    assert!(message.contains(differs), "{message}");
    assert_eq!(mcp(port, bearer, tool, body), refusal);
    let run = |format: &str| {
        let out = cli(
            fixture,
            port,
            &[&["--vault", "notes", "--format", format], args].concat(),
            2,
        );
        assert!(out.stdout.is_empty(), "{args:?}: {}", out.stdout_text());
        out
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&run("json").stderr).unwrap(),
        refusal
    );
    let human = run("records").stderr_text();
    for words in [differs, "retry without the cursor"] {
        assert!(human.contains(words), "{human}");
    }
}

/// A count's cursor continues its own ordered grouping, retained or not, and
/// every surface refuses it on another rather than leave groups out.
#[test]
fn a_count_cursor_under_another_grouping_is_refused_on_every_surface() {
    let (fixture, served, port, bearer) = served_vault("cli-count-cursor");
    let topic = json!({"by":"field","key":"topic"});
    let status = json!({"by":"field","key":"status"});
    for (minted, asked, args, differs) in [
        (
            json!([topic]),
            json!([status]),
            &["--by", "status"][..],
            "grouped by the field `topic`, and the request groups by the field `status`",
        ),
        (
            json!([topic, status]),
            json!([status, topic]),
            &["--by", "status", "--by", "topic"],
            "and the request groups by the field `status`, then the field `topic`",
        ),
    ] {
        let body = |by: &Value, limit: Value, after: Value| {
            json!({"vault":address("notes"),"predicates":[],"by":by,"limit":limit,
                "after":after})
        };
        let first = mcp(
            port,
            &bearer,
            "count",
            &body(&minted, json!(1), Value::Null),
        );
        let cursor = first["report"]["next"].as_str().unwrap();
        let body = body(&asked, Value::Null, json!(cursor));
        let native = call::<CountParams>(port, &bearer, Verb::Count, &body);
        assert_cursor_refused(
            (&fixture, port, &bearer),
            &native,
            ("count", &body),
            &[&["count"], args, &["--cursor", cursor]].concat(),
            differs,
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A collection's cursor continues its own document under any name for it, and
/// every surface refuses it on another document rather than answer an empty
/// or misplaced page.
#[test]
fn a_collection_cursor_at_another_document_is_refused_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-collection-cursor", "");
    let root = a_vault(&fixture, "notes");
    for name in ["one", "two"] {
        std::fs::write(
            root.join(format!("{name}.md")),
            "# First\n\n#alpha #beta [[one]] ^b1\n\n## Second\n\n[[two]] ^b2\n",
        )
        .unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = |target: &str, collection: &str, limit: Value, after: Value| {
        json!({"vault":address("notes"),"target":target,"columns":[],
            "collection":collection,"limit":limit,"after":after})
    };
    support::eventually("the vault to reach Ready", || {
        let ready = body("one", "links", Value::Null, Value::Null);
        json_of(&call::<GetParams>(port, &bearer, Verb::Get, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    for collection in ["links", "headings", "blocks", "tags"] {
        let rows = |target: &str, limit: Value, after: Value| {
            let answer = mcp(
                port,
                &bearer,
                "get",
                &body(target, collection, limit, after),
            );
            answer["report"]["page"]["page"]["value"].clone()
        };
        let whole = rows("one", Value::Null, Value::Null)["rows"].clone();
        assert_eq!(whole.as_array().unwrap().len(), 2, "{collection}");
        let first = rows("one", json!(1), Value::Null);
        let cursor = first["next"].as_str().unwrap();
        let rest = rows("one.md", Value::Null, json!(cursor));
        assert_eq!(
            json!([first["rows"][0], rest["rows"][0]]),
            whole,
            "{collection}"
        );
        let body = body("two", collection, Value::Null, json!(cursor));
        let native = call::<GetParams>(port, &bearer, Verb::Get, &body);
        assert_cursor_refused(
            (&fixture, port, &bearer),
            &native,
            ("get", &body),
            &["get", "two", "--collection", collection, "--cursor", cursor],
            "continues a page of `one.md`, and the request pages `two.md`",
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn field_flags_match_explicit_equality_on_every_filtered_read_in_one_dispatch() {
    let (fixture, served, port, _bearer) = validate::served_findings("cli-field-flags");
    // Release spans a note and a task. Filtering drops the task, which also
    // carries the only error in the validation report.
    for command in [
        &["find"][..],
        &["count"],
        &["search", "release"],
        &["validate"],
    ] {
        let run = |filter: &[&str], exit| {
            let args = [command, filter, &["--vault", "notes", "--format", "json"]].concat();
            #[cfg(feature = "counters")]
            let before = counted::counters(port, &_bearer);
            let answer = json_out(&cli(&fixture, port, &args, exit));
            #[cfg(feature = "counters")]
            {
                let after = counted::counters(port, &_bearer);
                assert_eq!(
                    counted::delta(&before, &after, "serve.dispatches"),
                    1,
                    "{args:?}"
                );
            }
            answer
        };
        let expected = run(&["--eq", "type:note"], 0);
        if command[0] == "search" {
            assert_eq!(
                expected["report"]["page"]["rows"].as_array().unwrap().len(),
                1
            );
        }
        for filter in [
            &["--where", "type=note"][..],
            &["--type", "note"],
            &["--type=note"],
        ] {
            assert_eq!(run(filter, 0), expected, "{command:?} {filter:?}");
        }
        let unknown = run(&["--tpye", "note"], 3);
        assert_eq!(unknown["unsatisfied"][0]["key"], "tpye", "{command:?}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}
