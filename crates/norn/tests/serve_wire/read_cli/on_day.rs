//! The day filter on every surface: the notes it keeps, the days it refuses,
//! and `today` in hosts whose local days differ.
use super::*;
use norn_wire::CalendarDay;

/// The notes, each holding its value under `due`, declared a date, and under
/// `when`, declared nothing.
const NOTES: [(&str, &str); 10] = [
    ("day", "2026-12-21"),
    ("east", "2026-12-21T00:30:00+02:00"),
    ("impossible", "2026-02-30"),
    ("last", "2026-12-21T23:59:59"),
    ("list", "[2026-12-22, 2026-12-21T08:00:00Z]"),
    ("maybe", "2026-12-21 maybe"),
    ("logged", "2026-12-21 10:00. Called the bank"),
    ("midnight", "2026-12-21T00:00:00"),
    ("next", "2026-12-22T00:00:00"),
    ("utc", "2026-12-20T22:30:00Z"),
];

/// Two zones 26 hours apart, so their hosts never stand on one day: the first
/// is ahead of UTC and the second behind it.
const ZONES: [&str; 2] = ["EAST-14", "WEST12"];

fn paths(rows: &Value) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["path"].as_str().unwrap().to_owned())
        .collect()
}

/// Every filtering read of `part` under `key`, by the CLI and by MCP: the paths
/// each answers, in path order, and the CLI's and MCP's counts.
fn asked(fixture: &Fixture, port: u16, bearer: &str, filter: &str, part: &Value) -> Vec<String> {
    let run = |command: &[&str]| {
        let args = [
            command,
            &["--vault", "notes", "--on", filter, "--format", "json"],
        ]
        .concat();
        json_out(&cli(fixture, port, &args, 0))["report"].clone()
    };
    // Built by the wire's own types, which spell every key a request names.
    let vault = || norn_wire::VaultAddress::name(norn_wire::VaultName::new("notes").unwrap());
    let parts = || [serde_json::from_value::<norn_wire::Predicate>(part.clone()).unwrap()];
    let served = |tool: &str, params: Value| mcp(port, bearer, tool, &params)["report"].clone();
    let found = paths(&run(&["find"])["page"]["rows"]);
    assert_eq!(
        paths(
            &served(
                "find",
                json!(FindParams::new(vault()).with_predicates(parts()))
            )["page"]["rows"]
        ),
        found
    );

    let validated = |report: Value| paths(&report["page"]["rows"]);
    assert_eq!(validated(run(&["validate"])), found, "{filter}");
    assert_eq!(
        validated(served(
            "validate",
            json!(ValidateParams::new(vault()).with_predicates(parts()))
        )),
        found,
        "{filter}"
    );

    let searched = |report: Value| {
        let mut paths = paths(&report["page"]["rows"]);
        paths.sort();
        paths
    };
    assert_eq!(searched(run(&["search", "harbor"])), found, "{filter}");
    assert_eq!(
        searched(served(
            "search",
            json!(SearchParams::new(vault(), "harbor").with_predicates(parts()))
        )),
        found,
        "{filter}"
    );

    let counted = json!([{"group":[], "count":found.len()}]);
    assert_eq!(run(&["count"])["rows"], counted, "{filter}");
    assert_eq!(
        served(
            "count",
            json!(CountParams::new(vault()).with_predicates(parts()))
        )["rows"],
        counted
    );
    found
}

/// **A day keeps the notes written on it, as written, on every surface.** The
/// CLI and MCP answer one set of paths for find, count, validate and search,
/// on a declared date and on an undeclared key; one instant written with two
/// offsets stands on two days. A key named `on` is reached by `--eq` and by
/// `--on on:`. An unknown field is unsatisfied, exit 3, and a day that is no
/// day is refused by the CLI, the native verb and MCP, saying what to write.
#[test]
fn a_day_keeps_the_notes_written_on_it_on_every_surface() {
    let (fixture, served, port, bearer) = host("cli-on-day", "");
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\nfields:\n  due: {type: date}\nrules:\n  all:\n    match: {path: '**'}\n    required: {status: }\n",
    )
    .unwrap();
    for (name, value) in NOTES {
        std::fs::write(
            root.join(format!("{name}.md")),
            format!("---\nwhen: {value}\ndue: {value}\n---\nharbor\n"),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("named.md"),
        "---\non: 2026-12-21\nstatus: x\n---\n",
    )
    .unwrap();
    std::fs::write(
        root.join("unreadable.md"),
        "---\ndue: 2026-12-21\n---\nharbor\n",
    )
    .unwrap();
    std::fs::set_permissions(
        root.join("unreadable.md"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let count = json!({"vault":address("notes"), "by":[], "predicates":[],
        "limit":null, "after":null});
    support::eventually("the vault to reach Ready", || {
        json_of(&call::<CountParams>(port, &bearer, Verb::Count, &count))["reading"]["trust"]["state"]
            == "ready"
    });

    for key in ["due", "when"] {
        for (day, expected) in [
            (
                "2026-12-21",
                &["day.md", "east.md", "last.md", "list.md", "midnight.md"][..],
            ),
            ("2026-12-20", &["utc.md"]),
            ("2026-12-22", &["list.md", "next.md"]),
            ("2026-03-02", &[]),
        ] {
            let part = json!({"op":"on", "key":key, "day":day});
            let found = asked(&fixture, port, &bearer, &format!("{key}:{day}"), &part);
            assert_eq!(found, expected, "{key} {day}");
        }
    }

    let found = |args: &[&str], exit| {
        let args = [&["--vault", "notes", "find"], args, &["--format", "json"]].concat();
        json_out(&cli(&fixture, port, &args, exit))
    };
    for named in [["--eq", "on:2026-12-21"], ["--on", "on:2026-12-21"]] {
        let answer = found(&named, 0);
        assert_eq!(paths(&answer["report"]["page"]["rows"]), ["named.md"]);
    }
    let unknown = found(&["--on", "duw:2026-12-21"], 3);
    assert_eq!(unknown["unsatisfied"].as_array().unwrap().len(), 1);
    assert_eq!(unknown["report"]["page"]["rows"], json!([]));

    for day in ["2026-02-30", "2026-12-21T00:00:00Z", "tomorrow", ""] {
        let filter = format!("due:{day}");
        let told = cli(
            &fixture,
            port,
            &["--vault", "notes", "find", "--on", &filter],
            2,
        )
        .stderr_text();
        assert!(told.contains("YYYY-MM-DD"), "{day}: {told}");
        let params = json!({"vault":address("notes"), "sort":null, "columns":[],
            "limit":null, "after":null, "predicates":[{"op":"on", "key":"due", "day":day}]});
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
                told.contains("write a real date as YYYY-MM-DD"),
                "{route} {day}: {told}"
            );
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The local day in `zone`, as the system's own `date` gives it.
fn local_day(zone: &str) -> String {
    let told = std::process::Command::new("/bin/date")
        .env("TZ", zone)
        .arg("+%Y-%m-%d")
        .output()
        .unwrap();
    String::from_utf8(told.stdout).unwrap().trim().to_owned()
}

/// **`today` is the serving host's day, and a page keeps the day it began
/// on.** Three notes stand on every day of this month and the ones beside it.
/// A host east of UTC answers `today` with its own local day by the CLI and by
/// MCP; a host west of it, on another day, continues that answer's cursor on
/// the first host's day, answers a new request with its own, and answers an
/// explicit day as the first did. A plan the first host previewed writes the
/// notes it named when the second applies it, and `today` with an explicit
/// day's cursor is refused.
#[test]
fn today_is_the_hosts_own_day_and_a_cursor_carries_it_to_another() {
    let fixture = Fixture::new("cli-on-today");
    fixture.write_settings("");
    let port = free_port();
    let root = fixture.sandbox.work_dir().join("notes");
    std::fs::create_dir_all(&root).unwrap();
    let west: CalendarDay = local_day(ZONES[1]).parse().unwrap();
    let (year, month) = (
        west.to_string()[..4].parse::<i64>().unwrap(),
        west.to_string()[5..7].parse::<i64>().unwrap(),
    );
    for offset in -1..=1 {
        let months = year * 12 + month - 1 + offset;
        for day in 1..=31 {
            let Some(day) = CalendarDay::new(months.div_euclid(12), months.rem_euclid(12) + 1, day)
            else {
                continue;
            };
            for part in ["a", "b", "c"] {
                std::fs::write(
                    root.join(format!("{day}-{part}.md")),
                    format!("---\ndue: {day}T12:00:00\n---\nharbor\n"),
                )
                .unwrap();
            }
        }
    }

    let start = |zone: &str| {
        let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
            command.env("TZ", zone);
        });
        assert_eq!(served.listening_port(), port);
        served
    };
    let ready = |bearer: &str| {
        let count = json!({"vault":address("notes"), "by":[], "predicates":[],
        "limit":null, "after":null});
        support::eventually("the vault to reach Ready", || {
            json_of(&call::<CountParams>(port, bearer, Verb::Count, &count))["reading"]["trust"]["state"]
                == "ready"
        });
    };
    let page = |args: &[&str]| {
        let args = [
            &["--vault", "notes", "find", "--limit", "1"],
            args,
            &["--format", "json"],
        ]
        .concat();
        json_out(&cli(&fixture, port, &args, 0))["report"]["page"].clone()
    };
    // The day whose notes `today` answers, read between two readings of the
    // zone's own day, so a midnight passing during that read is no failure.
    let day_in = |zone: &str| {
        let before = local_day(zone);
        let first = page(&["--on", "due:today"]);
        let path = paths(&first["rows"])[0].clone();
        let day = path.strip_suffix("-a.md").unwrap().to_owned();
        assert!(
            [before, local_day(zone)].contains(&day),
            "{zone} answered {day}"
        );
        (day, first["next"].as_str().unwrap().to_owned())
    };

    let served = start(ZONES[0]);
    let bearer = fixture.default_bearer();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    ready(&bearer);
    let (east, cursor) = day_in(ZONES[0]);
    let params = json!({"vault":address("notes"), "sort":null, "columns":[], "limit":1,
        "after":null, "predicates":[{"op":"on", "key":"due", "day":"today"}]});
    let first = mcp(port, &bearer, "find", &params)["report"]["page"].clone();
    let mcp_cursor = first["next"].clone();
    let explicit = page(&["--on", &format!("due:{east}")]);
    let plan = json_out(&cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "set",
            "--on",
            "due:today",
            "--set",
            "seen=yes",
            "--dry-run",
            "--format",
            "json",
        ],
        0,
    ));
    let plan = resolved_plan(&plan).expect("a previewed plan");
    assert_eq!(served.terminate().0.code(), Some(0));

    let served = start(ZONES[1]);
    ready(&bearer);
    let (west, _) = day_in(ZONES[1]);
    assert_ne!(west, east);
    let second = page(&["--on", "due:today", "--cursor", &cursor]);
    assert_eq!(paths(&second["rows"]), [format!("{east}-b.md")]);
    let third = page(&[
        "--on",
        "due:today",
        "--cursor",
        second["next"].as_str().unwrap(),
    ]);
    assert_eq!(paths(&third["rows"]), [format!("{east}-c.md")]);
    assert_eq!(third["next"], Value::Null);
    let mut continued = params;
    continued["after"] = mcp_cursor;
    let continued = mcp(port, &bearer, "find", &continued)["report"]["page"].clone();
    assert_eq!(
        paths(&continued["rows"])[0][..10],
        paths(&first["rows"])[0][..10],
        "MCP continued another day"
    );
    assert_eq!(
        page(&["--on", &format!("due:{east}")])["rows"],
        explicit["rows"]
    );

    let refused = cli(
        &fixture,
        port,
        &[
            "--vault",
            "notes",
            "find",
            "--on",
            "due:today",
            "--cursor",
            explicit["next"].as_str().unwrap(),
        ],
        2,
    )
    .stderr_text();
    assert!(refused.contains("did not ask for `today`"), "{refused}");

    let file = fixture.sandbox.work_dir().join("plan.json");
    std::fs::write(&file, serde_json::to_vec(&plan).unwrap()).unwrap();
    cli(&fixture, port, &["apply", "plan.json", "--yes"], 0);
    let seen = |day: &str| {
        std::fs::read_to_string(root.join(format!("{day}-a.md")))
            .unwrap()
            .contains("seen: yes")
    };
    assert!(seen(&east));
    assert!(!seen(&west));
    assert_eq!(served.terminate().0.code(), Some(0));
}
