//! What `count --by` groups a note without a value under, on every surface.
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
