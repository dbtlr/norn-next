//! What `count --by` groups a note without a value under, and what `count
//! --summary` answers of each field, on every surface.
use super::*;
use crate::rebuild_cli::cli_past_held;

/// The rows of a count by `status`, each a member and its count.
fn rows(groups: &[(Value, u64)]) -> Value {
    groups
        .iter()
        .map(|(member, count)| json!({"group":[member], "count":count}))
        .collect()
}

fn value(text: &str) -> Value {
    json!({"kind":"value", "value":text})
}

/// The cursor a build that spelled a tally's members as bare texts minted
/// after the group of no scalar value, `[null]`, of a count by `status`.
const BARE_CURSOR: &str = "eyJzbmFwc2hvdCI6eyJlcG9jaCI6IjVmMGM2ZDBlIiwiZ2VuZXJhdGlvbiI6Mywic2NoZW1hX2ZpbmdlcnByaW50IjpudWxsLCJzaWRlY2FyX3JldmlzaW9uIjpudWxsfSwia2V5Ijp7InJvdyI6InRhbGx5IiwiYnkiOlt7ImJ5IjoiZmllbGQiLCJrZXkiOiJzdGF0dXMifV0sImdyb3VwIjpbbnVsbF19fQ";

/// **A count tells a missing field from one with nothing to group by, and
/// both from a value spelled like them.** Notes omitting `status`, holding it
/// blank, as an empty list, as empty text, and as the texts `null`,
/// `(missing)` and `(no usable value)` stand in one group each, the first two
/// alone together, and are the notes `--missing` selects. The table, JSON,
/// JSON Lines, the native verb and MCP say the same, a page of one drains to
/// it, and it holds through an edit and a reload that changes the key's type.
/// An unreadable note stands in no group.
#[test]
fn missing_and_no_usable_value_are_groups_of_their_own_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-count-special", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\n").unwrap();
    let write = |name: &str, line: &str| {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\nkind: note\n{line}---\nA body.\n"),
        )
        .unwrap();
    };
    for (name, line) in [
        ("absent", ""),
        ("blank", "status:\n"),
        ("empty-list", "status: []\n"),
        ("empty-text", "status: \"\"\n"),
        ("draft", "status: draft\n"),
        ("quoted-null", "status: \"null\"\n"),
        ("quoted-missing", "status: (missing)\n"),
        ("quoted-unusable", "status: (no usable value)\n"),
        ("unreadable", ""),
    ] {
        write(name, line);
    }
    std::fs::set_permissions(
        root.join("unreadable.md"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);

    let body = json!({"vault":address("notes"), "predicates":[],
        "by":[{"by":"field","key":"status"}], "limit":null, "after":null});
    let native = || json_of(&call::<CountParams>(port, &bearer, Verb::Count, &body));
    let settles = |expected: &Value| {
        support::eventually("the count to reach the notes", || {
            let answer = native();
            answer["reading"]["trust"]["state"] == "ready" && answer["report"]["rows"] == *expected
        });
    };
    let missing = || json!({"kind":"missing"});
    let unusable = || json!({"kind":"no_usable_value"});
    let written = rows(&[
        (missing(), 2),
        (unusable(), 1),
        (value(""), 1),
        (value("(missing)"), 1),
        (value("(no usable value)"), 1),
        (value("draft"), 1),
        (value("null"), 1),
    ]);
    settles(&written);

    let counting = |format: &str| {
        let args = [
            "--vault", "notes", "count", "--by", "status", "--format", format,
        ];
        cli(&fixture, port, &args, 0)
    };
    let expected = native();
    assert_eq!(json_out(&counting("json")), expected);
    assert_eq!(
        from_lines(&counting("jsonl"), &["report"]),
        (expected.clone(), 7)
    );
    assert_eq!(mcp(port, &bearer, "count", &body), expected);
    let table = counting("table").stdout_text();
    let printed: Vec<(&str, &str)> = table
        .lines()
        .skip(1)
        .filter_map(|line| line.trim_end().rsplit_once("  "))
        .map(|(member, count)| (member.trim(), count.trim()))
        .collect();
    assert_eq!(
        printed,
        [
            ("(missing)", "2"),
            ("(no usable value)", "1"),
            ("\"\"", "1"),
            ("\"(missing)\"", "1"),
            ("\"(no usable value)\"", "1"),
            ("\"draft\"", "1"),
            ("\"null\"", "1"),
        ],
        "{table}"
    );

    // The missing group is what `--missing` selects; `--has` holds the rest.
    let found = |filter: [&str; 2]| -> Vec<String> {
        let args = [
            "--vault", "notes", "find", filter[0], filter[1], "--format", "json",
        ];
        json_out(&cli(&fixture, port, &args, 0))["report"]["page"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(found(["--missing", "status"]), ["absent.md", "blank.md"]);
    assert_eq!(found(["--has", "status"]).len(), 6);
    assert_eq!(found(["--eq", "status:(missing)"]), ["quoted-missing.md"]);
    assert_eq!(found(["--eq", "status:"]), ["empty-text.md"]);

    // One group a page, each once.
    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = vec![
            "--vault", "notes", "count", "--by", "status", "--limit", "1", "--format", "json",
        ];
        if let Some(cursor) = &cursor {
            args.extend(["--cursor", cursor]);
        }
        let report = json_out(&cli(&fixture, port, &args, 0))["report"].clone();
        paged.extend(report["rows"].as_array().unwrap().clone());
        match report["next"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(Value::Array(paged), written);

    // A cursor from before the members were tagged is refused, not misread.
    let args = [
        "--vault",
        "notes",
        "count",
        "--by",
        "status",
        "--cursor",
        BARE_CURSOR,
    ];
    let refused = cli(&fixture, port, &args, 2).stderr_text();
    assert!(
        refused.contains("Use the cursor the previous page printed"),
        "{refused}"
    );
    let mut stale = body.clone();
    stale["after"] = json!(BARE_CURSOR);
    let called = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"count", "arguments":stale.clone()}});
    for (path, body) in [("/v1/wire/count", &stale), ("/mcp", &called)] {
        let refused = support::exchange_with(
            port,
            "POST",
            path,
            Some(&bearer),
            &[("MCP-Protocol-Version", "2025-11-25")],
            &serde_json::to_vec(body).unwrap(),
            std::time::Duration::from_secs(10),
        )
        .body_text();
        assert!(
            refused.contains("the cursor names no position"),
            "{path}: {refused}"
        );
    }

    // A note leaves one special group for the other, and one for a value.
    write("blank", "status: []\n");
    write("empty-list", "status: done\n");
    settles(&rows(&[
        (missing(), 1),
        (unusable(), 1),
        (value(""), 1),
        (value("(missing)"), 1),
        (value("(no usable value)"), 1),
        (value("done"), 1),
        (value("draft"), 1),
        (value("null"), 1),
    ]));

    // Declared a number, no text here reads as one, and 9 and 9.0 are one.
    write("empty-list", "status: 9\n");
    write("draft", "status: [draft, 9.0]\n");
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nfields:\n  status:\n    type: number\n",
    )
    .unwrap();
    cli_past_held(&fixture, port, &["vault", "reload", "--vault", "notes"], 0);
    settles(&rows(&[(missing(), 1), (unusable(), 5), (value("9"), 2)]));
    assert_eq!(found(["--missing", "status"]), ["absent.md"]);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The notes [`a_summary_answers_every_number_alike_on_every_surface`] counts.
const SUMMARISED: [(&str, &str); 9] = [
    (
        "a",
        "status: draft\nproject: [p, q]\ndue: 2026-03-04T09:00:00Z\n",
    ),
    (
        "b",
        "status: draft\nproject: [p]\ndue: 2026-03-04T11:00:00+02:00\n",
    ),
    ("c", "status: done\nproject: [p, p]\ndue: 2026-01-09\n"),
    ("d", "status: done\nproject: []\ndue: 2026-02-30\n"),
    ("e", "project:\ndue: [2026-02-01, soon]\n"),
    ("f", "status:\nproject: q\ndue: [2026-12-31, null]\n"),
    ("g", "status: \"null\"\nproject: p\ndue: []\n"),
    ("h", "status: \"null\"\n"),
    ("unreadable", ""),
];

/// **A summary answers every number alike on every surface**: the total, each
/// field's own groups with the missing and unusable ones, how many groups the
/// limit left out, and a declared date's range with the notes whose value is
/// not a date. No combination of fields appears, and an ordinary count of the
/// same fields still answers them. The answer follows an edit and a reload
/// that stops declaring the date.
#[test]
fn a_summary_answers_every_number_alike_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-count-summary", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nfields:\n  due: {type: date}\n",
    )
    .unwrap();
    for (name, fields) in SUMMARISED {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\nkind: note\n{fields}---\nA body.\n"),
        )
        .unwrap();
    }
    std::fs::set_permissions(
        root.join("unreadable.md"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);

    let by = |keys: &[&str]| -> Value {
        keys.iter()
            .map(|key| json!({"by":"field","key":key}))
            .collect()
    };
    let body = json!({"vault":address("notes"), "predicates":[],
        "by":by(&["status", "project", "due"]), "limit":3, "after":null, "summary":true});
    let native = |body: &Value| json_of(&call::<CountParams>(port, &bearer, Verb::Count, body));
    let key = |name: &str, missing: u64, unusable: u64, groups: &[(&str, u64)], omitted: u64| {
        let groups: Vec<_> = groups
            .iter()
            .map(|(text, count)| (value(text), *count))
            .collect();
        json!({"by":{"by":"field","key":name}, "missing":missing, "no_usable_value":unusable,
            "groups":rows(&groups), "groups_omitted":omitted, "dates":null})
    };
    let shared = "2026-03-04T09:00:00Z";
    let mut due = key(
        "due",
        1,
        2,
        &[(shared, 2), ("2026-01-09", 1), ("2026-02-01", 1)],
        1,
    );
    due["dates"] = json!({"earliest":"2026-01-09", "latest":"2026-12-31", "not_a_date":3});
    let expected = json!({"shape":"summary", "total":9, "keys":[
        key("status", 2, 0, &[("done", 2), ("draft", 2), ("null", 2)], 0),
        key("project", 2, 1, &[("p", 4), ("q", 2)], 0),
        due,
    ]});
    support::eventually("the summary to reach the notes", || {
        let answer = native(&body);
        answer["reading"]["trust"]["state"] == "ready" && answer["report"] == expected
    });

    let answer = native(&body);
    assert_eq!(
        answer["advisories"],
        json!([{"advisory":"mixed_offset", "key":"due", "compared_by":"group"}])
    );
    let summing = |extra: &[&str], code: i32| {
        let args = [&["--vault", "notes", "count", "--summary"][..], extra].concat();
        cli(&fixture, port, &args, code)
    };
    let fields = [
        "--by", "status", "--by", "project", "--by", "due", "--limit", "3",
    ];
    let formatted = |format: &str| summing(&[&fields[..], &["--format", format]].concat(), 0);
    assert_eq!(json_out(&formatted("json")), answer);
    let lines = formatted("jsonl").stdout_text();
    assert_eq!(lines.lines().count(), 1, "{lines}");
    assert_eq!(serde_json::from_str::<Value>(&lines).unwrap(), answer);
    assert_eq!(mcp(port, &bearer, "count", &body), answer);

    let table = formatted("table").stdout_text();
    let printed: Vec<String> = table
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        printed,
        [
            "9 documents matched.",
            "",
            "status Documents",
            "(missing) 2",
            "(no usable value) 0",
            "\"done\" 2",
            "\"draft\" 2",
            "\"null\" 2",
            "",
            "project Documents",
            "(missing) 2",
            "(no usable value) 1",
            "\"p\" 4",
            "\"q\" 2",
            "",
            "due Documents",
            "(missing) 1",
            "(no usable value) 2",
            "\"2026-03-04T09:00:00Z\" 2",
            "\"2026-01-09\" 1",
            "\"2026-02-01\" 1",
            "1 more group not shown. Raise --limit, or list every group with count --by 'due' \
             and the same filters.",
            "Earliest \"2026-01-09\". Latest \"2026-12-31\". 3 documents hold something that is \
             not a date.",
            "Warning: Grouping by \"due\" compared dates with and without offsets and treated \
             missing offsets as UTC. Specify offsets consistently to avoid that assumption.",
        ],
        "{table}"
    );

    // The ordinary count of the same fields answers their combinations, in
    // the bytes it always had: no tag, and nothing of a summary.
    let combined = native(&json!({"vault":address("notes"), "predicates":[],
        "by":by(&["status", "project"]), "limit":1, "after":null}))["report"]
        .clone();
    let names: std::collections::BTreeSet<&str> = combined
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(names, ["counted_at", "moved", "next", "rows"].into());
    assert_eq!(
        combined["rows"],
        json!([{"group":[{"kind":"missing"},{"kind":"missing"}], "count":1}])
    );

    // An unknown field is unsatisfied beside the ones that answer.
    let partial = summing(
        &["--by", "stauts", "--by", "project", "--format", "json"],
        3,
    );
    let partial: Value = serde_json::from_str(&partial.stdout_text()).unwrap();
    assert_eq!(partial["unsatisfied"][0]["key"], "stauts");
    assert_eq!(partial["report"]["keys"][1], expected["keys"][1]);
    // Tags have no group of unusable values to print.
    let tags = summing(&["--by", "tag"], 0).stdout_text();
    assert!(
        tags.contains("(missing)") && !tags.contains("usable"),
        "{tags}"
    );

    // No field, and a cursor, are refused on each surface, saying what to do.
    for (extra, told) in [
        (&["--limit", "3"][..], "Add --by FIELD"),
        (
            &["--by", "status", "--cursor", BARE_CURSOR],
            "Remove --cursor",
        ),
        (
            &["--by", "status", "--by", "due", "--limit", "513"],
            "at most 1024 groups in all",
        ),
    ] {
        let refused = summing(extra, 2).stderr_text();
        assert!(refused.contains(told), "{refused}");
    }
    let cursor = combined["next"].as_str().expect("more combinations");
    for (change, told, code) in [
        (
            json!({"by":[]}),
            "name fields to group by",
            "request/out-of-bound",
        ),
        (
            json!({"after":cursor}),
            "a summary is not paged",
            "request/part-not-taken",
        ),
        (
            json!({"limit":0}),
            "at least 1 group",
            "request/out-of-bound",
        ),
        (
            json!({"limit":342}),
            "at most 1024 groups in all",
            "request/out-of-bound",
        ),
    ] {
        let mut asked = body.clone();
        for (name, part) in change.as_object().unwrap() {
            asked[name] = part.clone();
        }
        let called = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"count", "arguments":asked.clone()}});
        for (path, body) in [("/v1/wire/count", &asked), ("/mcp", &called)] {
            let refused = support::exchange_with(
                port,
                "POST",
                path,
                Some(&bearer),
                &[("MCP-Protocol-Version", "2025-11-25")],
                &serde_json::to_vec(body).unwrap(),
                std::time::Duration::from_secs(10),
            )
            .body_text();
            assert!(
                refused.contains(told) && refused.contains(code),
                "{path}: {refused}"
            );
        }
    }

    // With `due` a plain field it has no range, and its instants part.
    std::fs::write(root.join(".norn/schema.yaml"), "version: 1\n").unwrap();
    cli_past_held(&fixture, port, &["vault", "reload", "--vault", "notes"], 0);
    let mut undated = body.clone();
    undated["by"] = by(&["due"]);
    undated["limit"] = json!(1);
    support::eventually("the summary to read the new schema", || {
        native(&undated)["report"]["keys"] == json!([key("due", 1, 1, &[("2026-01-09", 1)], 6)])
    });
    assert_eq!(served.terminate().0.code(), Some(0));
}
