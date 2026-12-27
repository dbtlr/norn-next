//! A schema exclusion over the CLI and MCP: no preview or apply — explicit,
//! filtered, cascading, folder-wide or stale in either direction — alters a
//! file the schema keeps out of the vault, and nothing is created or moved
//! into such a place.
use super::super::read_cli::{mcp, mcp_preview};
use super::*;
use norn_testkit::process::RunStatus;

use std::collections::BTreeMap;

use norn_testkit::process::{Outcome, Run};

const EXCLUDING: &str = "version: 1\npaths:\n  exclude: [\"archive/**\", \"folder/private/**\"]\n";
const INCLUDING: &str = "version: 1\n";

/// The files the schema keeps out of the vault.
const EXCLUDED: [&str; 3] = [
    "archive/target.md",
    "archive/photo.png",
    "folder/private/secret.md",
];

fn excluded_vault(fixture: &Fixture) -> PathBuf {
    let root = fixture.sandbox.work_dir().join("notes");
    for (path, bytes) in [
        ("hub.md", "---\nstatus: draft\n---\n# Hub\n[[target]]\n"),
        ("target.md", "---\nstatus: draft\n---\n# Target\n"),
        (
            "archive/target.md",
            "---\nstatus: draft\n---\n# Archived\n[[target]] [[hub]]\n",
        ),
        ("archive/photo.png", "png"),
        (
            "folder/inner.md",
            "---\nstatus: draft\n---\n# Inner\n[[target]]\n",
        ),
        (
            "folder/private/secret.md",
            "---\nstatus: draft\n---\n# Secret\n[[target]] [[inner]]\n",
        ),
        (".norn/schema.yaml", EXCLUDING),
    ] {
        let at = root.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    root
}

fn excluded_bytes(root: &Path) -> BTreeMap<&'static str, Vec<u8>> {
    EXCLUDED
        .into_iter()
        .map(|path| (path, std::fs::read(root.join(path)).unwrap()))
        .collect()
}

/// The CLI's answer whatever it exits with.
fn run(fixture: &Fixture, port: u16, args: &[&str]) -> Outcome {
    Run::new(&fixture.sandbox, &fixture.binary)
        .args([
            "--port",
            &port.to_string(),
            "--vault",
            "notes",
            "--format",
            "json",
        ])
        .args(args)
        .wait()
        .unwrap()
}

fn reload(port: u16, bearer: &str) {
    let reply = call::<ReloadParams>(
        port,
        bearer,
        Verb::VaultReload,
        &json!({"vault":address("notes"),"dry_run":false}),
    );
    assert_eq!(reply.status, 200, "{}", reply.body_text());
}

/// Every surface refuses `cli` and the MCP tool `tool` over `arguments`,
/// naming the exclusion, and writes nothing.
fn refused_everywhere(
    fixture: &Fixture,
    port: u16,
    bearer: &str,
    cli: &[&str],
    tool: &str,
    arguments: &Value,
) {
    for flag in ["--dry-run", "--yes"] {
        let out = run(fixture, port, &[cli, &[flag]].concat());
        assert_ne!(
            out.status,
            RunStatus::Exited(0),
            "{cli:?} {flag}: {}",
            out.stdout_text()
        );
        let said = format!("{}{}", out.stdout_text(), out.stderr_text());
        assert!(said.contains("paths.exclude"), "{cli:?} {flag}: {said}");
    }
    let asked = json!({"action":tool,"arguments":arguments});
    for (tool, arguments) in [("preview", &asked), (tool, arguments)] {
        let answer = mcp(port, bearer, tool, arguments).to_string();
        assert!(answer.contains("paths.exclude"), "{tool}: {answer}");
    }
}

#[test]
fn no_plan_alters_an_excluded_file_or_lands_in_an_excluded_place() {
    let (fixture, served, port, bearer) = host("cli-excluded", "");
    let root = excluded_vault(&fixture);
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let before = excluded_bytes(&root);
    let notes = address("notes");

    // Explicit operations naming an excluded file, or an excluded place as
    // the destination, are refused on every surface.
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &["set", "archive/target.md", "--set", "status=done"],
        "set",
        &json!({"vault":notes,"path":"archive/target.md",
            "changes":[{"change":"set","field":"status","value":"done"}]}),
    );
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &["move", "hub.md", "archive/hub.md"],
        "move",
        &json!({"vault":notes,"from":"hub.md","to":"archive/hub.md"}),
    );
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &["new", "archive/new.md", "--content", "# New"],
        "new",
        &json!({"vault":notes,"path":"archive/new.md","content":"# New"}),
    );
    refused_everywhere(
        &fixture,
        port,
        &bearer,
        &["move", "folder", "archive/folder"],
        "move",
        &json!({"vault":notes,"from":"folder","to":"archive/folder"}),
    );
    assert!(!root.join("archive/new.md").exists());
    assert!(!root.join("archive/hub.md").exists());
    assert_eq!(excluded_bytes(&root), before);

    // A filtered write selects from the vault, which holds no excluded file.
    let out = run(
        &fixture,
        port,
        &[
            "set",
            "--where",
            "status=draft",
            "--set",
            "status=done",
            "--yes",
        ],
    );
    assert!(
        (out.status == RunStatus::Exited(0)),
        "{}",
        out.stderr_text()
    );
    assert!(
        std::fs::read_to_string(root.join("hub.md"))
            .unwrap()
            .contains("status: done")
    );
    assert_eq!(excluded_bytes(&root), before);

    // A rename cascades into every included linker and no excluded one.
    let moved = mcp(
        port,
        &bearer,
        "move",
        &json!({"vault":notes,"from":"target.md","to":"renamed.md"}),
    );
    assert_eq!(moved["report"]["outcome"], "written", "{moved}");
    assert!(
        std::fs::read_to_string(root.join("hub.md"))
            .unwrap()
            .contains("[[renamed]]")
    );
    assert_eq!(excluded_bytes(&root), before);

    // A folder move takes the included documents and leaves the excluded
    // place where it stands.
    let out = run(&fixture, port, &["move", "folder", "moved", "--yes"]);
    assert!(
        (out.status == RunStatus::Exited(0)),
        "{}",
        out.stderr_text()
    );
    assert!(root.join("moved/inner.md").exists());
    assert!(!root.join("folder/inner.md").exists());
    assert_eq!(excluded_bytes(&root), before);

    // A plan made under the exclusion, applied after a reload drops it,
    // writes only what it was approved for.
    let preview = mcp_preview(
        port,
        &bearer,
        "set",
        &json!({"vault":notes,"where":[{"op":"eq","key":"status","value":"done"}],
            "changes":[{"change":"set","field":"status","value":"review"}]}),
    );
    let narrow = preview["report"]["plan"].clone();
    assert!(!narrow.to_string().contains("archive/"), "{narrow}");
    std::fs::write(root.join(".norn/schema.yaml"), INCLUDING).unwrap();
    reload(port, &bearer);
    let _ = mcp(port, &bearer, "apply", &json!({"plan":narrow}));
    assert_eq!(excluded_bytes(&root), before);

    // Plans made while the place was in the vault, applied after a reload
    // excludes it again, are refused and write nothing.
    let set = mcp_preview(
        port,
        &bearer,
        "set",
        &json!({"vault":notes,"path":"archive/target.md",
            "changes":[{"change":"set","field":"status","value":"done"}]}),
    );
    let into = mcp_preview(
        port,
        &bearer,
        "move",
        &json!({"vault":notes,"from":"hub.md","to":"archive/hub.md"}),
    );
    let (set, into) = (
        set["report"]["plan"].clone(),
        into["report"]["plan"].clone(),
    );
    assert!(set.is_object() && into.is_object(), "{set} {into}");
    std::fs::write(root.join(".norn/schema.yaml"), EXCLUDING).unwrap();
    reload(port, &bearer);
    let saved = fixture.sandbox.work_dir().join("stale.json");
    for plan in [&set, &into] {
        std::fs::write(&saved, plan.to_string()).unwrap();
        let out = run(&fixture, port, &["apply", saved.to_str().unwrap(), "--yes"]);
        assert!(
            !(out.status == RunStatus::Exited(0)),
            "{}",
            out.stdout_text()
        );
        let answer = mcp(port, &bearer, "apply", &json!({"plan":plan})).to_string();
        assert!(answer.contains("\"error\""), "{answer}");
    }
    assert!(!root.join("archive/hub.md").exists());
    assert!(root.join("hub.md").exists());
    assert_eq!(excluded_bytes(&root), before);
    assert_eq!(served.terminate().0.code(), Some(0));
}
