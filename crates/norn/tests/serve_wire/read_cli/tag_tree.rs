//! The two tag filters on every surface: the notes each keeps by the CLI and by
//! MCP, the writes each selects, and the field that shares a flag's name.
use super::*;

/// The notes and their text. Tags stand in a body, in frontmatter and in both.
const NOTES: [(&str, &str); 9] = [
    ("area51", "#area51\n"),
    ("areas", "---\ntags: [areas]\n---\n"),
    ("both", "---\ntags: [area]\n---\n#area #area/work/client\n"),
    ("child", "#Area/Work\n"),
    ("deep", "---\ntags: [area/work/client]\n---\n"),
    ("named", "---\ntag-exact: x\n---\n"),
    ("parent", "#AREA\n"),
    ("sub", "#subarea\n"),
    ("accent", "#área/work\n"),
];

/// Each filter and the notes it keeps, by their stems.
const CASES: [(&str, &str, &[&str]); 8] = [
    ("tag", "area", &["both", "child", "deep", "parent"]),
    ("tag", "#AREA", &["both", "child", "deep", "parent"]),
    ("tag", "area/work", &["both", "child", "deep"]),
    ("tag", "área", &["accent"]),
    ("tag", "area/", &[]),
    ("tag-exact", "area", &["both", "parent"]),
    ("tag-exact", "#area/WORK", &["child"]),
    ("tag-exact", "área", &[]),
];

fn stems(rows: &Value) -> Vec<String> {
    let mut stems: Vec<String> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let path = row["path"].as_str().unwrap();
            path.trim_end_matches(".md").to_owned()
        })
        .collect();
    stems.sort();
    stems
}

/// **A tag filter keeps one set of notes on every surface.** `--tag` keeps the tag
/// and those nested under it and `--tag-exact` the complete name: the CLI and MCP
/// answer the same paths for find, validate and search and the same count, `set`
/// and `repair` preview a write to the same notes, and a count by tag still names
/// each complete tag. A field named `tag-exact` is reached by `--eq` and
/// `--where`, and an empty name is refused. An edit and a schema reload are in the
/// next answer.
#[test]
fn a_tag_filter_keeps_one_set_of_notes_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-tag-tree", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    let schema = |rest: &str| {
        let rule =
            "rules:\n  all:\n    match: {path: '**'}\n    required: {status: {default: todo}}\n";
        std::fs::write(
            root.join(".norn/schema.yaml"),
            format!("version: 1\n{rest}{rule}"),
        )
        .unwrap();
    };
    schema("");
    for (name, text) in NOTES {
        std::fs::write(root.join(format!("{name}.md")), format!("{text}harbor\n")).unwrap();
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
    for (option, name, expected) in CASES {
        let flag = format!("--{option}");
        let run = |command: &[&str], tail: &[&str]| {
            let args = [
                command,
                &["--vault", "notes", &flag, name, "--format", "json"],
                tail,
            ]
            .concat();
            json_out(&cli(&fixture, port, &args, 0))
        };
        let part = json!({"op":option.replace('-', "_"), "name":name.trim_start_matches('#')});
        let parts = || [serde_json::from_value::<norn_wire::Predicate>(part.clone()).unwrap()];
        let found = |rows: &Value, told: &str| {
            assert_eq!(stems(rows), expected, "{told} {flag} {name}");
        };

        found(&run(&["find"], &[])["report"]["page"]["rows"], "find");
        found(
            &run(&["validate"], &[])["report"]["page"]["rows"],
            "validate",
        );
        found(
            &run(&["search", "harbor"], &[])["report"]["page"]["rows"],
            "search",
        );
        let answer = served_by(
            "find",
            json!(FindParams::new(vault()).with_predicates(parts())),
        );
        found(&answer["page"]["rows"], "MCP find");
        let params = ValidateParams::new(vault()).with_predicates(parts());
        found(
            &served_by("validate", json!(params))["page"]["rows"],
            "MCP validate",
        );
        let params = SearchParams::new(vault(), "harbor").with_predicates(parts());
        found(
            &served_by("search", json!(params))["page"]["rows"],
            "MCP search",
        );
        let counted = json!([{"group":[], "count":expected.len()}]);
        assert_eq!(
            run(&["count"], &[])["report"]["rows"],
            counted,
            "{flag} {name}"
        );
        let params = CountParams::new(vault()).with_predicates(parts());
        assert_eq!(
            served_by("count", json!(params))["rows"],
            counted,
            "MCP {part}"
        );
        if !expected.is_empty() {
            let set = run(&["set"], &["--set", "seen=yes", "--dry-run"]);
            found(&set["report"]["plan"]["transitions"], "set");
            let repair = run(&["repair"], &["--dry-run"]);
            found(&repair["report"]["plan"]["transitions"], "repair");
        }
    }

    let answered = |args: &[&str]| {
        let args = [&["--vault", "notes"], args, &["--format", "json"]].concat();
        json_out(&cli(&fixture, port, &args, 0))["report"].clone()
    };
    assert_eq!(
        answered(&["count", "--by", "tag", "--tag", "area"])["rows"],
        served_by(
            "count",
            json!(
                CountParams::new(vault())
                    .with_by([norn_wire::GroupKey::tag()])
                    .with_predicates([norn_wire::Predicate::tag("area")])
            )
        )["rows"]
    );
    let table = cli(
        &fixture,
        port,
        &["--vault", "notes", "count", "--by", "tag", "--tag", "area"],
        0,
    )
    .stdout_text();
    assert!(
        table.contains("Area/Work") && table.contains("area/work/client"),
        "{table}"
    );
    for named in [["--eq", "tag-exact:x"], ["--where", "tag-exact=x"]] {
        let found = answered(&[&["find"], &named[..]].concat());
        assert_eq!(stems(&found["page"]["rows"]), ["named"], "{named:?}");
    }
    for empty in [["--tag", "#"], ["--tag-exact", ""]] {
        let args = [&["--vault", "notes", "find"], &empty[..]].concat();
        let told = cli(&fixture, port, &args, 2).stderr_text();
        assert!(told.contains(&format!("{} NAME", empty[0])), "{told}");
    }

    let area = || stems(&answered(&["find", "--tag", "area"])["page"]["rows"]);
    std::fs::write(root.join("added.md"), "#area/new\nharbor\n").unwrap();
    std::fs::write(root.join("child.md"), "#areawork\nharbor\n").unwrap();
    support::eventually("the edits to be read", || {
        area() == ["added", "both", "deep", "parent"]
    });
    schema("tags: {declared: [area, area/work/client], undeclared: report}\n");
    let reload = ["--vault", "notes", "vault", "reload"];
    cli(&fixture, port, &reload, 0);
    support::eventually("the schema to be read", || {
        area() == ["added", "both", "deep", "parent"]
            && !stems(
                &answered(&["find", "--has-finding", "document/undeclared-tag"])["page"]["rows"],
            )
            .is_empty()
    });
    assert_eq!(served.terminate().0.code(), Some(0));
}
