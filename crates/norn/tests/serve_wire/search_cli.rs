//! `search` through the installed CLI, compared with the same host's native
//! and MCP answers, with and without ranking explanations.
//!
//! `norn serve` composes no semantic engine, so every ladder a served search
//! runs here is the lexical floor: the enabled set answers lexical alone, and
//! an exact vector selection is the host's typed refusal. The fused and
//! vector explanations are proven against controlled engines in the host's
//! own suite (`norn-host` `tests/host/search.rs`).
use super::cli::cli;
use super::read_cli::{json_out, mcp};
use super::*;
use norn_testkit::process::{Outcome, Run, RunStatus};

/// A vault where `alpha` ranks several documents apart, `gamma` ranks two
/// identical bodies tied, `dash` names a document whose name and body lead
/// with a hyphen, and a literal `"null"` field stands beside an absent one.
fn searching_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    let files = [
        ("alpha.md", "---\nstatus: draft\n---\nalpha alpha alpha\n"),
        ("mixed.md", "---\nstatus: 'null'\n---\nalpha bravo\n"),
        (
            "later.md",
            "alpha among many other words in a longer body\n",
        ),
        ("bravo.md", "bravo only\n"),
        ("tie-a.md", "gamma tied\n"),
        ("tie-b.md", "gamma tied\n"),
        ("-dash.md", "-dash body\n"),
    ];
    for (path, text) in files {
        std::fs::write(root.join(path), text).unwrap();
    }
    root
}

fn served_vault(label: &str) -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = searching_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let ready = json!({"vault":address("notes"),"predicates":[],"sort":null,"columns":[],
        "limit":null,"after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<FindParams>(port, &bearer, Verb::Find, &ready))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer)
}

fn from_lines(out: &Outcome) -> (Value, usize) {
    super::read_cli::from_lines(out, &["report", "page"])
}

/// The answer with every hit's explanation taken off, and whether every hit
/// carried one.
fn unexplained(mut answer: Value) -> (Value, bool) {
    let mut every = true;
    for hit in answer["report"]["page"]["rows"].as_array_mut().unwrap() {
        every &= hit.as_object_mut().unwrap().remove("explanation").is_some();
    }
    (answer, every)
}

/// The most one single-ranking explanation adds to a hit as JSON: its key,
/// three short words and a score, about 100 bytes, with room for a longer
/// score spelling.
const EXPLANATION_BYTES: usize = 128;

fn search_body(query: &str) -> Value {
    json!({"vault":address("notes"),"query":query,"predicates":[],
        "rungs":{"select":"enabled","without":[]},"min_score":null,"columns":[],
        "limit":null,"after":null})
}

#[test]
fn search_matches_the_native_and_mcp_answers_and_explains_only_on_request() {
    let (fixture, served, port, bearer) = served_vault("cli-search");
    let with = |mut body: Value, edit: &dyn Fn(&mut Value)| {
        edit(&mut body);
        body
    };
    // Each CLI invocation beside the params it must send.
    let cases: Vec<(Vec<&str>, Value)> = vec![
        (vec!["search", "alpha"], search_body("alpha")),
        (
            vec!["search", "alpha", "--mode", "hybrid"],
            search_body("alpha"),
        ),
        (
            vec!["search", "alpha", "--explain"],
            with(search_body("alpha"), &|body| body["explain"] = json!(true)),
        ),
        (
            vec!["search", "gamma", "--explain"],
            with(search_body("gamma"), &|body| body["explain"] = json!(true)),
        ),
        (
            vec![
                "search",
                "alpha",
                "--mode",
                "lexical",
                "--explain",
                "--col",
                "status",
                "--eq",
                "status:draft",
                "--limit",
                "1",
            ],
            with(search_body("alpha"), &|body| {
                body["rungs"] = json!({"select":"exactly","rungs":["lexical"]});
                body["explain"] = json!(true);
                body["columns"] = json!([{"col":"field","key":"status"}]);
                body["predicates"] = json!([{"op":"eq","key":"status","value":"draft"}]);
                body["limit"] = json!(1);
            }),
        ),
        (
            vec!["search", "alpha", "--no-vector", "--min-score=-100"],
            with(search_body("alpha"), &|body| {
                body["rungs"] = json!({"select":"enabled","without":["vector"]});
                body["min_score"] = json!(-100.0);
            }),
        ),
        (vec!["search", "--", "-dash"], search_body("-dash")),
    ];
    for (args, body) in &cases {
        let native = json_of(&call::<SearchParams>(port, &bearer, Verb::Search, body));
        assert_eq!(
            native["report"]["ladder"]["rungs"],
            json!([{"rung":"lexical"}])
        );
        assert!(
            !native["report"]["page"]["rows"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{args:?}: {native}"
        );
        assert_eq!(mcp(port, &bearer, "search", body), native, "{args:?}");
        let mut argv = vec!["--vault", "notes", "--format", "json"];
        argv.extend(args.iter().copied());
        let output = cli(&fixture, port, &argv, 0);
        assert_eq!(json_out(&output), native, "{args:?}");

        // Explained or not, the same hits, scores, order and cursor.
        let explained = body["explain"] == json!(true);
        let (plain, every) = unexplained(native.clone());
        if explained {
            assert!(every, "{args:?}: a hit without an explanation: {native}");
            let mut asked = body.clone();
            asked.as_object_mut().unwrap().remove("explain");
            let unasked = json_of(&call::<SearchParams>(port, &bearer, Verb::Search, &asked));
            assert_eq!(plain, unasked, "{args:?}");
            // What explaining adds is bounded by the hits returned.
            let hits = native["report"]["page"]["rows"].as_array().unwrap().len();
            let added = native.to_string().len() - unasked.to_string().len();
            assert!(
                added <= hits * EXPLANATION_BYTES,
                "{args:?}: {added} bytes over {hits} hits"
            );
            for hit in native["report"]["page"]["rows"].as_array().unwrap() {
                assert_eq!(
                    hit["explanation"],
                    json!({"ranking":"single","rung":"lexical","method":"bm25",
                        "score":hit["score"]}),
                    "{args:?}"
                );
            }
        } else {
            assert_eq!(plain, native, "{args:?}: an explanation nobody asked for");
            assert!(!native.to_string().contains("explanation"));
        }
    }

    // Two identical bodies tie on their score and keep path order.
    let tied = json_out(&cli(
        &fixture,
        port,
        &["--vault", "notes", "--format", "json", "search", "gamma"],
        0,
    ));
    let rows = tied["report"]["page"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["score"], rows[1]["score"]);
    assert_eq!(
        (rows[0]["path"].clone(), rows[1]["path"].clone()),
        (json!("tie-a.md"), json!("tie-b.md"))
    );

    // The human view: the ladder, each hit with its score, the projected
    // field as data, and on request how each score was reached.
    let human = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "search",
            "alpha",
            "--col",
            "status",
            "--explain",
        ],
        0,
    )
    .stdout_text();
    for expected in [
        "Ranked by lexical",
        "alpha.md",
        "mixed.md",
        "later.md",
        "\"draft\"",
        "\"null\"",
        "(absent)",
        "lexical bm25",
    ] {
        assert!(human.contains(expected), "{expected}: {human}");
    }
    let plain = cli(&fixture, port, &["--vault", "notes", "search", "alpha"], 0).stdout_text();
    assert!(
        plain.contains("alpha.md") && !plain.contains("bm25"),
        "{plain}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn search_pages_end_with_metadata_and_report_unsatisfied_parts_and_refusals() {
    let (fixture, served, port, bearer) = served_vault("cli-search-pages");
    let run = |args: &[&str], exit| {
        let mut argv = vec!["--vault", "notes", "--format", "jsonl"];
        argv.extend_from_slice(args);
        cli(&fixture, port, &argv, exit)
    };
    // A paged, explained search: one row line per hit, then the meta line
    // with the cursor; the continuation is the unexplained one's.
    let (first, rows) = from_lines(&run(&["search", "alpha", "--limit", "1", "--explain"], 0));
    assert_eq!(rows, 1);
    let cursor = first["report"]["page"]["next"].as_str().unwrap().to_owned();
    let mut body = search_body("alpha");
    body["limit"] = json!(1);
    body["explain"] = json!(true);
    assert_eq!(
        first,
        json_of(&call::<SearchParams>(port, &bearer, Verb::Search, &body))
    );
    let (plain_first, _) = from_lines(&run(&["search", "alpha", "--limit", "1"], 0));
    assert_eq!(
        plain_first["report"]["page"]["next"],
        first["report"]["page"]["next"]
    );
    let (second, rows) = from_lines(&run(
        &[
            "search",
            "alpha",
            "--limit",
            "1",
            "--explain",
            "--cursor",
            &cursor,
        ],
        0,
    ));
    assert_eq!(rows, 1);
    assert_ne!(
        first["report"]["page"]["rows"],
        second["report"]["page"]["rows"]
    );
    assert_eq!(second["report"]["page"]["moved"], json!([]));
    assert!(second["report"]["page"]["rows"][0]["explanation"].is_object());

    // An empty page still ends with its meta line.
    let (empty, rows) = from_lines(&run(&["search", "nowhere"], 0));
    assert_eq!((rows, empty["unsatisfied"].clone()), (0, json!([])));
    assert!(empty["report"]["ladder"].is_object());
    let table = cli(
        &fixture,
        port,
        &["--vault", "notes", "search", "nowhere"],
        0,
    )
    .stdout_text();
    assert!(table.contains("No documents on this page."), "{table}");

    // A query of no word and an unknown field answer, and exit 3.
    let (wordless, rows) = from_lines(&run(&["search", "!!!"], 3));
    assert_eq!(rows, 0);
    assert_eq!(
        wordless["unsatisfied"][0]["part"], "query_names_no_word",
        "{wordless}"
    );
    let (unknown, _) = from_lines(&run(&["search", "alpha", "--eq", "stauts:draft"], 3));
    assert_eq!(unknown["unsatisfied"][0]["key"], "stauts");
    // Only find declares --sort. On search it names a field, never a ranking option.
    let (sort, _) = from_lines(&run(&["search", "alpha", "--sort", "status"], 3));
    assert_eq!(sort["unsatisfied"][0]["key"], "sort");
    let human = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "search",
            "alpha",
            "--eq",
            "stauts:draft",
        ],
        3,
    )
    .stdout_text();
    assert!(human.contains("Unsatisfied:"), "{human}");

    // A valid request for a rung this host has no engine for is the host's
    // typed refusal, kept whole.
    let mut semantic = search_body("alpha");
    semantic["rungs"] = json!({"select":"exactly","rungs":["vector"]});
    let reply = call::<SearchParams>(port, &bearer, Verb::Search, &semantic);
    assert_eq!(reply.code(), "engine/not-enabled", "{}", reply.body_text());
    let refusal = json!({"error":json_of(&reply),"class":"conflict"});
    assert_eq!(refusal, mcp(port, &bearer, "search", &semantic));
    let out = cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "--format", "json", "search", "alpha", "--mode", "semantic",
        ],
        22,
    );
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr_text().lines().count(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap(),
        refusal
    );
    let human = cli(
        &fixture,
        port,
        &["--vault", "notes", "search", "alpha", "--no-lexical"],
        22,
    );
    assert!(
        human.stderr_text().contains("semantic engine"),
        "{}",
        human.stderr_text()
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn bad_search_syntax_exits_two_before_any_dispatch_and_help_needs_no_host() {
    let fixture = Fixture::new("cli-search-syntax");
    let port = free_port().to_string();
    #[cfg(feature = "counters")]
    let counter_file = fixture.sandbox.work_dir().join("client-counters.jsonl");
    let bad: Vec<Vec<&str>> = vec![
        vec!["search"],
        vec!["search", "-draft"],
        vec!["search", "alpha", "--fields", "rows"],
        vec!["--fields", "rows", "search", "alpha"],
        vec!["search", "alpha", "--mode", "fuzzy"],
        vec!["search", "alpha", "--mode", "lexical", "--no-vector"],
        vec!["search", "alpha", "--mode", "hybrid", "--no-lexical"],
        vec!["search", "alpha", "--mode", "semantic", "--no-lexical"],
        vec!["search", "alpha", "--no-lexical", "--no-vector"],
        vec!["search", "alpha", "--min-score", "high"],
        vec!["search", "alpha", "--type", "--limit", "2"],
        vec!["search", "alpha", "--matches", "-word"],
        vec!["search", "alpha", "--limit", "0"],
        vec!["search", "alpha", "--cursor", "not-a-cursor"],
        vec!["search", "alpha", "--where", "status=[]"],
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
    let mixed = Run::new(&fixture.sandbox, &fixture.binary)
        .args([
            "--port",
            &port,
            "--vault",
            "notes",
            "search",
            "alpha",
            "--mode",
            "lexical",
            "--no-vector",
        ])
        .wait()
        .unwrap();
    assert!(
        mixed.stderr_text().contains("Remove --mode"),
        "{}",
        mixed.stderr_text()
    );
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
        (vec!["search", "-h"], vec!["Search"]),
        (
            vec!["search", "--help"],
            vec![
                "--explain",
                "--mode",
                "--no-vector",
                "--no-lexical",
                "--min-score",
                "--eq",
            ],
        ),
        (vec!["--help"], vec!["search"]),
    ] {
        let output = Run::new(&fixture.sandbox, &fixture.binary)
            .args(&args)
            .wait()
            .unwrap();
        assert_eq!(output.status, RunStatus::Exited(0), "{args:?}");
        let text = output.stdout_text();
        for expected in expected {
            assert!(text.contains(expected), "{args:?}: {expected}: {text}");
        }
        assert!(!text.contains("--fields"), "{args:?}: {text}");
    }
    assert!(!fixture.tokens_file().exists());
}

#[cfg(feature = "counters")]
#[test]
fn a_named_search_on_a_ready_host_dispatches_once() {
    let (fixture, served, port, bearer) = served_vault("cli-search-once");
    for args in [
        vec!["search", "alpha"],
        vec!["search", "alpha", "--explain", "--col", "status"],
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
