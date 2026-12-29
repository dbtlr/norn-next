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

    // A repeat of the registration answers the same refusal with no
    // alternative to offer.
    let out = cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&root), "--name", "notes"],
        22,
    );
    let text = out.stderr_text();
    assert!(
        text.contains("this directory is already registered, so no other name can take it")
            && !text.contains("--name '"),
        "{text}"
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
        22,
    );
    let refusal = json_err(&out);
    assert_eq!(refusal["error"]["code"], "host/already-served");
    assert!(find_key(&refusal, "suggested_name").is_none(), "{refusal}");

    // The suggestion registers as offered.
    let out = cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&other), "--name", &suggested],
        0,
    );
    let block = |name: &str, root: &Path| {
        format!(
            "name    {name}\nroot    {}\nschema  (in-vault default)\nwatch   native\n",
            path_arg(&root.canonicalize().unwrap())
        )
    };
    let added = block(&suggested, &other);
    assert_eq!(
        out.stdout_text(),
        format!("Registered \"{suggested}\".\n\n{added}state   unattached\n")
    );

    // Structured listing is the native report; the human view is a record for
    // each, and `table` a grid of them.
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
    let mut blocks = [("notes", &root), (&suggested, &other)];
    blocks.sort();
    let [first, second] = blocks.map(|(name, root)| block(name, root));
    assert_eq!(human, format!("{first}\n{second}\n2 records\n"));
    let grid = cli(&fixture, port, &["vault", "list", "--format", "table"], 0).stdout_text();
    assert!(
        grid.contains("Schema") && grid.contains(&suggested) && !grid.contains("records"),
        "{grid}"
    );

    let set = json_out(&cli(
        &fixture,
        port,
        &[
            "-C", "notes", "vault", "set", "--watch", "poll", "--format", "json",
        ],
        0,
    ));
    assert_eq!(set["registration"]["poll_backend"], "poll");
    // A change to the registration with its name and root unchanged also
    // invalidates the old precondition, including through the MCP route.
    let stale = read_cli::mcp(
        port,
        &bearer,
        "vault_unregister",
        &json!({"name":registered["registration"],"keep_state":true}),
    );
    assert_eq!(stale["error"]["code"], "host/registration-changed");
    assert_eq!(stale["class"], "conflict");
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
            "-C",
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
    assert_eq!(human, "0 records\n");
    let grid = cli(&fixture, port, &["vault", "list", "--format", "table"], 0).stdout_text();
    assert_eq!(grid, "No vaults are registered.\n");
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
    assert_eq!(
        human,
        format!(
            "No registered vault contains {}.\n\nname  {suggested}\n\n\
             Run norn --port {port} -C {quoted} init\n",
            path_arg(&dir)
        )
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

/// A root the registry file records under one name, which the running host
/// has not seen, is refused to a second name before anything is written. The
/// file keeps its one name across a restart, and the host serves it.
#[test]
fn a_second_name_for_a_root_only_the_file_records_is_refused_across_a_restart() {
    let (fixture, served, port, _bearer) = host("cli-file-only-root", "");
    let root = a_vault(&fixture, "filed");
    let registry = fixture.config_dir().join("registry.toml");
    // Another writer records the directory after this host started.
    std::fs::write(
        &registry,
        format!(
            "version = 1\n\n[vaults.filed]\nroot = {root:?}\n",
            root = path_arg(&root.canonicalize().unwrap())
        ),
    )
    .unwrap();
    let before = std::fs::read_to_string(&registry).unwrap();

    for name in ["second", "second-2"] {
        let out = cli(
            &fixture,
            port,
            &[
                "vault",
                "register",
                path_arg(&root),
                "--name",
                name,
                "--format",
                "json",
            ],
            22,
        );
        let refusal = json_err(&out);
        assert_eq!(refusal["error"]["code"], "host/duplicate-root", "{refusal}");
        assert!(find_key(&refusal, "suggested_name").is_none(), "{refusal}");
        let aliases = find_key(&refusal, "aliases")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("no aliases in {refusal}"));
        assert!(aliases.contains(&json!("filed")), "{refusal}");
        assert!(aliases.contains(&json!(name)), "{refusal}");
    }
    assert_eq!(std::fs::read_to_string(&registry).unwrap(), before);
    assert_eq!(served.terminate().0.code(), Some(0));

    // A host started over the file serves the one name it records.
    let restarted = free_port();
    let (served, _) = fixture.serve_on(restarted);
    assert_eq!(std::fs::read_to_string(&registry).unwrap(), before);
    let listed = json_out(&cli(
        &fixture,
        restarted,
        &["vault", "list", "--format", "json"],
        0,
    ));
    let names: Vec<_> = listed["registrations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|registration| registration["name"].clone())
        .collect();
    assert_eq!(names, [json!("filed")]);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A hand-edited registry file keeps its bytes and its inode through a
/// refused registration, whether the conflict is a name or a root, and whether
/// the entry it conflicts with was recorded by this host or only by the file.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the bytes and inode of a hand-edited file.
fn a_refused_registration_leaves_a_hand_edited_registry_byte_for_byte() {
    use std::os::unix::fs::MetadataExt;
    let (fixture, served, port, _bearer) = host("cli-hand-edited-registry", "");
    let filed = a_vault(&fixture, "filed");
    let other = a_vault(&fixture, "other");
    let registry = fixture.config_dir().join("registry.toml");
    // The file is hand-edited after the host started: a comment, tables out of
    // order and a key this build does not model.
    let hand_edited = format!(
        "version = 1\n\n# my comment about filed\n[vaults.zzz]\nroot = {zzz:?}\n\n[vaults.filed]\nroot = {root:?}\nfuture_key = \"kept?\"\n",
        zzz = path_arg(&other.canonicalize().unwrap().join("elsewhere")),
        root = path_arg(&filed.canonicalize().unwrap()),
    );
    std::fs::write(&registry, &hand_edited).unwrap();
    let inode = std::fs::metadata(&registry).unwrap().ino();

    let register = |root: &Path, name: &str, code: i32| {
        cli(
            &fixture,
            port,
            &[
                "vault",
                "register",
                path_arg(root),
                "--name",
                name,
                "--format",
                "json",
            ],
            code,
        )
    };
    // A name conflict with a file-only entry, then a root conflict with one.
    let refusal = json_err(&register(&other, "filed", 22));
    assert_eq!(refusal["error"]["code"], "host/already-served", "{refusal}");
    let refusal = json_err(&register(&filed, "second", 22));
    assert_eq!(refusal["error"]["code"], "host/duplicate-root", "{refusal}");

    assert_eq!(std::fs::read_to_string(&registry).unwrap(), hand_edited);
    assert_eq!(std::fs::metadata(&registry).unwrap().ino(), inode);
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
    // The text can name paths under the checkout, so the setup advice is
    // recognized by its own words, not by `init`.
    let text = out.stderr_text();
    assert!(!text.contains("No registered vault"), "{text}");
}

/// A registered root that has been removed still holds the directories
/// beneath its recorded path: they are refused as an unavailable root, never
/// answered as unregistered with setup advice or a suggested name.
#[test]
fn a_directory_under_a_removed_registered_root_is_refused_not_unregistered() {
    let (fixture, served, port, _bearer) = host("cli-root-unavailable", "");
    let root = a_vault(&fixture, "notes");
    cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&root), "--name", "notes"],
        0,
    );
    let under = root.join("sub");
    std::fs::remove_dir_all(&root).unwrap();
    for command in [&["vault", "resolve"][..], &["count", "--by", "status"]] {
        let mut args = vec!["-C", path_arg(&under)];
        args.extend_from_slice(command);
        let out = cli(&fixture, port, &args, 25);
        assert!(out.stdout.is_empty());
        let text = out.stderr_text();
        assert!(
            text.contains("`notes`") && text.contains("cannot be read"),
            "{command:?}: {text}"
        );
        // The text names the root's path, so the setup advice is recognized
        // by words no path holds, not by `init`.
        assert!(
            !text.contains("No registered vault")
                && !text.contains("Suggested")
                && !text.contains("--name"),
            "{command:?}: {text}"
        );
        args.extend(["--format", "json"]);
        let refusal = json_err(&cli(&fixture, port, &args, 25));
        assert_eq!(refusal["class"], "operator", "{refusal}");
        assert_eq!(refusal["error"]["code"], "vault/root-unavailable");
        assert_eq!(refusal["error"]["detail"]["name"], "notes", "{refusal}");
        assert!(find_key(&refusal, "suggested_name").is_none(), "{refusal}");
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A vault registered through a link is recorded at the link's target. When
/// the target goes away the link dangles, and a directory reached through it
/// is still that registration's, not an unregistered one.
#[test]
fn a_directory_reached_through_a_link_to_a_removed_registered_root_is_refused() {
    let (fixture, served, port, _bearer) = host("cli-root-unavailable-link", "");
    let target = a_vault(&fixture, "target");
    let link = fixture.sandbox.work_dir().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&link), "--name", "linked"],
        0,
    );
    std::fs::remove_dir_all(&target).unwrap();
    for directory in [link.clone(), link.join("sub")] {
        for command in [&["vault", "resolve"][..], &["count", "--by", "status"]] {
            let mut args = vec!["-C", path_arg(&directory), "--format", "json"];
            args.extend_from_slice(command);
            let refusal = json_err(&cli(&fixture, port, &args, 25));
            assert_eq!(refusal["error"]["code"], "vault/root-unavailable");
            assert_eq!(refusal["error"]["detail"]["name"], "linked", "{refusal}");
            assert!(find_key(&refusal, "suggested_name").is_none(), "{refusal}");
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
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
    let human = cli(&fixture, port, &["vault", "status"], 0).stdout_text();
    assert_eq!(
        human,
        "  1 vault by state\n    ready       ··········  0\n    warming     ··········  0\n    \
         untrusted   ··········  0\n    parked      ··········  0\n    unattached  \
         ··········  1\n"
    );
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
    let fields: Vec<_> = human
        .lines()
        .filter_map(|line| line.split_once("  "))
        .map(|(label, value)| (label, value.trim_start()))
        .collect();
    for field in [
        ("name", "notes"),
        ("state", "unattached"),
        ("control_files", "None are active yet."),
        ("engine", "off"),
        ("section", "undelivered"),
        ("audit", "metadata (no field values or note text)"),
        ("kept", "forever"),
    ] {
        assert!(fields.contains(&field), "{field:?}: {human}");
    }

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
fn advice_never_embeds_a_settings_path_holding_a_control_character() {
    let (fixture, served, port, _bearer) = host("cli-path-control", "");
    assert_eq!(served.terminate().0.code(), Some(0));
    for (label, name) in [
        ("tab", "settings\t.toml"),
        ("newline", "settings\n.toml"),
        ("escape", "settings\u{1b}[31m.toml"),
    ] {
        let settings = fixture.sandbox.work_dir().join(name);
        std::fs::write(&settings, "").unwrap();
        for command in [
            &["vault", "list"][..],
            &["count", "--vault", "notes", "--by", "status"],
        ] {
            for machine in [false, true] {
                let mut args = vec!["--config", path_arg(&settings)];
                args.extend(command);
                if machine {
                    args.extend(["--format", "json"]);
                }
                let failed = cli(&fixture, port, &args, 24);
                let row = format!("{label} {command:?} machine={machine}");
                let text = if machine {
                    json_err(&failed)["error"]["message"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                } else {
                    failed.stderr_text()
                };
                assert!(!text.contains("norn --config"), "{row}: {text:?}");
                assert!(!text.contains(name), "{row}: {text:?}");
                assert!(!text.contains(path_arg(&settings)), "{row}: {text:?}");
                if machine {
                    assert_eq!(failed.stderr_text().lines().count(), 1, "{row}");
                }
            }
        }
    }
}

#[test]
fn a_listed_root_is_one_literal_value() {
    let (fixture, served, port, bearer) = host("cli-root-cell", "");
    let root = a_vault(&fixture, "path\u{1b}[31mred\nline");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    for format in ["records", "table"] {
        let args = ["vault", "list", "--format", format];
        let human = cli(&fixture, port, &args, 0).stdout_text();
        assert!(human.contains(r"path\u001b[31mred\u000aline"), "{human:?}");
    }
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

/// A vault a read left attached, with nothing in flight, is edited and then
/// unregistered at once: the host detaches it for each change rather than
/// holding the change until the vault idles out.
#[test]
fn a_vault_read_once_is_edited_and_unregistered_at_once() {
    let (fixture, served, port, bearer) = host("cli-attached", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    await_ready(port, &bearer, "notes");
    cli(
        &fixture,
        port,
        &["vault", "set", "--vault", "notes", "--watch", "poll"],
        0,
    );
    await_ready(port, &bearer, "notes");
    cli(
        &fixture,
        port,
        &["vault", "unregister", "--vault", "notes", "--keep-state"],
        0,
    );
    let listed = json_out(&cli(
        &fixture,
        port,
        &["vault", "list", "--format", "json"],
        0,
    ));
    assert_eq!(listed["registrations"], json!([]));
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
        human.contains("  untrusted. This version of norn cannot read the vault's schema: ")
            && human.contains(reason["detail"].as_str().unwrap())
            && human.contains("Correct the schema or upgrade norn."),
        "{human}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Complete the name handoff between the two requests, so a stale selection
/// always meets a live replacement under the same name.
#[test]
fn a_directory_selection_cannot_follow_a_reassigned_name() {
    let (fixture, served, port, bearer) = host("cli-reassigned", "");
    let root = a_vault(&fixture, "original");
    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let resolved = json_out(&cli(
        &fixture,
        port,
        &[
            "-C",
            path_arg(&root),
            "vault",
            "resolve",
            "--format",
            "json",
        ],
        0,
    ));
    cli(
        &fixture,
        port,
        &["--vault", "notes", "vault", "unregister", "--keep-state"],
        0,
    );
    assert_eq!(register(port, &bearer, "notes", &other).status, 200);
    let selected = json!({"by":"resolved","registration":resolved["registration"]});
    let refused = |verb: Verb, body: Value| {
        let reply = exchange(
            port,
            "POST",
            &format!("/v1/wire/{}", verb.as_str()),
            Some(&bearer),
            &serde_json::to_vec(&body).unwrap(),
        );
        assert_eq!(
            reply.code(),
            "host/registration-changed",
            "{verb}: {}",
            reply.body_text()
        );
        assert_eq!(reply.status, 409);
    };
    refused(
        Verb::Count,
        json!({"vault":selected,"by":[{"by":"field","key":"status"}],
        "predicates":[],"limit":null,"after":null}),
    );
    refused(Verb::VaultStatus, json!({"vault":selected}));
    refused(
        Verb::VaultSet,
        json!({"name":resolved["registration"],"root":{"change":"keep"},
        "schema_source":{"change":"keep"},"poll_backend":{"change":"set","value":"poll"}}),
    );
    refused(
        Verb::VaultUnregister,
        json!({"name":resolved["registration"],"keep_state":false}),
    );
    for verb in [Verb::Init, Verb::VaultMigrate] {
        refused(verb, json!({"vault":selected, "mode":"preview"}));
    }
    let status = json_out(&cli(
        &fixture,
        port,
        &["--vault", "notes", "vault", "status", "--format", "json"],
        0,
    ));
    assert_eq!(
        status["status"]["published"]["state"]["state"],
        "unattached"
    );
    assert_eq!(
        status["status"]["registration"]["root"],
        json!(other.canonicalize().unwrap())
    );
    assert!(status["status"]["registration"]["poll_backend"].is_null());

    await_ready(port, &bearer, "notes");
    // Even a plan that would otherwise apply to this root must meet the
    // selection precondition, both at preview and at queue admission.
    let change = |vault: &Value| {
        json!({"vault":vault, "mode":"preview", "path":"beta.md",
        "changes":[{"change":"set","field":"status","value":"done"}]})
    };
    refused(Verb::Set, change(&selected));
    let current = json!({"by":"resolved","registration":status["status"]["registration"]});
    let preview = call::<SetParams>(port, &bearer, Verb::Set, &change(&current));
    let mut plan = resolved_plan(&json_of(&preview)).expect("the current selection previews");
    assert_eq!(plan["vault"], current);
    plan["vault"] = selected.clone();
    refused(Verb::Apply, json!({"mode":"apply", "plan":plan}));
    assert_eq!(
        std::fs::read_to_string(other.join("beta.md")).unwrap(),
        "# Beta\n\nbeta body\n"
    );
    // A redirected reload would activate the replacement's new schema.
    std::fs::create_dir_all(other.join(".norn")).unwrap();
    std::fs::write(
        other.join(".norn/schema.yaml"),
        "version: 1\ntags:\n  declared: [new]\n",
    )
    .unwrap();
    for dry_run in [true, false] {
        refused(
            Verb::VaultReload,
            json!({"vault":selected,"dry_run":dry_run}),
        );
        refused(
            Verb::VaultRebuild,
            json!({"vault":selected,"dry_run":dry_run}),
        );
    }
    let activated = json_out(&cli(
        &fixture,
        port,
        &["--vault", "notes", "vault", "reload", "--format", "json"],
        0,
    ));
    assert_eq!(activated["outcome"], "schema_changed");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Interleave real commands at the resolution reply, with a fresh name
/// for each command so the reads cannot keep a registry edit from running.
#[cfg(feature = "induced-failure")]
#[test]
fn a_cli_command_preserves_the_directory_registration_between_requests() {
    use std::io::Write;

    let fixture = Fixture::new("cli-selection");
    let port = free_port();
    let gate = support::bind_unissued();
    gate.set_nonblocking(true).unwrap();
    let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
        command.env(
            "NORN_TEST_RESOLVED_PORT",
            gate.local_addr().unwrap().port().to_string(),
        );
    });
    assert_eq!(served.listening_port(), port);
    let bearer = fixture.default_bearer();
    for (name, command) in [
        ("count", &["count", "--by", "status"][..]),
        ("find", &["find"]),
        ("get", &["get", "beta"]),
        ("describe", &["describe"]),
        ("search", &["search", "alpha"]),
        ("validate", &["validate"]),
        ("change", &["vault", "set", "--watch", "poll"]),
        ("remove", &["vault", "unregister", "--keep-state"]),
        ("reload", &["vault", "reload"]),
    ] {
        let root = a_vault(&fixture, name);
        let other = a_vault(&fixture, &format!("{name}-other"));
        std::fs::write(other.join("alpha.md"), "---\nstatus: replacement\n---\n").unwrap();
        assert_eq!(register(port, &bearer, name, &root).status, 200);
        let args = [&["-C", path_arg(&root), "--format", "json"][..], command].concat();
        let out = std::thread::scope(|scope| {
            let pending = scope.spawn(|| cli(&fixture, port, &args, 22));
            let mut release = None;
            support::eventually("host to resolve the original registration", || {
                release = gate.accept().ok();
                release.is_some()
            });
            if name == "find" {
                cli(
                    &fixture,
                    port,
                    &["--vault", name, "vault", "set", "--root", path_arg(&other)],
                    0,
                );
            } else {
                cli(
                    &fixture,
                    port,
                    &["--vault", name, "vault", "unregister", "--keep-state"],
                    0,
                );
                assert_eq!(register(port, &bearer, name, &other).status, 200);
            }
            if name == "reload" {
                await_ready(port, &bearer, name);
            }
            release.unwrap().0.write_all(&[1]).unwrap();
            pending.join().unwrap()
        });
        assert_eq!(json_err(&out)["error"]["code"], "host/registration-changed");
        let status = json_out(&cli(
            &fixture,
            port,
            &["--vault", name, "vault", "status", "--format", "json"],
            0,
        ));
        assert_eq!(
            status["status"]["registration"]["root"],
            json!(other.canonicalize().unwrap())
        );
        assert!(status["status"]["registration"]["poll_backend"].is_null());
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// How long a refusal naming a first attach's cause may take. It is well
/// under the host's 30 s `ready_wait`, which is what a read once waited out
/// before it answered `host/entry-not-ready`, and generous against a loaded
/// machine: the attach that fails does so in its prologue.
const PROMPT: std::time::Duration = std::time::Duration::from_secs(10);

/// Run `args` with `--format json`, expecting `exit`, and answer the refusal
/// it wrote, having checked it arrived within [`PROMPT`].
fn prompt_refusal(fixture: &Fixture, port: u16, args: &[&str], exit: i32) -> Value {
    let mut args = args.to_vec();
    args.extend(["--format", "json"]);
    let started = std::time::Instant::now();
    let out = cli(fixture, port, &args, exit);
    let waited = started.elapsed();
    assert!(waited < PROMPT, "{args:?} answered after {waited:?}");
    json_err(&out)
}

/// Assert `refusal` is the untrusted entry `kind` names, filed for the
/// operator to fix. Its exit, 25, is what [`prompt_refusal`] expected.
fn assert_untrusted_for_the_operator(refusal: &Value, kind: &str) {
    assert_eq!(refusal["class"], "operator", "{refusal}");
    assert_eq!(
        refusal["error"]["code"], "host/entry-untrusted",
        "{refusal}"
    );
    assert_eq!(
        refusal["error"]["detail"]["reason"]["kind"], kind,
        "{refusal}"
    );
}

/// A registered vault whose root is removed before its first attach: a read
/// by name refuses at once with the environment's cause, for the operator,
/// as a read through the root's directory does under its own code. Once the
/// root is back, the next read answers on its first try.
#[test]
fn a_first_attach_over_a_removed_root_refuses_with_the_cause_at_once() {
    let (fixture, served, port, _bearer) = host("cli-first-attach-removed", "");
    let root = a_vault(&fixture, "notes");
    cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&root), "--name", "notes"],
        0,
    );
    std::fs::remove_dir_all(&root).unwrap();
    let count = ["--vault", "notes", "count", "--by", "status"];
    let by_name = prompt_refusal(&fixture, port, &count, 25);
    assert_untrusted_for_the_operator(&by_name, "environmental_refusal");
    let detail = by_name["error"]["detail"]["reason"]["detail"]
        .as_str()
        .unwrap();
    assert!(
        detail.contains(path_arg(&root)) && detail.contains("No such file or directory"),
        "{by_name}"
    );
    let through_directory = ["-C", path_arg(&root), "count", "--by", "status"];
    let by_directory = prompt_refusal(&fixture, port, &through_directory, 25);
    assert_eq!(by_directory["error"]["code"], "vault/root-unavailable");
    assert_eq!(by_directory["class"], by_name["class"]);
    // The two codes differ, and the step each says next is the same one: a
    // root that moved or was removed is restored, set or unregistered. The
    // vault never attached, so nothing is said about an index it lacks.
    let status = ["vault", "status", "--vault", "notes"];
    let human_texts = [
        cli(&fixture, port, &count, 25).stderr_text(),
        cli(&fixture, port, &through_directory, 25).stderr_text(),
        cli(&fixture, port, &status, 0).stdout_text(),
        cli(&fixture, port, &["doctor"], 0).stdout_text(),
    ];
    for human in human_texts {
        assert!(
            human.contains("If the vault's root moved or was removed, restore it, point the ")
                && human.contains("with vault set, or remove the registration with vault ")
                && human.contains("Otherwise make the path the message names readable, ")
                && human.contains("then run any command that reads the vault."),
            "{human}"
        );
        assert!(!human.contains("index is sound"), "{human}");
    }

    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("alpha.md"), "---\nstatus: draft\n---\n").unwrap();
    let report = json_out(&cli(
        &fixture,
        port,
        &[&count[..], &["--format", "json"]].concat(),
        0,
    ));
    assert_eq!(report["reading"]["trust"]["state"], "ready", "{report}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A registered root this process may not list, and a root replaced by a
/// regular file, still resolve as the registration through `-C` (only a root
/// nothing can stat is unavailable there). The attach a read schedules over
/// either refuses at once with the environment's cause, for the operator,
/// whether the read names the vault or its directory.
#[cfg(unix)]
#[test]
fn a_first_attach_over_an_unlistable_or_file_root_refuses_with_the_cause_at_once() {
    use std::os::unix::fs::PermissionsExt;
    let (fixture, served, port, _bearer) = host("cli-first-attach-unlistable", "");
    let locked = a_vault(&fixture, "locked");
    let replaced = a_vault(&fixture, "replaced");
    for (root, name) in [(&locked, "locked"), (&replaced, "replaced")] {
        cli(
            &fixture,
            port,
            &["vault", "register", path_arg(root), "--name", name],
            0,
        );
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::remove_dir_all(&replaced).unwrap();
    std::fs::write(&replaced, "not a directory\n").unwrap();

    for args in [
        &["--vault", "locked", "count", "--by", "status"][..],
        &["-C", path_arg(&locked), "count", "--by", "status"],
        &["--vault", "replaced", "count", "--by", "status"],
    ] {
        let refusal = prompt_refusal(&fixture, port, args, 25);
        assert_untrusted_for_the_operator(&refusal, "environmental_refusal");
    }
    let locked_detail = prompt_refusal(
        &fixture,
        port,
        &["--vault", "locked", "count", "--by", "status"],
        25,
    );
    assert!(
        locked_detail["error"]["detail"]["reason"]["detail"]
            .as_str()
            .unwrap()
            .contains("Permission denied"),
        "{locked_detail}"
    );

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    cli(
        &fixture,
        port,
        &["--vault", "locked", "count", "--by", "status"],
        0,
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A vault whose config does not parse, registered and never attached: a
/// read and a migration dry run each refuse at once with the config as the
/// cause, and `vault status` says to fix the config rather than the disk.
#[test]
fn a_first_attach_over_a_broken_config_names_the_config() {
    let (fixture, served, port, _bearer) = host("cli-first-attach-config", "");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/config.toml"), "[broken\n").unwrap();
    cli(
        &fixture,
        port,
        &["vault", "register", path_arg(&root), "--name", "notes"],
        0,
    );
    for args in [
        &["vault", "migrate", "--vault", "notes", "--dry-run"][..],
        &["--vault", "notes", "count", "--by", "status"],
    ] {
        let refusal = prompt_refusal(&fixture, port, args, 25);
        assert_untrusted_for_the_operator(&refusal, "control_file_refused");
        let failure = &refusal["error"]["detail"]["reason"]["failure"];
        assert_eq!(failure["file"], "config", "{refusal}");
        assert_eq!(failure["stage"], "parse", "{refusal}");
    }
    let status = cli(&fixture, port, &["vault", "status", "--vault", "notes"], 0).stdout_text();
    assert!(
        status.contains("  untrusted. The vault config was refused: the vault config is invalid")
            && status.contains("Fix the vault config, then run any command that reads the vault."),
        "{status}"
    );
    assert!(!status.contains("free disk space"), "{status}");

    std::fs::write(root.join(".norn/config.toml"), "").unwrap();
    cli(
        &fixture,
        port,
        &["--vault", "notes", "count", "--by", "status"],
        0,
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
