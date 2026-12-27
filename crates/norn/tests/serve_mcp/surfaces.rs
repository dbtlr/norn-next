//! The two client surfaces, the command line and MCP, held to the wire
//! registry: every served verb has its command and, but for the four
//! native-only verbs, its tool; the differences between the surfaces
//! are the named ones and no others. The token verbs are neither listed nor
//! callable through the stdio bridge in either revision.
use std::io::Write;
use std::process::{Command, Stdio};

use norn_mcp::{NATIVE_ONLY, ToolList};

use super::*;
use crate::support::cli_graph::{Graph, LOCAL_COMMANDS, cli_path_of, expected_cli_paths};

/// The tool names the pure derivation gives for every verb the registry
/// lists: each served verb's tool but the native-only ones, then the one
/// preview and MCP help.
fn derived_tool_names() -> Vec<String> {
    ToolList::derive(Verb::ALL)
        .expect("the registry derives its tools")
        .tools
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

/// **Capability parity, derived from the registry.** The served verbs come
/// from `Verb::ALL`; the command graph from the binary's help; the MCP tools
/// from a live host in both revisions. Then:
///
/// - the commands are the served verbs' commands plus the local ones
///   (`mcp`, `completions` and `manpage`), with `doctor` the composite
///   whose registry half is the `doctor_registry` verb, and `serve` the host
///   entry whose `--prepare` is `transition_prepare`;
/// - the tools are MCP help, `preview` and the served verbs' tools, less the
///   names `norn_mcp::NATIVE_ONLY` holds, which have commands
///   (`transition_prepare`'s is `serve --prepare`, `vault_set_audit`'s is
///   `vault set`, `vault_recover_audit`'s `doctor --recover-audit`,
///   `audit_export`'s `audit export` and `audit_purge`'s `audit purge`);
/// - a verb that takes a mode has `--dry-run` and `--yes` on its command and
///   is an `action` of `preview`, the two spellings of one choice; no other
///   verb has either, except `vault reload`, whose `--dry-run` validates.
#[test]
fn the_cli_and_the_mcp_tools_follow_the_wire_registry_with_only_the_named_differences() {
    let (fixture, served, port, bearer) = host("surfaces-parity");
    let graph = Graph::read(&fixture);

    // Commands against verbs.
    let local = LOCAL_COMMANDS;
    let commands: Vec<String> = graph.paths();
    let mut served_commands: Vec<String> = Verb::ALL.into_iter().map(cli_path_of).collect();
    served_commands.sort();
    // `vault set` answers two verbs.
    served_commands.dedup();
    let without_local: Vec<String> = commands
        .iter()
        .filter(|path| !local.contains(&path.as_str()))
        .cloned()
        .collect();
    assert_eq!(
        without_local, served_commands,
        "a command has no verb, or a verb no command"
    );
    assert_eq!(commands, expected_cli_paths());
    assert_eq!(cli_path_of(Verb::DoctorRegistry), "doctor");

    // Tools against verbs, in both revisions.
    let mut expected: Vec<String> = Vec::new();
    for verb in Verb::ALL {
        if NATIVE_ONLY.contains(&verb) {
            continue;
        }
        expected.push(verb.as_str().to_owned());
    }
    expected.extend(["preview".to_owned(), "help".to_owned()]);
    assert_eq!(derived_tool_names(), expected, "the derivation");
    let listed = Client::legacy(port, &bearer).tools();
    let preview = listed.iter().find(|tool| tool["name"] == "preview");
    let actions = &preview.unwrap()["inputSchema"]["properties"]["action"]["enum"];
    let legacy = names(&listed);
    let modern = names(&Client::modern(port, &bearer).tools());
    assert_eq!(legacy, expected, "the live list, 2025-11-25");
    assert_eq!(modern, expected, "the live list, 2026-07-28");
    assert!(
        legacy.contains(&"doctor_registry".to_owned()) && !legacy.contains(&"doctor".to_owned()),
        "the doctor composite is a command; its registry half is the tool"
    );
    for local in local {
        assert!(!legacy.contains(&local.to_owned()), "{local} is no tool");
    }

    // The exception is exactly the named verbs, which keep their
    // commands: every other served verb, the registry's administrative ones
    // included, is a tool.
    assert_eq!(
        NATIVE_ONLY.map(|verb| verb.as_str()),
        [
            "token_add",
            "token_list",
            "token_revoke",
            "transition_prepare",
            "vault_set_audit",
            "vault_recover_audit",
            "audit_export",
            "audit_purge",
        ]
    );
    for verb in Verb::ALL {
        let is_tool = legacy.contains(&verb.as_str().to_owned());
        assert_eq!(
            is_tool,
            !NATIVE_ONLY.contains(&verb),
            "`{verb}`: only the named native-only verbs are exempt from being a tool"
        );
        assert!(
            graph.commands.contains_key(&cli_path_of(verb)),
            "`{verb}` has no command"
        );
    }

    // The two spellings of a mode.
    for verb in Verb::ALL {
        let options = &graph.commands[&cli_path_of(verb)].options;
        let has = |name: &str| options.iter().any(|option| option == name);
        let previewed = actions.as_array().unwrap().contains(&json!(verb.as_str()));
        if verb.takes_mode() {
            assert!(
                has("dry-run") && has("yes") && previewed,
                "`{verb}` takes a mode: --dry-run, --yes and a preview: {options:?}"
            );
        } else {
            assert!(
                !has("yes") && !previewed,
                "`{verb}` takes no mode: {options:?}"
            );
            assert_eq!(
                has("dry-run"),
                matches!(verb, Verb::VaultReload | Verb::VaultRebuild),
                "`{verb}`: only `vault reload` and `vault rebuild` have a --dry-run that is not \
                 a mode"
            );
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// `norn --port PORT mcp` with `lines` written to stdin and then closed: the
/// frames it wrote, in order, and whether it exited 0 with nothing on stderr.
fn through_the_bridge(fixture: &Fixture, port: u16, lines: &[Value]) -> Vec<Value> {
    let mut child = Command::new(&fixture.binary)
        .args(["--port", &port.to_string(), "mcp"])
        .env_clear()
        .envs(fixture.sandbox.environment())
        .current_dir(fixture.sandbox.work_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("starting norn mcp");
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).expect("a frame is JSON"))
        .collect()
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn modern_rpc(id: u64, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    rpc(id, method, params)
}

/// **Through the stdio bridge, the native-only verbs are not tools in either
/// revision.** `tools/list` omits `token_add`, `token_list`, `token_revoke`,
/// `transition_prepare`, `vault_set_audit`, `vault_recover_audit`, `audit_export` and `audit_purge` and lists the very tools the registry derives, and a
/// `tools/call` of each is refused as an unknown tool (`-32602`) with no
/// token change. The same host serves the verbs on the native route the CLI
/// uses. (HTTP `/mcp`: `the_token_commands_are_neither_listed_nor_callable_over_mcp`;
/// the bridge in 2025-11-25 beside direct `/mcp`:
/// `the_bridge_forwards_both_revisions_and_answers_as_mcp_does`; the CLI on the
/// native route: `token_commands_add_list_and_revoke_and_a_revocation_holds_from_the_next_request`.)
#[test]
fn the_token_verbs_are_unknown_tools_through_the_stdio_bridge_in_both_revisions() {
    let (fixture, served, port, bearer) = host("surfaces-stdio-tokens");
    let calls = [
        ("token_add", json!({"label": "agent"})),
        ("token_list", json!({})),
        ("token_revoke", json!({"label": "default"})),
        (
            "transition_prepare",
            json!({"target": "0.0.1+a", "registrations": []}),
        ),
        (
            "vault_set_audit",
            json!({"name": "notes", "detail": {"change": "set", "value": "full"},
                   "max_age_days": {"change": "keep"}}),
        ),
        (
            "vault_recover_audit",
            json!({"name": "notes", "recovery": {"mode": "recover"}}),
        ),
        (
            "audit_export",
            json!({"begin": {"history": "01".repeat(16)}}),
        ),
        ("audit_purge", json!({"history": "01".repeat(16)})),
    ];
    let modern_list = 3 + calls.len() as u64;
    let mut lines = vec![
        rpc(
            1,
            "initialize",
            json!({"protocolVersion": LEGACY, "capabilities": {},
                   "clientInfo": {"name": "surfaces", "version": "1"}}),
        ),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        rpc(2, "tools/list", json!({})),
    ];
    for (index, (name, arguments)) in calls.iter().enumerate() {
        lines.push(rpc(
            3 + index as u64,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        ));
    }
    lines.push(modern_rpc(modern_list, "tools/list", json!({})));
    for (index, (name, arguments)) in calls.iter().enumerate() {
        lines.push(modern_rpc(
            modern_list + 1 + index as u64,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        ));
    }
    let frames = through_the_bridge(&fixture, port, &lines);
    let frame = |id: u64| {
        frames
            .iter()
            .find(|frame| frame["id"] == id)
            .unwrap_or_else(|| panic!("no frame answered {id}: {frames:?}"))
    };

    let expected = derived_tool_names();
    for id in [2, modern_list] {
        let listed = names(frame(id)["result"]["tools"].as_array().unwrap());
        assert_eq!(listed, expected, "the list answered {id}");
        for verb in NATIVE_ONLY {
            assert!(!listed.contains(&verb.as_str().to_owned()), "{verb} listed");
        }
    }
    for (offset, (name, _)) in calls.iter().enumerate() {
        for id in [3 + offset as u64, modern_list + 1 + offset as u64] {
            let answer = frame(id);
            assert_eq!(answer["error"]["code"], -32602, "{name}: {answer}");
            assert!(answer.get("result").is_none(), "{name}: {answer}");
        }
    }
    let labels: Vec<String> = norn_config::machine::tokens::read(&fixture.dirs())
        .unwrap()
        .labels()
        .map(ToString::to_string)
        .collect();
    assert_eq!(labels, ["default"], "a refused call changed the tokens");
    let native = support::exchange(port, "POST", "/v1/wire/token_list", Some(&bearer), b"{}");
    assert_eq!(native.status, 200, "{}", native.body_text());
    assert_eq!(served.terminate().0.code(), Some(0));
}
