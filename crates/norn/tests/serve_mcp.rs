//! MCP over a real `norn serve` at `/mcp`: every served tool enrolled and
//! called over loopback behind the bearer in both revisions, a forecast and
//! every warning carried in both channels of a result, and — under the
//! `counters` feature — the one-dispatch, no-pool-work and derive-once bars.
//! Every answer is validated against its revision's vendored schema, and none
//! carries a session id.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: the vault a case serves.

mod support;

#[path = "../../norn-mcp/tests/fixtures/mod.rs"]
mod mcp_schema;

#[path = "serve_mcp/registration_name.rs"]
mod registration_name;

#[path = "serve_mcp/stdio.rs"]
mod stdio;

#[path = "serve_mcp/surfaces.rs"]
mod surfaces;

#[path = "serve_mcp/rebuild.rs"]
mod rebuild;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use mcp_schema::{assert_valid, validator};
use norn_wire::{VaultAddress, VaultName, Verb};
use serde_json::{Value, json};
use support::{Fixture, Reply, Served, exchange_with, free_port};

const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";

/// A vault of three documents, two linked, under the fixture's work
/// directory.
fn a_vault(fixture: &Fixture, name: &str) -> PathBuf {
    let root = fixture.sandbox.work_dir().join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("alpha.md"),
        "---\nstatus: draft\n---\n# Alpha\n\nalpha body, see [[beta]]\n",
    )
    .unwrap();
    std::fs::write(root.join("beta.md"), "# Beta\n\nbeta body\n").unwrap();
    std::fs::write(
        root.join("delta.md"),
        "# Delta\n\ndelta body, see [[beta]]\n",
    )
    .unwrap();
    root
}

fn host(label: &str) -> (Fixture, Served, u16, String) {
    let fixture = Fixture::new(label);
    fixture.write_settings("");
    let port = free_port();
    let (served, bearer) = fixture.serve_on(port);
    (fixture, served, port, bearer)
}

/// An MCP client of one revision, as a conforming SDK client speaks it.
struct Client {
    port: u16,
    bearer: String,
    revision: &'static str,
    next_id: u64,
}

impl Client {
    /// A 2025-11-25 client, which opens with `initialize`.
    fn legacy(port: u16, bearer: &str) -> Client {
        let mut client = Client {
            port,
            bearer: bearer.to_string(),
            revision: LEGACY,
            next_id: 0,
        };
        let result = client.request(
            "initialize",
            json!({"protocolVersion": LEGACY, "capabilities": {},
                   "clientInfo": {"name": "serve-mcp", "version": "1"}}),
        );
        assert_valid(LEGACY, "InitializeResult", &result);
        assert_eq!(result["protocolVersion"], LEGACY);
        let reply = client.post(
            &[],
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        );
        assert_eq!(reply.status, 202);
        assert!(reply.body.is_empty());
        client
    }

    /// A 2026-07-28 client, which opens with `server/discover`.
    fn modern(port: u16, bearer: &str) -> Client {
        let mut client = Client {
            port,
            bearer: bearer.to_string(),
            revision: MODERN,
            next_id: 0,
        };
        let result = client.request("server/discover", json!({}));
        assert_valid(MODERN, "DiscoverResult", &result);
        assert_eq!(result["supportedVersions"], json!([MODERN, LEGACY]));
        client
    }

    fn post(&self, headers: &[(&str, &str)], body: &Value) -> Reply {
        let reply = exchange_with(
            self.port,
            "POST",
            "/mcp",
            Some(&self.bearer),
            headers,
            body.to_string().as_bytes(),
            Duration::from_secs(60),
        );
        assert!(
            reply.header("mcp-session-id").is_none(),
            "no answer issues a session: {}",
            reply.head
        );
        reply
    }

    /// One request, answered 200 with a result valid in this revision.
    fn request(&mut self, method: &str, params: Value) -> Value {
        let (reply, value) = self.exchange(method, None, params);
        assert_eq!(reply.status, 200, "{method}: {value}");
        assert!(value.get("error").is_none(), "{method}: {value}");
        assert_valid(self.revision, "JSONRPCResultResponse", &value);
        if self.revision == MODERN {
            assert_eq!(value["result"]["resultType"], "complete", "{value}");
        }
        value["result"].clone()
    }

    /// One request and its whole answer, which is a valid message.
    fn exchange(&mut self, method: &str, name: Option<&str>, mut params: Value) -> (Reply, Value) {
        self.next_id += 1;
        let mut headers = Vec::new();
        if self.revision == MODERN {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientCapabilities": {},
            });
            headers.push(("MCP-Protocol-Version", MODERN));
            headers.push(("Mcp-Method", method));
            if let Some(name) = name {
                headers.push(("Mcp-Name", name));
            }
        } else if method != "initialize" {
            headers.push(("MCP-Protocol-Version", LEGACY));
        }
        let body =
            json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params});
        let reply = self.post(&headers, &body);
        assert_eq!(
            reply.header("content-type").as_deref(),
            Some("application/json")
        );
        let value: Value = serde_json::from_slice(&reply.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", reply.body_text()));
        assert_valid(self.revision, "JSONRPCMessage", &value);
        assert_eq!(value["id"], self.next_id);
        (reply, value)
    }

    /// `tools/call` of `tool`: status 200 and a valid `CallToolResult`.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let (reply, value) = self.exchange(
            "tools/call",
            Some(tool),
            json!({"name": tool, "arguments": arguments}),
        );
        assert_eq!(reply.status, 200, "{tool}: {value}");
        assert!(value.get("error").is_none(), "{tool}: {value}");
        let result = value["result"].clone();
        assert_valid(self.revision, "CallToolResult", &result);
        // Both channels carry the same JSON.
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, result["structuredContent"], "{tool}");
        result
    }

    fn tools(&mut self) -> Vec<Value> {
        let result = self.request("tools/list", json!({}));
        assert_valid(self.revision, "ListToolsResult", &result);
        result["tools"].as_array().unwrap().clone()
    }
}

fn notes() -> Value {
    json!({"by": "name", "name": "notes"})
}

fn typed_notes() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").unwrap())
}

/// Attach the vault by a first read, which the readiness retry answers
/// once it serves, then wait for its state to read ready.
fn wait_for_ready(client: &mut Client) {
    wait_for_ready_of(client, &notes());
}

fn wait_for_ready_of(client: &mut Client, vault: &Value) {
    let counted = client.call("count", json!({"vault": vault, "predicates": [], "by": []}));
    assert!(counted.get("isError").is_none(), "{counted}");
    support::eventually("the served vault ready", || {
        let status = client.call("vault_status", json!({"vault": vault}));
        status["structuredContent"]["status"]["published"]["state"]["state"] == "ready"
    });
}

/// The token commands, `transition_prepare`, `vault_set_audit`,
/// `vault_recover_audit`, `audit_export` and `audit_purge`: served on the native route,
/// and never MCP tools.
const NATIVE_ONLY: [&str; 8] = [
    "token_add",
    "token_list",
    "token_revoke",
    "transition_prepare",
    "vault_set_audit",
    "vault_recover_audit",
    "audit_export",
    "audit_purge",
];

/// The tool names the round-trip test walks: every served verb but the
/// native-only verbs, then the one preview and MCP help.
fn expected_tools() -> Vec<String> {
    let mut names = Vec::new();
    for verb in Verb::ALL {
        if NATIVE_ONLY.contains(&verb.as_str()) {
            continue;
        }
        names.push(verb.as_str().to_string());
    }
    names.extend(["preview".into(), "help".into()]);
    names
}

/// The fault class a refusal's envelope takes, read from the envelope.
fn class_of(envelope: &Value) -> Value {
    let envelope: norn_wire::ErrorEnvelope = serde_json::from_value(envelope.clone()).unwrap();
    serde_json::to_value(envelope.fault_class()).unwrap()
}

/// A preview of the write `action`, in the short answer MCP gives by default.
fn preview_of(action: &str, arguments: &Value) -> Value {
    json!({"action": action, "arguments": arguments})
}

/// The same preview, asking for the resolved plan and its forecast.
fn full_preview_of(action: &str, arguments: &Value) -> Value {
    json!({"action": action, "arguments": arguments, "answer": "full"})
}

/// `arguments` with `key` set to `value`.
fn with(arguments: &Value, key: &str, value: &Value) -> Value {
    let mut arguments = arguments.clone();
    arguments[key] = value.clone();
    arguments
}

/// The first resolved plan anywhere in `value`.
fn resolved_plan(value: &Value) -> Option<Value> {
    match value {
        Value::Object(map) => {
            if map.get("plan").and_then(Value::as_str) == Some("resolved") {
                return Some(value.clone());
            }
            map.values().find_map(resolved_plan)
        }
        Value::Array(items) => items.iter().find_map(resolved_plan),
        _ => None,
    }
}

/// Preview `verb` in full and apply what the preview answered: its plan as it
/// stands through `apply`, or its approval with the same arguments. A malformed
/// transition still reaches the native parser, which the client's own check of
/// the envelope lets through.
///
/// `pinned` sends the plan's own vault beside the approval, the form discovery
/// does not advertise. The host takes both.
fn return_preview(client: &mut Client, verb: &str, arguments: Value, pinned: bool) {
    let tools = client.tools();
    let tool = tools.iter().find(|tool| tool["name"] == verb).unwrap();
    let schema = validator(&tool["inputSchema"]);
    schema.validate(&arguments).unwrap();
    let shown = client.call("preview", full_preview_of(verb, &arguments));
    let report = &shown["structuredContent"]["report"];
    let plan = &report["plan"];
    assert_eq!(plan["plan"], "resolved", "{shown}");
    let (args, malformed) = if verb == "apply" {
        let mut malformed = plan.clone();
        malformed["transitions"][0] = json!({"invalid":true});
        (json!({"plan":plan}), json!({"plan":malformed}))
    } else {
        assert_eq!(plan["vault"]["by"], "resolved", "{shown}");
        let own = if pinned {
            with(&arguments, "vault", &plan["vault"])
        } else {
            arguments
        };
        let malformed = with(&own, "approve", &json!("yes"));
        (with(&own, "approve", &report["approval"]), malformed)
    };
    // Only an approval's own pattern says what a client can check.
    assert_eq!(schema.is_valid(&malformed), verb == "apply", "{verb}");
    let refused = client.call(verb, malformed);
    assert_eq!(refused["isError"], true, "{verb}: {refused}");
    assert_eq!(
        refused["structuredContent"]["error"]["detail"]["code"], "serve/bad-request",
        "{refused}"
    );
    assert_eq!(schema.is_valid(&args), !pinned, "{verb}");
    let applied = client.call(verb, with(&args, "answer", &json!("full")));
    let report = &applied["structuredContent"]["report"];
    assert_eq!(report["outcome"], "applied", "{verb}: {applied}");
    assert_eq!(&report["plan"], plan, "{verb}");
}

#[test]
fn authored_operations_and_reviewed_plans_round_trip() {
    let (fixture, served, port, bearer) = host("serve-mcp-plans");
    for (name, mut client) in [
        ("legacy", Client::legacy(port, &bearer)),
        ("modern", Client::modern(port, &bearer)),
    ] {
        let root = a_vault(&fixture, name);
        client.call(
            "vault_register",
            json!({"registration":{"name":name,"root":root}}),
        );
        let vault = json!({"by":"name","name":name});
        return_preview(
            &mut client,
            "apply",
            json!({"plan":{
                "plan":"operations", "vault":vault, "operations":[{
                    "kind":"create_document", "fields":{"path":"created.md","content":"# Created\n"}
                }]
            }}),
            false,
        );
        return_preview(&mut client, "init", json!({"vault":vault}), false);
        let pinned = format!("{name}-pinned");
        let root = a_vault(&fixture, &pinned);
        client.call(
            "vault_register",
            json!({"registration":{"name":pinned,"root":root}}),
        );
        let vault = json!({"by":"name","name":pinned});
        return_preview(&mut client, "init", json!({"vault":vault}), true);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Every write takes the one path**: a preview that writes nothing, its
/// review, then the same call with the approval, which writes that plan and
/// answers in short. The approval sent once the vault has changed writes nothing.
#[test]
fn every_write_is_previewed_reviewed_and_approved_with_the_same_arguments() {
    let (fixture, served, port, bearer) = host("serve-mcp-approve");
    for (name, mut client) in [
        ("legacy", Client::legacy(port, &bearer)),
        ("modern", Client::modern(port, &bearer)),
    ] {
        let root = a_vault(&fixture, name);
        std::fs::write(root.join("gap.md"), "---\ntype: task\n---\n").unwrap();
        client.call(
            "vault_register",
            json!({"registration":{"name":name,"root":root}}),
        );
        let vault = json!({"by":"name","name":name});
        let tools = client.tools();
        let schema = |tool: &str| {
            let tool = tools.iter().find(|held| held["name"] == tool).unwrap();
            validator(&tool["inputSchema"])
        };
        let held = || {
            let mut files = std::collections::BTreeMap::new();
            let mut folders = vec![root.clone()];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        folders.push(path);
                    } else {
                        files.insert(path.clone(), std::fs::read(path).unwrap());
                    }
                }
            }
            files
        };
        let edit = json!({"vault":vault,"path":"alpha.md","edits":[
            {"edit":"str_replace","old_str":"alpha body","new_str":"alpha text"}]});
        for (tool, arguments, change) in [
            ("init", json!({"vault":vault}), "write_control_file"),
            (
                "set",
                json!({"vault":vault,"path":"alpha.md",
                    "changes":[{"change":"set","field":"status","value":"done"}]}),
                "set_frontmatter",
            ),
            ("edit", edit.clone(), "str_replace"),
            (
                "new",
                json!({"vault":vault,"path":"gamma.md","content":"# Gamma\n"}),
                "create_document",
            ),
            (
                "move",
                json!({"vault":vault,"from":"beta.md","to":"archive/beta.md"}),
                "move_document",
            ),
            (
                "rewrite_wikilink",
                json!({"vault":vault,"old":"beta","new":"gamma"}),
                "rewrite_link",
            ),
            (
                "delete",
                json!({"vault":vault,"path":"archive/beta.md","allow_broken_links":true}),
                "delete_document",
            ),
            (
                "apply",
                json!({"plan":{"plan":"operations","vault":vault,"operations":[{
                    "kind":"create_document","fields":{"path":"made.md","content":"# Made\n"}}]}}),
                "create_document",
            ),
        ] {
            schema(tool).validate(&arguments).unwrap();
            let asked = preview_of(tool, &arguments);
            schema("preview").validate(&asked).unwrap();
            let before = held();
            let shown = client.call("preview", asked.clone());
            assert_eq!(held(), before, "{tool}: a preview wrote");
            let report = &shown["structuredContent"]["report"];
            assert_eq!(report["outcome"], "reviewed", "{tool}: {shown}");
            assert_eq!(
                report["review"]["changes"][0]["change"], change,
                "{tool}: {shown}"
            );
            let approved = with(&arguments, "approve", &report["review"]["approval"]);
            schema(tool).validate(&approved).unwrap();
            // The approval has no place in another preview.
            let refused = client.call("preview", preview_of(tool, &approved));
            assert_eq!(refused["isError"], true, "{tool}: {refused}");

            // Nor does it count under the name the review gives it, which must not
            // read as a write with no approval.
            let misnamed = with(&arguments, "approval", &report["review"]["approval"]);
            assert!(schema(tool).validate(&misnamed).is_err(), "{tool}");
            let refused = client.call(tool, misnamed);
            assert_eq!(refused["isError"], true, "{tool}: {refused}");
            assert_eq!(held(), before, "{tool}: a misnamed approval wrote");

            let written = client.call(tool, approved.clone());
            let report = &written["structuredContent"]["report"];
            assert_eq!(report["outcome"], "written", "{tool}: {written}");
            assert!(report.get("plan").is_none(), "{tool}: {written}");
            assert!(report["record"]["id"].is_string(), "{tool}: {written}");
            assert_ne!(held(), before, "{tool} wrote nothing");
        }

        // A change after the review refuses the approval, and the answer holds
        // a review of its own to approve.
        let set = json!({"vault":vault,"path":"alpha.md",
            "changes":[{"change":"set","field":"status","value":"late"}]});
        let shown = client.call("preview", preview_of("set", &set));
        let approval = &shown["structuredContent"]["report"]["review"]["approval"];
        std::fs::write(root.join("alpha.md"), "someone else's\n").unwrap();
        support::eventually("the other edit indexed", || {
            let found = client.call(
                "find",
                json!({"vault":vault,"predicates":[
                {"op":"has","key":"status"}],"columns":[]}),
            );
            found["structuredContent"]["report"]["page"]["rows"] == json!([])
        });
        let before = held();
        let refused = client.call("set", with(&set, "approve", approval));
        assert_eq!(held(), before);
        let error = &refused["structuredContent"]["error"];
        assert_eq!(error["code"], "vault/approval-refused", "{refused}");
        let fresh = &error["detail"]["fresh"];
        assert_eq!(fresh["gave"], "review", "{refused}");
        let written = client.call("set", with(&set, "approve", &fresh["review"]["approval"]));
        assert_eq!(
            written["structuredContent"]["report"]["wrote"],
            json!(["alpha.md"]),
            "{written}"
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A match set guards a write over MCP as it does on the CLI**, in both
/// revisions: the advertised schemas take the condition, a preview carries it
/// into the resolved plan, a second claimant refuses the preview, the direct
/// write and the reviewed plan alike before anything is written, and the
/// reviewed plan applies and is found again while the set holds.
#[test]
fn a_match_set_guards_direct_and_reviewed_writes() {
    let (fixture, served, port, bearer) = host("serve-mcp-match-set");
    for (name, mut client) in [
        ("legacy", Client::legacy(port, &bearer)),
        ("modern", Client::modern(port, &bearer)),
    ] {
        let root = a_vault(&fixture, name);
        client.call(
            "vault_register",
            json!({"registration":{"name":name,"root":root}}),
        );
        let tools = client.tools();
        let vault = json!({"by":"name","name":name});
        let set = json!({"vault":vault,"path":"alpha.md",
            "changes":[{"change":"set","field":"status","value":"done"}],
            "conditions":[{"condition":"match_set","expected":["alpha.md"],
                "match":{"by":"fields","eq":[{"key":"status","value":"draft"}]}}]});
        let mut call = |tool: &str, arguments: &Value| {
            let advertised = tools.iter().find(|held| held["name"] == tool).unwrap();
            validator(&advertised["inputSchema"])
                .validate(arguments)
                .unwrap_or_else(|problem| panic!("{tool}: {problem}"));
            client.call(tool, arguments.clone())
        };
        let previewed = full_preview_of("set", &set);
        let shown = call("preview", &previewed);
        let plan = &shown["structuredContent"]["report"]["plan"];
        assert_eq!(plan["conditions"], set["conditions"], "{shown}");
        let reviewed = json!({"plan":plan});

        let alpha = std::fs::read(root.join("alpha.md")).unwrap();
        // A preview answers from the index, so each change is waited on before
        // one is asked to meet it. A write waits for it by itself.
        std::fs::write(root.join("second.md"), "---\nstatus: draft\n---\n").unwrap();
        support::eventually("the second note indexed", || {
            call("preview", &previewed)["isError"] == true
        });
        for (tool, arguments) in [
            ("set", &set),
            ("apply", &reviewed),
            ("preview", &previewed),
            ("preview", &preview_of("apply", &reviewed)),
        ] {
            let refused = call(tool, arguments);
            assert_eq!(refused["isError"], true, "{tool}: {refused}");
            let detail = &refused["structuredContent"]["error"]["detail"];
            assert_eq!(detail["code"], "vault/plan-refused", "{tool}: {refused}");
            assert_eq!(
                detail["checks"],
                json!([{"check":"match_set_differs",
                    "match":{"by":"fields","eq":[{"key":"status","value":"draft"}]},
                    "expected":{"paths":["alpha.md"],"total":1},
                    "found":{"paths":["alpha.md","second.md"],"total":2},
                    "missing":{"paths":[],"total":0},
                    "unexpected":{"paths":["second.md"],"total":1}}]),
                "{tool}"
            );
            assert_eq!(
                std::fs::read(root.join("alpha.md")).unwrap(),
                alpha,
                "{tool}"
            );
        }

        std::fs::remove_file(root.join("second.md")).unwrap();
        support::eventually("the second note gone", || {
            call("preview", &previewed)["isError"] != true
        });
        for result in ["wrote", "found"] {
            let applied = call("apply", &reviewed);
            assert_eq!(
                applied["structuredContent"]["report"][result],
                json!(["alpha.md"]),
                "{applied}"
            );
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

// The shipped ladders have no migration steps. Use the same test step as
// the CLI confirmation suite to get a real migration plan from the host.
#[cfg(feature = "induced-failure")]
#[test]
fn reviewed_migration_round_trips() {
    let fixture = Fixture::new("serve-mcp-migration-plan");
    fixture.write_settings("");
    let port = free_port();
    let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
        command.env("NORN_TEST_MIGRATION_LADDERS", "1");
    });
    assert_eq!(served.listening_port(), port);
    let bearer = fixture.default_bearer();
    for (name, mut client, pinned) in [
        ("legacy", Client::legacy(port, &bearer), false),
        ("legacy-pinned", Client::legacy(port, &bearer), true),
        ("modern", Client::modern(port, &bearer), false),
        ("modern-pinned", Client::modern(port, &bearer), true),
    ] {
        let root = a_vault(&fixture, name);
        std::fs::create_dir(root.join(".norn")).unwrap();
        std::fs::write(
            root.join(".norn/schema.yaml"),
            "version: 1\nfields:\n  legacy: {type: text}\n",
        )
        .unwrap();
        client.call(
            "vault_register",
            json!({"registration":{"name":name,"root":root}}),
        );
        return_preview(
            &mut client,
            "vault_migrate",
            json!({"vault":{"by":"name","name":name}}),
            pinned,
        );
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **MCP is enrolled.** The live tool list in each revision is exactly the
/// set the round-trip test walks; every tool's arguments here validate
/// against the input schema it advertises; every tool is answered over
/// loopback by the protocol or its host method, never `serve/bad-request` or
/// `serve/unknown-verb`; and every tool a call can get wrong carries that
/// failure in band, an `isError` result with its class.
#[test]
fn every_served_mcp_tool_is_enrolled() {
    let (fixture, served, port, bearer) = host("serve-mcp-enrolled");
    let root = a_vault(&fixture, "notes");
    let mut legacy = Client::legacy(port, &bearer);
    let mut modern = Client::modern(port, &bearer);
    let listed = legacy.tools();
    assert_eq!(listed, modern.tools(), "one list, two revisions");
    let names: Vec<String> = listed
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, expected_tools());
    let schema_of = |name: &str| {
        let tool = listed.iter().find(|tool| tool["name"] == name).unwrap();
        validator(&tool["inputSchema"])
    };

    let mut called: BTreeSet<String> = BTreeSet::new();
    let mut previews: BTreeSet<String> = BTreeSet::new();
    let mut parity = 0usize;
    // Each tool once, alternating revisions, its arguments checked against
    // its advertised schema first.
    let mut answered = |tool: &str, arguments: Value| -> Value {
        if tool == "preview" {
            let action = arguments["action"].as_str().unwrap();
            schema_of(action).validate(&arguments["arguments"]).unwrap();
            previews.insert(action.to_string());
        }
        if let Err(error) = schema_of(tool).validate(&arguments) {
            panic!("{tool}: this suite's arguments break the advertised schema: {error}");
        }
        parity += 1;
        let client = if parity.is_multiple_of(2) {
            &mut legacy
        } else {
            &mut modern
        };
        let result = client.call(tool, arguments);
        if result["isError"] == true {
            let code = result["structuredContent"]["error"]["detail"]["code"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(
                code.starts_with("vault/") || code == "host/entry-held",
                "`{tool}` was not served: {result}"
            );
        }
        called.insert(tool.to_string());
        result
    };

    answered(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    answered("vault_list", json!({}));
    answered("help", json!({}));
    answered("vault_resolve", json!({"directory": root}));
    answered("vault_status", json!({"vault": notes()}));
    answered("doctor_registry", json!({}));
    answered(
        "find",
        serde_json::to_value(norn_wire::FindParams::new(typed_notes())).unwrap(),
    );
    answered(
        "search",
        serde_json::to_value(norn_wire::SearchParams::new(typed_notes(), "alpha")).unwrap(),
    );
    answered(
        "get",
        serde_json::to_value(norn_wire::GetParams::new(
            typed_notes(),
            norn_wire::ResolutionTarget::new("alpha").unwrap(),
        ))
        .unwrap(),
    );
    answered(
        "cat",
        serde_json::to_value(norn_wire::CatParams::new(
            typed_notes(),
            norn_wire::ResolutionTarget::new("alpha").unwrap(),
        ))
        .unwrap(),
    );
    answered(
        "count",
        serde_json::to_value(norn_wire::CountParams::new(typed_notes())).unwrap(),
    );
    answered(
        "validate",
        serde_json::to_value(norn_wire::ValidateParams::new(typed_notes())).unwrap(),
    );
    answered(
        "describe",
        serde_json::to_value(norn_wire::DescribeParams::new(typed_notes())).unwrap(),
    );

    let set = |path: &str| {
        json!({"vault": notes(), "path": path,
               "changes": [{"change": "set", "field": "status", "value": "done"}]})
    };
    let previewed = answered("preview", full_preview_of("set", &set("beta.md")));
    answered("set", set("alpha.md"));
    assert!(
        std::fs::read_to_string(root.join("alpha.md"))
            .unwrap()
            .contains("status: done")
    );
    let edit = json!({"vault": notes(), "path": "alpha.md",
        "edits": [{"edit": "str_replace", "old_str": "alpha body", "new_str": "alpha text"}]});
    answered("preview", preview_of("edit", &edit));
    answered("edit", edit);
    let new = json!({"vault": notes(), "path": "gamma.md", "content": "# Gamma\n"});
    answered("preview", preview_of("new", &new));
    answered("new", new);
    let movement = json!({"vault": notes(), "from": "gamma.md", "to": "archive/gamma.md"});
    answered("preview", preview_of("move", &movement));
    answered("move", movement);
    let rewrite = json!({"vault": notes(), "old": "beta", "new": "delta"});
    answered("preview", preview_of("rewrite_wikilink", &rewrite));
    answered("rewrite_wikilink", rewrite);
    let delete = json!({"vault": notes(), "path": "archive/gamma.md"});
    answered("preview", preview_of("delete", &delete));
    answered("delete", delete);
    let plan = resolved_plan(&previewed["structuredContent"]).expect("a preview carries its plan");
    answered("preview", preview_of("apply", &json!({"plan": plan})));
    answered("apply", json!({"plan": plan}));
    assert!(
        std::fs::read_to_string(root.join("beta.md"))
            .unwrap()
            .contains("status: done")
    );
    for tool in ["repair", "init", "vault_migrate"] {
        let own = json!({"vault": notes()});
        answered("preview", preview_of(tool, &own));
        answered(tool, own);
    }
    answered("vault_reload", json!({"vault": notes(), "dry_run": false}));
    answered("vault_rebuild", json!({"vault": notes(), "dry_run": true}));
    answered("vault_rebuild", json!({"vault": notes(), "dry_run": false}));
    answered(
        "vault_set",
        serde_json::to_value(norn_wire::VaultSetParams::new(
            VaultName::new("notes").unwrap(),
        ))
        .unwrap(),
    );
    answered("audit", json!({"vault": notes()}));
    // The rebuild just asked for can still hold the vault.
    let deadline = Instant::now() + Duration::from_secs(30);
    let left = loop {
        let left = answered(
            "vault_unregister",
            serde_json::to_value(norn_wire::UnregisterParams::new(
                VaultName::new("notes").unwrap(),
            ))
            .unwrap(),
        );
        if left["isError"] != true {
            break left;
        }
        assert!(Instant::now() < deadline, "still held: {left}");
        std::thread::sleep(Duration::from_millis(50));
    };
    // The changes above were recorded, and their history is an archive now.
    // The vault's own name reaches it no more, and its ID does.
    let history = &left["structuredContent"]["archived"]["history"];
    let read = answered("audit", json!({"history": history, "limit": 1}));
    assert_ne!(read["isError"], true, "{read}");
    assert_eq!(&read["structuredContent"]["history"], history, "{read}");
    let archives = answered("audit_archives", json!({}));
    let archives = &archives["structuredContent"]["archives"];
    assert_eq!(&archives[0]["history"], history, "{archives}");
    assert_eq!(archives[0]["contents"]["vault"], "notes", "{archives}");
    assert!(archives[0]["contents"]["records"].as_u64().unwrap() > 0);
    assert_eq!(
        called.into_iter().collect::<Vec<_>>(),
        {
            let mut names = expected_tools();
            names.sort();
            names
        },
        "every tool is called"
    );
    let writes = Verb::ALL.into_iter().filter(Verb::takes_mode);
    assert_eq!(
        previews,
        writes.map(|verb| verb.as_str().to_string()).collect(),
        "every write is previewed"
    );

    // The failure channel, per tool: each argument a call can get wrong is
    // refused in band with its class. `vault_list` and `doctor_registry`
    // take no field a call can get wrong; the failure-channel test over
    // every code covers how their refusals compose.
    let absent = json!({"by": "name", "name": "absent"});
    for (index, name) in expected_tools().iter().enumerate() {
        let arguments = match name.as_str() {
            "vault_list" | "doctor_registry" => continue,
            "vault_register" => {
                json!({"registration": {"name": "absent", "root": "/nonexistent/absent"}})
            }
            "vault_unregister" | "vault_set" => json!({"name": "absent"}),
            "vault_resolve" => json!({"directory": ""}),
            "audit_archives" => json!({"limit": 0}),
            "apply" => json!({"plan": {}}),
            "help" => json!({"topic":"unknown"}),
            "preview" => json!({"action":"find","arguments":{}}),
            _ => json!({"vault": absent}),
        };
        let client = if index.is_multiple_of(2) {
            &mut legacy
        } else {
            &mut modern
        };
        let result = client.call(name, arguments);
        assert_eq!(result["isError"], true, "{name}: {result}");
        let structured = &result["structuredContent"];
        assert_eq!(
            structured["class"],
            class_of(&structured["error"]),
            "{name}"
        );
    }
    // A JSON-RPC error answers only what is not a tool's outcome.
    let (reply, value) = legacy.exchange("tools/call", None, json!({"name": "absent"}));
    assert_eq!(reply.status, 200);
    assert_eq!(value["error"]["code"], -32602);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **The native-only verbs are not MCP tools, at the
/// service.** Both revisions' `tools/list` omit `token_add`, `token_list`,
/// `token_revoke`, `transition_prepare`, `vault_set_audit`,
/// `vault_recover_audit`, `audit_export` and `audit_purge`, and a
/// `tools/call` naming each is refused as an unknown tool (`-32602`) with no
/// token change, no ledger and no audit setting written; the same host serves them on the native route.
#[test]
fn the_token_commands_are_neither_listed_nor_callable_over_mcp() {
    let (fixture, served, port, bearer) = host("serve-mcp-token-exception");
    let labels = || {
        norn_config::machine::tokens::read(&fixture.dirs())
            .unwrap()
            .labels()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };
    let mut legacy = Client::legacy(port, &bearer);
    let mut modern = Client::modern(port, &bearer);
    let root = a_vault(&fixture, "notes");
    legacy.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    for client in [&mut legacy, &mut modern] {
        let names: Vec<String> = client
            .tools()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect();
        for name in NATIVE_ONLY {
            assert!(!names.contains(&name.to_string()), "{name} is listed");
        }
        // Other admin tools keep their exposure.
        assert!(names.contains(&"vault_register".to_string()));
        for (name, arguments) in [
            ("token_add", json!({"label": "agent"})),
            ("token_list", json!({})),
            ("token_revoke", json!({"label": "default"})),
            (
                "transition_prepare",
                json!({"target": "0.0.1+a", "registrations": []}),
            ),
            ("vault_set_audit", full_detail()),
            (
                "vault_recover_audit",
                json!({"name": "notes", "recovery": {"mode": "recover"}}),
            ),
            (
                "audit_export",
                json!({"begin": {"history": "01".repeat(16)}}),
            ),
            ("audit_purge", json!({"history": "01".repeat(16)})),
        ] {
            let (reply, value) = client.exchange(
                "tools/call",
                Some(name),
                json!({"name": name, "arguments": arguments}),
            );
            assert_eq!(reply.status, 200, "{name}: {value}");
            assert_eq!(value["error"]["code"], -32602, "{name}: {value}");
            assert!(value.get("result").is_none(), "{name}: {value}");
        }
    }
    assert_eq!(labels(), ["default"], "a refused call changed the tokens");
    assert!(
        !fixture
            .dirs()
            .config_dir()
            .join("transitions.toml")
            .exists(),
        "a refused call wrote the transition ledger"
    );
    // The very same request is served on the native route.
    let mut status = || modern.call("vault_status", json!({"vault": notes()}));
    let detail = |status: Value| status["structuredContent"]["status"]["audit"]["detail"].clone();
    assert_eq!(detail(status()), "metadata", "a refused call changed it");
    let body = full_detail().to_string();
    let native = support::exchange(
        port,
        "POST",
        "/v1/wire/vault_set_audit",
        Some(&bearer),
        body.as_bytes(),
    );
    assert_eq!(native.status, 200, "{}", native.body_text());
    assert_eq!(detail(status()), "full");
    let native = support::exchange(port, "POST", "/v1/wire/token_list", Some(&bearer), b"{}");
    assert_eq!(native.status, 200, "{}", native.body_text());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A request to store whole notes in the audit history.
fn full_detail() -> Value {
    json!({
        "name": "notes",
        "detail": {"change": "set", "value": "full"},
        "max_age_days": {"change": "keep"},
    })
}

/// Every key named `forecast` anywhere in `value`.
fn forecasts(value: &Value) -> usize {
    match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| usize::from(key == "forecast") + forecasts(value))
            .sum(),
        Value::Array(items) => items.iter().map(forecasts).sum(),
        _ => 0,
    }
}

#[test]
fn authored_json_in_mcp_limits_field_integers_and_preserves_request_ids() {
    let (fixture, served, port, bearer) = host("mcp-authored-json");
    let root = a_vault(&fixture, "notes");
    let path = root.join("alpha.md");
    let original = std::fs::read(&path).unwrap();
    let mut client = Client::legacy(port, &bearer);
    client.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );

    // Keep the numeric spelling all the way to tools/call, including an id
    // outside the authored range that JSON-RPC must echo unchanged.
    let send = |tool: &str, value: &str| {
        let own = format!(
            r#"{{"vault":{{"by":"name","name":"notes"}},"path":"alpha.md",
                "changes":[{{"change":"set","field":"status","value":{value}}}]}}"#
        );
        let arguments = match tool {
            "preview" => format!(r#"{{"action":"set","answer":"full","arguments":{own}}}"#),
            _ => own,
        };
        let body = format!(
            r#"{{
            "jsonrpc":"2.0","id":18446744073709551615,"method":"tools/call",
            "params":{{"name":"{tool}","arguments":{arguments}}}
        }}"#
        );
        let reply = exchange_with(
            port,
            "POST",
            "/mcp",
            Some(&bearer),
            &[("MCP-Protocol-Version", LEGACY)],
            body.as_bytes(),
            Duration::from_secs(60),
        );
        assert_eq!(reply.status, 200, "{}", reply.body_text());
        let response: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_valid(LEGACY, "JSONRPCResultResponse", &response);
        assert_eq!(response["id"], u64::MAX);
        let result = &response["result"];
        assert_valid(LEGACY, "CallToolResult", result);
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, result["structuredContent"]);
        result.clone()
    };
    for tool in ["preview", "set"] {
        for invalid in [
            "18446744073709551617",
            r#"{"nested":[-9223372036854775809]}"#,
        ] {
            let result = send(tool, invalid);
            assert_eq!(result["isError"], true, "{result}");
            let error = &result["structuredContent"]["error"];
            assert_eq!(error["detail"]["code"], "serve/bad-request", "{error}");
            assert!(
                error.to_string().contains("signed 64-bit") && error.to_string().contains("quote"),
                "{error}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
    }
    let result = send("preview", r#"[-0,-0.0,1e0,"18446744073709551617"]"#);
    let plan = resolved_plan(&result["structuredContent"]).unwrap();
    assert_eq!(
        plan["operations"][0]["fields"]["value"].to_string(),
        r#"[0,-0.0,1.0,"18446744073709551617"]"#
    );
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let result = send("set", "-0");
    assert_ne!(result["isError"], true, "{result}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"---\nstatus: 0\n---\n# Alpha\n\nalpha body, see [[beta]]\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **The deepest value a write takes is previewed, approved and written**, and
/// each answer reads back. One level deeper is refused by the preview and by
/// the write, naming the limit, with nothing written.
#[test]
fn a_value_nests_to_a_fixed_depth_through_preview_and_apply() {
    let (fixture, served, port, bearer) = host("mcp-value-depth");
    let root = a_vault(&fixture, "notes");
    let path = root.join("alpha.md");
    let original = std::fs::read(&path).unwrap();
    let mut client = Client::legacy(port, &bearer);
    client.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    let plan = |depth: usize| {
        let value = (0..depth).fold(json!(1), |inner, _| json!([inner]));
        json!({"plan": {
            "plan": "operations",
            "vault": {"by": "name", "name": "notes"},
            "operations": [{
                "kind": "set_frontmatter",
                "fields": {"path": "alpha.md", "field": "deep", "value": value},
            }],
        }})
    };
    let preview = |arguments: &Value| json!({"action": "apply", "arguments": arguments});

    for (tool, arguments) in [("preview", preview(&plan(51))), ("apply", plan(51))] {
        let refused = client.call(tool, arguments);
        assert_eq!(refused["isError"], true, "{refused}");
        let error = &refused["structuredContent"]["error"];
        assert_eq!(error["detail"]["code"], "serve/bad-request", "{error}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("nests at most 50 lists and maps"),
            "{error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    let previewed = client.call("preview", preview(&plan(50)));
    assert_ne!(previewed["isError"], true, "{previewed}");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let mut approved = plan(50);
    approved["approve"] = previewed["structuredContent"]["report"]["review"]["approval"].clone();
    approved["answer"] = json!("full");
    let mut deeper = plan(51);
    deeper["approve"] = approved["approve"].clone();
    let refused = client.call("apply", deeper);
    let error = &refused["structuredContent"]["error"];
    assert_eq!(error["detail"]["code"], "serve/bad-request", "{refused}");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let applied = client.call("apply", approved);
    assert_eq!(
        applied["structuredContent"]["report"]["outcome"], "applied",
        "{applied}"
    );
    assert_ne!(std::fs::read(&path).unwrap(), original);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A forecast is labelled a forecast in both channels.** The full preview of
/// every write names its forecast as one, under the `forecast` key the wire
/// report carries, in `structuredContent` and in the text block alike, and
/// no write that applied answers with a forecast.
#[test]
fn every_preview_labels_its_forecast_in_both_channels() {
    let (fixture, served, port, bearer) = host("serve-mcp-forecast");
    let root = a_vault(&fixture, "notes");
    let mut client = Client::legacy(port, &bearer);
    client.call(
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    );
    let set = json!({"vault": notes(), "path": "alpha.md",
        "changes": [{"change": "set", "field": "status", "value": "done"}]});
    let previewed = client.call("preview", full_preview_of("set", &set));
    let plan = resolved_plan(&previewed["structuredContent"]).unwrap();
    for (tool, arguments) in [
        ("set", set.clone()),
        (
            "edit",
            json!({"vault": notes(), "path": "alpha.md",
                "edits": [{"edit": "str_replace", "old_str": "alpha body", "new_str": "x"}]}),
        ),
        (
            "new",
            json!({"vault": notes(), "path": "dir/gamma.md", "content": "# Gamma\n"}),
        ),
        (
            "move",
            json!({"vault": notes(), "from": "delta.md", "to": "archive/delta.md"}),
        ),
        ("delete", json!({"vault": notes(), "path": "delta.md"})),
        (
            "rewrite_wikilink",
            json!({"vault": notes(), "old": "beta", "new": "delta"}),
        ),
        ("apply", json!({"plan": plan.clone()})),
        ("repair", json!({"vault": notes()})),
        ("init", json!({"vault": notes()})),
        ("vault_migrate", json!({"vault": notes()})),
    ] {
        let result = client.call("preview", full_preview_of(tool, &arguments));
        let structured = &result["structuredContent"];
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        if result["isError"] == true {
            // A preview the vault's own state refuses carries no forecast.
            let code = structured["error"]["detail"]["code"].as_str().unwrap();
            assert!(code.starts_with("vault/"), "{tool}: {result}");
            continue;
        }
        let labelled = forecasts(structured);
        assert!(
            labelled > 0 || is_unforecast(structured),
            "{tool}: a preview carries its forecast: {structured}"
        );
        assert_eq!(forecasts(&text), labelled, "{tool}: the text labels it too");
        assert_eq!(text, *structured, "{tool}");
    }
    let applied = client.call("set", with(&set, "answer", &json!("full")));
    assert_ne!(applied["isError"], true, "{applied}");
    assert_eq!(
        applied["structuredContent"]["report"]["outcome"], "applied",
        "{applied}"
    );
    assert_eq!(
        forecasts(&applied["structuredContent"]),
        0,
        "an applied write is not labelled a forecast: {applied}"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A preview whose report says there is nothing to plan: a vault already set
/// up, already current, or with nothing to repair.
fn is_unforecast(report: &Value) -> bool {
    let text = report.to_string();
    [
        "already_set_up",
        "already_current",
        "nothing_to_repair",
        "schema_elsewhere",
    ]
    .iter()
    .any(|outcome| text.contains(outcome))
}

#[test]
fn direct_and_reviewed_link_warnings_agree_across_clients() {
    use norn_testkit::process::{Run, RunStatus};
    use std::fs;

    let (fixture, served, port, bearer) = host("serve-link-warnings");
    let mut client = Client::modern(port, &bearer);
    let header = "---\nrefs: [\"[[old]]\", \"[[old.md]]\", \"[[old]]\"]\n---\n";
    // The multiline token outranks the unplaced links at the same address.
    let body = "[[old|two\nlines]] [[old]]\n";
    let expected = json!([
        {"advisory":"skipped_not_rewritable","link":{"holder":"a.md","syntax":"wikilink","address":"old"}},
        {"advisory":"skipped_unplaced","link":{"holder":"a.md","syntax":"wikilink","address":"old.md"}},
        {"advisory":"skipped_unplaced","link":{"holder":"b.md","syntax":"wikilink","address":"old"}}
    ]);
    for name in ["native", "cli", "direct", "reviewed"] {
        let root = a_vault(&fixture, name);
        fs::write(root.join("old.md"), "Old\n").unwrap();
        fs::write(root.join("new.md"), "New\n").unwrap();
        fs::write(root.join("a.md"), format!("{header}{body}")).unwrap();
        let skipped = "---\nref: [\"[[old]]\"]\n---\n";
        fs::write(root.join("b.md"), skipped).unwrap();
        client.call(
            "vault_register",
            json!({"registration": {"name":name, "root":root}}),
        );
        let mut args = json!({"vault":{"by":"name","name":name},"old":"old","new":"new"});
        let answer: Value = match name {
            "native" => {
                args["mode"] = json!("apply");
                let reply = support::exchange(
                    port,
                    "POST",
                    "/v1/wire/rewrite_wikilink",
                    Some(&bearer),
                    args.to_string().as_bytes(),
                );
                assert_eq!(reply.status, 200, "{}", reply.body_text());
                serde_json::from_slice(&reply.body).unwrap()
            }
            "cli" => {
                let output = Run::new(&fixture.sandbox, &fixture.binary)
                    .args([
                        "--port",
                        &port.to_string(),
                        "--vault",
                        name,
                        "--format",
                        "json",
                        "rewrite-wikilink",
                        "old",
                        "new",
                        "--yes",
                    ])
                    .wait()
                    .unwrap();
                assert_eq!(
                    output.status,
                    RunStatus::Exited(0),
                    "{}",
                    output.stderr_text()
                );
                serde_json::from_slice(&output.stdout).unwrap()
            }
            "direct" => {
                args["answer"] = json!("full");
                client.call("rewrite_wikilink", args)["structuredContent"].take()
            }
            _ => {
                let preview = client.call("preview", full_preview_of("rewrite_wikilink", &args));
                let report = &preview["structuredContent"]["report"];
                assert_eq!(report["forecast"]["links"], expected);
                let plan = json!({"plan":report["plan"],"answer":"full"});
                client.call("apply", plan)["structuredContent"].take()
            }
        };
        let report = &answer["report"];
        assert_eq!(report["links"], expected, "{name}: {answer}");
        assert!(
            report.get("incomplete_link_holders").is_none(),
            "{name}: {answer}"
        );
        assert_eq!(
            report["targets"],
            json!([
                {"path":"a.md","result":"wrote"}, {"path":"b.md","result":"found"}
            ])
        );
        assert_eq!(
            fs::read_to_string(root.join("a.md")).unwrap(),
            format!("{header}[[old|two\nlines]] [[new]]\n")
        );
        assert_eq!(fs::read_to_string(root.join("b.md")).unwrap(), skipped);
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Every warning reaches both channels.** A find ordered by a key the
/// vault does not hold is answered with that part unsatisfied, and the
/// warning is carried whole in `structuredContent` and in the text block.
#[test]
fn every_warning_reaches_both_channels_of_a_result() {
    let (fixture, served, port, bearer) = host("serve-mcp-warnings");
    let root = a_vault(&fixture, "notes");
    for revision in [LEGACY, MODERN] {
        let mut client = if revision == LEGACY {
            Client::legacy(port, &bearer)
        } else {
            Client::modern(port, &bearer)
        };
        if revision == LEGACY {
            client.call(
                "vault_register",
                json!({"registration": {"name": "notes", "root": root}}),
            );
        }
        let find = norn_wire::FindParams::new(typed_notes()).with_sort(norn_wire::Sort::new(
            norn_wire::SortKey::field("no_such_key"),
            norn_wire::Direction::Ascending,
        ));
        let result = client.call("find", serde_json::to_value(find).unwrap());
        assert!(result.get("isError").is_none(), "{result}");
        let structured = &result["structuredContent"];
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let warnings = structured["unsatisfied"].as_array().unwrap();
        assert!(!warnings.is_empty(), "{structured}");
        assert!(
            structured["unsatisfied"]
                .to_string()
                .contains("no_such_key")
        );
        for channel in ["unsatisfied", "advisories"] {
            assert_eq!(text[channel], structured[channel], "{revision} {channel}");
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[cfg(feature = "counters")]
mod counters {
    use std::collections::BTreeMap;

    use super::*;

    type Counters = BTreeMap<String, u64>;

    fn counters(port: u16, bearer: &str) -> Counters {
        let reply = support::get(port, "/v1/debug/counters", Some(bearer));
        assert_eq!(reply.status, 200, "{reply:?}");
        serde_json::from_slice(&reply.body).unwrap()
    }

    fn moved(before: &Counters, after: &Counters, name: &str) -> u64 {
        after[name] - before[name]
    }

    #[test]
    fn a_mode_refusal_is_counted_without_dispatching() {
        let (_fixture, served, port, bearer) = host("serve-mcp-mode-counter");
        let mut legacy = Client::legacy(port, &bearer);
        let mut modern = Client::modern(port, &bearer);
        // Each native parameter example, sent to the write and to its preview.
        let cases = [
            (
                "set",
                json!({"vault":notes(), "path":"a.md","changes":[{"change":"set","field":"status","value":"done"}]}),
            ),
            (
                "delete",
                json!({"vault":notes(), "path":"a.md","rewrite_to":"b"}),
            ),
            (
                "rewrite_wikilink",
                json!({"vault":notes(), "old":"a","new":"b"}),
            ),
            ("repair", json!({"vault":notes()})),
            ("init", json!({"vault":notes()})),
            ("vault_migrate", json!({"vault":notes()})),
        ];
        for client in [&mut legacy, &mut modern] {
            let before = counters(port, &bearer);
            for (verb, args) in &cases {
                for (tool, arguments) in [
                    (*verb, with(args, "mode", &json!("preview"))),
                    (
                        "preview",
                        preview_of(verb, &with(args, "mode", &json!("apply"))),
                    ),
                ] {
                    let result = client.call(tool, arguments);
                    assert_eq!(result["isError"], true, "{result}");
                    let error = &result["structuredContent"]["error"];
                    assert_eq!(error["detail"]["code"], "serve/bad-request");
                    assert!(
                        error["message"]
                            .as_str()
                            .unwrap()
                            .contains("without a `mode` argument")
                    );
                }
            }
            let after = counters(port, &bearer);
            assert_eq!(moved(&before, &after, "serve.dispatches"), 0);
            assert_eq!(moved(&before, &after, "host.request.requests"), 0);
            assert_eq!(moved(&before, &after, "mcp.calls"), 12);
            assert_eq!(moved(&before, &after, "mcp.messages"), 12);
        }
        assert_eq!(served.terminate().0.code(), Some(0));
    }

    /// **Answers from constants cost no host work and no pool thread, the
    /// tool list is derived once per process, and a call that meets a Ready
    /// entry is exactly one host dispatch.**
    #[test]
    fn constant_answers_cost_nothing_and_a_ready_call_is_one_dispatch() {
        let (fixture, served, port, bearer) = host("serve-mcp-counters");
        let root = a_vault(&fixture, "notes");
        let mut legacy = Client::legacy(port, &bearer);
        let mut modern = Client::modern(port, &bearer);
        legacy.call(
            "vault_register",
            json!({"registration": {"name": "notes", "root": root}}),
        );
        wait_for_ready(&mut legacy);

        let before = counters(port, &bearer);
        for _ in 0..5 {
            let _ = Client::legacy(port, &bearer);
            legacy.tools();
            legacy.request("ping", json!({}));
            modern.request("server/discover", json!({}));
            modern.tools();
            assert!(legacy.call("help", json!({}))["structuredContent"]["topics"].is_array());
            assert_eq!(
                modern.call("help", json!({"topic":"repair"}))["structuredContent"]["topic"],
                "repair"
            );
            assert_eq!(
                modern.call("help", json!({"topic":"repair","mode":"apply"}))["isError"],
                true
            );
        }
        let after = counters(port, &bearer);
        assert_eq!(moved(&before, &after, "serve.dispatches"), 0);
        assert_eq!(moved(&before, &after, "host.request.requests"), 0);
        assert_eq!(moved(&before, &after, "mcp.calls"), 0);
        // Each round: a new client's two opening messages, and seven requests.
        assert_eq!(moved(&before, &after, "mcp.messages"), 45);
        assert_eq!(after["mcp.tool_list_derivations"], 1);

        for client in [&mut legacy, &mut modern] {
            let before = counters(port, &bearer);
            let result = client.call(
                "get",
                serde_json::to_value(norn_wire::GetParams::new(
                    typed_notes(),
                    norn_wire::ResolutionTarget::new("alpha").unwrap(),
                ))
                .unwrap(),
            );
            assert!(result.get("isError").is_none(), "{result}");
            let after = counters(port, &bearer);
            assert_eq!(moved(&before, &after, "serve.dispatches"), 1);
            assert_eq!(moved(&before, &after, "serve.ready_retries"), 0);
            assert_eq!(moved(&before, &after, "mcp.calls"), 1);
            assert_eq!(moved(&before, &after, "mcp.messages"), 1);
        }
        assert_eq!(served.terminate().0.code(), Some(0));
    }
}
