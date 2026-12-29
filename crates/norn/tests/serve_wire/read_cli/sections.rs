//! `get --section` through the CLI, compared with the same host's native and
//! MCP answers, and its human view.
use super::several::{got, served};
use super::*;

/// The served vault of the several-target suite with two notes of sections.
fn sectioned(label: &str) -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = served(label);
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, text) in [
        (
            "risky.md",
            "---\nstatus: open\n---\n## Risks\nlate\n\n## Next steps\nship\n\n## Now, then\nsoon\n",
        ),
        ("calm.md", "## Next steps\nrest\n"),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    support::eventually("both notes to be indexed", || {
        let request = request(&["risky", "calm"], &["Next steps"], json!([]));
        let answer = json_of(&call::<GetParams>(port, &bearer, Verb::Get, &request));
        answer["unsatisfied"] == json!([])
    });
    (fixture, served, port, bearer)
}

fn request(targets: &[&str], sections: &[&str], columns: Value) -> Value {
    json!({"vault":address("notes"),"targets":targets,"columns":columns,"sections":sections,
        "collection":null,"limit":null,"after":null})
}

/// **The CLI, the MCP tool and the native verb answer one request alike**,
/// sections inside each result's row, a missing or ambiguous one exiting 3.
#[test]
fn named_sections_answer_alike_on_every_surface() {
    let (fixture, served, port, bearer) = sectioned("cli-sections");
    let status = json!([{"col":"field","key":"status"}]);
    for (args, targets, sections, columns, code) in [
        (
            vec![
                "risky",
                "calm",
                "--col",
                "status",
                "--section",
                "Next steps",
            ],
            vec!["risky", "calm"],
            vec!["Next steps"],
            status.clone(),
            0,
        ),
        (
            vec![
                "risky",
                "calm",
                "log",
                "gone",
                "plan",
                "locked",
                "--section",
                "Risks",
                "--section",
                "Now, then",
                "--section",
                "Day",
                "--section",
                "Risks",
            ],
            vec!["risky", "calm", "log", "gone", "plan", "locked"],
            vec!["Risks", "Now, then", "Day", "Risks"],
            json!([]),
            3,
        ),
    ] {
        let body = request(&targets, &sections, columns);
        let native = json_of(&call::<GetParams>(port, &bearer, Verb::Get, &body));
        assert_eq!(mcp(port, &bearer, "get", &body), native, "{args:?}");
        assert_eq!(
            json_out(&got(&fixture, port, "json", &args, code)),
            native,
            "{args:?}"
        );
        // A note that cannot be opened answers each section unknown.
        if let Some(locked) = targets.iter().position(|target| *target == "locked") {
            let entry = &native["report"]["results"][locked]["sections"][0];
            assert_eq!(entry["result"], "section");
            assert_eq!(
                entry["body"],
                json!({"state":"unknown","reason":"unreadable"})
            );
        }
        let lines = got(&fixture, port, "jsonl", &args, code);
        let mut frames: Vec<Value> = lines
            .stdout_text()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut meta = frames.pop().unwrap()["meta"].take();
        let rows: Vec<Value> = frames.iter_mut().map(|row| row["row"].take()).collect();
        assert_eq!(rows.len(), targets.len());
        meta["report"]["results"] = rows.into();
        assert_eq!(meta, native);
    }

    // One positional target answers the record shape with its sections.
    let one = json_out(&got(
        &fixture,
        port,
        "json",
        &["risky", "--section", "Risks"],
        0,
    ));
    assert_eq!(one["report"]["shape"], "record");
    assert_eq!(one["report"]["document"], json!({"path":"risky.md"}));
    assert_eq!(
        one["report"]["sections"][0]["body"]["value"]["text"],
        "late\n\n"
    );

    for (format, places) in [
        (
            "table",
            [
                "Section Risks: ## Risks",
                "Section Day: (missing)",
                "Section Risks: (missing)",
                "Section Day: (ambiguous: 2 headings match)",
            ],
        ),
        (
            "records",
            [
                "\nsection  Risks\nheading  ## Risks\n",
                "\n\nsection  Day (missing)\n\n",
                "\n\nsection  Risks (missing)\n\n",
                "\n\nsection  Day (ambiguous: 2 headings match)\n\nUnsatisfied: ",
            ],
        ),
    ] {
        let text = got(
            &fixture,
            port,
            format,
            &["risky", "log", "--section", "Risks", "--section", "Day"],
            3,
        )
        .stdout_text();
        let told = [
            "late",
            "2 headings match \"Day\" for the target \"log\"",
            "use its slug from --collection headings --format json",
        ];
        for expected in places.iter().chain(&told) {
            assert!(text.contains(expected), "{format} {expected}: {text}");
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Too many names, an empty one, an anchor or a collection** each exit 2
/// and are refused alike natively and over MCP.
#[test]
fn a_refused_section_request_is_refused_on_every_surface() {
    let (fixture, served, port, bearer) = sectioned("cli-sections-refused");
    let twenty: Vec<&str> = ["--section", "Risks"].repeat(20);
    let over: Vec<&str> = ["--section", "Risks"].repeat(21);
    got(
        &fixture,
        port,
        "json",
        &[&["risky"][..], &twenty].concat(),
        0,
    );
    for args in [
        &[&["risky"][..], &over].concat()[..],
        &["risky", "--section", ""],
        &["risky#Risks", "--section", "Risks"],
        &["calm", "risky#Risks", "--section", "Risks"],
        &["risky", "--collection", "tags", "--section", "Risks"],
    ] {
        let out = got(&fixture, port, "json", args, 2);
        assert!(out.stdout.is_empty(), "{args:?}");
    }

    let with = |target: &str, sections: Value, collection: Value| {
        json!({"vault":address("notes"),"target":target,"columns":[],"sections":sections,
            "collection":collection,"limit":null,"after":null})
    };
    for (request, code) in [
        (
            with("risky", json!(vec!["a"; 21]), Value::Null),
            "request/out-of-bound",
        ),
        (with("risky", json!([""]), Value::Null), "serve/bad-request"),
        (
            with("risky#Risks", json!(["a"]), Value::Null),
            "request/part-not-taken",
        ),
        (
            with("risky", json!(["a"]), json!("tags")),
            "request/part-not-taken",
        ),
    ] {
        let reply = support::exchange(
            port,
            "POST",
            "/v1/wire/get",
            Some(&bearer),
            &serde_json::to_vec(&request).unwrap(),
        );
        assert_eq!(reply.status, 400, "{}", reply.body_text());
        assert_eq!(reply.code(), code, "{}", reply.body_text());
        let tool = mcp(port, &bearer, "get", &request);
        assert_eq!(tool["error"]["code"], code, "{tool}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}
