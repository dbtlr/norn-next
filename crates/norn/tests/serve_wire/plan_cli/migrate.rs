//! The production ladders have no steps. Exercise the real current answer
//! here, and rewrites over the host suite's ladders only in fault builds.
use super::*;

const SCHEMA: &str = ".norn/schema.yaml";
const CONFIG: &str = ".norn/config.toml";

#[test]
fn migration_reports_current_without_prompting_or_creating_control_files() {
    let (fixture, served, port, bearer) = host("cli-migrate-current", "[endpoint]\nbogus=1\n");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir(root.join(".norn")).unwrap();
    let original = "version: 1\n# retain this\n";
    std::fs::write(root.join(SCHEMA), original).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = ["-C", "notes", "vault", "migrate"];
    let (out, err) = terminal::terminal(&fixture, port, &args, false, 0, None, |_| {});
    assert!(
        out.contains("Preview") && out.contains("notes") && out.contains("already current"),
        "{out}"
    );
    assert!(err.contains("bogus"));
    for (mode, extra) in [("preview", "--dry-run"), ("apply", "--yes")] {
        let native = json_of(&call::<MigrateParams>(
            port,
            &bearer,
            Verb::VaultMigrate,
            &json!({"vault":address("notes"),"mode":mode}),
        ));
        assert_eq!(native, json!({"outcome":"already_current"}));
        for format in ["json", "jsonl"] {
            let output = cli(
                &fixture,
                port,
                &[
                    "vault", "migrate", "--vault", "notes", extra, "--format", format,
                ],
                0,
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout).unwrap(),
                native
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stderr).unwrap()["type"],
                "warning"
            );
        }
    }
    assert_eq!(
        std::fs::read_to_string(root.join(SCHEMA)).unwrap(),
        original
    );
    assert!(!root.join(CONFIG).exists());
    cli(
        &fixture,
        port,
        &["vault", "migrate", "--dry-run", "--yes"],
        2,
    );
    cli(&fixture, port, &["vault", "migrate", "--yes"], 21);

    std::fs::write(root.join(CONFIG), "[broken\n").unwrap();
    let failed = cli(
        &fixture,
        port,
        &[&args[..], &["--yes", "--format", "jsonl"]].concat(),
        22,
    );
    let refusal = plan_error(&failed, "vault/migration-refused");
    assert_eq!(refusal["error"]["detail"]["file"], "config");
    assert_eq!(
        std::fs::read_to_string(root.join(CONFIG)).unwrap(),
        "[broken\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(feature = "induced-failure")]
mod rewrites {
    use super::*;

    const OLD: &str = "version: 1\n# keep me\nfields:\n  legacy: {type: text}\n";
    const NEW: &str = "version: 1\n# keep me\nfields:\n  status: {type: text}\n";
    const ARGS: &[&str] = &["-C", "notes", "vault", "migrate"];

    fn serve(fixture: &Fixture, port: u16, arm: Option<&str>) -> Served {
        let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
            command.env("NORN_TEST_MIGRATION_LADDERS", "1");
            if let Some(arm) = arm {
                command
                    .env("NORN_FS_ARMED_STAGES", arm)
                    .env("NORN_FS_ARM_HITS", fixture.sandbox.work_dir().join("hits"))
                    .env("NORN_FS_HOLD_LOCK", fixture.sandbox.work_dir().join("hold"));
            }
        });
        assert_eq!(served.listening_port(), port);
        served
    }

    fn start(label: &str, arm: Option<&str>) -> (Fixture, Served, u16, PathBuf) {
        let fixture = Fixture::new(label);
        fixture.write_settings("[serve]\ndrain_bound=\"1s\"\n");
        let port = free_port();
        let root = a_vault(&fixture, "notes");
        std::fs::create_dir(root.join(".norn")).unwrap();
        std::fs::write(root.join(SCHEMA), OLD).unwrap();
        let served = serve(&fixture, port, arm);
        assert_eq!(
            register(port, &fixture.default_bearer(), "notes", &root).status,
            200
        );
        (fixture, served, port, root)
    }

    #[test]
    fn nested_preview_decline_and_confirmation_keep_the_exact_plan_and_reload() {
        let (fixture, served, port, root) = start("cli-migrate-confirm", None);
        let args = [ARGS, &["--format", "jsonl"]].concat();
        let preview = cli(&fixture, port, &[&args[..], &["--dry-run"]].concat(), 0);
        let shown: Value = serde_json::from_slice(&preview.stdout).unwrap();
        assert_eq!(shown["outcome"], "migrated", "{shown}");
        assert_eq!(shown["report"]["outcome"], "previewed");
        assert_eq!(shown["report"]["plan"]["vault"]["by"], "resolved");
        let (declined, _) =
            terminal::terminal(&fixture, port, ARGS, false, 5, Some("\r"), |text| {
                for part in ["Preview", "schema", "status", "keep me"] {
                    assert!(text.contains(part), "{text}");
                }
            });
        assert!(declined.contains("Nothing written"));
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), OLD);
        let (applied, _) =
            terminal::terminal(&fixture, port, &args, false, 0, Some("y\r"), |text| {
                assert!(
                    text.lines()
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                        .any(|line| crate::support::unapproved(line)
                            == crate::support::unapproved(shown.clone())),
                    "{text}"
                );
            });
        let after: Value = serde_json::from_str(&applied).unwrap();
        assert_eq!(after["outcome"], "migrated");
        assert_eq!(after["report"]["outcome"], "applied");
        assert_eq!(after["report"]["plan"], shown["report"]["plan"]);
        assert_eq!(
            after["report"]["targets"],
            json!([{"path": SCHEMA, "result":"wrote"}])
        );
        assert_eq!(after["reload_refused"], Value::Null);
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), NEW);
        let status = cli(
            &fixture,
            port,
            &["vault", "status", "--vault", "notes", "--format", "json"],
            0,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&status.stdout).unwrap()["status"]["drift"]["state"],
            "current"
        );
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    #[test]
    fn a_change_to_the_rewrite_or_its_registration_refuses_confirmation() {
        let (fixture, served, port, root) = start("cli-migrate-drift", None);
        let args = ["vault", "migrate", "--vault", "notes", "--format", "json"];
        let edited = format!("{OLD}# edited\n");
        let (out, err) = terminal::terminal(&fixture, port, &args, false, 22, Some("y\r"), |_| {
            std::fs::write(root.join(SCHEMA), &edited).unwrap();
        });
        assert!(out.is_empty());
        assert!(
            err.contains("vault/approval-refused") && err.contains("# edited"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), edited);
        // A new source with identical bytes and root would pass a hash-only guard.
        let other = fixture.sandbox.work_dir().join("other.yaml");
        std::fs::write(&other, &edited).unwrap();
        let mut replacement = None;
        let (out, err) = terminal::terminal(&fixture, port, &args, false, 22, Some("y\r"), |_| {
            assert_eq!(served.terminate().0.code(), Some(0));
            replacement = Some(serve(&fixture, port, None));
            cli(
                &fixture,
                port,
                &["vault", "set", "--vault", "notes", "--schema", "other.yaml"],
                0,
            );
        });
        assert!(out.is_empty());
        assert!(
            err.contains("vault/approval-refused") && err.contains("other.yaml"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), edited);
        let fresh = cli(&fixture, port, &[ARGS, &["--dry-run"]].concat(), 0).stdout_text();
        assert!(fresh.contains("other.yaml"), "{fresh}");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), edited);
        let landing = cli(&fixture, port, &[ARGS, &["--yes"]].concat(), 0).stdout_text();
        assert_eq!(
            std::fs::read_to_string(&other).unwrap(),
            format!("{NEW}# edited\n")
        );
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), edited);
        assert!(
            landing
                .lines()
                .any(|line| line.starts_with("  ~ changed  ") && line.contains("other.yaml"))
                && !landing.contains(SCHEMA),
            "{landing}"
        );
        assert_eq!(replacement.unwrap().terminate().0.code(), Some(0));
    }

    #[test]
    fn an_activation_refusal_keeps_the_landing_and_explains_the_fix_on_the_same_host() {
        for format in [None, Some("json"), Some("jsonl")] {
            let (fixture, served, port, root) = start("cli-migrate-activation", None);
            cli(&fixture, port, &[ARGS, &["--dry-run"]].concat(), 0);
            // The fixture's config ladder sees no engine rename. Reload
            // still parses the whole config, so it refuses after publication.
            std::fs::write(root.join(CONFIG), "[broken\n").unwrap();
            let config = fixture.sandbox.work_dir().join("my settings.toml");
            std::fs::write(&config, "").unwrap();
            let mut args = [ARGS, &["--yes", "--config", "my settings.toml"]].concat();
            if let Some(format) = format {
                args.extend(["--format", format]);
            }
            let out = cli(&fixture, port, &args, 25);
            assert!(out.stderr.is_empty(), "{}", out.stderr_text());
            if format.is_some() {
                let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(answer["report"]["outcome"], "applied");
                assert_eq!(answer["reload_refused"]["code"], "vault/reload-failed");
                assert!(
                    answer["reload_refused"]["detail"]
                        .to_string()
                        .contains("config")
                );
            } else {
                let text = out.stdout_text();
                for part in [
                    "Applied",
                    "Warning",
                    "reload refused",
                    "Fix the vault config",
                    &format!(
                        "norn --config '{}' --port {port} vault reload --vault notes",
                        config.display()
                    ),
                ] {
                    assert!(text.contains(part), "{text}");
                }
                assert!(!text.contains("\"kind\":\"control_file\""), "{text}");
                assert_eq!(text.matches("vault reload").count(), 1, "{text}");
            }
            assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), NEW);
            assert_eq!(served.terminate().0.code(), Some(0));
        }
    }

    #[test]
    fn an_interruption_explains_the_failed_write_and_keeps_recovery_on_the_same_host() {
        let (fixture, served, port, root) = start("cli-interruption-cause", Some("swap@2=fails"));
        std::fs::write(root.join(CONFIG), "[engine.old]\nlimit = 4\n").unwrap();
        let config = fixture.sandbox.work_dir().join("my settings.toml");
        std::fs::write(&config, "").unwrap();
        let args = [ARGS, &["--yes", "--config", "my settings.toml"]].concat();
        let out = cli(&fixture, port, &args, 6);
        assert!(out.stdout.is_empty());
        let text = out.stderr_text();
        let (message, plan) = text.trim_end().rsplit_once('\n').unwrap();
        let endpoint = format!("norn --config '{}' --port {port}", config.display());
        for part in [
            CONFIG,
            "filesystem",
            "Check",
            &format!("{endpoint} apply plan.json --dry-run"),
            &format!("{endpoint} vault reload --vault notes"),
        ] {
            assert!(message.contains(part), "{part}: {text}");
        }
        assert!(!message.contains("io_failure"), "{text}");
        let saved: norn_wire::ResolvedPlan = serde_json::from_str(plan).unwrap();
        assert_eq!(saved.transitions.len(), 2);
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), OLD);
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    #[test]
    fn manual_migration_recovery_explains_the_separate_reload() {
        let (fixture, served, port, root) = start("cli-migrate-recovery", Some("swap@2=fails"));
        std::fs::write(root.join(CONFIG), "[engine.old]\nlimit = 4\n").unwrap();
        let interrupted = cli(&fixture, port, &[ARGS, &["--yes"]].concat(), 6).stderr_text();
        let plan = interrupted
            .lines()
            .find(|line| line.starts_with('{'))
            .unwrap();
        std::fs::write(fixture.sandbox.work_dir().join("recover.json"), plan).unwrap();
        let applied = cli(&fixture, port, &["apply", "recover.json", "--yes"], 0).stdout_text();
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), NEW);
        assert_eq!(served.terminate().0.code(), Some(0));
        for text in [&interrupted, &applied] {
            assert!(text.contains("vault reload"), "{text}");
        }
    }

    #[test]
    fn an_interrupted_migration_can_be_finished_from_the_returned_plan_then_reloaded() {
        let (fixture, served, port, root) = start("cli-migrate-interrupt", Some("swap@2=fails"));
        std::fs::write(root.join(CONFIG), "[engine.old]\nlimit = 4\n").unwrap();
        let args = [ARGS, &["--format", "json"]].concat();
        let preview = cli(&fixture, port, &args, 0);
        let shown: Value = serde_json::from_slice(&preview.stdout).unwrap();
        let interrupted = cli(&fixture, port, &[&args[..], &["--yes"]].concat(), 6);
        let error = plan_error(&interrupted, "vault/plan-interrupted");
        let detail = &error["error"]["detail"];
        assert_eq!(detail["plan"], shown["report"]["plan"]);
        assert_eq!(detail["landed"], json!([CONFIG]));
        assert_eq!(detail["cause"]["kind"], "io_failure");
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), OLD);
        std::fs::write(
            fixture.sandbox.work_dir().join("recover.json"),
            detail["plan"].to_string(),
        )
        .unwrap();
        let finish = cli(
            &fixture,
            port,
            &["apply", "recover.json", "--yes", "--format", "jsonl"],
            0,
        );
        let answer: Value = serde_json::from_slice(&finish.stdout).unwrap();
        assert_eq!(answer["report"]["plan"], detail["plan"]);
        assert_eq!(
            answer["report"]["targets"],
            json!([
                {"path":CONFIG,"result":"found"}, {"path":SCHEMA,"result":"wrote"}
            ])
        );
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), NEW);
        let reload = cli(
            &fixture,
            port,
            &["-C", "notes", "vault", "reload", "--format", "json"],
            0,
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&reload.stdout).unwrap()["activated"],
            true
        );
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    /// **A schema edited after an approved migration matched, while it is still
    /// being staged, is refused as changed.** The refusal names its record and
    /// holds no plan, whose whole text would replace the edit.
    #[test]
    fn a_schema_edited_while_an_approved_migration_is_staged_is_refused_as_changed() {
        let (fixture, served, port, root) = start("cli-migrate-staging", Some("stage-sync=hold"));
        std::fs::write(root.join(CONFIG), "# keep\n[engine.old]\nlimit = 4\n").unwrap();
        let bearer = fixture.default_bearer();
        let ask = |approve: Option<&Value>| {
            let mode = if approve.is_some() {
                "apply"
            } else {
                "preview"
            };
            let mut body = json!({"vault": {"by": "name", "name": "notes"}, "mode": mode,
                                  "answer": "short"});
            if let Some(approve) = approve {
                body["approve"] = approve.clone();
            }
            json_of(&call::<norn_wire::MigrateParams>(
                port,
                &bearer,
                Verb::VaultMigrate,
                &body,
            ))
        };
        let review = &ask(None)["report"]["review"];
        assert!(review["approval"].is_string(), "{review}");
        let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
        let hits = fixture.sandbox.work_dir().join("hits");
        let edited = format!("{OLD}# edited meanwhile\n");
        let refused = std::thread::scope(|scope| {
            let write = scope.spawn(|| ask(Some(&review["approval"])));
            support::eventually("the first file to be staged", || {
                std::fs::read_to_string(&hits).is_ok_and(|hits| hits.contains("stage-sync"))
            });
            std::fs::write(root.join(SCHEMA), &edited).unwrap();
            drop(gate);
            write.join().unwrap()
        });
        assert_eq!(refused["code"], "vault/migration-refused", "{refused}");
        assert_eq!(refused["detail"]["file"], "schema");
        assert!(refused["record"]["id"].is_string(), "{refused}");
        assert_eq!(resolved_plan(&refused), None);
        assert_eq!(std::fs::read_to_string(root.join(SCHEMA)).unwrap(), edited);
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    #[test]
    fn losing_the_confirmation_reply_keeps_the_plan_and_never_reissues_the_write() {
        let (fixture, served, port, root) = start("cli-migrate-loss", Some("swap@1=hold"));
        let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
        let args = [ARGS, &["--timeout", "2s"]].concat();
        let (out, text) = terminal::terminal(&fixture, port, &args, false, 7, Some("y\r"), |_| {});
        assert!(out.is_empty());
        let plan: Value = text
            .lines()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or_else(|| panic!("missing recovery plan in {text}"));
        assert_eq!(plan["vault"]["by"], "resolved");
        assert_eq!(plan["transitions"][0]["path"], SCHEMA);
        assert!(text.contains("Do not repeat"), "{text}");
        drop(gate);
        support::eventually("the submitted migration to finish", || {
            std::fs::read_to_string(root.join(SCHEMA)).unwrap() == NEW
        });
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_draining_migration_reports_unknown_without_recommending_a_fresh_write() {
        let (fixture, mut served, port, _) = start("cli-migrate-drain", Some("swap@1=hold"));
        let lock = fixture.sandbox.work_dir().join("hold");
        let gate = support::hold_file_lock(&lock);
        let output = std::thread::scope(|scope| {
            let run = scope.spawn(|| {
                cli(
                    &fixture,
                    port,
                    &[
                        "vault", "migrate", "--vault", "notes", "--yes", "--format", "jsonl",
                    ],
                    7,
                )
            });
            support::wait_for_file_lock(&served, &lock);
            served.send(libc::SIGTERM);
            run.join().unwrap()
        });
        drop(gate);
        let failure = plan_error(&output, "serve/outcome-unknown");
        let message = failure["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("vault status") && !message.contains("send it again"),
            "{message}"
        );
        // A direct submission carries no resolved plan, so none is invented.
        assert_eq!(
            failure["error"]["detail"],
            json!({"code":"serve/outcome-unknown"})
        );
        assert_eq!(
            served
                .wait_within(std::time::Duration::from_secs(10))
                .0
                .code(),
            Some(0)
        );
    }

    /// A confirmed migration submits the previewed plan. When the host reports
    /// the outcome unknown, the machine error keeps the host's envelope and
    /// class and adds that plan where every exit-7 error carries it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_draining_confirmed_migration_carries_its_plan_in_the_host_envelope() {
        let (fixture, mut served, port, _) = start("cli-migrate-drain-plan", Some("swap@1=hold"));
        let lock = fixture.sandbox.work_dir().join("hold");
        let gate = support::hold_file_lock(&lock);
        let args = [ARGS, &["--format", "jsonl"]].concat();
        let (_, text) = std::thread::scope(|scope| {
            let run = scope
                .spawn(|| terminal::terminal(&fixture, port, &args, false, 7, Some("y\r"), |_| {}));
            support::wait_for_file_lock(&served, &lock);
            served.send(libc::SIGTERM);
            run.join().unwrap()
        });
        drop(gate);
        let lines: Vec<Value> = text
            .lines()
            // The terminal's control codes can precede a line's JSON.
            .filter_map(|line| serde_json::from_str(&line[line.find('{')?..]).ok())
            .collect();
        let preview = lines.iter().find(|line| line["report"]["plan"].is_object());
        let failure = lines
            .iter()
            .find(|line| line["error"].is_object())
            .unwrap_or_else(|| panic!("no error in {text}"));
        assert_eq!(failure["class"], "unavailable", "{text}");
        let error = failure["error"].as_object().unwrap();
        assert_eq!(
            error.keys().collect::<Vec<_>>(),
            ["code", "message", "detail"]
        );
        assert_eq!(error["code"], "serve/outcome-unknown");
        let detail = error["detail"].as_object().unwrap();
        assert_eq!(detail["code"], "serve/outcome-unknown");
        assert_eq!(detail.len(), 2, "{text}");
        assert_eq!(detail["plan"]["vault"]["by"], "resolved");
        assert_eq!(detail["plan"]["transitions"][0]["path"], SCHEMA);
        if let Some(preview) = preview {
            assert_eq!(detail["plan"], preview["report"]["plan"]);
        }
        served.wait_within(std::time::Duration::from_secs(10));
    }
}
