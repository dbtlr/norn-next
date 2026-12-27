//! Aliases from `[client.aliases]` through the shipped CLI: an alias runs
//! the same invocation a caller could type, with the same consent, and an
//! alias that cannot expand fails before any host is contacted.
use super::cli::cli;
use super::*;
use norn_testkit::process::{Run, RunStatus};
use std::fs;
use std::io::ErrorKind;

const ALIASES: &str = r#"
[client.aliases]
tasks = ["find", "--eq", "project:$1", "--col", "status"]
done = ["mark", "$1", "--yes"]
mark = ["set", "$1", "--set", "status=done"]
broken = "find --eq type:task"
spin = ["spin"]
"#;

/// A vault whose `alpha.md` belongs to a project with a space in its name.
fn project_vault(fixture: &Fixture) -> PathBuf {
    let root = a_vault(fixture, "notes");
    fs::write(
        root.join("alpha.md"),
        "---\nstatus: draft\nproject: Release notes\n---\n# Alpha\n",
    )
    .unwrap();
    fs::write(
        root.join("beta.md"),
        "---\nstatus: draft\nproject: Release\n---\n# Beta\n",
    )
    .unwrap();
    root
}

#[test]
fn an_alias_keeps_a_spaced_value_whole_and_forwards_trailing_options() {
    let (fixture, served, port, bearer) = host("cli-alias-find", ALIASES);
    let root = project_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let direct = ["find", "--eq", "project:Release notes", "--col", "status"];
    for (alias_args, trailing) in [
        (
            &["tasks", "Release notes"][..],
            &["--vault", "notes", "--format", "json", "--limit", "5"][..],
        ),
        (
            &["-C", "notes", "tasks", "Release notes"],
            &["--format", "json"],
        ),
    ] {
        let leading = &alias_args[..alias_args.len() - 2];
        // The reading's trust may still be warming between the two; the
        // answer is what must match.
        let answer = |args: &[&str]| -> Value {
            let page: Value = serde_json::from_slice(&cli(&fixture, port, args, 0).stdout).unwrap();
            json!([page["report"], page["unsatisfied"]])
        };
        let aliased = answer(&[alias_args, trailing].concat());
        let typed = answer(&[leading, &direct[..], trailing].concat());
        assert_eq!(aliased, typed, "{alias_args:?}");
        let text = aliased.to_string();
        assert!(
            text.contains("alpha.md") && !text.contains("beta.md"),
            "{text}"
        );
    }
    // A malformed or looping alias leaves the built-ins and other aliases working.
    cli(&fixture, port, &["vault", "list"], 0);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn format_words_consumed_by_an_alias_remain_literal_in_the_routed_command() {
    let (fixture, served, port, bearer) = host(
        "cli-alias-literal",
        r#"
[client.aliases]
flags = ["find", "--eq", "project:$1 $2 $3 $4"]
"#,
    );
    let root = a_vault(&fixture, "notes");
    fs::write(
        root.join("flags.md"),
        "---\nproject: '--format json -- --format=jsonl'\n---\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "flags",
        "--format",
        "json",
        "--",
        "--format=jsonl",
        "--vault=notes",
    ];
    let out = cli(&fixture, port, &args, 0);
    let text = out.stdout_text();
    assert!(
        text.lines().any(|line| line.trim() == "flags.md") && !text.contains("alpha.md"),
        "{text}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn an_alias_reaches_an_alias_whose_name_contains_a_dollar() {
    let (fixture, served, port, bearer) = host(
        "cli-alias-dollar",
        r#"
[client.aliases]
"cash$flow" = ["count"]
cash = ["cash$$flow"]
cash-raw = ["cash$flow"]
"#,
    );
    let root = project_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let direct = cli(
        &fixture,
        port,
        &["count", "--vault", "notes", "--format", "json"],
        0,
    );
    let direct: Value = serde_json::from_slice(&direct.stdout).unwrap();
    let rows = &direct["report"]["rows"];
    assert_eq!(rows[0]["count"], 3, "{direct}");
    for alias in ["cash", "cash-raw", "cash$flow"] {
        let out = cli(
            &fixture,
            port,
            &[alias, "--vault", "notes", "--format", "json"],
            0,
        );
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(&answer["report"]["rows"], rows, "{alias}: {answer}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn approval_in_an_alias_writes_exactly_as_typed_and_nothing_else_grants_it() {
    let (fixture, served, port, bearer) = host("cli-alias-approval", ALIASES);
    let root = project_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let path = root.join("alpha.md");
    let before = fs::read(&path).unwrap();
    let set = ["set", "alpha.md", "--set", "status=done"];
    let at = ["--vault", "notes"];

    // Without approval an alias previews, whatever the output format.
    for format in ["json", "jsonl"] {
        let aliased = cli(
            &fixture,
            port,
            &[&["mark", "alpha.md"][..], &at, &["--format", format]].concat(),
            0,
        );
        let typed = cli(
            &fixture,
            port,
            &[&set[..], &at, &["--format", format]].concat(),
            0,
        );
        let [report, typed] = [aliased, typed]
            .map(|out| support::unapproved(serde_json::from_slice(&out.stdout).unwrap()));
        assert_eq!(report, typed, "{format}");
        assert_eq!(report["report"]["outcome"], "previewed", "{report}");
    }
    cli(
        &fixture,
        port,
        &[&["mark", "alpha.md"][..], &at, &["--dry-run"]].concat(),
        0,
    );
    assert_eq!(fs::read(&path).unwrap(), before);

    // Approval in a chained alias meets a trailing --dry-run as the typed flags do.
    let aliased = cli(
        &fixture,
        port,
        &[&["done", "alpha.md"][..], &at, &["--dry-run"]].concat(),
        2,
    );
    let typed = cli(
        &fixture,
        port,
        &[&set[..], &["--yes"], &at, &["--dry-run"]].concat(),
        2,
    );
    assert_eq!(aliased.stderr_text(), typed.stderr_text());
    assert_eq!(fs::read(&path).unwrap(), before);

    // And alone it applies, as --yes typed does.
    let applied = cli(
        &fixture,
        port,
        &[&["done", "alpha.md"][..], &at, &["--format", "jsonl"]].concat(),
        0,
    );
    let report: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(report["report"]["outcome"], "applied", "{report}");
    assert!(fs::read_to_string(&path).unwrap().contains("status: done"));
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn an_alias_that_cannot_expand_fails_before_contacting_a_host() {
    let fixture = Fixture::new("cli-alias-local");
    fixture.write_settings(
        r#"
[client.aliases]
direct = ["direct", "x"]
first = ["second"]
second = ["third", "$1"]
third = ["first"]
pair = ["find", "--eq", "$1:$2"]
gap = ["find", "$1", "$3"]
typo = ["fnd"]
flag = ["--yes"]
broken = "find --eq type:task"
"#,
    );
    // Every client command here names its port, so it only connects; the
    // listener records any attempt.
    let listener = support::bind_unissued();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    for (args, expected) in [
        (&["direct"][..], "Alias loop: direct → direct."),
        (
            &["first", "a"],
            "Alias loop: first → second → third → first.",
        ),
        (
            &["pair", "status"],
            "Alias pair needs 2 arguments. Use norn pair ARG1 ARG2.",
        ),
        (&["gap", "a", "b", "c"], "Alias gap uses $3 but not $2."),
        (
            &["typo"],
            "Alias typo names \"fnd\", which is neither a command nor an alias.",
        ),
        (&["flag"], "Alias flag starts with \"--yes\"."),
        (
            &["broken"],
            "Write client.aliases.broken as an array of strings",
        ),
        (&["fnd"], "Unknown command"),
        (&["--timeout", "never", "pair", "a", "b"], "--timeout"),
        (
            &["--format", "yaml", "find"],
            "Option \"--format\": Supply one of",
        ),
        (
            &["pair", "type", "task", "--format=yaml"],
            "Option \"--format\": Supply one of",
        ),
    ] {
        let out = cli(&fixture, port, args, 2);
        let text = out.stderr_text();
        assert!(text.contains(expected), "{args:?}: {text}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        other => panic!("an alias failure contacted the endpoint: {other:?}"),
    }
}

#[test]
fn machine_format_reports_one_local_error_for_unknown_commands_and_failed_aliases() {
    let fixture = Fixture::new("cli-alias-format");
    // Even a trailing --format and its value leave the third position missing.
    fixture.write_settings(
        r#"
[client.aliases]
spin = ["spin"]
triple = ["find", "--eq", "$1:$2$3"]
"#,
    );
    let listener = support::bind_unissued();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    for (word, code, message) in [
        ("fnd", "unknown-command", "Unknown command \"fnd\""),
        ("spin", "invalid-input", "Alias loop: spin → spin."),
        ("triple", "invalid-input", "Alias triple needs 3 arguments."),
    ] {
        // An invalid format leaves the original unrouted error in text.
        // A format after -- is just another argument.
        let plain = cli(&fixture, port, &[word], 2).stderr_text();
        assert!(
            plain.starts_with("norn: ") && plain.contains(message),
            "{plain}"
        );
        for args in [
            [word, "--", "--format=json"],
            [word, "--format", "yaml"],
            ["--format", "yaml", word],
        ] {
            let out = cli(&fixture, port, &args, 2);
            assert!(out.stdout.is_empty(), "{args:?}");
            assert_eq!(out.stderr_text(), plain, "{args:?}");
        }
        for format in ["json", "jsonl"] {
            let attached = format!("--format={format}");
            for args in [
                &["--format", format, word][..],
                &[word, "--format", format],
                &[&attached, word],
                &[word, &attached],
            ] {
                let out = cli(&fixture, port, args, 2);
                assert!(out.stdout.is_empty(), "{args:?}: {}", out.stdout_text());
                let text = out.stderr_text();
                assert_eq!(text.lines().count(), 1, "{args:?}: {text}");
                assert!(text.ends_with('\n'), "{args:?}: {text}");
                let value: Value = serde_json::from_slice(&out.stderr).unwrap();
                let error = &value["error"];
                assert_eq!(error["code"], code, "{args:?}: {value}");
                assert_eq!(error["exitCode"], 2, "{args:?}: {value}");
                assert!(
                    error["message"].as_str().unwrap().contains(message),
                    "{args:?}: {value}"
                );
            }
        }
    }
    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        other => panic!("a routing failure contacted the endpoint: {other:?}"),
    }
}

#[test]
fn host_settings_cannot_replace_a_channel_alias_or_change_its_approval() {
    let (fixture, served, port, bearer) = host("cli-alias-config", "[client]\naliases = 1\n");
    let root = project_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    // A malformed alias table leaves built-ins alone and fails only an alias.
    cli(&fixture, port, &["vault", "list"], 0);
    let text = cli(&fixture, port, &["listed"], 2).stderr_text();
    assert!(text.contains("Make client.aliases a table"), "{text}");

    fixture.write_settings(ALIASES);
    let other = fixture.sandbox.work_dir().join("other settings.toml");
    fs::write(
        &other,
        format!("[endpoint]\nport = {port}\n[client.aliases]\nmark = [\"set\", \"$1\", \"--set\", \"status=done\", \"--yes\"]\n"),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Run::new(&fixture.sandbox, &fixture.binary)
            .args(args)
            .wait()
            .unwrap()
    };
    let path = root.join("alpha.md");
    let before = fs::read(&path).unwrap();
    let config = &["--config", "other settings.toml"][..];
    let command = &["mark", "alpha.md", "--vault", "notes", "--format", "json"][..];
    for args in [[config, command].concat(), [command, config].concat()] {
        let out = run(&args);
        assert_eq!(out.status, RunStatus::Exited(0), "{}", out.stderr_text());
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["report"]["outcome"], "previewed", "{report}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}
