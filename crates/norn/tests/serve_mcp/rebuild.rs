//! `vault_rebuild` over both MCP revisions: a healthy vault rebuilt and
//! previewed, and the first use after a version change recovered by an
//! agent that inspects the regeneration a preview reports and approves
//! exactly that scope.

use std::path::Path;

use norn_wire::VaultName;
use serde_json::{Value, json};

use super::support::{Fixture, free_port};
use super::{Client, a_vault, host, notes};

const ENABLED: &str = "[engine.semantic]\nenabled = true\n";

/// A build before any this suite runs as.
const OLD: &str = "0.0.1+aaaaaaaa";

/// Call `vault_rebuild` until it is not refused `host/entry-held`, which it
/// meets while the host's own work on the vault winds down.
fn rebuilt(client: &mut Client, arguments: Value) -> Value {
    for _ in 0..200 {
        let result = client.call("vault_rebuild", arguments.clone());
        if result["structuredContent"]["error"]["detail"]["code"] != "host/entry-held" {
            return result;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the vault stayed held");
}

/// `find`'s arguments for every document of `notes`.
fn find_notes() -> Value {
    serde_json::to_value(norn_wire::FindParams::new(super::typed_notes())).unwrap()
}

/// Read `notes` until `find` answers it, and answer its document paths,
/// sorted.
fn found(client: &mut Client) -> Vec<String> {
    let mut last = Value::Null;
    for _ in 0..400 {
        let result = client.call("find", find_notes());
        if result["isError"] != true {
            let mut paths: Vec<String> = result["structuredContent"]["report"]["page"]["rows"]
                .as_array()
                .unwrap_or_else(|| panic!("no rows: {result}"))
                .iter()
                .map(|row| row["path"].as_str().unwrap().to_owned())
                .collect();
            paths.sort();
            return paths;
        }
        last = result;
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("notes never answered: {last}");
}

/// **A healthy vault is previewed and rebuilt over both revisions**: the
/// preview starts nothing and the tool is advertised as administrative and
/// destructive; the rebuild starts and the vault answers the same documents.
#[test]
fn a_healthy_vault_is_previewed_and_rebuilt_over_both_revisions() {
    let (fixture, served, port, bearer) = host("mcp-rebuild-healthy");
    let root = a_vault(&fixture, "notes");
    let mut legacy = Client::legacy(port, &bearer);
    let mut modern = Client::modern(port, &bearer);
    legacy.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    let before = found(&mut modern);
    for tools in [legacy.tools(), modern.tools()] {
        let tool = tools
            .iter()
            .find(|tool| tool["name"] == "vault_rebuild")
            .expect("vault_rebuild is a tool");
        assert_eq!(tool["annotations"]["destructiveHint"], true, "{tool}");
        assert_eq!(tool["annotations"]["readOnlyHint"], false, "{tool}");
    }
    let preview = legacy.call("vault_rebuild", json!({"vault": notes(), "dry_run": true}));
    assert_eq!(preview["structuredContent"]["started"], false, "{preview}");
    assert_eq!(preview["structuredContent"]["observe"], "vault_status");
    let started = rebuilt(&mut modern, json!({"vault": notes(), "dry_run": false}));
    assert_eq!(started["structuredContent"]["started"], true, "{started}");
    assert_eq!(found(&mut legacy), before);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Rewrite the ledger's `activated` builds to `build`.
fn activated_by(fixture: &Fixture, build: &str) {
    let ledger = fixture.dirs().config_dir().join("transitions.toml");
    let text = std::fs::read_to_string(&ledger).unwrap();
    let rewritten = text
        .lines()
        .map(|line| {
            if line.starts_with("activated = ") {
                format!("activated = \"{build}\"")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&ledger, rewritten + "\n").unwrap();
}

/// A sidecar written for a model this build does not embed with.
fn foreign_sidecar(derived: &Path) {
    use norn_embed::{Model, StubEmbedder};
    let sidecar = derived.join("semantic.sqlite3");
    norn_semantic::Engine::discard_at(&sidecar).unwrap();
    let embedder = StubEmbedder::with_model(
        Model::new("other", "9"),
        std::num::NonZeroUsize::new(8).unwrap(),
    )
    .unwrap();
    drop(norn_semantic::Engine::open(&sidecar, std::sync::Arc::new(embedder)).unwrap());
}

/// **An agent recovers the first use after a version change over both
/// revisions.** A read is withheld; a rebuild without approval is refused in
/// band, its regeneration named; the preview reports the approval, which a
/// revision other than the one that read it gives back; the vault then
/// serves the documents a build from zero serves.
#[test]
fn an_agent_recovers_a_withheld_vault_by_approving_the_scope_it_inspected() {
    let (fixture, served, port, bearer) = host("mcp-rebuild-recovers");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/config.toml"), ENABLED).unwrap();
    let mut legacy = Client::legacy(port, &bearer);
    legacy.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    let fresh = found(&mut legacy);
    assert_eq!(served.terminate().0.code(), Some(0));
    activated_by(&fixture, OLD);
    foreign_sidecar(
        &fixture
            .dirs()
            .derived_dir(&VaultName::new("notes").unwrap()),
    );

    let port = free_port();
    let (served, bearer) = fixture.serve_on(port);
    let mut legacy = Client::legacy(port, &bearer);
    let mut modern = Client::modern(port, &bearer);
    let withheld = legacy.call("find", find_notes());
    assert_eq!(
        withheld["structuredContent"]["error"]["detail"]["code"], "vault/transition-withheld",
        "{withheld}"
    );
    let declined = modern.call("vault_rebuild", json!({"vault": notes(), "dry_run": false}));
    assert_eq!(declined["isError"], true, "{declined}");
    let detail = &declined["structuredContent"]["error"]["detail"];
    assert_eq!(detail["code"], "vault/rebuild-refused");
    assert_eq!(detail["refused"]["kind"], "regeneration_unapproved");
    assert_eq!(declined["structuredContent"]["class"], "conflict");

    let preview = legacy.call("vault_rebuild", json!({"vault": notes(), "dry_run": true}));
    let report = &preview["structuredContent"];
    assert_eq!(report["reason"], "version_transition", "{report}");
    assert_eq!(report["vectors"], "regenerated");
    assert_eq!(
        report["regeneration"]["approval"], detail["refused"]["regeneration"]["approval"],
        "the refusal and the preview name one approval"
    );
    let approval = report["regeneration"]["approval"].clone();
    let started = rebuilt(
        &mut modern,
        json!({"vault": notes(), "dry_run": false, "approve_regeneration": approval}),
    );
    assert_eq!(started["structuredContent"]["started"], true, "{started}");
    assert_eq!(
        found(&mut legacy),
        fresh,
        "a build from zero answers the same"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
