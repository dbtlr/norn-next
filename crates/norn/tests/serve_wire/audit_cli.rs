//! The audit settings and the check of an audit history, through the
//! installed CLI against a disposable host.
use norn_testkit::process::{Run, RunStatus};

use super::cli::cli;
use super::*;

fn set(fixture: &Fixture, port: u16, flags: &[&str], exit: i32) -> norn_testkit::process::Outcome {
    let mut args = vec!["vault", "set", "--vault", "notes"];
    args.extend(flags);
    cli(fixture, port, &args, exit)
}

fn json_of_run(out: &norn_testkit::process::Outcome) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", out.stdout_text()))
}

/// **`vault set` changes the audit settings on their own**, shows what is in
/// force, and `vault status` shows the same. A command that would be two
/// changes, or names no setting there is, changes nothing.
#[test]
fn audit_settings_are_set_shown_and_refused_whole() {
    let (fixture, served, port, bearer) = host("cli-audit-settings", "");
    let root = a_vault(&fixture, "notes");
    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let status = || {
        let out = cli(
            &fixture,
            port,
            &["vault", "status", "--vault", "notes", "--format", "json"],
            0,
        );
        json_of_run(&out)["status"].clone()
    };
    let defaults = json!({"detail": "metadata", "max_age_days": null, "history": null});
    assert_eq!(status()["audit"], defaults);

    let registration = status()["registration"].clone();
    let out = set(
        &fixture,
        port,
        &[
            "--audit-detail",
            "full",
            "--audit-max-age",
            "30",
            "--format",
            "json",
        ],
        0,
    );
    let chosen = json!({"detail": "full", "max_age_days": 30, "history": null});
    assert_eq!(
        json_of_run(&out),
        json!({"registration": registration, "audit": chosen})
    );
    assert_eq!(status()["audit"], chosen);
    let human = cli(&fixture, port, &["vault", "status", "--vault", "notes"], 0).stdout_text();
    assert!(
        human.contains("  full (stores the whole text of each changed note)\nkept  ")
            && human.contains("  for 30 days\n"),
        "{human}"
    );

    let other = other.to_str().unwrap();
    for flags in [
        &["--audit-detail", "metadata", "--watch", "poll"][..],
        &["--audit-max-age", "off", "--root", other],
        &["--audit-detail", "metadata", "--default-schema"],
        &["--audit-detail", "metadata", "--schema", "s.yaml"],
        &["--audit-detail", "everything"],
        &["--audit-max-age", "0"],
        &["--audit-max-age", "36501"],
        &["--audit-max-age", "1.5"],
        &["--audit-max-age", "never"],
    ] {
        let out = set(&fixture, port, flags, 2);
        assert!(out.stdout.is_empty(), "{flags:?}: {}", out.stdout_text());
    }
    let refused = set(
        &fixture,
        port,
        &["--audit-detail", "metadata", "--watch", "poll"],
        2,
    )
    .stderr_text();
    assert!(refused.contains("Nothing was changed"), "{refused}");
    assert_eq!(status()["audit"], chosen);
    assert_eq!(status()["registration"], registration);

    // The tool agents have for a registration takes no audit setting.
    let kept = json!({"change": "keep"});
    let answer = read_cli::mcp(
        port,
        &bearer,
        "vault_set",
        &json!({"name": "notes", "root": kept, "schema_source": kept, "poll_backend": kept,
            "detail": {"change": "set", "value": "metadata"}, "max_age_days": {"change": "clear"}}),
    );
    assert!(answer.get("audit").is_none(), "{answer}");
    assert_eq!(status()["audit"], chosen);

    let human = set(
        &fixture,
        port,
        &["--audit-detail", "metadata", "--audit-max-age", "off"],
        0,
    )
    .stdout_text();
    assert!(
        human.starts_with("Audit settings of \"notes\" on this machine:\n\nname    notes\n")
            && human
                .ends_with("\naudit   metadata (no field values or note text)\nkept    forever\n"),
        "{human}"
    );
    assert_eq!(status()["audit"], defaults);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **`serve --check` blocks over a history the registration names and Norn
/// cannot find**, naming where it belongs, and creates nothing there. A
/// directory no registration names is reported and blocks nothing.
#[test]
fn serve_check_reports_a_lost_history_and_an_unreadable_archive() {
    let fixture = Fixture::new("cli-audit-check");
    let root = a_vault(&fixture, "notes");
    super::install_cli::registered(&fixture, &[("notes", &root)]);
    let dirs = fixture.dirs();
    let check = |exit: i32| {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["serve", "--check"])
            .wait()
            .unwrap();
        assert_eq!(out.status, RunStatus::Exited(exit), "{}", out.stdout_text());
        out.stdout_text()
    };
    let archive = dirs.audit_dir().join("a".repeat(32));
    std::fs::create_dir_all(&archive).unwrap();
    let human = check(0);
    assert!(
        human.contains("warning (audit archive)") && human.contains(archive.to_str().unwrap()),
        "{human}"
    );

    // One whose purge has begun is reported no more.
    let mark = dirs.audit_dir().join(format!("{}.purged", "a".repeat(32)));
    std::fs::write(&mark, "").unwrap();
    let human = check(0);
    assert!(!human.contains("audit archive"), "{human}");
    std::fs::remove_file(&mark).unwrap();

    let lost = "b".repeat(32);
    let registry = dirs.config_dir().join("registry.toml");
    let text = std::fs::read_to_string(&registry).unwrap();
    std::fs::write(&registry, format!("{text}audit_history = \"{lost}\"\n")).unwrap();
    let human = check(9);
    let place = dirs.audit_dir().join(&lost);
    assert!(
        human.contains("refused (audit history)") && human.contains(place.to_str().unwrap()),
        "{human}"
    );
    assert!(!place.exists(), "the check made a history");
}

/// **A command that writes names its record, over the CLI and over MCP**, and
/// one its history cannot record says so, changes nothing and is shown by
/// `vault status` and `doctor`. No text of a note reaches the history or the
/// host's log.
#[test]
fn a_write_names_its_record_and_a_refusing_history_is_shown() {
    use std::os::unix::fs::PermissionsExt;
    const PRIVATE: &str = "zanzibar-value";
    let (fixture, served, port, bearer) = host("cli-audit-record", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(root.join("a.md"), "---\nstatus: open\n---\nbody\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let set_field = |value: &str, more: &[&str], exit| {
        let field = format!("status={value}");
        let mut args = vec!["set", "a.md", "--set", &field, "--vault", "notes", "--yes"];
        args.extend(more);
        cli(&fixture, port, &args, exit)
    };
    let id_in = |record: &Value| -> String {
        assert!(record.get("unsaved").is_none(), "{record}");
        let id = record["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no record in {record}"));
        assert_eq!(id.len(), 32, "{record}");
        id.to_owned()
    };

    let human = set_field(PRIVATE, &[], 0).stdout_text();
    assert!(human.contains("Audit record "), "{human}");
    let json = json_of_run(&set_field("done", &["--format", "json"], 0));
    let first = id_in(&json["report"]["record"]);
    let status = || {
        let args = ["vault", "status", "--vault", "notes", "--format", "json"];
        json_of_run(&cli(&fixture, port, &args, 0))["status"].clone()
    };
    let history = status()["audit"]["history"].as_str().unwrap().to_owned();
    let edit = |old: &str| {
        json!({"vault": {"by": "name", "name": "notes"}, "path": "a.md",
            "edits": [{"edit": "str_replace", "old_str": old, "new_str": PRIVATE}]})
    };
    let answer = read_cli::mcp(port, &bearer, "edit", &edit("body"));
    assert!(answer.get("error").is_none(), "{answer}");
    let second = id_in(&answer["report"]["record"]);
    assert_ne!(first, second);
    // A refusal is a record too.
    let mut stale = edit(PRIVATE);
    stale["conditions"] = json!([{"condition": "content_hash", "path": "a.md",
        "hash": format!("sha256:{}", "0".repeat(64))}]);
    let refused = read_cli::mcp(port, &bearer, "edit", &stale);
    assert!(refused.get("error").is_some(), "{refused}");

    let directory = fixture.dirs().audit_dir().join(&history);
    let chmod = |mode| {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let before = std::fs::read(root.join("a.md")).unwrap();
    chmod(0o755);
    let refused = set_field("late", &["--force"], 25);
    assert!(refused.stdout.is_empty());
    let words = refused.stderr_text();
    assert!(
        words.contains("nothing was changed") && words.contains("mode 0700"),
        "{words}"
    );
    let refused = read_cli::mcp(port, &bearer, "edit", &edit("zan"));
    assert_eq!(refused["error"]["code"], "host/audit-unavailable");
    assert_eq!(refused["error"]["detail"]["cause"], "not_permitted");
    assert_eq!(refused["class"], "operator");
    assert_eq!(std::fs::read(root.join("a.md")).unwrap(), before);
    assert_eq!(status()["audit_trouble"]["cause"], "not_permitted");
    for args in [&["vault", "status", "--vault", "notes"][..], &["doctor"]] {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["--port", &port.to_string()])
            .args(args)
            .wait()
            .unwrap();
        let shown = out.stdout_text();
        let recovery = format!("norn --port {port} doctor --recover-audit --vault notes");
        for part in ["cannot record a change", "mode 0700", &recovery] {
            assert!(shown.contains(part), "{args:?}: {part}: {shown}");
        }
    }
    // Reading goes on.
    cli(&fixture, port, &["get", "a.md", "--vault", "notes"], 0);
    chmod(0o700);
    set_field("late", &[], 0);
    assert!(status().get("audit_trouble").is_none());

    let (code, log) = served.terminate();
    assert_eq!(code.code(), Some(0));
    assert!(!format!("{log:?}").contains(PRIVATE), "{log:?}");
    for file in std::fs::read_dir(&directory).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        let held = String::from_utf8_lossy(&bytes);
        assert!(!held.contains(PRIVATE), "the history holds a field's value");
        assert!(held.contains("a.md") && held.contains("status"));
    }
}

/// **An operator recovers a vault whose history refuses, and starts a new
/// history only with the token shown for exactly that.** No other flag, no
/// CI setting and no earlier token approves one, each refusal exits by its
/// class, and no note changes.
#[test]
fn an_operator_recovers_a_history_or_approves_a_new_one() {
    let (fixture, served, port, bearer) = host("cli-audit-recovery", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(root.join("a.md"), "---\nstatus: open\n---\nbody\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let set_field = |value: &str, exit| {
        let field = format!("status={value}");
        let args = ["set", "a.md", "--set", &field, "--vault", "notes", "--yes"];
        cli(&fixture, port, &args, exit)
    };
    let recover = |more: &[&str], exit| {
        let mut args = vec!["doctor", "--recover-audit", "--vault", "notes"];
        args.extend(more);
        cli(&fixture, port, &args, exit)
    };
    let refused = |more: &[&str], exit| {
        let out = recover(&[more, &["--format", "json"]].concat(), exit);
        assert!(out.stdout.is_empty(), "{}", out.stdout_text());
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["error"].clone()
    };
    assert_eq!(refused(&[], 22)["detail"]["refused"]["kind"], "no_history");
    set_field("first", 0);
    let named = || {
        let args = ["vault", "status", "--vault", "notes", "--format", "json"];
        let out = cli(&fixture, port, &args, 0);
        json_of_run(&out)["status"]["audit"]["history"].clone()
    };
    let earlier = named().as_str().unwrap().to_owned();
    let directory = fixture.dirs().audit_dir().join(&earlier);
    let note = std::fs::read(root.join("a.md")).unwrap();

    // What is no request at all.
    for args in [
        &["doctor", "--recover-audit"][..],
        &["doctor", "--start-new"],
        &["doctor", "--approve", "t"],
        &[
            "doctor",
            "--recover-audit",
            "--vault",
            "notes",
            "--approve",
            "t",
        ],
        &["doctor", "--recover-audit", "--vault", "notes", "--yes"],
        &[
            "doctor",
            "--recover-audit",
            "--vault",
            "notes",
            "--start-new",
            "--force",
        ],
        &[
            "doctor",
            "--recover-audit",
            "--vault",
            "notes",
            "--start-new",
            "--yes",
        ],
    ] {
        let out = cli(&fixture, port, args, 2);
        assert!(out.stdout.is_empty(), "{args:?}: {}", out.stdout_text());
    }
    let whole = recover(&[], 0).stdout_text();
    assert!(
        whole.contains("\nWrites              accepted, and recorded\n"),
        "{whole}"
    );
    assert_eq!(
        refused(&["--start-new"], 22)["detail"]["refused"]["kind"],
        "recovery_is_enough"
    );

    std::fs::write(directory.join("history.sqlite3"), "x".repeat(8192)).unwrap();
    let words = set_field("late", 25).stderr_text();
    assert!(
        words.contains("norn doctor --recover-audit --vault notes"),
        "{words}"
    );
    let stood = |directory: &std::path::Path| -> std::collections::BTreeMap<_, _> {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|file| file.unwrap().path())
            .map(|file| (file.clone(), std::fs::read(file).unwrap()))
            .collect()
    };
    let before = stood(&directory);
    let error = refused(&[], 25);
    assert_eq!(error["detail"]["refused"]["kind"], "unusable");
    assert_eq!(error["detail"]["refused"]["trouble"]["cause"], "damaged");
    assert_eq!(
        error["detail"]["refused"]["directory"],
        directory.to_str().unwrap()
    );

    let error = refused(&["--start-new"], 22);
    assert_eq!(error["detail"]["refused"]["kind"], "new_history_unapproved");
    assert_eq!(error["detail"]["refused"]["replaced"]["history"], earlier);
    let approval = error["detail"]["refused"]["approval"]
        .as_str()
        .unwrap()
        .to_owned();
    let human = recover(&["--start-new"], 22).stderr_text();
    for part in [
        &earlier,
        directory.to_str().unwrap(),
        "nothing changed",
        &format!("--start-new --approve {approval}"),
        &format!("norn --port {port}"),
    ] {
        assert!(human.contains(part), "{part}: {human}");
    }
    // Neither the setting that keeps a run from prompting nor CI approves.
    for (name, value) in [("CI", "1"), ("CI", "true")] {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["--port", &port.to_string(), "doctor", "--recover-audit"])
            .args(["--vault", "notes", "--start-new"])
            .env(name, value)
            .wait()
            .unwrap();
        assert_eq!(out.status, RunStatus::Exited(22));
    }
    assert_eq!(
        refused(&["--start-new", "--no-input"], 22)["detail"]["refused"]["kind"],
        "new_history_unapproved"
    );
    for wrong in ["yes", "new-history-0000000000000000"] {
        let error = refused(&["--start-new", "--approve", wrong], 22);
        assert_eq!(error["detail"]["refused"]["kind"], "approval_stale");
        assert_eq!(error["detail"]["refused"]["approval"], *approval);
    }
    assert_eq!(named(), *earlier);
    assert_eq!(stood(&directory), before, "a refusal changed a file");

    let report = json_of_run(&recover(
        &["--start-new", "--approve", &approval, "--format", "json"],
        0,
    ));
    assert_eq!(report["outcome"], "started_new");
    assert_eq!(report["writable"], true);
    assert_eq!(report["history"], named());
    assert_ne!(named(), *earlier);
    let again = refused(&["--start-new", "--approve", &approval], 22);
    assert_eq!(again["detail"]["refused"]["kind"], "recovery_is_enough");
    assert_eq!(std::fs::read(root.join("a.md")).unwrap(), note);
    let human = set_field("late", 0).stdout_text();
    assert!(human.contains("Audit record "), "{human}");
    assert_eq!(stood(&directory), before, "the earlier history changed");
    cli(&fixture, port, &["get", "a.md", "--vault", "notes"], 0);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **An unregistration names the archive it leaves, `audit archives` lists it,
/// and only its own token purges it.** No name, path or live history is taken
/// for one, no other flag approves, and the other archive stays.
#[test]
fn an_operator_lists_archives_and_purges_one() {
    let (fixture, served, port, bearer) = host("cli-audit-archives", "");
    let data = fixture.dirs().audit_dir();
    assert!(
        data.starts_with(fixture.sandbox.work_dir()) || data.starts_with(fixture.sandbox.root()),
        "only the fixture's own archives are ever purged: {data:?}"
    );
    let json = |args: &[&str], exit| {
        let out = cli(
            &fixture,
            port,
            &[args, &["--format", "json"]].concat(),
            exit,
        );
        match exit {
            0 => json_of_run(&out),
            _ => {
                assert!(out.stdout.is_empty(), "{}", out.stdout_text());
                serde_json::from_slice::<Value>(&out.stderr).unwrap()["error"].clone()
            }
        }
    };
    let none = cli(&fixture, port, &["audit", "archives"], 0).stdout_text();
    assert_eq!(none, "0 records\n");

    let archive = |name: &str| {
        let root = a_vault(&fixture, name);
        std::fs::write(root.join("a.md"), "---\nstatus: open\n---\n").unwrap();
        let registered = register(port, &bearer, name, &root);
        assert_eq!(registered.status, 200);
        let args = [
            "set",
            "a.md",
            "--set",
            "status=done",
            "--vault",
            name,
            "--yes",
        ];
        cli(&fixture, port, &args, 0);
        let report = json(&["vault", "unregister", "--vault", name], 0);
        assert_eq!(report["archived"]["max_age_days"], Value::Null);
        report["archived"]["history"].as_str().unwrap().to_owned()
    };
    let (one, other) = (archive("notes"), archive("other"));
    let root = a_vault(&fixture, "again");
    std::fs::write(root.join("a.md"), "---\nstatus: open\n---\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "set",
        "a.md",
        "--set",
        "status=done",
        "--vault",
        "notes",
        "--yes",
    ];
    cli(&fixture, port, &args, 0);
    let live = json(&["vault", "status", "--vault", "notes"], 0)["status"]["audit"]["history"]
        .as_str()
        .unwrap()
        .to_owned();
    let words = cli(&fixture, port, &["audit", "archives"], 0).stdout_text();
    for part in [
        one.as_str(),
        &other,
        "\nvault    \"notes\"\n",
        "\nrecords  1\nfrom     ",
        "\nkept     forever\n",
        "\n\n2 records\n",
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }
    assert!(!words.contains(&live), "{words}");
    let first = json(&["audit", "archives", "--limit", "1"], 0);
    let next = first["next"].as_str().unwrap();
    let second = json(&["audit", "archives", "--limit", "1", "--cursor", next], 0);
    assert_eq!(second.get("next"), None);
    let mut listed =
        [&first, &second].map(|page| page["archives"][0]["history"].as_str().unwrap().to_owned());
    listed.sort();
    let mut expected = [one.clone(), other.clone()];
    expected.sort();
    assert_eq!(listed, expected);

    // What names no archive is no request, and no other flag approves.
    let path = data.join(&one);
    for args in [
        &["audit", "purge"][..],
        &["audit", "purge", "notes"],
        &["audit", "purge", path.to_str().unwrap()],
        &["audit", "purge", &one[..8]],
        &["audit", "purge", &one, "--yes"],
        &["audit", "purge", &one, "--force"],
        &["audit", "purge", "--vault", "notes"],
        &["audit", "archives", "--vault", "notes"],
    ] {
        let out = cli(&fixture, port, args, 2);
        assert!(out.stdout.is_empty(), "{args:?}: {}", out.stdout_text());
    }
    let kind = |error: &Value| {
        error["detail"]["refused"]["kind"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(kind(&json(&["audit", "purge", &live], 22)), "live");
    assert_eq!(
        kind(&json(&["audit", "purge", &"0".repeat(32)], 21)),
        "unknown"
    );
    let shown = json(&["audit", "purge", &one], 22);
    assert_eq!(kind(&shown), "unapproved");
    let approval = shown["detail"]["refused"]["approval"].as_str().unwrap();
    let human = cli(&fixture, port, &["audit", "purge", &one], 22).stderr_text();
    for part in [
        "nothing was deleted",
        &format!("norn audit purge {one} --approve {approval}"),
        "history.sqlite3 (",
        &format!("norn --port {port}"),
    ] {
        assert!(human.contains(part), "{part}: {human}");
    }
    let wrong = json(&["audit", "purge", &other, "--approve", approval], 22);
    assert_eq!(kind(&wrong), "approval_stale");
    assert!(path.is_dir());

    let done = cli(
        &fixture,
        port,
        &["audit", "purge", &one, "--approve", approval],
        0,
    );
    let done = done.stdout_text();
    assert!(
        done.starts_with(&format!(
            "Purged. These are deleted for good:\n\nhistory    {one}\n"
        )) && done.contains(&format!("\ndirectory  {}\n", path.display()))
            && done.contains("\nfiles      ")
            && done.contains("history.sqlite3 ("),
        "{done}"
    );
    assert!(!path.exists());
    let again = json(&["audit", "purge", &one, "--approve", approval], 21);
    assert_eq!(kind(&again), "unknown");
    let left = json(&["audit", "archives"], 0);
    assert_eq!(left["archives"].as_array().unwrap().len(), 1);
    assert_eq!(left["archives"][0]["history"], other);
    assert_eq!(served.terminate().0.code(), Some(0));
}
