//! The partial matches on every surface: the notes they keep by the CLI and by
//! MCP, the writes they select, the texts they refuse and the fields that share
//! their names.
use super::*;

/// The notes and their frontmatter. `project` is declared a link; every other
/// field is declared nothing.
const NOTES: [(&str, &str); 7] = [
    (
        "both",
        "tags: ['release:0.49', 'team:docs']\nproject: '[[beta|Omega]]'\n",
    ),
    (
        "inner",
        "tags: ['pre-release:0.49-rc']\nproject: '[[projects/beta]]'\n",
    ),
    ("named", "contains: x\nstarts-with: x\nends-with: x\n"),
    ("null", "tags:\nproject:\n"),
    ("percent", "tags: '50%_off'\nproject: beta\n"),
    (
        "twice",
        "tags: ['release:1', 'release:2']\nproject: '[[beta#Plan]]'\n",
    ),
    ("upper", "tags: 'Release:Été'\n"),
];

/// Each filter, the notes it keeps, by their stems.
const CASES: [(&str, &str, &[&str]); 14] = [
    ("starts-with", "tags:release:", &["both", "twice"]),
    ("starts-with", "tags:Release", &["upper"]),
    ("starts-with", "tags:50%", &["percent"]),
    ("starts-with", "tags:pre-release:0.49-rc.", &[]),
    ("starts-with", "project:be", &["both", "twice"]),
    ("ends-with", "tags:docs", &["both"]),
    ("ends-with", "tags:té", &["upper"]),
    ("ends-with", "project:beta", &["both", "inner"]),
    ("ends-with", "project:#Plan", &["twice"]),
    ("contains", "tags:release:", &["both", "inner", "twice"]),
    ("contains", "tags:%_", &["percent"]),
    ("contains", "tags:0_49", &[]),
    ("contains", "project:eta", &["both", "inner", "twice"]),
    ("contains", "contains:x", &["named"]),
];

fn stems(rows: &Value) -> Vec<String> {
    let mut stems: Vec<String> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            row["path"]
                .as_str()
                .unwrap()
                .trim_end_matches(".md")
                .to_owned()
        })
        .collect();
    stems.sort();
    stems
}

/// The notes a preview would write, by their stems.
fn planned(report: &Value) -> Vec<String> {
    stems(&report["report"]["plan"]["transitions"])
}

/// **A partial match keeps one set of notes on every surface.** The CLI and
/// MCP answer the same paths for find, validate and search and the same count,
/// and `set` and `repair` preview a write to the same notes. A field sharing a
/// flag's name is reached by `--eq` and `--where`; a text that could match
/// nothing or everything is refused, exit 2, by the CLI and by MCP.
#[test]
fn a_partial_match_keeps_one_set_of_notes_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-partial", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nfields:\n  project: {type: link}\nrules:\n  all:\n    match: {path: '**'}\n    required: {status: {default: todo}}\n",
    )
    .unwrap();
    for (name, fields) in NOTES {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\n{fields}---\nharbor\n"),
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

    let vault = || norn_wire::VaultAddress::name(norn_wire::VaultName::new("notes").unwrap());
    let served_by = |tool: &str, params: Value| mcp(port, &bearer, tool, &params)["report"].clone();
    for (op, filter, expected) in CASES {
        let flag = format!("--{op}");
        let run = |command: &[&str], tail: &[&str]| {
            let args = [
                command,
                &["--vault", "notes", &flag, filter, "--format", "json"],
                tail,
            ]
            .concat();
            json_out(&cli(&fixture, port, &args, 0))
        };
        let (key, value) = filter.split_once(':').unwrap();
        let part = json!({"op":op.replace('-', "_"), "key":key, "value":value});
        let parts = || [serde_json::from_value::<norn_wire::Predicate>(part.clone()).unwrap()];

        let found = run(&["find"], &[]);
        assert_eq!(
            stems(&found["report"]["page"]["rows"]),
            expected,
            "{flag} {filter}"
        );
        let found = served_by(
            "find",
            json!(FindParams::new(vault()).with_predicates(parts())),
        );
        assert_eq!(stems(&found["page"]["rows"]), expected, "MCP {part}");

        // Every note breaks the rule, so a validate's rows are its notes, but
        // `percent` breaks the link's type too.
        let mut judged = stems(&run(&["validate"], &[])["report"]["page"]["rows"]);
        judged.dedup();
        assert_eq!(judged, expected, "validate {flag} {filter}");
        let judged = served_by(
            "validate",
            json!(ValidateParams::new(vault()).with_predicates(parts())),
        );
        let mut judged = stems(&judged["page"]["rows"]);
        judged.dedup();
        assert_eq!(judged, expected, "MCP validate {part}");

        let hits = run(&["search", "harbor"], &[]);
        assert_eq!(
            stems(&hits["report"]["page"]["rows"]),
            expected,
            "search {filter}"
        );
        let hits = served_by(
            "search",
            json!(SearchParams::new(vault(), "harbor").with_predicates(parts())),
        );
        assert_eq!(stems(&hits["page"]["rows"]), expected, "MCP search {part}");

        let counted = json!([{"group":[], "count":expected.len()}]);
        assert_eq!(run(&["count"], &[])["report"]["rows"], counted, "{filter}");
        let count = served_by(
            "count",
            json!(CountParams::new(vault()).with_predicates(parts())),
        );
        assert_eq!(count["rows"], counted, "MCP count {part}");

        if !expected.is_empty() {
            let set = run(&["set"], &["--set", "seen=yes", "--dry-run"]);
            assert_eq!(planned(&set), expected, "set {flag} {filter}");
            let repair = run(&["repair"], &["--dry-run"]);
            assert_eq!(planned(&repair), expected, "repair {flag} {filter}");
        }
    }

    let found = |args: &[&str], exit| {
        let args = [&["--vault", "notes", "find"], args, &["--format", "json"]].concat();
        json_out(&cli(&fixture, port, &args, exit))
    };
    for name in ["contains", "starts-with", "ends-with"] {
        for named in [
            ["--eq".to_owned(), format!("{name}:x")],
            ["--where".to_owned(), format!("{name}=x")],
            ["--ends-with".to_owned(), format!("{name}:x")],
        ] {
            let answer = found(&[&named[0], &named[1]], 0);
            assert_eq!(
                stems(&answer["report"]["page"]["rows"]),
                ["named"],
                "{named:?}"
            );
        }
        let unknown = found(&[&format!("--{name}"), "tagz:release"], 3);
        assert_eq!(unknown["unsatisfied"].as_array().unwrap().len(), 1);
        assert_eq!(unknown["report"]["page"]["rows"], json!([]));
    }
    let paged = found(&["--contains", "tags:release:", "--limit", "1"], 0);
    let cursor = paged["report"]["page"]["next"].as_str().unwrap();
    let next = [
        "--contains",
        "tags:release:",
        "--limit",
        "1",
        "--cursor",
        cursor,
    ];
    assert_eq!(stems(&found(&next, 0)["report"]["page"]["rows"]), ["inner"]);

    for (flag, filter, told) in [
        ("--starts-with", "tags:", "Supply text to match"),
        ("--ends-with", "tags:", "Supply text to match"),
        ("--contains", "tags:", "Supply text to match"),
        ("--starts-with", "project:[[be", "vault/unreadable-bound"),
        ("--ends-with", "project:ta]]", "vault/unreadable-bound"),
        ("--contains", "project:beta|Omega", "vault/unreadable-bound"),
    ] {
        let args = ["--vault", "notes", "find", flag, filter, "--format", "json"];
        let refused = cli(&fixture, port, &args, 2).stderr_text();
        assert!(refused.contains(told), "{flag} {filter}: {refused}");
    }
    for op in ["starts_with", "ends_with", "contains"] {
        let params = json!({"vault":address("notes"), "sort":null, "columns":[],
            "limit":null, "after":null, "predicates":[{"op":op, "key":"tags", "value":""}]});
        let called = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":"find", "arguments":params.clone()}});
        for (route, body) in [("/v1/wire/find", &params), ("/mcp", &called)] {
            let told = support::exchange_with(
                port,
                "POST",
                route,
                Some(&bearer),
                &[("MCP-Protocol-Version", "2025-11-25")],
                &serde_json::to_vec(body).unwrap(),
                std::time::Duration::from_secs(10),
            )
            .body_text();
            assert!(
                told.contains("at least one character"),
                "{route} {op}: {told}"
            );
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}
