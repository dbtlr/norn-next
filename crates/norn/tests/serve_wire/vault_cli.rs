//! The registry commands and working-directory selection, through the
//! installed CLI against a disposable host.
use super::cli::cli;
use super::*;
use norn_testkit::process::Outcome;

fn json_out(out: &Outcome) -> Value {
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stdout_text()))
}

/// The one JSON line a machine-format failure writes to stderr.
fn json_err(out: &Outcome) -> Value {
    assert!(out.stdout.is_empty(), "{}", out.stdout_text());
    assert_eq!(
        out.stderr_text().lines().count(),
        1,
        "{}",
        out.stderr_text()
    );
    serde_json::from_slice(&out.stderr).unwrap()
}

/// The first value under `key` anywhere in `value`.
fn find_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|v| find_key(v, key))),
        Value::Array(items) => items.iter().find_map(|v| find_key(v, key)),
        _ => None,
    }
}

fn path_arg(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn native_count(port: u16, bearer: &str, name: &str) -> Value {
    let body = json!({"vault":address(name),"by":[{"by":"field","key":"status"}],
        "predicates":[],"limit":null,"after":null});
    json_of(&call::<CountParams>(port, bearer, Verb::Count, &body))
}

fn await_ready(port: u16, bearer: &str, name: &str) -> Value {
    support::eventually("the count to reach Ready", || {
        native_count(port, bearer, name)["reading"]["trust"]["state"] == "ready"
    });
    native_count(port, bearer, name)
}

#[test]
fn registry_commands_round_trip_and_keep_name_refusals_typed() {
    let (fixture, served, port, bearer) = host("cli-registry", "");
    let root = a_vault(&fixture, "notes");
    let other = a_vault(&fixture, "other");

    // An invalid name is refused locally, before any dispatch.
    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    let out = cli(
        &fixture,
        port,
        &[
            "vault",
            "register",
            path_arg(&root),
            "--name",
            "Bad Name",
            "--format",
            "json",
        ],
        2,
    );
    assert_eq!(json_err(&out)["error"]["exitCode"], 2);
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &before,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        0
    );

    let out = cli(
        &fixture,
        port,
        &[
            "vault",
            "register",
            path_arg(&root),
            "--name",
            "notes",
            "--format",
            "json",
        ],
        0,
    );
    let registered = json_out(&out);
    assert_eq!(registered["registration"]["name"], "notes");
    assert_eq!(
        registered["registration"]["root"],
        path_arg(&root.canonicalize().unwrap())
    );

    // A taken name is the host's conflict, carrying its suggestion in both
    // the envelope and the human next step.
    let out = cli(
        &fixture,
        port,
        &[
            "vault",
            "register",
            path_arg(&other),
            "--name",
            "notes",
            "--format",
            "json",
        ],
        22,
    );
    let refusal = json_err(&out);
    assert_eq!(refusal["class"], "conflict");
    assert_eq!(refusal["error"]["code"], "host/already-served");
    let suggested = find_key(&refusal, "suggested_name")
        .and_then(Value::as_str)
        .expect("a suggested name")
        .to_owned();
    assert_ne!(suggested, "notes");
    let human = cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&other), "--name", "notes"],
        22,
    );
    let text = human.stderr_text();
    assert!(
        text.contains(&format!(
            "norn --port {port} vault register '{}' --name '{suggested}'",
            path_arg(&other)
        )),
        "{text}"
    );

    // The suggestion registers as offered.
    let out = cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&other), "--name", &suggested],
        0,
    );
    assert!(
        out.stdout_text().contains(&suggested),
        "{}",
        out.stdout_text()
    );

    // Structured listing is the native report; the human view names both.
    let native = json_of(&call::<ListParams>(
        port,
        &bearer,
        Verb::VaultList,
        &json!({}),
    ));
    let listed = json_out(&cli(
        &fixture,
        port,
        &["vault", "list", "--format", "json"],
        0,
    ));
    assert_eq!(listed, native);
    let human = cli(&fixture, port, &["vault", "list"], 0).stdout_text();
    assert!(
        human.contains("notes") && human.contains(&suggested),
        "{human}"
    );

    let set = json_out(&cli(
        &fixture,
        port,
        &[
            "--vault", "notes", "vault", "set", "--watch", "poll", "--format", "json",
        ],
        0,
    ));
    assert_eq!(set["registration"]["poll_backend"], "poll");
    let cleared = json_out(&cli(
        &fixture,
        port,
        &[
            "vault", "set", "--vault", "notes", "--watch", "native", "--format", "json",
        ],
        0,
    ));
    assert!(cleared["registration"]["poll_backend"].is_null());

    // Unregister keeps or discards derived state as asked.
    let kept = json_out(&cli(
        &fixture,
        port,
        &[
            "vault",
            "unregister",
            "--vault",
            "notes",
            "--keep-state",
            "--format",
            "json",
        ],
        0,
    ));
    assert_eq!(kept, json!({"name":"notes","state_discarded":false}));
    let human = cli(
        &fixture,
        port,
        &["vault", "unregister", "--vault", &suggested],
        0,
    )
    .stdout_text();
    assert!(human.contains("discarded"), "{human}");
    let human = cli(&fixture, port, &["vault", "list"], 0).stdout_text();
    assert!(human.contains("No vaults are registered."), "{human}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Nested registrations select the most specific root; `-C` moves the
/// directory a vault-scoped command resolves. Working-directory selection
/// costs one resolve on the same verified connection and no extra
/// filesystem reads beside an explicitly named count.
#[test]
fn the_working_directory_selects_the_most_specific_registration() {
    let (fixture, served, port, bearer) = host("cli-nested", "");
    let work = fixture.sandbox.work_dir();
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("outer.md"), "---\nstatus: outer\n---\n").unwrap();
    let inner = a_vault(&fixture, "inner");
    std::fs::create_dir_all(inner.join("sub")).unwrap();

    // ROOT defaults to the working directory, and `-C` moves it.
    cli(&fixture, port, &["vault", "register", "--name", "outer"], 0);
    cli(
        &fixture,
        port,
        &["-C", "inner", "vault", "register", "--name", "inner"],
        0,
    );

    let resolved = |args: &[&str]| {
        let mut all = args.to_vec();
        all.extend(["vault", "resolve", "--format", "json"]);
        let answer = json_out(&cli(&fixture, port, &all, 0));
        assert_eq!(answer["outcome"], "registered", "{answer}");
        answer["registration"]["name"].as_str().unwrap().to_owned()
    };
    assert_eq!(resolved(&[]), "outer");
    assert_eq!(resolved(&["-C", "inner/sub"]), "inner");
    assert_eq!(resolved(&["-C", path_arg(&inner.join("sub/.."))]), "inner");

    let outer = await_ready(port, &bearer, "outer");
    let expected = await_ready(port, &bearer, "inner");
    let counted = |args: &[&str]| {
        let mut all = args.to_vec();
        all.extend(["count", "--by", "status", "--format", "json"]);
        json_out(&cli(&fixture, port, &all, 0))
    };
    assert_eq!(counted(&[]), outer);
    assert_eq!(counted(&["-C", "inner/sub"]), expected);

    #[cfg(feature = "counters")]
    {
        support::settle_token_file(&fixture.tokens_file());
        let measure = |args: &[&str]| {
            let before = counted::counters(port, &bearer);
            assert_eq!(counted(args), expected);
            let after = counted::counters(port, &bearer);
            let delta = |name| counted::delta(&before, &after, name);
            (
                delta("serve.dispatches"),
                delta("serve.token_fingerprints"),
                delta("serve.token_file_reads"),
                delta("host.request.fs_reads"),
            )
        };
        let named = measure(&["--vault", "inner"]);
        // One hello, one count, and the final counters request.
        assert_eq!((named.0, named.1, named.2), (1, 3, 0), "{named:?}");
        let directory = measure(&["-C", "inner"]);
        // The resolve rides the same verified connection: one more dispatch
        // and one more bearer check, no token file read, and no filesystem
        // read beyond the named count's.
        assert_eq!(
            directory,
            (2, 4, 0, named.3),
            "named {named:?}, directory {directory:?}"
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn an_unregistered_directory_is_missing_with_init_guidance() {
    let (fixture, served, port, _) = host("cli-unregistered", "");
    let dir = fixture.sandbox.work_dir().join("it's notes");
    std::fs::create_dir_all(&dir).unwrap();
    let quoted = format!("'{}'", path_arg(&dir).replace('\'', r"'\''"));

    // The registry lookup itself succeeds with the host's suggestion.
    let answer = json_out(&cli(
        &fixture,
        port,
        &["-C", path_arg(&dir), "vault", "resolve", "--format", "json"],
        0,
    ));
    assert_eq!(answer["outcome"], "none");
    let suggested = answer["suggested_name"].as_str().unwrap().to_owned();
    let settings = fixture.sandbox.work_dir().join("custom settings.toml");
    std::fs::write(&settings, "").unwrap();
    let targeted = cli(
        &fixture,
        port,
        &[
            "--config",
            path_arg(&settings),
            "-C",
            path_arg(&dir),
            "vault",
            "resolve",
        ],
        0,
    )
    .stdout_text();
    assert!(
        targeted.contains(&format!(
            "norn --config '{}' --port {port} -C {quoted} init",
            path_arg(&settings)
        )),
        "{targeted}"
    );
    let human = cli(
        &fixture,
        port,
        &["-C", path_arg(&dir), "vault", "resolve"],
        0,
    )
    .stdout_text();
    assert!(
        human.contains(&suggested)
            && human.contains(&format!("norn --port {port} -C {quoted} init")),
        "{human}"
    );

    // An ordinary vault command there is missing, naming the directory and
    // the exact setup command.
    for command in [
        &["count", "--by", "status"][..],
        &["vault", "reload"],
        &["vault", "unregister"],
    ] {
        let mut args = vec!["-C", path_arg(&dir)];
        args.extend_from_slice(command);
        let out = cli(&fixture, port, &args, 21);
        assert!(out.stdout.is_empty());
        let text = out.stderr_text();
        assert!(
            text.contains(&format!("norn --port {port} -C {quoted} init"))
                && text.contains(&suggested),
            "{command:?}: {text}"
        );
        args.extend(["--format", "json"]);
        assert_eq!(
            json_err(&cli(&fixture, port, &args, 21))["error"]["exitCode"],
            21
        );
    }
    // Nothing registered itself on the way.
    let listed = json_out(&cli(
        &fixture,
        port,
        &["vault", "list", "--format", "json"],
        0,
    ));
    assert_eq!(listed["registrations"], json!([]));
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Two registrations over one root make resolution fail. That refusal, and
/// an unreachable host, are never reported as an unregistered directory.
#[test]
fn a_failed_resolution_is_a_refusal_not_an_unregistered_directory() {
    let fixture = Fixture::new("cli-ambiguous");
    let shared = a_vault(&fixture, "shared");
    std::fs::write(
        fixture.config_dir().join("registry.toml"),
        format!(
            "version = 1\n\n[vaults.left]\nroot = {root:?}\n\n[vaults.right]\nroot = {root:?}\n",
            root = path_arg(&shared)
        ),
    )
    .unwrap();
    let port = free_port();
    let (served, _) = fixture.serve_on(port);
    for command in [&["vault", "resolve"][..], &["count", "--by", "status"]] {
        let mut args = vec!["-C", path_arg(&shared)];
        args.extend_from_slice(command);
        args.extend(["--format", "json"]);
        let refusal = json_err(&cli(&fixture, port, &args, 22));
        assert_eq!(refusal["class"], "conflict", "{refusal}");
        assert_eq!(refusal["error"]["code"], "vault/ambiguous-root");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
    let out = cli(
        &fixture,
        free_port(),
        &["-C", path_arg(&shared), "count", "--by", "status"],
        24,
    );
    assert!(!out.stderr_text().contains("init"), "{}", out.stderr_text());
}

#[test]
fn status_reads_and_reload_tells_a_dry_run_from_activation() {
    let (fixture, served, port, bearer) = host("cli-status-reload", "");
    let root = a_vault(&fixture, "notes");
    cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&root), "--name", "notes"],
        0,
    );
    // Without a name, status is the roll-up even inside a registered vault.
    let roll_up = json_out(&cli(
        &fixture,
        port,
        &["-C", path_arg(&root), "vault", "status", "--format", "json"],
        0,
    ));
    assert_eq!(roll_up["shape"], "roll_up", "{roll_up}");
    let native = json_of(&call::<StatusParams>(
        port,
        &bearer,
        Verb::VaultStatus,
        &json!({}),
    ));
    assert_eq!(roll_up, native);
    // A named status observes without attaching.
    for _ in 0..2 {
        let status = json_out(&cli(
            &fixture,
            port,
            &["vault", "status", "--vault", "notes", "--format", "json"],
            0,
        ));
        assert_eq!(status["shape"], "vault");
        assert_eq!(
            status["status"]["published"]["state"]["state"], "unattached",
            "{status}"
        );
    }
    let human = cli(&fixture, port, &["vault", "status", "--vault", "notes"], 0).stdout_text();
    assert!(
        human.contains("notes") && human.contains("unattached"),
        "{human}"
    );

    await_ready(port, &bearer, "notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\ntags:\n  declared: [research]\n",
    )
    .unwrap();
    let dry = json_out(&cli(
        &fixture,
        port,
        &[
            "-C",
            path_arg(&root),
            "vault",
            "reload",
            "--dry-run",
            "--format",
            "json",
        ],
        0,
    ));
    assert_eq!(dry["activated"], false, "{dry}");
    assert_eq!(dry["outcome"], "schema_changed");
    let human = cli(
        &fixture,
        port,
        &["vault", "reload", "--vault", "notes", "--dry-run"],
        0,
    )
    .stdout_text();
    assert!(
        human.contains("Dry run") && human.contains("notes"),
        "{human}"
    );

    // Ordinary reload activates without interaction and takes no --yes.
    let out = cli(
        &fixture,
        port,
        &["vault", "reload", "--vault", "notes", "--format", "json"],
        0,
    );
    let activated = json_out(&out);
    assert_eq!(activated["activated"], true, "{activated}");
    assert_eq!(activated["outcome"], "schema_changed");
    assert!(activated.get("name").is_none(), "{activated}");
    let human = cli(
        &fixture,
        port,
        &["-C", path_arg(&root), "vault", "reload"],
        0,
    )
    .stdout_text();
    assert!(human.contains("notes"), "{human}");
    assert!(activated["fingerprints"]["config"].is_null());
    assert!(human.contains("default settings"), "{human}");
    std::fs::write(root.join(".norn/config.toml"), "").unwrap();
    let configured = cli(&fixture, port, &["vault", "reload", "--vault", "notes"], 0).stdout_text();
    assert!(configured.contains("configuration file"), "{configured}");
    cli(
        &fixture,
        port,
        &["vault", "reload", "--vault", "notes", "--yes"],
        2,
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A registration change in flight holds its entry; a host that stops before
/// answering a registry write leaves its outcome unknown.
#[test]
#[cfg(target_os = "linux")]
fn held_entries_are_unavailable_and_an_unanswered_write_is_unknown() {
    let fixture = Fixture::new("cli-held");
    let port = free_port();
    fixture.write_settings(&format!(
        "[endpoint]\nport = {port}\n[serve]\ndrain_bound = \"1s\"\n"
    ));
    let mut served = fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), port);
    let bearer = fixture.default_bearer();
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);

    let registry_lock = fixture.config_dir().join(".registry.toml.lock");
    let held = support::hold_file_lock(&registry_lock);
    std::thread::scope(|scope| {
        let pending = scope.spawn(|| {
            cli(
                &fixture,
                port,
                &[
                    "vault",
                    "unregister",
                    "--vault",
                    "notes",
                    "--format",
                    "json",
                ],
                7,
            )
        });
        support::wait_for_file_lock(&served, &registry_lock);
        for command in [
            &["vault", "status", "--vault", "notes"][..],
            &["count", "--vault", "notes", "--by", "status"],
        ] {
            let mut args = command.to_vec();
            args.extend(["--format", "json"]);
            let refusal = json_err(&cli(&fixture, port, &args, 24));
            assert_eq!(refusal["error"]["code"], "host/entry-held", "{refusal}");
        }
        // The listing still names the registration the change holds.
        let listed = json_out(&cli(
            &fixture,
            port,
            &["vault", "list", "--format", "json"],
            0,
        ));
        assert_eq!(listed["registrations"][0]["name"], "notes");
        served.send(libc::SIGTERM);
        let unknown = json_err(&pending.join().unwrap());
        assert_eq!(unknown["error"]["code"], "serve/outcome-unknown");
    });
    drop(held);
    assert_eq!(
        served
            .wait_within(std::time::Duration::from_secs(15))
            .0
            .code(),
        Some(0)
    );
}

#[test]
fn advice_omits_commands_when_the_terminal_rewrites_a_path() {
    let (fixture, served, port, bearer) = host("cli-path-rendering", "");
    let notes = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    let other = a_vault(&fixture, "right\u{200f}to-left");
    let resolved = cli(
        &fixture,
        port,
        &["-C", path_arg(&other), "vault", "resolve"],
        0,
    )
    .stdout_text();
    assert!(!resolved.contains("norn --port"), "{resolved}");
    let conflict = cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&other), "--name", "notes"],
        22,
    )
    .stderr_text();
    assert!(!conflict.contains("vault register"), "{conflict}");
    let plain = a_vault(&fixture, "plain");
    let schema = fixture.sandbox.work_dir().join("schema\u{2028}file");
    let conflict = cli(
        &fixture,
        port,
        &[
            "vault",
            "register",
            path_arg(&plain),
            "--name",
            "notes",
            "--schema",
            path_arg(&schema),
        ],
        22,
    )
    .stderr_text();
    assert!(!conflict.contains("vault register"), "{conflict}");
    assert_eq!(served.terminate().0.code(), Some(0));

    let settings = fixture.sandbox.work_dir().join("settings\u{2066}.toml");
    std::fs::write(&settings, "").unwrap();
    let failed = cli(
        &fixture,
        port,
        &[
            "--config",
            path_arg(&settings),
            "vault",
            "list",
            "--format",
            "json",
        ],
        24,
    );
    let error = json_err(&failed);
    let message = error["error"]["message"].as_str().unwrap();
    assert!(!message.contains("norn --config"), "{message}");
}

#[test]
fn a_listed_root_is_one_literal_table_cell() {
    let (fixture, served, port, bearer) = host("cli-root-cell", "");
    let root = a_vault(&fixture, "path\u{1b}[31mred\nline");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let human = cli(&fixture, port, &["vault", "list"], 0).stdout_text();
    assert!(human.contains(r"path\u001b[31mred\u000aline"), "{human:?}");
    let report = json_out(&cli(
        &fixture,
        port,
        &["vault", "list", "--format", "json"],
        0,
    ));
    assert_eq!(
        report["registrations"][0]["root"],
        path_arg(&root.canonicalize().unwrap())
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(target_os = "linux")]
#[test]
fn a_lost_write_directs_the_check_to_the_same_endpoint() {
    let (fixture, mut served, port, bearer) = host("cli-lost-write", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let config = fixture.sandbox.work_dir().join("private settings.toml");
    std::fs::write(&config, "").unwrap();
    let lock = fixture.config_dir().join(".registry.toml.lock");
    let _held = support::hold_file_lock(&lock);
    std::thread::scope(|scope| {
        let pending = scope.spawn(|| {
            cli(
                &fixture,
                port,
                &[
                    "--config",
                    path_arg(&config),
                    "vault",
                    "unregister",
                    "--vault",
                    "notes",
                ],
                7,
            )
        });
        support::wait_for_file_lock(&served, &lock);
        served.send(libc::SIGKILL);
        let advice = pending.join().unwrap().stderr_text();
        let expected = format!(
            "norn --config '{}' --port {port} vault list",
            path_arg(&config)
        );
        assert!(advice.contains(&expected), "{advice}");
        assert!(!advice.contains("norn vault status"), "{advice}");
    });
}

#[test]
fn a_held_registration_explains_when_to_retry_without_changing_the_envelope() {
    let (fixture, served, port, bearer) = host("cli-attached", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    await_ready(port, &bearer, "notes");
    for args in [
        &["vault", "unregister", "--vault", "notes", "--keep-state"][..],
        &["vault", "set", "--vault", "notes", "--watch", "poll"],
    ] {
        let message = cli(&fixture, port, args, 24).stderr_text();
        assert!(
            message.contains("idle_after") && message.contains("detach"),
            "{message}"
        );
        let mut machine = args.to_vec();
        machine.extend(["--format", "json"]);
        let refused = json_err(&cli(&fixture, port, &machine, 24));
        assert_eq!(refused["error"]["code"], "host/entry-held");
        assert!(
            !refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("idle_after")
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn named_status_explains_why_the_vault_is_untrusted() {
    let (fixture, served, port, bearer) = host("cli-schema-error", "");
    let root = a_vault(&fixture, "invalid");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: invalid\n").unwrap();
    assert_eq!(register(port, &bearer, "invalid", &root).status, 200);
    cli(
        &fixture,
        port,
        &["count", "--vault", "invalid", "--by", "status"],
        25,
    );
    let named = ["vault", "status", "--vault", "invalid"];
    let report = json_out(&cli(
        &fixture,
        port,
        &[&named[..], &["--format", "json"]].concat(),
        0,
    ));
    let reason = &report["status"]["published"]["state"]["reason"];
    assert_eq!(reason["kind"], "schema_unreadable");
    let human = cli(&fixture, port, &named, 0).stdout_text();
    assert!(
        human.contains("schema unreadable") && human.contains(reason["detail"].as_str().unwrap()),
        "{human}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
