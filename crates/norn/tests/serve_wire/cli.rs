//! Compare the installed CLI with the same host's native report.
use super::*;
use norn_testkit::process::{Outcome, Run, RunStatus};

pub(super) fn cli(fixture: &Fixture, port: u16, args: &[&str], exit: i32) -> Outcome {
    let output = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["--port", &port.to_string()])
        .args(args)
        .wait()
        .unwrap();
    assert_eq!(
        output.status,
        RunStatus::Exited(exit),
        "{args:?}: {} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    output
}

#[test]
fn named_count_reads_one_page_through_the_verified_host() {
    let (fixture, served, port, bearer) = host("cli-count", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(root.join("literal.md"), "---\nstatus: 'null'\n---\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = json!({"vault":address("notes"),"by":[{"by":"field","key":"status"}],
        "predicates":[],"limit":null,"after":null});
    let native = || json_of(&call::<CountParams>(port, &bearer, Verb::Count, &body));
    support::eventually("the count to reach Ready", || {
        native()["reading"]["trust"]["state"] == "ready"
    });
    let expected = native();
    #[cfg(feature = "counters")]
    support::settle_token_file(&fixture.tokens_file());
    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    let output = cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "count", "--by", "status", "--format", "json",
        ],
        0,
    );
    assert!(output.stderr.is_empty(), "{}", output.stderr_text());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        expected
    );
    #[cfg(feature = "counters")]
    {
        let after = counted::counters(port, &bearer);
        assert_eq!(counted::delta(&before, &after, "serve.dispatches"), 1);
        // One hello, one count, and the final counters request.
        assert_eq!(
            counted::delta(&before, &after, "serve.token_fingerprints"),
            3
        );
        assert_eq!(counted::delta(&before, &after, "serve.token_file_reads"), 0);
        assert_eq!(counted::delta(&before, &after, "serve.token_lookups"), 3);
        assert_eq!(counted::delta(&before, &after, "serve.ready_retries"), 0);
        // The client's own counts of the same named Ready count: one connect,
        // one verified hello, one dispatch, no progress check and no launch.
        let file = fixture.sandbox.work_dir().join("client-counters.jsonl");
        Run::new(&fixture.sandbox, &fixture.binary)
            .env("NORN_CLIENT_COUNTERS", &file)
            .args([
                "--port",
                &port.to_string(),
                "--vault",
                "notes",
                "count",
                "--by",
                "status",
            ])
            .wait()
            .unwrap()
            .assert_success();
        let line: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let client = &line["client"];
        for (name, expected) in [
            ("connection_attempts", 1),
            ("verified_hellos", 1),
            ("dispatches", 1),
            ("probes", 0),
            ("launches", 0),
        ] {
            assert_eq!(client[name], expected, "{name}: {line}");
        }
        assert!(
            client["connect_to_verified_ns"].as_u64().unwrap() > 0,
            "{line}"
        );
    }
    let human = cli(
        &fixture,
        port,
        &["count", "--by", "status", "--vault", "notes"],
        0,
    )
    .stdout_text();
    for value in ["draft", "(missing)", "\"null\""] {
        assert!(human.contains(value), "{human}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn where_count_matches_a_native_conjunction_in_one_dispatch() {
    let (fixture, served, port, bearer) = host("cli-where-count", "");
    let root = a_vault(&fixture, "notes");
    for (path, status, topic) in [
        ("guide-draft.md", "draft", "guide"),
        ("guide-review.md", "review", "guide"),
        ("guide-published.md", "published", "guide"),
        ("reference-review.md", "review", "reference"),
    ] {
        std::fs::write(
            root.join(path),
            format!("---\nstatus: {status}\ntopic: {topic}\n---\n"),
        )
        .unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = json!({
        "vault": address("notes"),
        "by": [{"by":"field", "key":"status"}],
        "predicates": [
            {"op":"in", "key":"status", "values":["draft", "review"]},
            {"op":"eq", "key":"topic", "value":"guide"}
        ]
    });
    let native = || json_of(&call::<CountParams>(port, &bearer, Verb::Count, &body));
    support::eventually("the count to reach Ready", || {
        native()["reading"]["trust"]["state"] == "ready"
    });
    let expected = native();
    assert_eq!(
        expected["report"]["rows"],
        json!([{"group":[{"kind":"value", "value":"draft"}], "count":1},
            {"group":[{"kind":"value", "value":"review"}], "count":1}])
    );
    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    let output = cli(
        &fixture,
        port,
        &[
            "count",
            "--vault",
            "notes",
            "--by",
            "status",
            "--where",
            "status=[draft, review]",
            "--where",
            "topic=guide",
            "--format",
            "json",
        ],
        0,
    );
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &before,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        1
    );
    assert!(output.stderr.is_empty(), "{}", output.stderr_text());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        expected
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn quoted_where_and_eq_match_literal_brackets_in_native_and_mcp() {
    let (fixture, served, port, bearer) = host("cli-literal-count", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(root.join("brackets.md"), "---\nstatus: '[draft]'\n---\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = json!({
        "vault": address("notes"),
        "by": [{"by":"field", "key":"status"}],
        "predicates": [{"op":"eq", "key":"status", "value":"[draft]"}]
    });
    let native = || json_of(&call::<CountParams>(port, &bearer, Verb::Count, &body));
    support::eventually("the count to reach Ready", || {
        native()["reading"]["trust"]["state"] == "ready"
    });
    let expected = native();
    assert_eq!(
        expected["report"]["rows"],
        json!([{"group":[{"kind":"value", "value":"[draft]"}], "count":1}])
    );

    let mcp = support::exchange_with(
        port,
        "POST",
        "/mcp",
        Some(&bearer),
        &[("MCP-Protocol-Version", "2025-11-25")],
        &serde_json::to_vec(&json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"count", "arguments":body}}))
        .unwrap(),
        std::time::Duration::from_secs(10),
    );
    assert_eq!(mcp.status, 200, "{}", mcp.body_text());
    assert_eq!(json_of(&mcp)["result"]["structuredContent"], expected);

    for (option, filter) in [
        ("--where", r#"status="[draft]""#),
        ("--eq", "status:[draft]"),
    ] {
        let output = cli(
            &fixture,
            port,
            &[
                "count", "--vault", "notes", "--by", "status", option, filter, "--format", "json",
            ],
            0,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            expected
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn malformed_where_lists_exit_two_without_contacting_a_host() {
    let fixture = Fixture::new("cli-bad-where");
    let port = free_port().to_string();
    #[cfg(feature = "counters")]
    let counter_file = fixture.sandbox.work_dir().join("client-counters.jsonl");
    let malformed = [
        "status=[]",
        "status=[ ]",
        "status=[,draft]",
        "status=[draft,,review]",
        "status=[draft, ]",
        "status=[draft,[review]]",
        "status=[draft",
        r#"status=["draft]"#,
        r#"status=["draft" "review"]"#,
    ];
    for clause in malformed {
        let run = Run::new(&fixture.sandbox, &fixture.binary);
        #[cfg(feature = "counters")]
        let run = run.env("NORN_CLIENT_COUNTERS", &counter_file);
        let output = run
            .args([
                "--port", &port, "count", "--vault", "notes", "--by", "status", "--where", clause,
                "--format", "json",
            ])
            .wait()
            .unwrap();
        assert_eq!(
            output.status,
            RunStatus::Exited(2),
            "{clause}: {}",
            output.stderr_text()
        );
        assert!(output.stdout.is_empty());
        let diagnostic: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(diagnostic["error"]["exitCode"], 2);
        assert!(
            diagnostic["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--where")
        );
        assert_eq!(output.stderr_text().lines().count(), 1);
    }
    #[cfg(feature = "counters")]
    {
        let log = std::fs::read_to_string(&counter_file).unwrap();
        assert_eq!(log.lines().count(), malformed.len());
        for line in log.lines() {
            let record: Value = serde_json::from_str(line).unwrap();
            assert_eq!(record["client"]["connection_attempts"], 0);
            assert_eq!(record["client"]["dispatches"], 0);
        }
    }
}

#[cfg(feature = "counters")]
#[test]
fn client_counters_record_the_exit_of_an_incomplete_count() {
    let (fixture, served, port, bearer) = host("cli-counter-exit", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let file = fixture.sandbox.work_dir().join("exit.jsonl");
    let output = Run::new(&fixture.sandbox, &fixture.binary)
        .env("NORN_CLIENT_COUNTERS", &file)
        .args([
            "--port",
            &port.to_string(),
            "--vault",
            "notes",
            "count",
            "--by",
            "status",
            "--eq",
            "unknown:value",
        ])
        .wait()
        .unwrap();
    assert_eq!(output.status, RunStatus::Exited(3));
    let record: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(record["exit"], 3);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Reconstruct the wire answer from the tagged stream. In particular an
/// empty page must still carry a reading, advisories and unsatisfied parts.
fn from_lines(out: &Outcome) -> Value {
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    let mut frames: Vec<Value> = out
        .stdout_text()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let last = frames.pop().expect("a final metadata line");
    assert_eq!(last["type"], "meta");
    let mut answer = last["meta"].clone();
    assert!(answer["report"].get("rows").is_none());
    answer["report"]["rows"] = frames
        .into_iter()
        .map(|mut frame| {
            assert_eq!(frame["type"], "row");
            frame["row"].take()
        })
        .collect::<Vec<_>>()
        .into();
    answer
}

#[test]
fn machine_pages_preserve_metadata_even_when_empty_or_unsatisfied() {
    let (fixture, served, port, bearer) = host("cli-pages", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let run = |opts: &[&str], exit| {
        let mut args = vec![
            "--format", "jsonl", "count", "--vault", "notes", "--by", "status",
        ];
        args.extend_from_slice(opts);
        from_lines(&cli(&fixture, port, &args, exit))
    };
    let first = run(&["--limit", "1"], 0);
    assert_eq!(first["report"]["rows"].as_array().unwrap().len(), 1);
    let cursor = &first["report"]["next"];
    assert!(!cursor.is_null());
    let next = run(&["--cursor", cursor.as_str().unwrap()], 0);
    // Earlier count output supplied a JSON string, including its quotes.
    let quoted = run(&["--cursor", &cursor.to_string()], 0);
    assert_eq!(quoted["report"]["rows"], next["report"]["rows"]);
    assert_ne!(first["report"]["rows"], next["report"]["rows"]);
    assert!(next["report"]["next"].is_null());
    for (pair, exit) in [("status:unknown", 0), ("unknown:value", 3)] {
        let answer = run(&["--eq", pair], exit);
        assert_eq!(answer["report"]["rows"], json!([]));
        assert_eq!(
            answer["unsatisfied"].as_array().unwrap().is_empty(),
            exit == 0
        );
        let full = cli(
            &fixture,
            port,
            &[
                "count", "--vault", "notes", "--by", "status", "--eq", pair, "--format", "json",
            ],
            exit,
        );
        assert_eq!(
            answer,
            serde_json::from_slice::<Value>(&full.stdout).unwrap()
        );
    }
    for args in [
        vec!["count", "--vault", "notes", "--by", "stauts"],
        vec![
            "count",
            "--vault",
            "notes",
            "--by",
            "status",
            "--eq",
            "stauts:abc",
        ],
    ] {
        let output = cli(&fixture, port, &args, 3);
        assert!(
            output.stdout_text().contains("Did you mean \"status\"?"),
            "{}",
            output.stdout_text()
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn bad_input_is_local_and_a_refusal_keeps_its_full_envelope() {
    let (fixture, served, port, bearer) = host("cli-failure", "");
    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    for bad in [
        vec!["--fields", "rows", "count", "--by", "status"],
        vec!["count", "--by", "status", "--fields", "rows"],
        vec!["count", "--by", "status", "--limit", "0"],
        vec!["count", "--by", "status", "--eq", "bad"],
        vec!["count", "--by", ""],
    ] {
        let mut args = vec!["--vault", "missing", "--format", "json"];
        args.extend(bad);
        let out = cli(&fixture, port, &args, 2);
        assert!(out.stdout.is_empty());
        assert_eq!(
            out.stderr_text().lines().count(),
            1,
            "{}",
            out.stderr_text()
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["error"]["exitCode"],
            2
        );
    }
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &before,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        0
    );
    let reply = call::<CountParams>(
        port,
        &bearer,
        Verb::Count,
        &json!({"vault":address("missing"),"predicates":[],"by":[{"by":"field","key":"status"}],"limit":null,"after":null}),
    );
    assert_eq!(reply.status, 404);
    for format in ["json", "jsonl"] {
        let out = cli(
            &fixture,
            port,
            &[
                "count", "--by", "status", "--vault", "missing", "--format", format,
            ],
            21,
        );
        assert!(out.stdout.is_empty());
        assert_eq!(out.stderr_text().lines().count(), 1);
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap(),
            json!({"error":json_of(&reply),"class":"missing"})
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn interrupting_a_client_waiting_for_hello_keeps_the_host_running() {
    use std::os::unix::process::ExitStatusExt;
    let (fixture, mut host, _, _) = host("cli-interrupt", "");
    let listener = support::bind_unissued();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let mut client = fixture.start(&[
        "count", "--vault", "notes", "--by", "status", "--port", &port,
    ]);
    let mut pending = None;
    support::eventually("the client to enter the hello exchange", || {
        assert!(client.running(), "client exited before connecting");
        pending = listener.accept().ok();
        pending.is_some()
    });
    let (exit, lines) = client.signal(libc::SIGINT);
    assert_eq!(exit.signal(), Some(libc::SIGINT), "{exit}: {lines:?}");
    assert!(host.running());
    assert_eq!(host.terminate().0.code(), Some(0));
}

#[test]
fn endpoint_overrides_only_connect_and_give_a_quoted_start_command() {
    let fixture = Fixture::new("cli-no-host");
    let path = fixture.sandbox.work_dir().join("a 'quoted' path.toml");
    std::fs::write(&path, "").unwrap();
    let port = free_port();
    let out = cli(
        &fixture,
        port,
        &[
            "count",
            "--by",
            "status",
            "--vault",
            "notes",
            "--config",
            path.to_str().unwrap(),
            "--format",
            "json",
        ],
        24,
    );
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr_text().lines().count(), 1);
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    let message = error["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("norn --config '")
            && message.contains(r"a '\''quoted'\'' path.toml'")
            && message.contains(&format!("--port {port} serve")),
        "{message}"
    );
    assert!(!fixture.tokens_file().exists());
}

#[test]
fn serve_and_count_follow_the_settings_symlink_before_its_parent() {
    let fixture = Fixture::new("cli-symlink-parent");
    let work = fixture.sandbox.work_dir();
    std::fs::create_dir_all(work.join("other/child")).unwrap();
    std::os::unix::fs::symlink("other/child", work.join("link")).unwrap();

    // Both paths are valid. Checking the port independently catches the case
    // where client and host agree only because both opened the wrong file.
    let port = free_port();
    for (file, selected) in [
        ("other/settings.toml", port),
        ("settings.toml", free_port()),
    ] {
        std::fs::write(work.join(file), format!("[endpoint]\nport = {selected}\n")).unwrap();
    }
    let mut served = fixture.start(&["--config", "link/../settings.toml", "serve"]);
    assert_eq!(served.listening_port(), port);
    let root = a_vault(&fixture, "notes");
    assert_eq!(
        register(port, &fixture.default_bearer(), "notes", &root).status,
        200
    );

    let out = Run::new(&fixture.sandbox, &fixture.binary)
        .args([
            "count",
            "--config=link/../settings.toml",
            "--vault",
            "notes",
            "--by",
            "status",
            "--eq",
            "status:draft",
            "--format",
            "json",
        ])
        .wait()
        .unwrap();
    out.assert_success();
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        answer["report"]["rows"],
        json!([{"group":[{"kind":"value","value":"draft"}],"count":1}])
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
