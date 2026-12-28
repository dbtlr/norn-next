//! A cursor continues the query that minted it: under other filters it is
//! refused on every surface, and under its own it reads each row once.
use super::*;

/// 60 notes, every third one `done`, each holding the word `harbor` and each
/// missing the `owner` its rule requires, so every verb answers every note.
fn served_notes() -> (Fixture, Served, u16, String) {
    let (fixture, served, port, bearer) = host("cli-cursor-query", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nrules:\n  all:\n    severity: warning\n    match: {path: '**'}\n    \
         required:\n      owner: {default: todo}\n",
    )
    .unwrap();
    for n in 1..=60 {
        let status = if n % 3 == 0 { "done" } else { "draft" };
        std::fs::write(
            root.join(format!("n{n:02}.md")),
            format!("---\nstatus: {status}\n---\nharbor tide\n"),
        )
        .unwrap();
    }
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let count = json!({"vault":address("notes"), "by":[], "predicates":[],
        "limit":null, "after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<CountParams>(port, &bearer, Verb::Count, &count))["reading"]["trust"]["state"]
            == "ready"
    });
    (fixture, served, port, bearer)
}

fn vault() -> norn_wire::VaultAddress {
    norn_wire::VaultAddress::name(norn_wire::VaultName::new("notes").unwrap())
}

fn eq(status: &str) -> [norn_wire::Predicate; 1] {
    [serde_json::from_value(json!({"op":"eq", "key":"status", "value":status})).unwrap()]
}

/// The paths a command's JSON answer holds: a page's rows, or a repair
/// plan's transitions.
fn paths_of(report: &Value) -> Vec<String> {
    let rows = match report["plan"]["transitions"].as_array() {
        Some(rows) => rows,
        None => report["page"]["rows"].as_array().unwrap(),
    };
    rows.iter()
        .map(|row| row["path"].as_str().unwrap().to_owned())
        .collect()
}

fn next_of(report: &Value) -> Option<String> {
    let next = match report["page"].is_object() {
        true => &report["page"]["next"],
        false => &report["plan"]["provenance"]["cursor"],
    };
    next.as_str().map(str::to_owned)
}

#[test]
fn a_cursor_under_other_filters_is_refused_and_under_its_own_reads_every_row() {
    let (fixture, served, port, bearer) = served_notes();
    let run = |args: &[&str]| {
        let args = [&["--vault", "notes", "--format", "json"], args].concat();
        let out = cli(&fixture, port, &args, 0);
        // A `validate` and a `repair` exit 0 here whatever they report.
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["report"].clone()
    };
    let drained = |args: &[&str]| {
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            // A continuation changes the page size, which chooses no row.
            let limit = if pages == 0 { "7" } else { "11" };
            let mut page = [args, &["--limit", limit]].concat();
            if let Some(cursor) = &cursor {
                page.extend(["--cursor", cursor]);
            }
            let report = run(&page);
            rows.extend(paths_of(&report));
            pages += 1;
            match next_of(&report) {
                Some(next) => cursor = Some(next),
                None => break (rows, pages),
            }
        }
    };

    let found = |status: &str, after: &Value| {
        let mut params = json!(FindParams::new(vault()).with_predicates(eq(status)));
        params["after"] = after.clone();
        params
    };
    let searched = |query: &str, status: &str, after: &Value| {
        let mut params = json!(SearchParams::new(vault(), query).with_predicates(eq(status)));
        params["after"] = after.clone();
        params
    };
    let validated = |status: &str, after: &Value| {
        let mut params = json!(ValidateParams::new(vault()).with_predicates(eq(status)));
        params["after"] = after.clone();
        params
    };
    let repaired = |status: &str, after: &Value| {
        let mut params = json!({"vault":address("notes"), "mode":"preview",
            "predicates":eq(status)});
        if !after.is_null() {
            params["after"] = after.clone();
        }
        params
    };

    // Every command reads its own query page by page as it reads it at once.
    let commands: [&[&str]; 4] = [
        &["find", "--eq", "status:draft"],
        &["search", "harbor", "--eq", "status:draft"],
        &["validate", "--eq", "status:draft"],
        &["repair", "--eq", "status:draft", "--dry-run"],
    ];
    let mut cursors = Vec::new();
    for args in commands {
        let whole = paths_of(&run(&[args, &["--limit", "1024"]].concat()));
        assert_eq!(whole.len(), 40, "{args:?}");
        let (rows, pages) = drained(args);
        assert!(pages > 2, "{args:?}");
        assert_eq!(rows, whole, "{args:?}");
        let first = run(&[args, &["--limit", "25"]].concat());
        cursors.push(next_of(&first).expect("a second page"));
    }
    let [find, search, validate, repair] = <[String; 4]>::try_from(cursors).unwrap();

    const DIFFERS: &str = "the cursor belongs to another query";
    let refused = |native: support::Reply, tool: &str, body: Value, args: &[&str]| {
        assert_cursor_refused(
            (&fixture, port, &bearer),
            &native,
            (tool, &body),
            args,
            DIFFERS,
        );
    };

    let body = found("done", &json!(find));
    refused(
        call::<FindParams>(port, &bearer, Verb::Find, &body),
        "find",
        body,
        &["find", "--eq", "status:done", "--cursor", &find],
    );
    for (query, status) in [("harbor", "done"), ("tide", "draft")] {
        let body = searched(query, status, &json!(search));
        let filter = format!("status:{status}");
        refused(
            call::<SearchParams>(port, &bearer, Verb::Search, &body),
            "search",
            body,
            &["search", query, "--eq", &filter, "--cursor", &search],
        );
    }
    // A floor chooses hits, so it is part of the query.
    let mut body = searched("harbor", "draft", &json!(search));
    body["min_score"] = json!(0.0);
    refused(
        call::<SearchParams>(port, &bearer, Verb::Search, &body),
        "search",
        body,
        &[
            "search",
            "harbor",
            "--eq",
            "status:draft",
            "--min-score",
            "0",
            "--cursor",
            &search,
        ],
    );
    let body = validated("done", &json!(validate));
    refused(
        call::<ValidateParams>(port, &bearer, Verb::Validate, &body),
        "validate",
        body,
        &["validate", "--eq", "status:done", "--cursor", &validate],
    );
    // A finding selector alone, the filters as they were.
    let mut body = validated("draft", &json!(validate));
    body["severity"] = json!("warning");
    refused(
        call::<ValidateParams>(port, &bearer, Verb::Validate, &body),
        "validate",
        body,
        &[
            "validate",
            "--eq",
            "status:draft",
            "--severity",
            "warning",
            "--cursor",
            &validate,
        ],
    );
    for (status, severity) in [("done", None), ("draft", Some("error"))] {
        let mut arguments = repaired(status, &json!(repair));
        let filter = format!("status:{status}");
        let mut args = vec!["repair", "--eq", &filter, "--dry-run", "--cursor", &repair];
        if let Some(severity) = severity {
            arguments["severity"] = json!(severity);
            args.extend(["--severity", severity]);
        }
        let native = call::<norn_wire::RepairParams>(port, &bearer, Verb::Repair, &arguments);
        // `preview` names the mode itself.
        arguments.as_object_mut().unwrap().remove("mode");
        refused(
            native,
            "preview",
            json!({"action":"repair", "arguments":arguments}),
            &args,
        );
    }

    // The fingerprint keeps the filters' order, so the wire and MCP refuse a
    // reordering. The CLI orders the flags itself and reads on.
    let both = [
        "find",
        "--limit",
        "25",
        "--eq",
        "status:draft",
        "--has",
        "status",
    ];
    let cursor = next_of(&run(&both)).expect("a second page");
    let mut params = json!(FindParams::new(vault()).with_predicates([
        serde_json::from_value(json!({"op":"has", "key":"status"})).unwrap(),
        eq("draft")[0].clone(),
    ]));
    params["after"] = json!(cursor);
    let native = call::<FindParams>(port, &bearer, Verb::Find, &params);
    assert_eq!(native.code(), "request/cursor-not-taken");
    assert_eq!(
        mcp(port, &bearer, "find", &params),
        json!({"error":json_of(&native), "class":"request"})
    );
    let flags = [
        "find",
        "--has",
        "status",
        "--eq",
        "status:draft",
        "--cursor",
        &cursor,
    ];
    let rest = run(&["find", "--eq", "status:draft", "--cursor", &find]);
    assert_eq!(paths_of(&run(&flags)), paths_of(&rest));

    // The columns and the form the vault is addressed in choose no row.
    let rest = run(&["find", "--eq", "status:draft", "--cursor", &find]);
    let columns = run(&[
        "find",
        "--eq",
        "status:draft",
        "--col",
        "status",
        "--cursor",
        &find,
    ]);
    assert_eq!(paths_of(&columns), paths_of(&rest));
    let directory = cli(
        &fixture,
        port,
        &[
            "-C",
            "notes",
            "--format",
            "json",
            "find",
            "--eq",
            "status:draft",
            "--cursor",
            &find,
        ],
        0,
    );
    assert_eq!(paths_of(&json_out(&directory)["report"]), paths_of(&rest));

    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Every row of a `count` or a `describe`, read page by page at `limit`.
fn pages_of(run: impl Fn(&[&str]) -> Value, args: &[&str], limit: &str) -> Vec<Value> {
    let mut rows = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut page = [args, &["--limit", limit]].concat();
        if let Some(cursor) = &cursor {
            page.extend(["--cursor", cursor]);
        }
        let report = run(&page);
        rows.extend(report["rows"].as_array().unwrap().clone());
        match report["next"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break rows,
        }
    }
}

#[test]
fn a_count_or_describe_cursor_continues_only_its_own_rows() {
    let (fixture, served, port, bearer) = served_notes();
    let run = |args: &[&str]| {
        let args = [&["--vault", "notes", "--format", "json"], args].concat();
        json_out(&cli(&fixture, port, &args, 0))["report"].clone()
    };
    let next = |args: &[&str]| {
        let report = run(&[args, &["--limit", "1"]].concat());
        report["next"].as_str().expect("a second page").to_owned()
    };
    // Grouped by one key and by two, the second read from a retained result.
    let counts: [&[&str]; 2] = [
        &["count", "--by", "status"],
        &["count", "--by", "status", "--by", "owner"],
    ];
    let described: &[&str] = &["describe", "--facets", "rule", "--facets", "observed_field"];
    for args in [counts[0], counts[1], described] {
        let whole = run(args)["rows"].as_array().unwrap().clone();
        assert!(whole.len() > 1, "{args:?}");
        assert_eq!(pages_of(run, args, "1"), whole, "{args:?}");
    }

    const DIFFERS: &str = "the cursor belongs to another query";
    for args in counts {
        let cursor = next(args);
        let mut body = json!(CountParams::new(vault()).with_predicates(eq("done")));
        body["by"] = json!(
            args.iter()
                .skip(2)
                .step_by(2)
                .map(|key| json!({"by":"field", "key":key}))
                .collect::<Vec<_>>()
        );
        body["after"] = json!(cursor);
        assert_cursor_refused(
            (&fixture, port, &bearer),
            &call::<CountParams>(port, &bearer, Verb::Count, &body),
            ("count", &body),
            &[args, &["--eq", "status:done", "--cursor", &cursor]].concat(),
            DIFFERS,
        );
    }

    let cursor = next(described);
    let body = json!({"vault":address("notes"), "limit":null, "after":cursor,
        "facets":["declared_field", "folder", "observed_field"]});
    assert_cursor_refused(
        (&fixture, port, &bearer),
        &call::<norn_wire::DescribeParams>(port, &bearer, Verb::Describe, &body),
        ("describe", &body),
        &[
            "describe",
            "--facets",
            "declared_field",
            "--facets",
            "folder",
            "--facets",
            "observed_field",
            "--cursor",
            &cursor,
        ],
        DIFFERS,
    );
    // Facets are answered in one order whichever order names them.
    let reordered = ["describe", "--facets", "observed_field", "--facets", "rule"];
    assert_eq!(
        run(&[&reordered[..], &["--cursor", &cursor]].concat()),
        run(&[described, &["--cursor", &cursor]].concat())
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// An earlier build's plan holds a cursor recording no query, which is this
/// build's cursor without it.
#[test]
fn a_saved_repair_plan_whose_cursor_records_no_query_applies_and_continues() {
    let (fixture, served, port, _) = served_notes();
    let run = |args: &[&str]| {
        let args = [&["--vault", "notes", "--format", "json"], args].concat();
        let out = cli(&fixture, port, &args, 0);
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["report"].clone()
    };
    let repair = ["repair", "--eq", "status:draft", "--dry-run"];
    let whole = paths_of(&run(&repair));
    let mut plan = run(&[&repair[..], &["--limit", "20"]].concat())["plan"].clone();
    let minted: norn_wire::Cursor =
        serde_json::from_value(plan["provenance"]["cursor"].clone()).unwrap();
    assert!(minted.query().is_some());
    let earlier = json!(norn_wire::Cursor::new(
        minted.snapshot().clone(),
        minted.key().clone()
    ));
    plan["provenance"]["cursor"] = earlier.clone();
    let saved = fixture.sandbox.work_dir().join("plan.json");
    std::fs::write(&saved, serde_json::to_vec(&plan).unwrap()).unwrap();
    run(&["apply", saved.to_str().unwrap(), "--yes"]);
    let rest = run(&[&repair[..], &["--cursor", earlier.as_str().unwrap()]].concat());
    assert_eq!(paths_of(&rest), whole[20..]);
    assert_eq!(served.terminate().0.code(), Some(0));
}
