//! `init` through the shipped CLI: setting up an unregistered directory, and
//! the exact starter plan of a registered vault.
use super::terminal::{answering, terminal};
use super::*;

const SCHEMA: &str = ".norn/schema.yaml";
const NAME_PROMPT: &str = "Register under which name?";

fn registrations(fixture: &Fixture, port: u16) -> Value {
    let out = cli(fixture, port, &["vault", "list", "--format", "json"], 0);
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["registrations"].clone()
}

fn json_stdout(out: &norn_testkit::process::Outcome) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {} {}", out.stdout_text(), out.stderr_text()))
}

fn text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// A dry run and an unflagged init without a terminal both preview setup:
/// the directory, the host's suggestion, the exact command and an
/// unevaluated schema, exit 0, with nothing registered or written. A failed
/// resolution is the host's refusal, never a setup preview.
#[test]
fn an_unregistered_directory_previews_setup_without_registering_or_writing() {
    let (fixture, served, port, bearer) = host("cli-init-setup-preview", "");
    let root = a_vault(&fixture, "fresh");
    let dir = root.to_str().unwrap();
    for args in [
        &["-C", "fresh", "init", "--dry-run"][..],
        &["-C", "fresh", "init"],
    ] {
        let out = cli(&fixture, port, args, 0);
        let shown = out.stdout_text();
        for part in [
            "Setup preview",
            dir,
            "\n\nname       fresh\nschema     not evaluated",
            &format!("norn --port {port} -C '{dir}' init --yes"),
            "commented hints",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
    }
    let preview = json_stdout(&cli(
        &fixture,
        port,
        &["-C", "fresh", "init", "--format", "json"],
        0,
    ));
    assert_eq!(preview["outcome"], "setup_preview", "{preview}");
    assert_eq!(preview["directory"], dir);
    assert_eq!(
        preview["resolution"],
        json!({"outcome":"none","suggested_name":"fresh"})
    );
    assert_eq!(preview["name"], "fresh");
    assert_eq!(preview["schema"], "not_evaluated");
    assert_eq!(
        preview["command"],
        format!("norn --port {port} -C '{dir}' init --yes")
    );
    let named = json_stdout(&cli(
        &fixture,
        port,
        &[
            "-C",
            "fresh",
            "init",
            "--name",
            "archive",
            "--dry-run",
            "--format",
            "jsonl",
        ],
        0,
    ));
    assert_eq!(named["name"], "archive");
    assert_eq!(
        named["command"],
        format!("norn --port {port} -C '{dir}' init --yes --name 'archive'")
    );
    // A numbered suggestion follows the host's rule.
    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "fresh", &other).status, 200);
    let numbered = cli(&fixture, port, &["-C", "fresh", "init", "--dry-run"], 0);
    assert!(
        numbered.stdout_text().contains("\nname       fresh-2\n"),
        "{}",
        numbered.stdout_text()
    );
    for (args, exit) in [
        (&["-C", "fresh", "init", "--name", "a/b"][..], 2),
        (&["-C", "fresh", "init", "--dry-run", "--yes"], 2),
        (&["--vault", "fresh", "init", "--name", "fresh"], 2),
    ] {
        cli(&fixture, port, args, exit);
    }
    assert_eq!(registrations(&fixture, port).as_array().unwrap().len(), 1);
    assert!(!root.join(".norn").exists());
    assert_eq!(served.terminate().0.code(), Some(0));

    // Two registrations over one root make resolution fail.
    let fixture = Fixture::new("cli-init-ambiguous");
    let shared = a_vault(&fixture, "shared");
    std::fs::write(
        fixture.config_dir().join("registry.toml"),
        format!(
            "version = 1\n\n[vaults.left]\nroot = {root:?}\n\n[vaults.right]\nroot = {root:?}\n",
            root = shared.to_str().unwrap()
        ),
    )
    .unwrap();
    let port = free_port();
    let (served, _) = fixture.serve_on(port);
    let out = cli(
        &fixture,
        port,
        &["-C", "shared", "init", "--format", "json"],
        22,
    );
    assert!(out.stdout.is_empty(), "{}", out.stdout_text());
    assert!(
        out.stderr_text().contains("vault/ambiguous-root"),
        "{}",
        out.stderr_text()
    );
    assert!(!shared.join(".norn").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn the_setup_hint_keeps_the_explicit_name_when_the_path_cannot_be_copied() {
    let (fixture, served, port, _) = host("cli-init-fallback", "");
    let root = a_vault(&fixture, "tab\tvault");
    let out = cli(
        &fixture,
        port,
        &[
            "-C",
            "tab\tvault",
            "init",
            "--dry-run",
            "--name",
            "exact-name",
        ],
        0,
    );
    let hint = out.stdout_text();
    assert!(
        hint.contains("init --yes --name exact-name from that directory"),
        "{hint}"
    );
    assert!(!root.join(".norn").exists());
    assert_eq!(registrations(&fixture, port), json!([]));
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn setup_requires_an_existing_directory_before_offering_registration() {
    let (fixture, served, port, _) = host("cli-init-directory", "");
    std::fs::write(fixture.sandbox.work_dir().join("a-file"), "body").unwrap();
    for path in ["missing", "a-file"] {
        let out = cli(
            &fixture,
            port,
            &["-C", path, "init", "--dry-run", "--format", "json"],
            2,
        );
        assert!(out.stdout.is_empty());
        assert!(
            out.stderr_text().contains("directory"),
            "{}",
            out.stderr_text()
        );
        terminal(
            &fixture,
            port,
            &["-C", path, "init"],
            false,
            2,
            None,
            |_| {},
        );
    }
    assert_eq!(registrations(&fixture, port), json!([]));
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// `--yes` registers under the host's suggestion, or exactly the explicit
/// name, and only then initializes the registration it made, reporting the
/// name used. A taken explicit name is refused with nothing registered, and a
/// schema already standing is kept.
#[test]
fn yes_registers_the_suggestion_or_the_exact_name_then_initializes_it() {
    let (fixture, served, port, bearer) = host("cli-init-setup-yes", "");
    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "fresh", &other).status, 200);
    let fresh = a_vault(&fixture, "fresh");
    let answer = json_stdout(&cli(
        &fixture,
        port,
        &["-C", "fresh", "init", "--yes", "--format", "json"],
        0,
    ));
    assert_eq!(answer["outcome"], "set_up", "{answer}");
    assert_eq!(answer["register"]["registration"]["name"], "fresh-2");
    assert_eq!(answer["init"]["outcome"], "scaffolded");
    assert_eq!(answer["init"]["report"]["outcome"], "applied");
    assert_eq!(answer["init"]["report"]["plan"]["vault"]["by"], "resolved");
    assert_eq!(
        answer["init"]["report"]["plan"]["vault"]["registration"]["name"],
        "fresh-2"
    );
    assert_eq!(answer["init"]["reload_refused"], Value::Null);
    assert!(
        text(&fresh.join(SCHEMA)).is_some_and(|s| s.contains("\"status\"")),
        "the starter did not land"
    );
    assert!(text(&other.join(SCHEMA)).is_none());

    let third = a_vault(&fixture, "third");
    let out = cli(
        &fixture,
        port,
        &["-C", "third", "init", "--yes", "--name", "archive"],
        0,
    );
    let shown = out.stdout_text();
    for part in ["Registered \"archive\"", "third", SCHEMA, "commented hints"] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(third.join(SCHEMA).is_file());

    let fourth = a_vault(&fixture, "fourth");
    let refused = cli(
        &fixture,
        port,
        &[
            "-C", "fourth", "init", "--yes", "--name", "archive", "--format", "json",
        ],
        22,
    );
    assert!(refused.stdout.is_empty(), "{}", refused.stdout_text());
    assert!(
        refused.stderr_text().contains("host/already-served"),
        "{}",
        refused.stderr_text()
    );
    assert!(!fourth.join(".norn").exists());

    let kept = a_vault(&fixture, "kept");
    std::fs::create_dir(kept.join(".norn")).unwrap();
    std::fs::write(kept.join(SCHEMA), "version: 1\n# mine\n").unwrap();
    let answer = json_stdout(&cli(
        &fixture,
        port,
        &["-C", "kept", "init", "--yes", "--format", "json"],
        0,
    ));
    assert_eq!(answer["register"]["registration"]["name"], "kept");
    assert_eq!(
        answer["init"],
        json!({"outcome":"already_set_up","schema":SCHEMA})
    );
    assert_eq!(text(&kept.join(SCHEMA)).unwrap(), "version: 1\n# mine\n");
    let names: Vec<Value> = registrations(&fixture, port)
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].clone())
        .collect();
    assert_eq!(
        names,
        [
            json!("archive"),
            json!("fresh"),
            json!("fresh-2"),
            json!("kept")
        ]
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// One informed prompt asks for the name. An empty answer and a cancelled
/// prompt leave the registry and the directory untouched; a typed name is
/// checked locally, a taken one is offered again with the host's next
/// suggestion, and an accepted name registers and initializes with no second
/// confirmation.
#[test]
fn the_interactive_name_prompt_authorizes_both_steps_or_changes_nothing() {
    let (fixture, served, port, bearer) = host("cli-init-setup-prompt", "");
    let fresh = a_vault(&fixture, "fresh");
    let args = ["-C", "fresh", "init"];
    let (out, shown) = answering(
        &fixture,
        port,
        &args,
        false,
        5,
        &[(NAME_PROMPT, "\r")],
        |text| {
            for part in ["registers", "starter schema", "fresh", "not evaluated"] {
                assert!(text.contains(part), "{part}: {text}");
            }
        },
    );
    assert!(out.contains("Nothing was registered"), "{out} {shown}");
    for format in ["json", "jsonl"] {
        answering(
            &fixture,
            port,
            &[&args[..], &["--format", format]].concat(),
            false,
            5,
            &[(NAME_PROMPT, "\r")],
            |shown| {
                let before = shown.split_once(NAME_PROMPT).unwrap().0;
                assert!(
                    before.contains("registers the directory")
                        && before.contains("creates a starter schema if"),
                    "{shown}"
                );
            },
        );
    }
    let (_, _) = answering(
        &fixture,
        port,
        &args,
        false,
        130,
        &[(NAME_PROMPT, "\u{4}")],
        |_| {},
    );
    assert_eq!(registrations(&fixture, port), json!([]));
    assert!(!fresh.join(".norn").exists());

    let other = a_vault(&fixture, "other");
    assert_eq!(register(port, &bearer, "taken", &other).status, 200);
    let (out, shown) = answering(
        &fixture,
        port,
        &[&args[..], &["--format", "json"]].concat(),
        false,
        0,
        &[(NAME_PROMPT, "taken\r"), ("\"taken-2\"", "mine\r")],
        |_| {},
    );
    assert!(shown.contains("already"), "{shown}");
    let warning = shown
        .lines()
        .find(|line| line.contains("already serves"))
        .unwrap();
    assert_eq!(warning.matches("taken-2").count(), 1, "{warning}");
    let answer: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(answer["outcome"], "set_up", "{answer}");
    assert_eq!(answer["register"]["registration"]["name"], "mine");
    assert_eq!(answer["init"]["report"]["outcome"], "applied");
    assert!(fresh.join(SCHEMA).is_file());
    assert!(!other.join(".norn").exists());

    // An explicit name is confirmed in the one prompt, default No.
    let named = a_vault(&fixture, "named");
    let explicit = ["-C", "named", "init", "--name", "journal"];
    const CONFIRM: &str = "and create its starter schema if none stands?";
    answering(
        &fixture,
        port,
        &explicit,
        false,
        5,
        &[(CONFIRM, "\r")],
        |text| {
            assert!(
                text.contains("journal") && text.contains("suggested_name"),
                "{text}"
            );
        },
    );
    assert!(!named.join(".norn").exists());
    let (out, _) = answering(
        &fixture,
        port,
        &explicit,
        false,
        0,
        &[(CONFIRM, "y\r")],
        |_| {},
    );
    assert!(out.contains("Registered \"journal\""), "{out}");
    assert!(named.join(SCHEMA).is_file());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A setup whose init fails after registration keeps the registration,
/// reports it beside the refusal and names the retry.
#[test]
fn a_failure_after_registration_reports_the_retained_registration_and_the_retry() {
    for machine in [false, true] {
        let (fixture, served, port, _) = host("cli-init-setup-partial", "");
        let fresh = a_vault(&fixture, "fresh");
        std::fs::create_dir(fresh.join(".norn")).unwrap();
        let config = fresh.join(".norn/config.toml");
        std::fs::write(&config, "[watch\n").unwrap();
        let mut args = vec!["-C", "fresh", "init", "--yes"];
        if machine {
            args.extend(["--format", "json"]);
        }
        let out = cli(&fixture, port, &args, 25);
        let retry = format!("norn --port {port} --vault fresh init --yes");
        if machine {
            let answer = json_stdout(&out);
            assert_eq!(answer["outcome"], "registered", "{answer}");
            assert_eq!(answer["register"]["registration"]["name"], "fresh");
            assert_eq!(
                answer["init_refused"]["error"]["code"],
                "host/entry-untrusted"
            );
            assert_eq!(answer["retry"], retry);
        } else {
            let shown = out.stdout_text();
            for part in [
                "Registered \"fresh\"",
                "registration stands",
                "host/entry-untrusted",
                &retry,
            ] {
                assert!(shown.contains(part), "{part}: {shown}");
            }
        }
        assert_eq!(registrations(&fixture, port)[0]["name"], "fresh");
        assert!(!fresh.join(SCHEMA).exists());
        assert_eq!(served.terminate().0.code(), Some(0));

        // A caller without a terminal can finish setup after fixing the cause.
        std::fs::write(config, "").unwrap();
        let (served, _) = fixture.serve_on(port);
        let args: Vec<_> = retry.split_whitespace().skip(3).collect();
        cli(&fixture, port, &args, 0);
        assert!(fresh.join(SCHEMA).is_file());
        assert_eq!(served.terminate().0.code(), Some(0));
    }
}

/// A stale registration cannot justify a retry by name. That command would
/// now create the starter in a different vault.
#[cfg(target_os = "linux")]
#[test]
fn setup_does_not_offer_a_retry_on_the_replacement_registration() {
    use norn_testkit::process::{Run, RunStatus};
    use std::time::Duration;

    for (format, removed) in [("json", false), ("records", false), ("jsonl", true)] {
        let (fixture, served, port, _) = host("cli-init-reassigned", "");
        let original = a_vault(&fixture, "original");
        let other = a_vault(&fixture, "replacement");
        let lock = fixture.config_dir().join(".registry.toml.lock");
        let gate = support::hold_file_lock(&lock);
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args([
                "--port",
                &port.to_string(),
                "-C",
                "original",
                "init",
                "--yes",
                "--name",
                "picked",
                "--format",
                format,
            ])
            .deadline(Duration::from_secs(20))
            .wait_controlled(|group| {
                support::wait_for_file_lock(&served, &lock);
                // Pause the client before register can return. The host can
                // then complete both registry changes before init arrives.
                // SAFETY: only this run's owned process group is signalled.
                assert_eq!(unsafe { libc::kill(-group, libc::SIGSTOP) }, 0);
                drop(gate);
                support::eventually("the initial registration to land", || {
                    registrations(&fixture, port)[0]["name"] == "picked"
                });
                if removed {
                    cli(
                        &fixture,
                        port,
                        &["vault", "unregister", "--vault", "picked", "--keep-state"],
                        0,
                    );
                } else {
                    cli(
                        &fixture,
                        port,
                        &["vault", "set", "--vault", "picked", "--root", "replacement"],
                        0,
                    );
                }
                // SAFETY: resume the same owned process group.
                assert_eq!(unsafe { libc::kill(-group, libc::SIGCONT) }, 0);
            })
            .unwrap();
        let (exit, code) = if removed {
            (21, "host/unknown-vault")
        } else {
            (22, "host/registration-changed")
        };
        assert_eq!(out.status, RunStatus::Exited(exit), "{}", out.stderr_text());
        if format != "records" {
            let report = json_stdout(&out);
            assert_eq!(report["init_refused"]["error"]["code"], code);
            assert_eq!(report["register"]["registration"]["name"], "picked");
            assert!(report["retry"].is_null(), "{report}");
        } else {
            let shown = out.stdout_text();
            assert!(
                shown.contains("host/registration-changed") && shown.contains("vault resolve"),
                "{shown}"
            );
            assert!(
                !shown.contains("registration stands") && !shown.contains("Retry"),
                "{shown}"
            );
        }
        assert!(!original.join(SCHEMA).exists() && !other.join(SCHEMA).exists());
        assert_eq!(served.terminate().0.code(), Some(0));
    }
}

/// A registered vault previews its starter like any plan. Confirmation
/// applies the plan shown and reloads; a changed field universe or a changed
/// registration refuses it with nothing written, even under `--vault`.
#[test]
fn a_registered_vault_applies_only_the_starter_it_previewed() {
    let (fixture, served, port, bearer) = host("cli-init-registered", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = ["-C", "notes", "init", "--format", "json"];
    let preview = json_stdout(&cli(&fixture, port, &args, 0));
    let native = json_of(&call::<InitParams>(
        port,
        &bearer,
        Verb::Init,
        &json!({"vault":address("notes"),"mode":"preview"}),
    ));
    assert_eq!(
        support::unapproved(preview.clone()),
        support::unapproved(native)
    );
    assert_eq!(preview["report"]["outcome"], "previewed");
    let human = cli(&fixture, port, &["-C", "notes", "init"], 0).stdout_text();
    assert!(
        human.contains("Preview") && human.contains(&format!("~ write control file  \"{SCHEMA}\"")),
        "{human}"
    );
    terminal(&fixture, port, &args, false, 5, Some("\r"), |_| {});
    assert!(!root.join(".norn").exists());

    // A new key after the preview changes the starter: never substituted.
    let starter = |port: u16, bearer: &str| {
        json_of(&call::<InitParams>(
            port,
            bearer,
            Verb::Init,
            &json!({"vault":address("notes"),"mode":"preview"}),
        ))["report"]["plan"]["operations"][0]["fields"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    let (out, err) = terminal(&fixture, port, &args, false, 22, Some("y\r"), |_| {
        std::fs::write(root.join("new.md"), "---\npriority: 1\n---\n").unwrap();
        support::eventually("the new key to reach the starter", || {
            starter(port, &bearer).contains("priority")
        });
    });
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("vault/approval-refused"), "{err}");
    assert!(!root.join(".norn").exists());

    // At a terminal the same refusal says what changed and what to run, in
    // words rather than the fault's wire value.
    let (_, err) = terminal(&fixture, port, &args[..3], false, 22, Some("y\r"), |_| {
        std::fs::write(root.join("newer.md"), "---\nowner: a\n---\n").unwrap();
        support::eventually("the second new key to reach the starter", || {
            starter(port, &bearer).contains("owner")
        });
    });
    // The terminal wraps the sentences.
    let said = err.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        said.contains("The vault changed after the preview")
            && said.contains("Run the command again to preview the current plan."),
        "{err}"
    );
    assert!(!err.contains("{\""), "{err}");
    assert!(!root.join(".norn").exists());

    // A registration moved to another root while the prompt waits.
    let elsewhere = a_vault(&fixture, "elsewhere");
    let named = ["--vault", "notes", "init", "--format", "json"];
    let mut replacement = None;
    let (out, err) = terminal(&fixture, port, &named, false, 22, Some("y\r"), |_| {
        assert_eq!(served.terminate().0.code(), Some(0));
        replacement = Some(fixture.serve_on(port).0);
        cli(
            &fixture,
            port,
            &["vault", "set", "--vault", "notes", "--root", "elsewhere"],
            0,
        );
    });
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("vault/approval-refused"), "{err}");
    assert!(!root.join(".norn").exists() && !elsewhere.join(".norn").exists());
    let served = replacement.unwrap();

    // Confirmation lands exactly the plan shown and activates it.
    let shown = json_stdout(&cli(&fixture, port, &named, 0));
    let (out, _) = terminal(&fixture, port, &named, false, 0, Some("y\r"), |_| {});
    let after: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(after["outcome"], "scaffolded");
    assert_eq!(after["report"]["outcome"], "applied");
    assert_eq!(after["report"]["plan"], shown["report"]["plan"]);
    assert_eq!(after["reload_refused"], Value::Null);
    assert_eq!(
        text(&elsewhere.join(SCHEMA)).unwrap(),
        shown["report"]["plan"]["operations"][0]["fields"]["content"]
            .as_str()
            .unwrap()
    );
    let status = json_stdout(&cli(
        &fixture,
        port,
        &["vault", "status", "--vault", "notes", "--format", "json"],
        0,
    ));
    assert_eq!(status["status"]["drift"]["state"], "current", "{status}");
    // A standing schema needs no confirmation and is kept.
    let (out, _) = terminal(&fixture, port, &named[..3], false, 0, None, |_| {});
    assert!(out.contains("already") && out.contains(SCHEMA), "{out}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A schema read from a registered source is never written, an explicit
/// name must be the registered one, and a refused activation keeps the
/// landing beside the reload command.
#[test]
fn registered_schema_sources_names_and_activation_refusals_are_reported_truthfully() {
    let (fixture, served, port, bearer) = host("cli-init-registered-edges", "");
    let root = a_vault(&fixture, "notes");
    let shared = fixture.sandbox.work_dir().join("shared.yaml");
    std::fs::write(&shared, "version: 1\n").unwrap();
    assert_eq!(
        call::<RegisterParams>(
            port,
            &bearer,
            Verb::VaultRegister,
            &json!({"registration":{"name":"notes","root":root,"schema_source":shared}}),
        )
        .status,
        200
    );
    let answer = json_stdout(&cli(
        &fixture,
        port,
        &["-C", "notes", "init", "--yes", "--format", "json"],
        0,
    ));
    assert_eq!(answer["outcome"], "schema_elsewhere", "{answer}");
    let shown = cli(&fixture, port, &["-C", "notes", "init"], 0).stdout_text();
    assert!(
        shown.contains("shared.yaml") && shown.contains("Nothing written"),
        "{shown}"
    );
    assert_eq!(text(&shared).unwrap(), "version: 1\n");
    assert!(!root.join(".norn").exists());
    cli(
        &fixture,
        port,
        &["-C", "notes", "init", "--name", "other", "--yes"],
        22,
    );
    std::fs::create_dir(root.join("sub")).unwrap();
    let conflict = cli(
        &fixture,
        port,
        &["-C", "notes/sub", "init", "--name", "other", "--yes"],
        22,
    )
    .stderr_text();
    assert!(
        conflict.contains("belongs to")
            && conflict.contains("notes")
            && conflict.contains(root.to_str().unwrap()),
        "{conflict}"
    );

    for machine in [true, false] {
        let label = if machine { "machine" } else { "plain" };
        let plain = a_vault(&fixture, label);
        assert_eq!(register(port, &bearer, label, &plain).status, 200);
        // Attached first, so the folder in the way refuses only the reload.
        cli(&fixture, port, &["-C", label, "init", "--dry-run"], 0);
        std::fs::create_dir_all(plain.join(".norn/config.toml")).unwrap();
        let mut args = vec!["-C", label, "init", "--yes", "--name", label];
        if machine {
            args.extend(["--format", "json"]);
        }
        let out = cli(&fixture, port, &args, 25);
        if machine {
            let answer = json_stdout(&out);
            assert_eq!(answer["report"]["outcome"], "applied", "{answer}");
            assert_eq!(answer["reload_refused"]["code"], "vault/reload-failed");
        } else {
            let shown = out.stdout_text();
            for part in [
                "Warning",
                "reload refused",
                &format!("--port {port} vault reload --vault {label}"),
            ] {
                assert!(shown.contains(part), "{part}: {shown}");
            }
        }
        assert!(plain.join(SCHEMA).is_file());
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(all(feature = "induced-failure", target_os = "linux"))]
#[test]
fn setup_during_shutdown_reports_an_unknown_outcome_instead_of_a_refusal() {
    use norn_testkit::process::{Run, RunStatus};
    use std::time::Duration;

    let (fixture, mut served, port, _) = super::loss::armed("cli-setup-drain", "swap@1=hold");
    a_vault(&fixture, "fresh");
    let lock = fixture.sandbox.work_dir().join("hold");
    let gate = support::hold_file_lock(&lock);
    let run = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["--port", &port.to_string(), "-C", "fresh", "init", "--yes"])
        .deadline(Duration::from_secs(12));
    let out = std::thread::scope(|scope| {
        let job = scope.spawn(|| run.wait().unwrap());
        support::wait_for_file_lock(&served, &lock);
        served.send(libc::SIGTERM);
        job.join().unwrap()
    });
    drop(gate);
    let (status, lines) = served.wait_within(Duration::from_secs(10));
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert_eq!(out.status, RunStatus::Exited(7), "{}", out.stderr_text());
    let shown = out.stdout_text();
    assert!(
        shown.contains("Init outcome unknown") && shown.contains("serve/outcome-unknown"),
        "{shown}"
    );
    assert!(
        shown.contains("registration stands") && shown.contains(SCHEMA),
        "{shown}"
    );
    assert!(
        !shown.contains("Init refused") && !shown.contains("Retry with"),
        "{shown}"
    );
}

#[cfg(feature = "induced-failure")]
#[test]
fn setup_timeout_keeps_the_registration_and_reports_uncertainty_once() {
    use norn_testkit::process::{Run, RunStatus};
    use std::time::Duration;

    // A machine that stalls can use up the limit before the starter is staged.
    // That run shows nothing of the loss under test, so it is made again with
    // more time.
    let mut limits = ["2s", "10s", "40s"].into_iter().peekable();
    let mut formats = ["json", "jsonl", "records"].into_iter().peekable();
    while let Some(&format) = formats.peek() {
        let fixture = Fixture::new("cli-init-setup-loss");
        let port = free_port();
        let root = a_vault(&fixture, "fresh");
        let hold = fixture.sandbox.work_dir().join("hold");
        let hits = fixture.sandbox.work_dir().join("hits");
        let gate = support::hold_file_lock(&hold);
        let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
            command
                .env("NORN_FS_ARMED_STAGES", "swap@1=hold")
                .env("NORN_FS_ARM_HITS", &hits)
                .env("NORN_FS_HOLD_LOCK", &hold);
        });
        assert_eq!(served.listening_port(), port);
        let limit = limits.peek().expect("the starter was never staged");
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["--port", &port.to_string(), "-C", "fresh", "init", "--yes"])
            .args(["--timeout", limit, "--format", format])
            .deadline(Duration::from_secs(60))
            .wait()
            .unwrap();
        let Some(staged) = text(&hits) else {
            limits.next();
            continue;
        };
        assert!(staged.contains("path=.norn/schema.yaml"));
        assert_eq!(out.status, RunStatus::Exited(7), "{}", out.stderr_text());
        formats.next();
        assert!(!root.join(SCHEMA).exists());
        drop(gate);
        support::eventually("the original starter to land", || {
            root.join(SCHEMA).is_file()
        });
        let err = out.stderr_text();
        assert!(err.contains("Do not repeat"), "{err}");
        assert!(!err.contains("Retry with"), "{err}");
        if format == "records" {
            let shown = out.stdout_text();
            assert!(
                shown.contains("registration stands") && shown.contains(SCHEMA),
                "{shown}"
            );
            assert!(!shown.contains("Retry with"), "{shown}");
        } else {
            assert_eq!(err.lines().count(), 1, "{err}");
            let diagnostic: Value = serde_json::from_str(&err).unwrap();
            assert_eq!(diagnostic["error"]["code"], "outcome-unknown");
            let report = json_stdout(&out);
            assert_eq!(report["outcome"], "registered");
            assert_eq!(report["register"]["registration"]["name"], "fresh");
            assert_eq!(
                report["register"]["registration"]["root"],
                root.to_str().unwrap()
            );
            assert!(report["retry"].is_null());
        }
        assert_eq!(served.terminate().0.code(), Some(0));
    }
}

/// **A schema created after an approved starter matched is answered as the vault
/// already set up**, with the record of the attempt and that schema untouched.
#[cfg(feature = "induced-failure")]
#[test]
fn a_schema_created_while_an_approved_init_is_staged_stands() {
    let (fixture, served, port, root) = super::loss::armed("cli-init-staging", "stage-sync=hold");
    let bearer = fixture.default_bearer();
    let ask = |approve: Option<&Value>| {
        let mode = if approve.is_some() {
            "apply"
        } else {
            "preview"
        };
        let mut body = json!({"vault": {"by": "name", "name": "notes"}, "mode": mode});
        if let Some(approve) = approve {
            body["approve"] = approve.clone();
        }
        json_of(&call::<norn_wire::InitParams>(
            port,
            &bearer,
            Verb::Init,
            &body,
        ))
    };
    let previewed = ask(None);
    let approval = &previewed["report"]["approval"];
    assert!(approval.is_string(), "{previewed}");
    let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
    let hits = fixture.sandbox.work_dir().join("hits");
    let theirs = "version: 1\n# theirs\n";
    let answered = std::thread::scope(|scope| {
        let write = scope.spawn(|| ask(Some(approval)));
        support::eventually("the starter to be staged", || {
            text(&hits).is_some_and(|hits| hits.contains("stage-sync"))
        });
        std::fs::create_dir_all(root.join(".norn")).unwrap();
        std::fs::write(root.join(SCHEMA), theirs).unwrap();
        drop(gate);
        write.join().unwrap()
    });
    assert_eq!(answered["outcome"], "already_set_up", "{answered}");
    assert!(answered["record"]["id"].is_string(), "{answered}");
    assert_eq!(text(&root.join(SCHEMA)).unwrap(), theirs);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(feature = "induced-failure")]
#[test]
fn losing_the_confirmed_init_keeps_the_plan_and_never_reissues_it() {
    let fixture = Fixture::new("cli-init-loss");
    fixture.write_settings("[serve]\ndrain_bound=\"1s\"\n");
    let port = free_port();
    let root = a_vault(&fixture, "notes");
    let served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
        command
            .env("NORN_FS_ARMED_STAGES", "swap@1=hold")
            .env("NORN_FS_ARM_HITS", fixture.sandbox.work_dir().join("hits"))
            .env("NORN_FS_HOLD_LOCK", fixture.sandbox.work_dir().join("hold"));
    });
    let mut served = served;
    assert_eq!(served.listening_port(), port);
    assert_eq!(
        register(port, &fixture.default_bearer(), "notes", &root).status,
        200
    );
    let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
    let args = ["-C", "notes", "init", "--timeout", "2s"];
    let (out, shown) = terminal(&fixture, port, &args, false, 7, Some("y\r"), |_| {});
    assert!(out.is_empty(), "{out}");
    let plan: Value = shown
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("transitions").is_some())
        .unwrap_or_else(|| panic!("missing recovery plan in {shown}"));
    assert_eq!(plan["transitions"][0]["path"], SCHEMA);
    assert!(shown.contains("Do not repeat"), "{shown}");
    drop(gate);
    support::eventually("the submitted init to finish", || {
        root.join(SCHEMA).is_file()
    });
    assert_eq!(
        text(&root.join(SCHEMA)).unwrap(),
        plan["operations"][0]["fields"]["content"].as_str().unwrap()
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
