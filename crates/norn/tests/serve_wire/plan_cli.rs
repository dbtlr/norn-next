//! Plan selection, approval and explicit recovery through the shipped CLI.
use super::cli::cli;
use super::*;

#[test]
fn set_without_input_returns_the_native_forecast_without_writing() {
    let (fixture, served, port, bearer) = host("cli-set", "");
    let root = a_vault(&fixture, "notes");
    let before = std::fs::read(root.join("alpha.md")).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let body = json!({
        "vault":address("notes"), "mode":"preview",
        "where":[{"op":"in","key":"status","values":["draft","review"]}],
        "changes":[{"change":"set","field":"status","value":"done"}]
    });
    let native = json_of(&call::<SetParams>(port, &bearer, Verb::Set, &body));
    assert_eq!(native["report"]["outcome"], "previewed", "{native}");
    for format in ["json", "jsonl"] {
        let output = cli(
            &fixture,
            port,
            &[
                "set",
                "--vault",
                "notes",
                "--where",
                "status=[draft, review]",
                "--set",
                "status=done",
                "--format",
                format,
            ],
            0,
        );
        assert!(output.stderr.is_empty(), "{}", output.stderr_text());
        assert_eq!(
            support::unapproved(serde_json::from_slice(&output.stdout).unwrap()),
            support::unapproved(native.clone())
        );
    }
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), before);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn direct_set_sends_one_write_and_keeps_text_and_json_distinct() {
    let (fixture, served, port, bearer) = host("cli-set-direct", "");
    let root = a_vault(&fixture, "notes");
    std::fs::write(
        root.join("alpha.md"),
        "---\nstatus: draft\nitems: [obsolete, two]\n---\n# Alpha\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "set",
        "alpha.md",
        "--set",
        "code=001",
        "--set-json",
        "done=true",
        "--push",
        r#"tags="three""#,
        "--push",
        r#"tags="four""#,
        "--pop",
        r#"items="obsolete""#,
        "--remove",
        "status",
        "--vault",
        "notes",
    ];
    let before = std::fs::read(root.join("alpha.md")).unwrap();
    let output = cli(&fixture, port, &[&args[..], &["--dry-run"]].concat(), 0);
    let text = output.stdout_text();
    assert_eq!(
        text,
        r#"Preview for notes. Nothing written.

  ~ set field     alpha.md      code: "001"
  ~ set field     alpha.md      done: true
  + append value  alpha.md      tags: "three"
  + append value  alpha.md      tags: "four"
  - remove value  alpha.md      items: "obsolete"
  - remove field  alpha.md      status

6 changes
"#
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), before);
    #[cfg(feature = "counters")]
    let counters = counted::counters(port, &bearer);
    let output = cli(
        &fixture,
        port,
        &[&args[..], &["--yes", "--format", "jsonl"]].concat(),
        0,
    );
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &counters,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        1
    );
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(answer["report"]["outcome"], "applied");
    assert_eq!(
        answer["report"]["targets"],
        json!([{"path":"alpha.md","result":"wrote"}])
    );
    let contents = std::fs::read_to_string(root.join("alpha.md")).unwrap();
    assert!(
        contents.contains("001")
            && contents.contains("done: true")
            && matches!((contents.find("three"), contents.find("four")), (Some(a), Some(b)) if a < b)
            && contents.contains("two")
            && !contents.contains("obsolete")
            && !contents.contains("status:"),
        "{contents}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn apply_preserves_the_returned_plan_including_map_order_number_types_and_registration() {
    let (fixture, served, port, bearer) = host("cli-plan", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = std::fs::read(root.join("alpha.md")).unwrap();
    let file = fixture.sandbox.work_dir().join("plan.json");
    for format in ["json", "jsonl"] {
        let output = cli(
            &fixture,
            port,
            &[
                "set",
                "alpha.md",
                "--set-json",
                r#"map={"z":3.0,"a":1}"#,
                "-C",
                root.to_str().unwrap(),
                "--format",
                format,
            ],
            0,
        );
        let preview: norn_wire::VaultAnswer<norn_wire::ApplyReport> =
            serde_json::from_slice(&output.stdout).unwrap();
        let norn_wire::ApplyReport::Previewed { plan, .. } = preview.report else {
            panic!("expected preview")
        };
        let text = serde_json::to_string(&plan).unwrap();
        assert!(text.contains(r#""map","value":{"z":3.0,"a":1}"#), "{text}");
        assert!(matches!(
            plan.vault,
            norn_wire::VaultAddress::Resolved { .. }
        ));
        std::fs::write(&file, text).unwrap();
    }
    let args = ["apply", "plan.json", "--format", "json"];
    let preview = cli(&fixture, port, &args, 0);
    let parsed: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(parsed["report"]["outcome"], "previewed");
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    cli(
        &fixture,
        port,
        &["apply", "plan.json", "--yes", "--vault", "elsewhere"],
        2,
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    let applied = cli(
        &fixture,
        port,
        &[
            "apply",
            "plan.json",
            "--yes",
            "--vault",
            "notes",
            "--format",
            "json",
        ],
        0,
    );
    let after: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(after["report"]["plan"], parsed["report"]["plan"]);
    assert_eq!(after["report"]["targets"][0]["result"], "wrote");
    assert_ne!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    let again = cli(&fixture, port, &["apply", "plan.json", "--yes"], 0);
    assert!(
        again.stdout_text().contains("already landed"),
        "{}",
        again.stdout_text()
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

const OVERFLOWING_PLAN: &str = r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[
        {"kind":"create_document","fields":{"path":"first.md","content":"first"}},
        {"kind":"set_frontmatter","fields":{"path":"alpha.md","field":"id","value":[{"n":18446744073709551617}]}}
    ]}"#;

#[test]
fn authored_json_overflow_is_a_usage_error_before_dispatch() {
    use norn_testkit::process::{Run, RunStatus};
    let (fixture, served, port, bearer) = host("cli-authored-json", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = std::fs::read(root.join("alpha.md")).unwrap();
    let plan = OVERFLOWING_PLAN;
    std::fs::write(fixture.sandbox.work_dir().join("bad.json"), plan).unwrap();
    let condition = r#"{"condition":"expected_value","path":"alpha.md","field":"status","expect":{"state":"present","value":-9223372036854775809}}"#;

    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    for mode in ["--dry-run", "--yes"] {
        for args in [
            &["set", "alpha.md", "--set-json", "id=18446744073709551616"][..],
            &["set", "alpha.md", "--push", "tags=[-9223372036854775809]"],
            &["set", "alpha.md", "--pop", "tags=9223372036854775808"],
            &["set", "alpha.md", "--set", "x=y", "--condition", condition],
            &["new", "--set-json", r#"data={"id":18446744073709551617}"#],
            &["apply", "bad.json"],
        ] {
            let out = cli(
                &fixture,
                port,
                &[args, &["--vault", "notes", mode]].concat(),
                2,
            );
            let error = out.stderr_text();
            assert!(
                error.contains("signed 64-bit") && error.contains("quote"),
                "{args:?}: {error}"
            );
        }
        let out = Run::new(&fixture.sandbox, "/bin/sh")
            .args([
                "-c",
                r#"printf '%s' "$1" | "$2" apply - --port "$3" "$4""#,
                "sh",
                plan,
            ])
            .arg(&fixture.binary)
            .arg(port.to_string())
            .arg(mode)
            .wait()
            .unwrap();
        assert_eq!(out.status, RunStatus::Exited(2), "{}", out.stderr_text());
        assert!(
            out.stderr_text().contains("signed 64-bit"),
            "{}",
            out.stderr_text()
        );
        assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
        assert!(!root.join("first.md").exists());
    }
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &before,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        0
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn authored_json_round_trips_through_a_preview_and_refuses_an_edited_resolved_plan() {
    let (fixture, served, port, bearer) = host("wire-authored-json", "");
    let root = a_vault(&fixture, "notes");
    let path = root.join("alpha.md");
    std::fs::write(&path, "# Alpha\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let preview = cli(
        &fixture,
        port,
        &[
            "set",
            "alpha.md",
            "--vault",
            "notes",
            "--dry-run",
            "--format",
            "json",
            "--set-json",
            "low=-9223372036854775808",
            "--set-json",
            "high=9223372036854775807",
            "--set-json",
            "zero=-0",
            "--set-json",
            "float=-0.0",
            "--set-json",
            "exponent=1e0",
            "--set-json",
            r#"id="18446744073709551617""#,
        ],
        0,
    );
    let answer: Value = serde_json::from_slice(&preview.stdout).unwrap();
    let plan = &answer["report"]["plan"];
    let values: Vec<_> = plan["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["fields"]["value"].to_string())
        .collect();
    assert_eq!(
        values,
        [
            "-9223372036854775808",
            "9223372036854775807",
            "0",
            "-0.0",
            "1.0",
            r#""18446744073709551617""#
        ]
    );
    let edited = plan
        .to_string()
        .replace(r#""18446744073709551617""#, "18446744073709551617");
    std::fs::write(fixture.sandbox.work_dir().join("edited.json"), &edited).unwrap();
    let set = r#""vault":{"by":"name","name":"notes"},"path":"alpha.md","changes":[
        {"change":"set","field":"a","value":0},
        {"change":"push","field":"ids","value":[18446744073709551616]}
    ]"#;
    let new = r#""vault":{"by":"name","name":"notes"},"fields":{"id":-9223372036854775809}"#;
    let authored = format!(r#""plan":{OVERFLOWING_PLAN}"#);
    let resolved = format!(r#""plan":{edited}"#);
    for (mode, flag) in [("preview", "--dry-run"), ("apply", "--yes")] {
        let error = cli(&fixture, port, &["apply", "edited.json", flag], 2).stderr_text();
        assert!(error.contains("signed 64-bit"), "{error}");
        for (verb, fields) in [
            ("set", set),
            ("new", new),
            ("apply", &authored),
            ("apply", &resolved),
        ] {
            let body = format!(r#"{{"mode":"{mode}",{fields}}}"#);
            let reply = exchange(
                port,
                "POST",
                &format!("/v1/wire/{verb}"),
                Some(&bearer),
                body.as_bytes(),
            );
            let message = reply.body_text();
            assert_eq!(
                (reply.status, reply.code().as_str()),
                (400, "serve/bad-request"),
                "{message}"
            );
            assert!(
                message.contains("signed 64-bit") && message.contains("quote"),
                "{message}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"# Alpha\n");
            assert!(!root.join("first.md").exists());
        }
    }
    let reply = call::<ApplyParams>(
        port,
        &bearer,
        Verb::Apply,
        &json!({"mode":"apply","plan":plan}),
    );
    assert_eq!(reply.status, 200, "{}", reply.body_text());
    assert_eq!(json_of(&reply)["report"]["plan"], *plan);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "---\nlow: -9223372036854775808\nhigh: 9223372036854775807\nzero: 0\nfloat: -0.0\nexponent: 1.0\nid: '18446744073709551617'\n---\n# Alpha\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn a_recovery_forecast_names_the_targets_already_at_their_after_state() {
    let (fixture, served, port, bearer) = host("cli-already-landed", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let write = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "notes",
            "alpha.md",
            "--set",
            "status=done",
            "--yes",
            "--format",
            "json",
        ],
        0,
    );
    let applied: Value = serde_json::from_slice(&write.stdout).unwrap();
    std::fs::write(
        fixture.sandbox.work_dir().join("done.json"),
        applied["report"]["plan"].to_string(),
    )
    .unwrap();
    let out = cli(
        &fixture,
        port,
        &["apply", "done.json", "--format", "json"],
        0,
    );
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["report"]["forecast"]["landed"], json!(["alpha.md"]));
    assert_eq!(answer["report"]["plan"], applied["report"]["plan"]);
    let out = cli(&fixture, port, &["apply", "done.json"], 0);
    assert_eq!(
        out.stdout_text(),
        "Preview for notes. Nothing written.\nNothing to change.\n\n    already landed  alpha.md\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[path = "plan_cli/terminal.rs"]
pub(super) mod terminal;

fn plan_error(output: &norn_testkit::process::Outcome, code: &str) -> Value {
    assert!(output.stdout.is_empty(), "{}", output.stdout_text());
    assert_eq!(
        output.stderr_text().lines().count(),
        1,
        "{}",
        output.stderr_text()
    );
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["error"]["code"], code, "{value}");
    value
}

#[test]
fn a_refusal_keeps_the_native_checks_and_a_force_preview_warns_without_writing() {
    let (fixture, served, port, bearer) = host("cli-plan-refusal", "[endpoint]\nbogus=1\n");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/schema.yaml"),
        "version: 1\ntags:\n  declared: [project]\n  undeclared: report\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = std::fs::read(root.join("alpha.md")).unwrap();
    let args = [
        "set",
        "--vault",
        "notes",
        "alpha.md",
        "--push",
        r#"tags="stray""#,
    ];
    let native = json_of(&call::<SetParams>(
        port,
        &bearer,
        Verb::Set,
        &json!({
            "vault":address("notes"),"mode":"preview","path":"alpha.md",
            "changes":[{"change":"push","field":"tags","value":"stray"}]
        }),
    ));
    for format in ["json", "jsonl"] {
        let out = cli(
            &fixture,
            port,
            &[&args[..], &["--format", format]].concat(),
            22,
        );
        let refusal = plan_error(&out, "vault/plan-refused");
        assert_eq!(refusal, json!({"error":native,"class":"conflict"}));
        let out = cli(
            &fixture,
            port,
            &[&args[..], &["--format", format, "--force"]].concat(),
            0,
        );
        let warning: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(warning["type"], "warning");
        let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            answer["report"]["forecast"]["forced"][0]["path"],
            "alpha.md"
        );
    }
    let refusal = cli(&fixture, port, &args, 22).stderr_text();
    assert!(
        refusal.contains("stray") && refusal.contains("alpha.md"),
        "{refusal}"
    );
    let preview = cli(&fixture, port, &[&args[..], &["--force"]].concat(), 0).stdout_text();
    assert!(
        preview.contains("Warning") && preview.contains("stray"),
        "{preview}"
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn author_conditions_are_host_checks_and_bad_input_stops_before_dispatch() {
    let (fixture, served, port, bearer) = host("cli-author-conditions", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = std::fs::read(root.join("alpha.md")).unwrap();
    let args = [
        "set",
        "--vault",
        "notes",
        "alpha.md",
        "--set",
        "status=done",
        "--yes",
    ];
    let condition = r#"{"condition":"expected_value","path":"alpha.md","field":"status","expect":{"state":"present","value":"edited"}}"#;
    let out = cli(
        &fixture,
        port,
        &[&args[..], &["--condition", condition, "--format", "json"]].concat(),
        22,
    );
    let refused = plan_error(&out, "vault/plan-refused");
    assert_eq!(
        refused["error"]["detail"]["unresolved"][0]["operation"]["conditions"][0]["field"],
        "status"
    );
    let plan_path = fixture.sandbox.work_dir().join("bad.json");
    std::fs::write(&plan_path,r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[],"extra":true}"#).unwrap();
    #[cfg(feature = "counters")]
    let before = counted::counters(port, &bearer);
    for invalid in [
        &["set", "--set", "a=b"][..],
        &["set", "alpha.md"],
        &["set", "alpha.md", "--set", "bad"],
        &[
            "set",
            "--vault",
            "notes",
            "alpha.md",
            "--remove",
            "status",
            "--set",
            "status=done",
            "--yes",
        ],
        &["set", "alpha.md", "--set", "id=text", "--set-json", "id=1"],
        &["set", "alpha.md", "--push", "tags=1", "--pop", "tags=1"],
        &["set", "alpha.md", "--set-json", "id=001"],
        &["set", "alpha.md", "--set", "a=b", "--where", "a=b"],
        &["set", "--where", "key=[]", "--set", "a=b"],
        &["set", "alpha.md", "--set", "a=b", "--yes", "--dry-run"],
        &["set", "alpha.md", "--set", "a=b", "--condition", "bad"],
        &["apply", "bad.json", "--yes"],
        &["apply", "bad.json", "--yes", "--dry-run"],
    ] {
        let out = cli(
            &fixture,
            port,
            &[invalid, &["--format", "jsonl"]].concat(),
            2,
        );
        assert_eq!(
            out.stderr_text().lines().count(),
            1,
            "{}",
            out.stderr_text()
        );
    }
    #[cfg(feature = "counters")]
    assert_eq!(
        counted::delta(
            &before,
            &counted::counters(port, &bearer),
            "serve.dispatches"
        ),
        0
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn caller_recovers_an_interrupted_apply_and_finishes_only_what_remains() {
    let (fixture, served, port, bearer) = host("cli-interrupted", "");
    let root = a_vault(&fixture, "notes");
    let locked = root.join("locked");
    std::fs::create_dir(&locked).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let authored = json!({"plan":"operations","vault":address("notes"),"operations":[
        {"kind":"create_document","fields":{"path":"first.md","content":"# First\n"}},
        {"kind":"create_document","fields":{"path":"locked/second.md","content":"# Second\n"}}
    ]});
    let file = fixture.sandbox.work_dir().join("write.json");
    std::fs::write(&file, authored.to_string()).unwrap();
    let args = ["apply", "write.json", "--yes", "--format", "jsonl"];
    let preview = cli(
        &fixture,
        port,
        &["apply", "write.json", "--dry-run", "--format", "json"],
        0,
    );
    let expected: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert!(!root.join("first.md").exists());
    set_mode(&locked, 0o555);
    let partial = cli(&fixture, port, &args, 6);
    set_mode(&locked, 0o755);
    let error = plan_error(&partial, "vault/plan-interrupted");
    assert_eq!(error["class"], "unavailable");
    let detail = &error["error"]["detail"];
    assert_eq!(detail["plan"], expected["report"]["plan"]);
    assert_eq!(detail["landed"], json!(["first.md"]));
    assert_eq!(detail["cause"]["kind"], "io_failure");
    assert_eq!(std::fs::read(root.join("first.md")).unwrap(), b"# First\n");
    assert!(!locked.join("second.md").exists());

    std::fs::write(&file, detail["plan"].to_string()).unwrap();
    let preview = cli(&fixture, port, &["apply", "write.json", "--dry-run"], 0).stdout_text();
    assert!(
        preview.contains("\n\nOriginal operations\n  + create document  first.md ")
            && preview.contains("\n    already landed   first.md\n")
            && preview.contains("\n    pending          locked/second.md\n"),
        "{preview}"
    );
    let applied = cli(&fixture, port, &args, 0);
    let answer: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(answer["report"]["plan"], detail["plan"]);
    assert_eq!(
        answer["report"]["targets"],
        json!([
            {"path":"first.md","result":"found"},
            {"path":"locked/second.md","result":"wrote"}
        ])
    );
    assert_eq!(
        std::fs::read(locked.join("second.md")).unwrap(),
        b"# Second\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(feature = "induced-failure")]
#[path = "plan_cli/loss.rs"]
mod loss;

#[test]
fn apply_reads_the_plan_under_the_command_directory_and_keeps_its_address() {
    let (fixture, served, port, bearer) = host("cli-plan-directory", "");
    let cwd = fixture.sandbox.work_dir();
    let notes = a_vault(&fixture, "notes");
    let other = a_vault(&fixture, "other");
    let plan = |name| {
        json!({"plan":"operations","vault":address(name),"operations":[
            {"kind":"create_document","fields":{"path":"new.md","content":"# New\n"}}
        ]})
        .to_string()
    };
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    assert_eq!(register(port, &bearer, "other", &other).status, 200);
    std::fs::write(cwd.join("change.json"), plan("notes")).unwrap();
    std::fs::write(other.join("change.json"), plan("other")).unwrap();
    cli(
        &fixture,
        port,
        &["-C", "other", "apply", "change.json", "--yes"],
        0,
    );
    assert!(!notes.join("new.md").exists());
    assert_eq!(
        std::fs::read_to_string(other.join("new.md")).unwrap(),
        "# New\n"
    );

    // A plan file can live outside the vault it addresses.
    std::fs::write(other.join("only-here.json"), plan("notes")).unwrap();
    cli(
        &fixture,
        port,
        &["apply", "only-here.json", "-C", "other", "--yes"],
        0,
    );
    assert_eq!(
        std::fs::read_to_string(notes.join("new.md")).unwrap(),
        "# New\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn stdin_supplies_a_plan_without_conferring_approval() {
    use norn_testkit::process::Run;
    let (fixture, served, port, bearer) = host("cli-apply-stdin", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let plan = json!({"plan":"operations","vault":address("notes"),"operations":[
        {"kind":"create_document","fields":{"path":"new.md","content":"# New\n"}}
    ]});
    let out = Run::new(&fixture.sandbox, "/bin/sh")
        .args([
            "-c",
            r#"printf '%s' "$1" | "$2" apply - --port "$3" --format json"#,
            "sh",
            &plan.to_string(),
        ])
        .arg(&fixture.binary)
        .arg(port.to_string())
        .wait()
        .unwrap();
    out.assert_success();
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(answer["report"]["outcome"], "previewed");
    assert!(!root.join("new.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn set_uses_find_resolution_and_never_broadens_an_unmatched_filter() {
    let (fixture, served, port, bearer) = host("cli-filter-set", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = std::fs::read(root.join("alpha.md")).unwrap();
    let output = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "notes",
            "--resolves",
            "Alpha",
            "--set",
            "flag=x",
            "--format",
            "json",
        ],
        0,
    );
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let transitions = answer["report"]["plan"]["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 1);
    assert_eq!(transitions[0]["path"], "alpha.md");
    let out = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "notes",
            "--where",
            "status=[missing]",
            "--set",
            "flag=x",
            "--yes",
            "--format",
            "jsonl",
        ],
        22,
    );
    let error = plan_error(&out, "vault/plan-refused");
    assert_eq!(error["error"]["detail"]["plan"]["operations"], json!([]));
    let human = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "notes",
            "--where",
            "status=[missing]",
            "--set",
            "flag=x",
        ],
        22,
    )
    .stderr_text();
    assert!(
        human.contains("no document matches")
            && !human.contains("fresh proposal")
            && !human.contains("Save the JSON")
            && !human.contains("apply plan.json"),
        "{human}"
    );
    assert_eq!(
        error["error"]["detail"]["unresolved"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    let help = cli(&fixture, port, &["set", "--help"], 0).stdout_text();
    assert!(
        help.contains("--resolves") && !help.contains("(find only)"),
        "{help}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn apply_returns_the_root_or_shape_refusal_without_replanning() {
    let (fixture, served, port, bearer) = host("cli-root-condition", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let original = std::fs::read(root.join("alpha.md")).unwrap();
    let preview = cli(
        &fixture,
        port,
        &[
            "set",
            "--vault",
            "notes",
            "alpha.md",
            "--set",
            "status=done",
            "--format",
            "json",
        ],
        0,
    );
    let report: Value = serde_json::from_slice(&preview.stdout).unwrap();
    let file = fixture.sandbox.work_dir().join("stale.json");
    for (key, invalid, code, exit) in [
        (
            "root",
            json!("00000000000000000000000000000000"),
            "vault/root-changed",
            22,
        ),
        ("transitions", json!([]), "request/plan-invalid", 2),
    ] {
        let mut stale = report["report"]["plan"].clone();
        stale[key] = invalid;
        std::fs::write(&file, stale.to_string()).unwrap();
        let mut native = json_of(&call::<ApplyParams>(
            port,
            &bearer,
            Verb::Apply,
            &json!({"mode":"apply","plan":stale}),
        ));
        let out = cli(
            &fixture,
            port,
            &["apply", "stale.json", "--yes", "--format", "json"],
            exit,
        );
        let mut error = plan_error(&out, code);
        // Two requests are two records, and the answers agree on the rest.
        let named = |refusal: &mut Value| refusal["record"].take()["id"].clone();
        assert_ne!(named(&mut error["error"]), named(&mut native));
        assert_eq!(error["error"], native);
        assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), original);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[path = "plan_cli/depth.rs"]
mod depth;

#[path = "plan_cli/documents.rs"]
mod documents;

#[path = "plan_cli/links.rs"]
mod links;

#[path = "plan_cli/repair.rs"]
mod repair;
#[path = "plan_cli/skipped.rs"]
mod skipped;

#[path = "plan_cli/match_set.rs"]
mod match_set;

#[path = "plan_cli/migrate.rs"]
mod migrate;

#[path = "plan_cli/init.rs"]
mod init;

#[path = "plan_cli/excluded.rs"]
mod excluded;

#[path = "plan_cli/exempt.rs"]
mod exempt;

#[path = "plan_cli/yaml.rs"]
mod yaml;
