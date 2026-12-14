//! The name a host suggests registering under reaches a native wire client and
//! an MCP client as the same typed value, carried in the host's own answer:
//! neither client lists the registry to find a free name.

use norn_wire::{ErrorDetail, ErrorEnvelope, ResolveReport, VaultName};
use serde_json::{Value, json};

use super::support::exchange;
use super::{Client, host};

/// The first object anywhere in `value` tagged with an `outcome` of `none`,
/// read as the resolution it is.
fn resolution(value: &Value) -> Option<ResolveReport> {
    match value {
        Value::Object(map) if map.get("outcome") == Some(&json!("none")) => {
            serde_json::from_value(value.clone()).ok()
        }
        Value::Object(map) => map.values().find_map(resolution),
        Value::Array(items) => items.iter().find_map(resolution),
        _ => None,
    }
}

fn suggested_name(report: ResolveReport) -> VaultName {
    match report {
        ResolveReport::None { suggested_name, .. } => suggested_name,
        other => panic!("an unregistered directory resolved to {other:?}"),
    }
}

/// The `host/already-served` suggestion an envelope carries.
fn refused_with(envelope: Value) -> VaultName {
    let envelope: ErrorEnvelope = serde_json::from_value(envelope.clone())
        .unwrap_or_else(|error| panic!("not an envelope: {error}: {envelope}"));
    match envelope.detail() {
        ErrorDetail::AlreadyServed { suggested_name, .. } => suggested_name
            .clone()
            .expect("a different root keeps its suggestion"),
        other => panic!("refused with {other:?}"),
    }
}

/// Whether an envelope is `host/already-served` carrying no suggestion.
fn repeat_without_suggestion(envelope: &Value) -> bool {
    let envelope: ErrorEnvelope = serde_json::from_value(envelope.clone()).unwrap();
    matches!(
        envelope.detail(),
        ErrorDetail::AlreadyServed {
            suggested_name: None,
            ..
        }
    ) && !envelope_text(&envelope).contains("suggested_name")
}

fn envelope_text(envelope: &ErrorEnvelope) -> String {
    serde_json::to_string(envelope).unwrap()
}

/// An unregistered directory's resolution and a register refused over a taken
/// name carry one suggestion to a native wire client and to an MCP client.
#[test]
fn native_wire_and_mcp_clients_read_one_suggestion_from_the_host() {
    let (fixture, _served, port, bearer) = host("serve-mcp-registration-name");
    let taken = fixture.sandbox.work_dir().join("taken");
    let mine = fixture.sandbox.work_dir().join("My Notes");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::create_dir_all(&mine).unwrap();
    let native = |verb: &str, body: Value| {
        let reply = exchange(
            port,
            "POST",
            &format!("/v1/wire/{verb}"),
            Some(&bearer),
            &serde_json::to_vec(&body).unwrap(),
        );
        let value: Value = serde_json::from_slice(&reply.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", reply.body_text()));
        (reply.status, value)
    };
    let mut mcp = Client::modern(port, &bearer);

    let (status, registered) = native(
        "vault_register",
        json!({"registration": {"name": "my-notes", "root": taken}}),
    );
    assert_eq!(status, 200, "{registered}");

    let (status, over_wire) = native("vault_resolve", json!({"directory": mine}));
    assert_eq!(status, 200, "{over_wire}");
    let over_mcp = mcp.call("vault_resolve", json!({"directory": mine}));
    let wire_suggestion =
        suggested_name(resolution(&over_wire).unwrap_or_else(|| panic!("{over_wire}")));
    let mcp_suggestion =
        suggested_name(resolution(&over_mcp).unwrap_or_else(|| panic!("{over_mcp}")));
    assert_eq!(wire_suggestion, VaultName::new("my-notes-2").unwrap());
    assert_eq!(mcp_suggestion, wire_suggestion);

    let conflict = json!({"registration": {"name": "my-notes", "root": mine}});
    let (status, refused) = native("vault_register", conflict.clone());
    assert_eq!(status, 409, "{refused}");
    let over_mcp = mcp.call("vault_register", conflict);
    assert_eq!(over_mcp["isError"], true, "{over_mcp}");
    assert_eq!(refused_with(refused), wire_suggestion);
    assert_eq!(
        refused_with(over_mcp["structuredContent"]["error"].clone()),
        wire_suggestion,
        "the conflict suggests what the resolution did, on both surfaces"
    );

    // An exact repeat is the same refusal with no suggestion, on both surfaces.
    let repeat = json!({"registration": {"name": "my-notes", "root": taken}});
    let (status, refused) = native("vault_register", repeat.clone());
    assert_eq!(status, 409, "{refused}");
    assert!(repeat_without_suggestion(&refused), "{refused}");
    let over_mcp = mcp.call("vault_register", repeat);
    assert_eq!(over_mcp["isError"], true, "{over_mcp}");
    assert!(
        repeat_without_suggestion(&over_mcp["structuredContent"]["error"]),
        "{over_mcp}"
    );
}
