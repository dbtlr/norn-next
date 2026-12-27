//! MCP protocol translation and derived tool schema suite (2025-11-25 and 2026-07-28).
//!
//! Every emitted message and tool definition is validated against its revision's
//! vendored schema.

mod fixtures;

use norn_mcp::{Target, Tool, ToolList};
use norn_wire::{ApplyMode, Verb};

fn wire_tools(list: &ToolList) -> impl Iterator<Item = (&Tool, Verb, Option<ApplyMode>)> {
    list.tools.iter().filter_map(|tool| match tool.target {
        Target::Wire { verb, mode } => Some((tool, verb, mode)),
        Target::Preview | Target::Help => {
            assert!(["preview", "help"].contains(&tool.name.as_str()));
            None
        }
    })
}

mod messages {
    use super::fixtures::assert_valid;
    use norn_mcp::{
        Answer, Headers, INSTRUCTIONS, LEGACY_VERSION, MODERN_VERSION, Message, PreparedToolLists,
        Revision, ToolList, handle,
    };
    use norn_wire::{ApplyMode, ErrorDetail, ErrorEnvelope, FaultClass, UntrustedReason, Verb};
    use serde_json::{Value, json};

    const LEGACY: &str = LEGACY_VERSION;
    const MODERN: &str = MODERN_VERSION;

    fn prepared() -> &'static PreparedToolLists {
        static PREPARED: std::sync::OnceLock<PreparedToolLists> = std::sync::OnceLock::new();
        PREPARED.get_or_init(|| {
            let list = ToolList::derive(Verb::ALL).unwrap();
            assert_eq!(list.tools.len(), 30);
            list.prepare("0.0.0+test")
        })
    }

    // Measure every tool together before transport compression, including
    // future additions. The limit leaves room for one more large tool. One
    // `preview` in place of a second copy of ten write tools took the legacy
    // result from 168,223 bytes to 105,204, and from 42,156 o200k_base tokens
    // to 26,366.
    const DISCOVERY_BYTES: usize = 112_000;

    #[test]
    fn legacy_discovery_fits_its_byte_limit() {
        let bytes = prepared().legacy_body.len();
        eprintln!("2025-11-25 tools/list: {bytes} bytes");
        assert!(
            bytes <= DISCOVERY_BYTES,
            "2025-11-25 tools/list: {bytes} bytes"
        );
    }

    // Including serverInfo, the modern result went from 168,374 bytes to
    // 105,351, and from 42,203 tokens to 26,408.
    #[test]
    fn modern_discovery_fits_its_byte_limit() {
        let bytes = prepared().modern_body.len();
        eprintln!("2026-07-28 tools/list: {bytes} bytes");
        assert!(
            bytes <= DISCOVERY_BYTES,
            "2026-07-28 tools/list: {bytes} bytes"
        );
    }

    /// The header set a request is sent with.
    #[derive(Clone, Copy, Default)]
    struct Sent<'a> {
        version: Option<&'a str>,
        method: Option<&'a str>,
        name: Option<&'a str>,
    }

    impl<'a> Sent<'a> {
        fn headers(&self) -> Headers<'a> {
            Headers {
                protocol_version: self.version.map(str::as_bytes),
                method: self.method.map(str::as_bytes),
                name: self.name.map(str::as_bytes),
            }
        }
    }

    /// A 2025-era request's headers after `initialize`.
    fn legacy_headers<'a>() -> Sent<'a> {
        Sent {
            version: Some(LEGACY),
            ..Sent::default()
        }
    }

    /// A conforming 2026-07-28 request's headers for `method`, naming `name`.
    fn modern_headers<'a>(method: &'a str, name: Option<&'a str>) -> Sent<'a> {
        Sent {
            version: Some(MODERN),
            method: Some(method),
            name,
        }
    }

    /// The metadata every 2026-07-28 request carries.
    fn meta() -> Value {
        json!({
            "io.modelcontextprotocol/protocolVersion": MODERN,
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
            "io.modelcontextprotocol/logLevel": "info",
        })
    }

    fn request(id: Value, method: &str, params: Value) -> Vec<u8> {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            .to_string()
            .into_bytes()
    }

    fn modern_request(method: &str, mut params: Value) -> Vec<u8> {
        params["_meta"] = meta();
        request(json!(1), method, params)
    }

    fn answered(sent: Sent<'_>, body: &[u8]) -> Answer {
        match handle(prepared(), sent.headers(), body) {
            Message::Answered(answer) => answer,
            Message::Call(call) => panic!("answered as a call to {}", call.verb),
        }
    }

    fn body(answer: &Answer) -> Value {
        serde_json::from_slice(&answer.body).unwrap()
    }

    fn revision_name(revision: Revision) -> &'static str {
        match revision {
            Revision::Legacy => LEGACY,
            Revision::Modern => MODERN,
        }
    }

    /// Assert `answer` is the JSON-RPC error `code` at `status`, valid in each
    /// of `revisions`, with `id` echoed or omitted, never `null`.
    fn assert_error(
        answer: &Answer,
        status: u16,
        code: i32,
        id: Option<Value>,
        revisions: &[&str],
    ) {
        let value = body(answer);
        assert_eq!(answer.status, status, "{value}");
        assert_eq!(answer.error_code, Some(code), "{value}");
        assert_eq!(value["error"]["code"], code, "{value}");
        assert_eq!(value.get("id").cloned(), id, "{value}");
        assert!(value.get("id") != Some(&Value::Null), "{value}");
        // A JSON-RPC error never carries a wire code.
        let text = value.to_string();
        for namespace in ["serve/", "host/", "vault/", "engine/", "request/", "token/"] {
            assert!(!text.contains(namespace), "{value}");
        }
        for revision in revisions {
            assert_valid(revision, "JSONRPCErrorResponse", &value);
            assert_valid(revision, "JSONRPCMessage", &value);
        }
    }

    /// Assert `answer` is a 200 result valid as `definition` under `revision`,
    /// and answer the result.
    fn assert_result(answer: &Answer, revision: &str, definition: &str) -> Value {
        let value = body(answer);
        assert_eq!(answer.status, 200, "{value}");
        assert_eq!(answer.error_code, None, "{value}");
        assert_valid(revision, "JSONRPCResultResponse", &value);
        assert_valid(revision, "JSONRPCMessage", &value);
        assert_valid(revision, definition, &value["result"]);
        if revision == MODERN {
            assert_eq!(value["result"]["resultType"], "complete");
            assert_eq!(
                value["result"]["_meta"]["io.modelcontextprotocol/serverInfo"],
                json!({"name": "norn", "version": "0.0.0+test"})
            );
        }
        value["result"].clone()
    }

    // § Errors, row by row, in both revisions.

    #[test]
    fn a_body_that_is_not_json_is_a_parse_error_with_no_id() {
        for sent in [legacy_headers(), modern_headers("tools/list", None)] {
            for body in [b"{not json".as_slice(), b"", b"{\"id\":1,", b"{} trailing"] {
                assert_error(&answered(sent, body), 400, -32700, None, &[LEGACY, MODERN]);
            }
        }
    }

    #[test]
    fn an_invalid_request_structure_is_refused_with_its_id_where_it_reads() {
        let cases: [(&[u8], Option<Value>); 10] = [
            (br#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#, None),
            (br#""a string""#, None),
            (
                br#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
                Some(json!(1)),
            ),
            (br#"{"id":"a","method":"ping"}"#, Some(json!("a"))),
            (br#"{"jsonrpc":"2.0","id":2}"#, Some(json!(2))),
            (br#"{"jsonrpc":"2.0","id":2,"method":7}"#, Some(json!(2))),
            (br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, None),
            (br#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#, None),
            (
                br#"{"jsonrpc":"2.0","id":3,"method":"ping","params":[]}"#,
                Some(json!(3)),
            ),
            (
                br#"{"jsonrpc":"2.0","id":3,"method":"ping","params":null}"#,
                Some(json!(3)),
            ),
        ];
        for sent in [legacy_headers(), modern_headers("ping", None)] {
            for (body, id) in &cases {
                assert_error(
                    &answered(sent, body),
                    400,
                    -32600,
                    id.clone(),
                    &[LEGACY, MODERN],
                );
            }
        }
    }

    #[test]
    fn a_2025_request_with_another_legacy_version_is_an_invalid_request() {
        for version in ["2025-06-18", "2025-03-26", "2024-11-05"] {
            let sent = Sent {
                version: Some(version),
                ..Sent::default()
            };
            let answer = answered(sent, &request(json!(4), "tools/list", json!({})));
            assert_error(&answer, 400, -32600, Some(json!(4)), &[LEGACY]);
        }
    }

    /// A headerless request is not assumed to be 2025-03-26: this server does not
    /// speak it, so the header is a missing required header.
    #[test]
    fn a_2025_request_without_the_version_header_is_a_header_mismatch() {
        for method in ["tools/list", "tools/call", "ping", "resources/list"] {
            let answer = answered(Sent::default(), &request(json!(5), method, json!({})));
            assert_error(&answer, 400, -32020, Some(json!(5)), &[LEGACY]);
        }
    }

    #[test]
    fn a_modern_request_missing_a_required_meta_field_is_invalid_params() {
        let without = |field: &str| {
            let mut meta = meta();
            meta.as_object_mut().unwrap().remove(field);
            meta
        };
        let bodies = [
            // Modern by its header alone, with no metadata.
            request(json!(6), "tools/list", json!({})),
            request(
                json!(6),
                "tools/list",
                json!({"_meta": without("io.modelcontextprotocol/clientCapabilities")}),
            ),
            request(
                json!(6),
                "tools/list",
                json!({"_meta": without("io.modelcontextprotocol/protocolVersion")}),
            ),
        ];
        for body in bodies {
            let answer = answered(modern_headers("tools/list", None), &body);
            assert_error(&answer, 400, -32602, Some(json!(6)), &[MODERN]);
        }
        // A header naming a version this server does not know is modern too.
        let sent = Sent {
            version: Some("2099-01-01"),
            method: Some("tools/list"),
            name: None,
        };
        let answer = answered(sent, &request(json!(6), "tools/list", json!({})));
        assert_error(&answer, 400, -32602, Some(json!(6)), &[MODERN]);
    }

    /// A `_meta` that is present but does not read is refused as a structure
    /// fault before the revision is told, whatever header it is sent with: read
    /// as absent, a 2026-07-28 request would be served on the 2025-era path past
    /// its header checks.
    #[test]
    fn a_meta_that_does_not_read_is_an_invalid_request_in_either_revision() {
        const CAPABILITIES: &str = r#""io.modelcontextprotocol/clientCapabilities":{}"#;
        let twice = format!(
            r#"{{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{{"name":"vault_list","arguments":{{}},"_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}",{CAPABILITIES},{CAPABILITIES}}}}}}}"#
        );
        let version_twice = format!(
            r#"{{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{{"name":"vault_list","_meta":{{"io.modelcontextprotocol/protocolVersion":"{MODERN}","io.modelcontextprotocol/protocolVersion":"{MODERN}",{CAPABILITIES}}}}}}}"#
        );
        let mut bodies = vec![twice.clone().into_bytes(), version_twice.into_bytes()];
        for meta in [json!(5), json!(null), json!("x"), json!([MODERN, {}])] {
            bodies.push(request(
                json!(8),
                "tools/call",
                json!({"name": "vault_list", "_meta": meta}),
            ));
        }
        let header_sets = [
            // The reproduction: a 2025-11-25 header against 2026-07-28 metadata.
            legacy_headers(),
            modern_headers("tools/call", Some("vault_list")),
            Sent::default(),
        ];
        for sent in header_sets {
            for body in &bodies {
                let answer = answered(sent, body);
                assert_error(&answer, 400, -32600, Some(json!(8)), &[LEGACY, MODERN]);
            }
        }
        // With the duplicate removed, the same request is modern and refused for
        // its conflicting header.
        let once = twice.replacen(&format!(",{CAPABILITIES}"), "", 1);
        assert_ne!(once, twice);
        let answer = answered(legacy_headers(), once.as_bytes());
        assert_error(&answer, 400, -32020, Some(json!(8)), &[MODERN]);
    }

    /// A `_meta` protocol version that is present but not a string is still
    /// carried: the request is 2026-07-28, refused for the version it lacks,
    /// never served as 2025-era.
    #[test]
    fn a_meta_version_that_is_not_a_string_still_makes_a_request_modern() {
        for version in [json!(null), json!(20260728), json!({}), json!([MODERN])] {
            let mut meta = meta();
            meta["io.modelcontextprotocol/protocolVersion"] = version;
            let body = request(
                json!(9),
                "tools/call",
                json!({"name": "vault_list", "_meta": meta}),
            );
            for sent in [legacy_headers(), Sent::default()] {
                let answer = answered(sent, &body);
                assert_error(&answer, 400, -32602, Some(json!(9)), &[MODERN]);
            }
        }
    }

    #[test]
    fn an_unsupported_meta_version_lists_every_supported_version() {
        for requested in ["2027-01-01", "2025-11-25"] {
            let mut meta = meta();
            meta["io.modelcontextprotocol/protocolVersion"] = json!(requested);
            let body = request(json!(7), "tools/list", json!({"_meta": meta}));
            let sent = Sent {
                version: Some(requested),
                method: Some("tools/list"),
                name: None,
            };
            let answer = answered(sent, &body);
            assert_error(&answer, 400, -32022, Some(json!(7)), &[MODERN]);
            assert_valid(MODERN, "UnsupportedProtocolVersionError", &body_of(&answer));
            assert_eq!(
                body_of(&answer)["error"]["data"],
                json!({"supported": [MODERN, LEGACY], "requested": requested})
            );
        }
    }

    fn body_of(answer: &Answer) -> Value {
        body(answer)
    }

    #[test]
    fn a_header_that_disagrees_with_the_body_or_is_missing_is_a_header_mismatch() {
        let call = modern_request("tools/call", json!({"name": "find", "arguments": {}}));
        let list = modern_request("tools/list", json!({}));
        let cases: [(Sent<'_>, &Vec<u8>); 8] = [
            (
                Sent {
                    version: None,
                    ..modern_headers("tools/list", None)
                },
                &list,
            ),
            (
                Sent {
                    version: Some("2099-01-01"),
                    ..modern_headers("tools/list", None)
                },
                &list,
            ),
            (
                Sent {
                    method: None,
                    ..modern_headers("tools/list", None)
                },
                &list,
            ),
            (modern_headers("tools/call", None), &list),
            (modern_headers("tools/call", None), &call),
            (modern_headers("tools/call", Some("get")), &call),
            (modern_headers("tools/call", Some("=?base64?Z2V0?=")), &call),
            (
                modern_headers("tools/call", Some("=?base64?not base64?=")),
                &call,
            ),
        ];
        for (sent, body) in cases {
            let answer = answered(sent, body);
            assert_error(&answer, 400, -32020, Some(json!(1)), &[MODERN]);
            assert_valid(MODERN, "HeaderMismatchError", &body_of(&answer));
        }
        // The base64 form of the right name is the name.
        let Message::Call(call) = handle(
            prepared(),
            modern_headers("tools/call", Some("=?base64?ZmluZA==?=")).headers(),
            &call,
        ) else {
            panic!("a base64 name that decodes to the tool's is accepted");
        };
        assert_eq!(call.verb, Verb::Find);
    }

    #[test]
    fn an_unknown_tool_bad_arguments_or_a_cursor_is_invalid_params_at_200() {
        let modern = |method: &str, params: Value| modern_request(method, params);
        for (name, params) in [
            ("nope", json!({"name": "nope"})),
            ("find", json!({"name": "find", "arguments": []})),
            ("find", json!({"name": "find", "arguments": "{}"})),
            ("find", json!({"name": "find", "arguments": null})),
            ("Find", json!({"name": "Find"})),
        ] {
            let answer = answered(
                legacy_headers(),
                &request(json!(8), "tools/call", params.clone()),
            );
            assert_error(&answer, 200, -32602, Some(json!(8)), &[LEGACY]);
            let answer = answered(
                modern_headers("tools/call", Some(name)),
                &modern("tools/call", params),
            );
            assert_error(&answer, 200, -32602, Some(json!(1)), &[MODERN]);
        }
        let answer = answered(
            legacy_headers(),
            &request(json!(8), "tools/list", json!({"cursor": "x"})),
        );
        assert_error(&answer, 200, -32602, Some(json!(8)), &[LEGACY]);
        let answer = answered(
            modern_headers("tools/list", None),
            &modern("tools/list", json!({"cursor": "x"})),
        );
        assert_error(&answer, 200, -32602, Some(json!(1)), &[MODERN]);
    }

    /// **The native-only verbs are never tools.** The
    /// named exception to the served-verb rule is exactly `token_add`,
    /// `token_list`, `token_revoke`, `transition_prepare`,
    /// `vault_set_audit`, `vault_recover_audit`, `audit_export` and `audit_purge`: derived from
    /// every verb, the list holds every other
    /// verb's tool and none of theirs, and a call naming one is refused as an
    /// unknown tool in both revisions, with no wire code in the answer.
    #[test]
    fn the_token_commands_are_left_out_of_the_tools_and_refused_as_unknown() {
        let token_verbs = [
            "token_add",
            "token_list",
            "token_revoke",
            "transition_prepare",
            "vault_set_audit",
            "vault_recover_audit",
            "audit_export",
            "audit_purge",
        ];
        assert_eq!(norn_mcp::NATIVE_ONLY.map(|verb| verb.as_str()), token_verbs);
        let named: std::collections::BTreeSet<&str> = prepared()
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        for verb in Verb::ALL {
            let native_only = token_verbs.contains(&verb.as_str());
            assert_eq!(named.contains(verb.as_str()), !native_only, "{verb}");
        }
        for name in token_verbs {
            assert!(
                !String::from_utf8_lossy(&prepared().legacy_body).contains(name),
                "{name} is listed"
            );
            assert!(
                !String::from_utf8_lossy(&prepared().modern_body).contains(name),
                "{name} is listed"
            );
            let params = json!({"name": name, "arguments": {"label": "laptop"}});
            let answer = answered(
                legacy_headers(),
                &request(json!(8), "tools/call", params.clone()),
            );
            assert_error(&answer, 200, -32602, Some(json!(8)), &[LEGACY]);
            let answer = answered(
                modern_headers("tools/call", Some(name)),
                &modern_request("tools/call", params),
            );
            assert_error(&answer, 200, -32602, Some(json!(1)), &[MODERN]);
        }
    }

    #[test]
    fn an_unknown_method_is_method_not_found_200_legacy_and_404_modern() {
        for method in [
            "logging/setLevel",
            "subscriptions/listen",
            "resources/list",
            "resources/read",
            "prompts/list",
            "completion/complete",
            "server/discover",
        ] {
            let answer = answered(legacy_headers(), &request(json!(9), method, json!({})));
            assert_error(&answer, 200, -32601, Some(json!(9)), &[LEGACY]);
        }
        for method in [
            "initialize",
            "ping",
            "logging/setLevel",
            "resources/list",
            "prompts/list",
            "completion/complete",
        ] {
            let answer = answered(
                modern_headers(method, None),
                &modern_request(method, json!({})),
            );
            assert_error(&answer, 404, -32601, Some(json!(1)), &[MODERN]);
        }
    }

    // § Methods.

    #[test]
    fn initialize_negotiates_2025_11_25_whatever_it_requests_or_carries() {
        for (requested, header) in [
            (LEGACY, None),
            ("2024-11-05", None),
            ("2099-01-01", None),
            (LEGACY, Some("2025-06-18")),
            (LEGACY, Some(LEGACY)),
        ] {
            let params = json!({
                "protocolVersion": requested,
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            });
            let sent = Sent {
                version: header,
                ..Sent::default()
            };
            let answer = answered(sent, &request(json!("init"), "initialize", params));
            let result = assert_result(&answer, LEGACY, "InitializeResult");
            assert_eq!(body(&answer)["id"], "init");
            assert_eq!(
                result,
                json!({
                    "protocolVersion": LEGACY,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "norn", "version": "0.0.0+test"},
                    "instructions": INSTRUCTIONS,
                })
            );
        }
    }

    /// Some clients keep only the first 512 characters and some cut at 4,096,
    /// so the way to change a vault safely comes whole within the first.
    #[test]
    fn instructions_open_with_the_reviewed_write_path_and_name_only_served_tools() {
        assert!(INSTRUCTIONS.chars().count() <= 4_096);
        let opening: String = INSTRUCTIONS.chars().take(512).collect();
        let mut rest = opening.as_str();
        for step in [
            "`vault_list`",
            "`find`",
            "`get`",
            "`preview`",
            "`action`",
            "`arguments`",
            "writes nothing",
            "every change and warning",
            "`structuredContent.report.review`",
            "After approval",
            "same arguments",
            "`approval`",
            "`approve`",
            "Without `approve`",
            "immediately",
            "After a lost reply",
        ] {
            let at = rest
                .find(step)
                .unwrap_or_else(|| panic!("{step} is missing or out of order: {opening}"));
            rest = &rest[at + step.len()..];
        }
        // The opening paragraph is the path, and none of it is cut.
        let path = INSTRUCTIONS.split("\n\n").next().unwrap();
        assert!(opening.starts_with(path), "{opening}");

        let list = ToolList::derive(Verb::ALL).unwrap();
        let fields = [
            "action",
            "arguments",
            "approval",
            "approve",
            "dry_run",
            "isError",
            "structuredContent.report.review",
            "structuredContent.unsatisfied",
        ];
        for word in INSTRUCTIONS.split('`').skip(1).step_by(2) {
            assert!(
                fields.contains(&word) || list.tools.iter().any(|tool| tool.name == word),
                "`{word}` is no tool or field a client meets"
            );
        }
        for tool in &list.tools {
            for sentence in tool.description.split(". ").filter(|s| s.len() > 20) {
                assert!(
                    !INSTRUCTIONS.contains(sentence),
                    "{} already says: {sentence}",
                    tool.name
                );
            }
        }
    }

    #[test]
    fn ping_server_discover_and_tools_list_are_answered_from_constants() {
        let result = assert_result(
            &answered(legacy_headers(), &request(json!(1), "ping", json!({}))),
            LEGACY,
            "EmptyResult",
        );
        assert_eq!(result, json!({}));
        let result = assert_result(
            &answered(
                modern_headers("server/discover", None),
                &modern_request("server/discover", json!({})),
            ),
            MODERN,
            "DiscoverResult",
        );
        assert_eq!(result["supportedVersions"], json!([MODERN, LEGACY]));
        assert_eq!(result["capabilities"], json!({"tools": {}}));
        assert_eq!(result["ttlMs"], 300_000);
        assert_eq!(result["cacheScope"], "public");
        assert_eq!(result["instructions"], INSTRUCTIONS);

        let result = assert_result(
            &answered(
                legacy_headers(),
                &request(json!(1), "tools/list", json!({})),
            ),
            LEGACY,
            "ListToolsResult",
        );
        assert_eq!(result["tools"].as_array().unwrap().len(), 30);
        assert!(result.get("nextCursor").is_none());
        // `params` may be absent on a 2025-era request.
        let bare = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        assert_result(&answered(legacy_headers(), bare), LEGACY, "ListToolsResult");
        let result = assert_result(
            &answered(
                modern_headers("tools/list", None),
                &modern_request("tools/list", json!({})),
            ),
            MODERN,
            "ListToolsResult",
        );
        assert_eq!(result["tools"].as_array().unwrap().len(), 30);
        assert_eq!(result["ttlMs"], 300_000);
        assert_eq!(result["cacheScope"], "public");
    }

    /// Supported notifications are accepted without a body.
    #[test]
    fn a_notification_is_accepted_with_202_and_no_body() {
        for method in [
            "notifications/initialized",
            "notifications/cancelled",
            "notifications/anything",
        ] {
            let body =
                json!({"jsonrpc": "2.0", "method": method, "params": {"requestId": 3}}).to_string();
            for sent in [
                Sent::default(),
                legacy_headers(),
                modern_headers(method, None),
            ] {
                let answer = answered(sent, body.as_bytes());
                assert_eq!(answer.status, 202);
                assert!(answer.body.is_empty());
                assert_eq!(answer.error_code, None);
            }
        }
    }

    #[test]
    fn a_notification_with_an_unsupported_version_is_refused() {
        for version in ["2025-06-18", "2099-01-01"] {
            let answer = answered(
                Sent {
                    version: Some(version),
                    ..Sent::default()
                },
                br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            );
            assert_error(&answer, 400, -32600, None, &[LEGACY, MODERN]);
        }
    }

    // § Calls.

    #[test]
    fn help_lists_topics_without_a_vault_or_dispatch() {
        for (revision, list) in [
            (LEGACY, &prepared().legacy_body),
            (MODERN, &prepared().modern_body),
        ] {
            let params = json!({"name":"help"});
            let answer = if revision == LEGACY {
                answered(legacy_headers(), &request(json!(1), "tools/call", params))
            } else {
                answered(
                    modern_headers("tools/call", Some("help")),
                    &modern_request("tools/call", params),
                )
            };
            let result = assert_result(&answer, revision, "CallToolResult");
            let listed: Value = serde_json::from_slice(list).unwrap();
            let help = listed["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == "help")
                .unwrap();
            let choices = &help["inputSchema"]["properties"]["topic"]["enum"];
            assert_eq!(
                choices,
                &json!([
                    "select", "read", "filter", "repair", "edit", "control", "recover"
                ])
            );
            assert!(answer.body.len() < 512);
            assert_eq!(result["structuredContent"], json!({"topics":choices}));
            assert_eq!(help["_meta"]["modgud/groups"], json!(["read"]));
            assert_eq!(
                help["annotations"],
                json!({"readOnlyHint":true,"openWorldHint":false})
            );
        }
    }

    #[test]
    fn help_neither_bypasses_nor_expands_the_served_tool_set() {
        let mut list = ToolList::derive([Verb::Get]).unwrap();
        let refused = |tools: &ToolList, name: &str| {
            let request = request(json!(1), "tools/call", json!({"name":name,"arguments":{}}));
            let Message::Answered(answer) = handle(
                &tools.prepare("0.0.0+test"),
                legacy_headers().headers(),
                &request,
            ) else {
                panic!("{name} was dispatched");
            };
            assert_error(&answer, 200, -32602, Some(json!(1)), &[LEGACY]);
        };
        refused(&list, "apply");
        // With no write served there is nothing to preview.
        refused(&list, "preview");
        list.tools.retain(|t| t.name != "help");
        refused(&list, "help");
    }

    #[test]
    fn help_rejects_bad_arguments_without_echoing_or_executing_them() {
        let list: Value = serde_json::from_slice(&prepared().legacy_body).unwrap();
        let tools = list["tools"].as_array().unwrap();
        let tool = tools.iter().find(|t| t["name"] == "help").unwrap();
        let schema = super::fixtures::validator(&tool["inputSchema"]);
        assert!(schema.is_valid(&json!({})));
        for arguments in [
            json!({"topic":"x".repeat(10_000)}),
            json!({"topic":null}),
            json!({"topic":["repair"]}),
            json!({"topic":{"repair":null}}),
            json!({"topic":1}),
            json!({"topic":"repair","mode":"apply"}),
            json!({"vault":{"by":"name","name":"notes"}}),
            json!({"name":"delete","arguments":{"path":"alpha.md"}}),
        ] {
            assert!(!schema.is_valid(&arguments));
            let params = json!({"name":"help","arguments":arguments});
            let answer = answered(
                modern_headers("tools/call", Some("help")),
                &modern_request("tools/call", params),
            );
            assert!(answer.body.len() < 1024);
            let result = assert_result(&answer, MODERN, "CallToolResult");
            assert_eq!(result["isError"], true);
            let failure = &result["structuredContent"];
            assert_eq!(failure["class"], "request");
            assert_eq!(failure["error"]["detail"]["code"], "serve/bad-request");
            let message = failure["error"]["message"].as_str().unwrap();
            for choice in tool["inputSchema"]["properties"]["topic"]["enum"]
                .as_array()
                .unwrap()
            {
                assert!(message.contains(choice.as_str().unwrap()));
            }
        }
        let duplicate = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"help","arguments":{"topic":"edit","topic":"repair"}}}"#;
        let result = assert_result(
            &answered(legacy_headers(), duplicate),
            LEGACY,
            "CallToolResult",
        );
        assert_eq!(result["isError"], true);
    }

    #[test]
    fn help_returns_only_one_bounded_guide_with_safe_examples() {
        let list: Value = serde_json::from_slice(&prepared().legacy_body).unwrap();
        let tools = list["tools"].as_array().unwrap();
        let tool = |name: &Value| tools.iter().find(|t| t["name"] == *name).unwrap();
        let schema = &tool(&json!("help"))["inputSchema"];
        for topic in schema["properties"]["topic"]["enum"].as_array().unwrap() {
            let args = json!({"topic":topic});
            super::fixtures::validator(schema).validate(&args).unwrap();
            let params = json!({"name":"help","arguments":args});
            let answer = answered(
                modern_headers("tools/call", Some("help")),
                &modern_request("tools/call", params),
            );
            assert!(
                answer.body.len() <= 3_072,
                "{topic}: {} bytes",
                answer.body.len()
            );
            let result = assert_result(&answer, MODERN, "CallToolResult");
            let report = &result["structuredContent"];
            assert_eq!(&report["topic"], topic);
            assert!(report.get("topics").is_none());
            let guide = report["guide"].as_str().unwrap();
            assert!(!guide.is_empty());
            let examples = report["examples"].as_array().unwrap();
            assert!(!examples.is_empty());
            for example in examples {
                let listed = tool(&example["name"]);
                assert_eq!(listed["annotations"]["readOnlyHint"], true);
                assert!(example["arguments"].get("mode").is_none());
                super::fixtures::validator(&listed["inputSchema"])
                    .validate(&example["arguments"])
                    .unwrap();
                if example["name"] == "preview" {
                    let write = tool(&example["arguments"]["action"]);
                    super::fixtures::validator(&write["inputSchema"])
                        .validate(&example["arguments"]["arguments"])
                        .unwrap();
                }
            }
            for word in match topic.as_str().unwrap() {
                "repair" | "edit" => &[
                    "immediately",
                    "structuredContent.report.review",
                    "same arguments",
                    "approve",
                    "links_unchecked",
                    "vault/approval-refused",
                    "error.detail.fresh",
                ][..],
                "control" => &[
                    "approve",
                    "init",
                    "vault_migrate",
                    "immediate",
                    "reload_refused",
                ],
                "recover" => &[
                    "send the same call again with the same approve",
                    "already_applied",
                    "error.detail.earlier",
                    "landed",
                    "unknown",
                    "error.detail.plan",
                    "already_landed",
                    "links_unchecked",
                    "original preview",
                ],
                _ => &[],
            } {
                assert!(guide.contains(word), "{topic} missing {word}");
            }
            if topic == "edit" {
                assert!(
                    guide.contains("validate"),
                    "edit needs a link check after apply"
                );
            }
        }
    }

    #[test]
    fn every_wire_tool_resolves_to_its_verb_and_mode_in_both_revisions() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        for (tool, verb, mode) in super::wire_tools(&list) {
            let arguments = json!({"vault": {"by": "name", "name": "notes"}, "z": [1, {"a": 2}]});
            for revision in [Revision::Legacy, Revision::Modern] {
                let (sent, body) = match revision {
                    Revision::Legacy => (
                        legacy_headers(),
                        request(
                            json!(10),
                            "tools/call",
                            json!({"name": tool.name, "arguments": arguments}),
                        ),
                    ),
                    Revision::Modern => (
                        modern_headers("tools/call", Some(&tool.name)),
                        modern_request(
                            "tools/call",
                            json!({"name": tool.name, "arguments": arguments}),
                        ),
                    ),
                };
                let Message::Call(call) = handle(prepared(), sent.headers(), &body) else {
                    panic!("{} is a call", tool.name);
                };
                assert_eq!(call.verb, verb, "{}", tool.name);
                assert_eq!(call.mode, mode, "{}", tool.name);
                assert_eq!(call.reply.revision(), revision);
                // The arguments are the bytes as they arrived, a slice of the body.
                let text = std::str::from_utf8(call.arguments).unwrap();
                assert_eq!(serde_json::from_str::<Value>(text).unwrap(), arguments);
                let at = call.arguments.as_ptr() as usize - body.as_ptr() as usize;
                assert_eq!(&body[at..at + call.arguments.len()], call.arguments);
            }
        }
        // Absent arguments read as `{}`.
        let body = request(json!(10), "tools/call", json!({"name": "vault_list"}));
        let Message::Call(call) = handle(prepared(), legacy_headers().headers(), &body) else {
            panic!("a call");
        };
        assert_eq!(call.arguments, b"{}");
    }

    /// `tools/call` of `tool` with `arguments` as written, in `revision`.
    fn call_of(revision: Revision, tool: &str, arguments: &str) -> Vec<u8> {
        let meta = match revision {
            Revision::Legacy => String::new(),
            Revision::Modern => format!(r#","_meta":{}"#, meta()),
        };
        format!(
            r#"{{"jsonrpc":"2.0","id":"c","method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}{meta}}}}}"#
        )
        .into_bytes()
    }

    /// The body the call reaches the wire with, or the refusal's message.
    fn dispatched(tool: &str, arguments: &str) -> Result<(Verb, String), String> {
        let answers = [Revision::Legacy, Revision::Modern].map(|revision| {
            let sent = match revision {
                Revision::Legacy => legacy_headers(),
                Revision::Modern => modern_headers("tools/call", Some(tool)),
            };
            let body = call_of(revision, tool, arguments);
            let refusal = match handle(prepared(), sent.headers(), &body) {
                Message::Answered(answer) => answer,
                Message::Call(call) => match call.splice() {
                    Ok(splice) => {
                        let body = splice.apply(call.arguments).into_owned();
                        return Ok((call.verb, String::from_utf8(body).unwrap()));
                    }
                    Err(answer) => answer,
                },
            };
            let result = assert_result(&refusal, revision_name(revision), "CallToolResult");
            assert_eq!(result["isError"], true);
            let failure = &result["structuredContent"];
            assert_eq!(failure["class"], "request");
            assert_eq!(failure["error"]["detail"]["code"], "serve/bad-request");
            Err(failure["error"]["message"].as_str().unwrap().to_owned())
        });
        let [legacy, modern] = answers;
        assert_eq!(legacy, modern, "one answer in both revisions");
        legacy
    }

    /// **A preview is the write tool's own call in its preview mode**: every
    /// verb that writes through a plan is an `action`, and its arguments reach
    /// the wire as the caller wrote them.
    #[test]
    fn a_preview_runs_the_named_write_with_the_arguments_as_written() {
        let writes: Vec<Verb> = Verb::ALL.into_iter().filter(Verb::takes_mode).collect();
        assert_eq!(writes.len(), 10);
        let list: Value = serde_json::from_slice(&prepared().legacy_body).unwrap();
        let tools = list["tools"].as_array().unwrap();
        let preview = tools.iter().find(|tool| tool["name"] == "preview").unwrap();
        let names: Vec<_> = writes.iter().map(|verb| verb.as_str()).collect();
        assert_eq!(
            preview["inputSchema"]["properties"]["action"]["enum"],
            json!(names)
        );
        for verb in writes {
            // Neither the order nor a repeated key is lost on the way.
            let sent = format!(r#"{{"action":"{verb}","arguments":{{"z":1,"a":[1.0],"z":2}}}}"#);
            assert_eq!(
                dispatched("preview", &sent).unwrap(),
                (
                    verb,
                    r#"{"mode":"preview","answer":"short","z":1,"a":[1.0],"z":2}"#.to_owned()
                )
            );
            let old = format!("{verb}_preview");
            let answer = answered(legacy_headers(), &call_of(Revision::Legacy, &old, "{}"));
            assert_error(&answer, 200, -32602, Some(json!("c")), &[LEGACY]);
        }
    }

    /// **An answer over MCP is short unless the caller asks for the full one**,
    /// beside a preview's arguments, among them, or among a write's own.
    #[test]
    fn an_answer_is_short_unless_the_full_one_is_asked_for() {
        let set = |arguments: &str| dispatched("set", arguments).unwrap().1;
        assert_eq!(set("{ }"), r#"{"mode":"apply","answer":"short" }"#);
        assert_eq!(
            set(r#"{"answer":"full"}"#),
            r#"{"mode":"apply","answer":"full"}"#
        );
        let preview = |arguments: &str| dispatched("preview", arguments).unwrap().1;
        assert_eq!(
            preview(r#"{"answer":"full","action":"set","arguments":{"path":"a.md"}}"#),
            r#"{"mode":"preview","answer":"full","path":"a.md"}"#
        );
        assert_eq!(
            preview(r#"{"action":"set","arguments":{"answer":"full"}}"#),
            r#"{"mode":"preview","answer":"full"}"#
        );
        // A verb that writes no plan has no such field.
        assert_eq!(dispatched("find", "{}").unwrap().1, "{}");
    }

    /// **What is wrong with a preview's arguments is said with the write tool's
    /// name**, and nothing is dispatched.
    #[test]
    fn a_misread_preview_names_the_write_tool_and_what_is_wrong() {
        for (arguments, wrong) in [
            (r#"{"action":"set"}"#, "`arguments` must be an object"),
            (
                r#"{"action":"set","arguments":[]}"#,
                "`arguments` must be an object",
            ),
            (r#"{"action":"set","path":"a.md"}"#, "`path` is no field"),
            (
                r#"{"action":"set","arguments":{},"approve":"x"}"#,
                "`approve` is no field",
            ),
            (
                r#"{"action":"set","arguments":{},"arguments":{}}"#,
                "`arguments` is given twice",
            ),
            (
                r#"{"action":"set","arguments":{},"answer":"long"}"#,
                "`short` or `full`",
            ),
            (
                r#"{"action":"set","arguments":{},"answer":null}"#,
                "`short` or `full`",
            ),
            (
                r#"{"action":"set","answer":"full","arguments":{"answer":"full"}}"#,
                "`answer` is given twice",
            ),
            (
                r#"{"action":"set","arguments":{"mode":"preview"}}"#,
                "without a `mode`",
            ),
            (
                r#"{"action":"set","arguments":{"mod\u0065":"apply"}}"#,
                "without a `mode`",
            ),
            (
                r#"{"action":"set","arguments":{"approve":"x"}}"#,
                "`approve` belongs on the call",
            ),
        ] {
            let message = dispatched("preview", arguments).unwrap_err();
            assert!(
                message.starts_with("cannot preview `set`: ") && message.contains(wrong),
                "{arguments}: {message}"
            );
            assert!(message.ends_with("nothing was dispatched"), "{message}");
        }
        // An action that names no write is answered with those that do.
        for action in [r#""find""#, r#""set_preview""#, r#""preview""#, "7", "null"] {
            let sent = format!(r#"{{"action":{action},"arguments":{{}}}}"#);
            let message = dispatched("preview", &sent).unwrap_err();
            assert!(message.contains("one of apply, set, edit"), "{message}");
        }
        assert!(
            dispatched("preview", "{}")
                .unwrap_err()
                .contains("`action`")
        );
    }

    fn call_reply(revision: Revision) -> norn_mcp::Reply {
        let sent = match revision {
            Revision::Legacy => legacy_headers(),
            Revision::Modern => modern_headers("tools/call", Some("set")),
        };
        match handle(prepared(), sent.headers(), &call_of(revision, "set", "{}")) {
            Message::Call(call) => {
                assert_eq!(call.mode, Some(ApplyMode::Apply));
                call.reply
            }
            Message::Answered(answer) => panic!("{}", String::from_utf8_lossy(&answer.body)),
        }
    }

    /// A report reaches both channels: `structuredContent` is the report
    /// verbatim, and the text block is the same JSON as a string.
    #[test]
    fn a_report_is_composed_into_both_channels_from_its_bytes() {
        let report = br#"{"reading":{"trust":{"state":"ready"}},"unsatisfied":[{"unsatisfied":"unknown_sort_key","key":"t\u00e9","did_you_mean":["\"q\"\\"]}],"advisories":[],"report":{"outcome":"previewed","forecast":{"folders_made":[]}}}"#;
        for revision in [Revision::Legacy, Revision::Modern] {
            let reply = call_reply(revision);
            let answer = reply.report(report);
            assert_eq!(answer.status, 200);
            let result = assert_result(&answer, revision_name(revision), "CallToolResult");
            let expected: Value = serde_json::from_slice(report).unwrap();
            assert_eq!(result["structuredContent"], expected);
            assert_eq!(result["content"].as_array().unwrap().len(), 1);
            assert_eq!(result["content"][0]["type"], "text");
            let text = result["content"][0]["text"].as_str().unwrap();
            assert_eq!(
                text.as_bytes(),
                report,
                "the text is the report's own bytes"
            );
            assert!(result.get("isError").is_none());
            // structuredContent is the report verbatim, byte for byte.
            let needle = br#""structuredContent":"#;
            let at = answer
                .body
                .windows(needle.len())
                .position(|window| window == needle)
                .unwrap()
                + needle.len();
            assert_eq!(&answer.body[at..at + report.len()], report);
        }
    }

    fn one_envelope_per_class() -> Vec<(FaultClass, ErrorEnvelope)> {
        let details = [
            ErrorDetail::bad_request(),
            ErrorDetail::unauthorized(),
            ErrorDetail::unknown_verb(),
            ErrorDetail::drain_refused(),
            ErrorDetail::request_too_large(),
            ErrorDetail::busy(),
            ErrorDetail::token_file_unreadable(),
            ErrorDetail::entry_untrusted(UntrustedReason::leg_unwound("panicked")),
        ];
        let envelopes: Vec<_> = details
            .into_iter()
            .map(|detail| {
                let envelope = ErrorEnvelope::new("refused", detail);
                (envelope.fault_class(), envelope)
            })
            .collect();
        let classes: Vec<_> = envelopes.iter().map(|(class, _)| *class).collect();
        assert_eq!(classes, FaultClass::ALL, "one envelope per class, in order");
        envelopes
    }

    /// **A wire failure is an `isError` result carrying its class**, never a
    /// JSON-RPC error: the envelope whole, its code unlaundered, and the class
    /// beside it in band.
    #[test]
    fn every_fault_class_reaches_an_is_error_result_carrying_it() {
        for revision in [Revision::Legacy, Revision::Modern] {
            let reply = call_reply(revision);
            for (class, envelope) in one_envelope_per_class() {
                let answer = reply.failure(&envelope);
                assert_eq!(answer.status, 200);
                let result = assert_result(&answer, revision_name(revision), "CallToolResult");
                assert_eq!(result["isError"], true);
                let structured = &result["structuredContent"];
                assert_eq!(
                    structured["error"],
                    serde_json::to_value(&envelope).unwrap()
                );
                assert_eq!(structured["class"], serde_json::to_value(class).unwrap());
                let text: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(&text, structured);
                assert!(body(&answer).get("error").is_none(), "not a JSON-RPC error");
            }
        }
    }

    #[test]
    fn tool_argument_refusals_carry_their_status_and_guidance() {
        for revision in [Revision::Legacy, Revision::Modern] {
            let reply = call_reply(revision);
            let answer = reply.bad_arguments(Verb::Set, "no vault");
            assert_eq!(answer.status, 200);
            assert_eq!(answer.error_code, None);
            let result = assert_result(&answer, revision_name(revision), "CallToolResult");
            assert_eq!(result["isError"], true);
            let structured = &result["structuredContent"];
            assert_eq!(structured["class"], "request");
            assert_eq!(structured["error"]["detail"]["code"], "serve/bad-request");
            assert_eq!(
                structured["error"]["message"],
                "the arguments are not `set`'s params: no vault; nothing was dispatched"
            );
        }
    }

    /// The mode is the tool's: a caller-supplied `mode` is refused for every
    /// tool that writes, in either direction, and a tool that takes no mode passes its
    /// arguments through untouched.
    #[test]
    fn a_caller_supplied_mode_is_refused_for_every_mode_tool() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        let mode_tools: Vec<_> = super::wire_tools(&list)
            .filter(|(_, _, mode)| mode.is_some())
            .collect();
        assert_eq!(mode_tools.len(), 10);
        for (tool, _, mode) in mode_tools {
            for supplied in [r#""apply""#, r#""preview""#, "null", "{}"] {
                let arguments =
                    format!(r#"{{"vault":{{"by":"name","name":"n"}},"mode":{supplied}}}"#);
                assert!(
                    norn_mcp::wire_body(arguments.as_bytes(), mode).is_err(),
                    "{} {supplied}",
                    tool.name
                );
                let message = dispatched(&tool.name, &arguments).unwrap_err();
                for part in [&tool.name, "`preview`", "without a `mode` argument"] {
                    assert!(message.contains(part), "{message}");
                }
            }
            let spliced = norn_mcp::wire_body(br#"{ }"#, mode).unwrap();
            let spliced: Value = serde_json::from_slice(&spliced).unwrap();
            assert_eq!(spliced["mode"], serde_json::to_value(mode).unwrap());
        }
        let body = br#"{"vault":{"by":"name","name":"n"},"mode":"x"}"#;
        assert_eq!(&*norn_mcp::wire_body(body, None).unwrap(), body);
    }
}

mod tools {
    use super::fixtures::{official, validator};
    use norn_mcp::{Target, ToolList, input_schema};
    use norn_wire::*;
    use serde_json::{Value, json};

    #[test]
    fn both_prepared_results_validate_and_every_input_schema_compiles() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        assert_eq!(list.tools.len(), 30);
        let prepared = list.prepare("0.0.0+test");
        for (revision, bytes) in [
            ("2025-11-25", prepared.legacy_body),
            ("2026-07-28", prepared.modern_body),
        ] {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            official(revision, "ListToolsResult")
                .validate(&body)
                .unwrap();
            assert!(body.get("nextCursor").is_none());
            let tools = body["tools"].as_array().unwrap();
            assert_eq!(tools.len(), list.tools.len());
            let tool_validator = official(revision, "Tool");
            for (tool, advertised) in list.tools.iter().zip(tools) {
                tool_validator.validate(advertised).unwrap();
                assert_eq!(advertised, &serde_json::to_value(tool).unwrap());
                validator(&advertised["inputSchema"]);
            }
        }
    }

    #[test]
    fn discovery_leaves_mode_to_the_tool() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        for tool in list.tools.iter().filter(|tool| match tool.target {
            Target::Wire { mode, .. } => mode.is_some(),
            Target::Preview => true,
            Target::Help => false,
        }) {
            let advertised = serde_json::to_string(tool).unwrap();
            assert!(
                !advertised
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word == "mode"),
                "{} advertises a native argument",
                tool.name
            );
        }
    }

    /// A client may load one tool alone, so each says when it writes and how
    /// its change is reviewed first.
    #[test]
    fn write_guidance_states_the_immediate_write_and_the_approved_one() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        for (tool, verb, mode) in super::wire_tools(&list) {
            let guidance = &tool.description;
            if mode.is_none() {
                assert!(!guidance.contains("`preview`"), "{}", tool.name);
                continue;
            }
            assert!(
                guidance.starts_with("Without `approve`, this writes immediately."),
                "{}",
                tool.name
            );
            for part in [
                "same arguments",
                "`preview`",
                &format!("`action` `{verb}`"),
                "After approval",
                "`approval` as `approve`",
            ] {
                assert!(guidance.contains(part), "{}: {part}", tool.name);
            }
            if verb == Verb::New {
                assert!(guidance.contains("`validate`"), "{}", tool.name);
            }
            let fields = &tool.input_schema["properties"];
            assert_eq!(fields["answer"]["default"], "short", "{}", tool.name);
            assert!(fields["approve"].is_object(), "{}", tool.name);
        }
        let preview = list.tools.iter().find(|t| t.name == "preview").unwrap();
        for part in [
            "writes nothing",
            "`structuredContent.report.review`",
            "every change and warning",
            "same arguments",
            "`approve`",
            "without an `approval`",
        ] {
            assert!(preview.description.contains(part), "{part}");
        }
        // It points to the write tool and repeats none of its schema.
        assert!(serde_json::to_vec(preview).unwrap().len() < 2_048);
    }

    #[test]
    fn read_guidance_distinguishes_incomplete_answers_and_page_continuations() {
        for (tool, verb, _) in super::wire_tools(
            &ToolList::derive([
                Verb::Get,
                Verb::Find,
                Verb::Search,
                Verb::Count,
                Verb::Validate,
                Verb::Describe,
            ])
            .unwrap(),
        ) {
            let guidance = &tool.description;
            assert!(guidance.contains("unsatisfied"), "{}", tool.name);
            if matches!(verb, Verb::Count | Verb::Validate) {
                assert!(
                    guidance.contains("`resolves` is unsatisfied"),
                    "{}",
                    tool.name
                );
            }
            let cursor = match verb {
                Verb::Get => "report.page.page.value.next",
                Verb::Count | Verb::Describe => "report.next",
                _ => "report.page.next",
            };
            assert!(
                guidance.contains(cursor) && guidance.contains("`after`"),
                "{}",
                tool.name
            );
        }
    }

    /// `cat`'s own description says where the text is, what guards a write and
    /// what is refused rather than cut, since a client may load it alone.
    #[test]
    fn cat_guidance_names_the_text_its_hash_and_its_refusals() {
        for (tool, _, mode) in super::wire_tools(&ToolList::derive([Verb::Cat]).unwrap()) {
            assert_eq!(tool.name, "cat");
            assert!(mode.is_none());
            for part in [
                "structuredContent.report.text",
                "content_hash",
                "newer than the index",
                "8 MiB",
                "UTF-8",
                "`get`",
            ] {
                assert!(tool.description.contains(part), "{part}");
            }
        }
    }

    #[test]
    fn discovery_preserves_root_fields_and_reachable_constraints() {
        for (tool, verb, _) in super::wire_tools(&ToolList::derive(Verb::ALL).unwrap()) {
            let mut original = serde_json::to_value(verb.params_schema()).unwrap();
            if verb.takes_mode() {
                original["properties"]
                    .as_object_mut()
                    .unwrap()
                    .remove("mode");
                original["required"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|key| key != "mode");
                // Over MCP an answer is short by default, and an absent
                // approval is no `null`.
                original["properties"]["answer"] =
                    json!({"enum":["short","full"],"default":"short"});
                original["properties"]["approve"]
                    .as_object_mut()
                    .unwrap()
                    .remove("default");
            }
            for key in ["oneOf", "anyOf", "allOf", "not", "$schema", "title"] {
                original.as_object_mut().unwrap().remove(key);
            }
            original["type"] = json!("object");
            let mut advertised = tool.input_schema.clone();
            let mut native = original
                .as_object_mut()
                .unwrap()
                .remove("$defs")
                .unwrap_or_default();
            let defs = advertised
                .as_object_mut()
                .unwrap()
                .remove("$defs")
                .unwrap_or_default();
            let mut reached = std::collections::BTreeSet::new();
            follow_refs(&advertised, &tool.input_schema, &mut reached);
            assert_eq!(
                reached.len(),
                defs.as_object().map_or(0, serde_json::Map::len),
                "{} unused definitions",
                tool.name
            );

            // The resolved envelope is the only intentionally opaque input.
            if verb == Verb::Apply {
                for (key, field) in native["ResolvedPlan"]["properties"]
                    .as_object_mut()
                    .unwrap()
                {
                    if key != "plan" {
                        *field = json!({});
                    }
                }
                let guidance = tool.input_schema.to_string();
                assert!(
                    guidance.contains("resolved plan unchanged")
                        && guidance.contains("number spellings")
                );
            }

            // Compare all branches, including operations without sample calls.
            // References remaining in discovery must agree by name. Expand
            // every other reference from the native contract at its use site.
            if let Value::Object(definitions) = defs {
                for (name, actual) in definitions {
                    let expected = native.as_object_mut().unwrap().remove(&name).unwrap();
                    // The numeric spelling rules only exist in this description.
                    if name == "AuthoredValue" {
                        assert_eq!(actual, expected);
                    }
                    original["$defs"][&name] = expected;
                    advertised["$defs"][&name] = actual;
                }
            }
            normalize_constraints(&mut native);
            normalize_constraints(&mut original);
            expand_omitted(&mut original, &native);
            drop_pinned_addresses(&mut original);
            if let Some(defs) = original.get_mut("$defs").and_then(Value::as_object_mut) {
                defs.retain(|name, _| advertised["$defs"].get(name).is_some());
            }
            normalize_constraints(&mut advertised);
            assert_eq!(
                one_by_one(advertised),
                one_by_one(original),
                "{}",
                tool.name
            );
        }
    }

    /// Take the pinned form out of every vault address, the one shape
    /// discovery leaves out.
    fn drop_pinned_addresses(value: &mut Value) {
        if let Some(branches) = value.get_mut("oneOf").and_then(Value::as_array_mut) {
            branches.retain(|branch| {
                branch["properties"]["by"]["const"] != "resolved"
                    || branch["properties"].get("registration").is_none()
            });
        }
        match value {
            Value::Object(map) => map.values_mut().for_each(drop_pinned_addresses),
            Value::Array(items) => items.iter_mut().for_each(drop_pinned_addresses),
            _ => {}
        }
    }

    /// A schema spelled with one `oneOf` branch per admitted constant, in one
    /// order, whichever way its choices were grouped. A choice is split by a
    /// constant or by a required property that holds one, which is exclusive.
    ///
    /// Two schemas with the same spelling admit the same values, unless one
    /// holds a `oneOf` as a direct branch of another with overlapping branches:
    /// those are lifted into the parent as they stand. No tool's schema nests
    /// them so.
    fn one_by_one(value: Value) -> Value {
        let mut map = match value {
            Value::Object(map) => map,
            Value::Array(items) => {
                return Value::Array(items.into_iter().map(one_by_one).collect());
            }
            other => return other,
        };
        map = map.into_iter().map(|(k, v)| (k, one_by_one(v))).collect();
        map.sort_keys();
        let mut branches = choices(Value::Object(map));
        if branches.len() == 1 {
            return branches.remove(0);
        }
        branches.sort_by_key(Value::to_string);
        json!({"oneOf": branches})
    }

    fn choices(schema: Value) -> Vec<Value> {
        let Some(map) = schema.as_object() else {
            return vec![schema];
        };
        if let (1, Some(branches)) = (map.len(), map.get("oneOf").and_then(Value::as_array)) {
            return branches.iter().cloned().flat_map(choices).collect();
        }
        if let Some(listed) = map.get("enum").and_then(Value::as_array)
            && map.keys().all(|key| key == "enum" || key == "type")
            && listed.iter().all(Value::is_string)
        {
            return listed
                .iter()
                .map(|text| json!({"const":text,"type":"string"}))
                .collect();
        }
        let is_constant = |schema: &Value| schema.get("const").is_some();
        let tag = map
            .get("required")
            .and_then(Value::as_array)
            .filter(|_| map.get("type") == Some(&json!("object")))
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(|key| {
                let held = map.get("properties")?.get(key)?.get("oneOf")?.as_array()?;
                held.iter().all(is_constant).then(|| (key.to_owned(), held))
            });
        let Some((key, constants)) = tag else {
            return vec![schema];
        };
        constants
            .iter()
            .flat_map(|constant| {
                let mut branch = schema.clone();
                branch["properties"][&key] = constant.clone();
                choices(branch)
            })
            .collect()
    }

    #[test]
    fn branches_that_differ_only_in_their_tag_become_one() {
        let branch = |op: &str, rest: Value| {
            let mut branch = json!({"type":"object","properties":{
                "op":{"type":"string","const":op},"key":{"type":"string"}},"required":["op","key"]});
            for (key, value) in rest.as_object().unwrap() {
                branch[key] = value.clone();
            }
            branch
        };
        let choice = |branches: Vec<Value>| {
            let native = json!({"properties":{"filter":{"oneOf":branches}}});
            input_schema(Verb::Find, native).unwrap().0["properties"]["filter"].take()
        };
        let with_day = json!({"properties":{"op":{"const":"on"},"day":{"type":"string"}},
            "required":["op","day"]});
        let merged = choice(vec![
            branch("has", json!({})),
            branch("on", with_day.clone()),
            branch("missing", json!({})),
        ]);
        assert_eq!(merged["oneOf"].as_array().unwrap().len(), 2);
        assert_eq!(
            merged["oneOf"][0]["properties"]["op"],
            json!({"enum":["has","missing"]})
        );
        let schema = validator(&merged);
        for (call, valid) in [
            (json!({"op":"has","key":"a"}), true),
            (json!({"op":"missing","key":"a"}), true),
            (json!({"op":"on","day":"today"}), true),
            (json!({"op":"on","key":"a"}), false),
            (json!({"op":"other","key":"a"}), false),
            (json!({"op":["has"],"key":"a"}), false),
            (json!({"key":"a"}), false),
        ] {
            assert_eq!(schema.is_valid(&call), valid, "{call}");
        }
        // Nothing is left to choose between, so the choice itself goes.
        let all = choice(vec![branch("has", json!({})), branch("missing", json!({}))]);
        assert_eq!(all["properties"]["op"], json!({"enum":["has","missing"]}));
        assert!(all.get("oneOf").is_none());

        // A value matching both of these is refused, and one branch would take it.
        for held_apart in [
            // An optional tag, or a branch that takes any other type of value.
            json!({"required":["key"]}),
            json!({"type":["object","null"]}),
        ] {
            let kept = choice(vec![
                branch("has", held_apart.clone()),
                branch("missing", held_apart.clone()),
            ]);
            assert_eq!(kept["oneOf"].as_array().unwrap().len(), 2, "{held_apart}");
        }
        let twice = choice(vec![branch("has", json!({})), branch("has", json!({}))]);
        assert_eq!(twice["oneOf"].as_array().unwrap().len(), 2);
        // More than the tag differs.
        let two = choice(vec![
            branch("has", json!({})),
            branch("missing", json!({"additionalProperties":false})),
        ]);
        assert_eq!(two["oneOf"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_choice_of_bare_constants_becomes_an_enum() {
        let field = |schema: Value| {
            input_schema(Verb::Find, json!({"properties":{"field":schema}}))
                .unwrap()
                .0["properties"]["field"]
                .take()
        };
        let constant = |text: &str| json!({"type":"string","const":text});
        assert_eq!(
            field(json!({"oneOf":[constant("a"), constant("b")],"description":"Which."})),
            json!({"enum":["a","b"],"description":"Which."})
        );
        assert_eq!(
            field(json!({"oneOf":[constant("a")]})),
            json!({"const":"a"})
        );
        // A rule beside the choice stays beside it.
        assert_eq!(
            field(json!({"oneOf":[constant("a"), constant("b")],"not":{"const":"a"}})),
            json!({"oneOf":[{"enum":["a","b"]}],"not":{"const":"a"}})
        );
        // Both descriptions say something, so neither replaces the other.
        let nested =
            json!({"oneOf":[{"const":"a","description":"The first."}],"description":"Which."});
        assert_eq!(field(nested.clone()), nested);
        let explained = json!({"oneOf":[
            {"const":"a","description":"The first."}, {"const":"b","description":"The second."}]});
        assert_eq!(field(explained.clone()), explained);
        assert_eq!(
            field(json!({"oneOf":[constant("a"), {"const":1}, constant("a")]})),
            json!({"oneOf":[{"const":"a"}, {"const":1}, {"const":"a"}]})
        );
    }

    /// Operations explain themselves branch by branch, so they stay apart.
    #[test]
    fn authored_operations_keep_a_branch_and_guidance_each() {
        let native = Verb::Apply.params_schema().to_value();
        let native = native["$defs"]["Operation"]["oneOf"].as_array().unwrap();
        for (tool, _, _) in super::wire_tools(&ToolList::derive([Verb::Apply]).unwrap()) {
            let text = tool.input_schema.to_string();
            for operation in native {
                let description = &operation["description"];
                assert!(description.is_string(), "{operation}");
                assert!(text.contains(&description.to_string()), "{description}");
            }
        }
    }

    /// The host also takes the registration `vault_resolve` returns, which
    /// would double every tool's address to say.
    #[test]
    fn a_vault_address_is_advertised_by_name_alone() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        let registration = json!({"name":"notes","root":"/example/notes"});
        for (tool, verb, _) in super::wire_tools(&list) {
            let schema = validator(&tool.input_schema);
            let mut arguments = representative(verb);
            let address = if verb == Verb::Apply {
                "/plan/vault"
            } else {
                "/vault"
            };
            let Some(address) = arguments.pointer_mut(address) else {
                continue;
            };
            assert_eq!(*address, json!({"by":"name","name":"notes"}));
            *address = json!({"by":"resolved","registration":registration});
            assert!(!schema.is_valid(&arguments), "{}", tool.name);
            assert!(
                !tool.input_schema.to_string().contains(r#""poll_backend""#),
                "{} still describes a registration",
                tool.name
            );
            assert!(
                !tool.input_schema.to_string().contains("precondition"),
                "{} offers a precondition its schema refuses",
                tool.name
            );
        }
    }

    fn expand_omitted(value: &mut Value, native: &Value) {
        if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
            let name = reference.strip_prefix("#/$defs/").unwrap();
            // Branches discovery joins each hold a reference of their own here.
            if let Some(definition) = native.get(name).cloned() {
                assert_eq!(
                    value.as_object().unwrap().len(),
                    1,
                    "{reference} has siblings"
                );
                *value = definition;
                expand_omitted(value, native);
            }
        } else {
            match value {
                Value::Object(map) => map.values_mut().for_each(|v| expand_omitted(v, native)),
                Value::Array(items) => items.iter_mut().for_each(|v| expand_omitted(v, native)),
                _ => {}
            }
        }
    }

    // Resolve every local pointer, including branches a sample call may never exercise.
    fn follow_refs<'a>(
        value: &'a Value,
        root: &'a Value,
        reached: &mut std::collections::BTreeSet<&'a str>,
    ) {
        match value {
            Value::Object(map) => {
                if let Some(reference) = value.get("$ref").and_then(Value::as_str)
                    && reached.insert(reference)
                {
                    let pointer = reference.strip_prefix('#').unwrap();
                    let target = root
                        .pointer(pointer)
                        .unwrap_or_else(|| panic!("missing {reference}"));
                    follow_refs(target, root, reached);
                }
                for child in map.values() {
                    follow_refs(child, root, reached);
                }
            }
            Value::Array(items) => {
                for child in items {
                    follow_refs(child, root, reached);
                }
            }
            _ => {}
        }
    }

    fn normalize_constraints(value: &mut Value) {
        match value {
            Value::Object(map) => {
                if map.get("const").is_some_and(Value::is_string) && !map.contains_key("type") {
                    map.insert("type".to_owned(), json!("string"));
                }
                if map.get("description").is_some_and(Value::is_string) {
                    map.remove("description");
                }
                map.values_mut().for_each(normalize_constraints);
            }
            Value::Array(items) => items.iter_mut().for_each(normalize_constraints),
            _ => {}
        }
    }

    #[test]
    fn a_string_tag_is_already_typed_by_its_constant() {
        let literal = json!({"type":"string","const":"literal"});
        let native = json!({"properties":{
            "tag":{"type":"string","const":"document"},
            "conflict":{"type":"integer","const":"document"},
            "data":{"const":literal}
        }});
        let (schema, _) = input_schema(Verb::Find, native).unwrap();
        assert_eq!(schema["properties"]["tag"], json!({"const":"document"}));
        let validator = validator(&schema);
        assert!(validator.is_valid(&json!({"tag":"document","data":literal})));
        for invalid in [
            json!({"tag":"other"}),
            json!({"tag":42}),
            json!({"conflict":"document"}),
            json!({"data":{"const":"literal"}}),
        ] {
            assert!(!validator.is_valid(&invalid));
        }
    }

    #[test]
    fn only_single_bare_references_are_inlined() {
        let native = json!({
            "properties":{
                "first":{"$ref":"#/$defs/Alias"},
                "second":{"$ref":"#/$defs/Shared"},
                "limited":{"$ref":"#/$defs/Number","maximum":2}
            },
            "$defs":{
                "Alias":{"$ref":"#/$defs/Group"},
                "Group":{"type":"array","items":{"$ref":"#/$defs/Shared"}},
                "Shared":{"type":"object","properties":{"child":{"$ref":"#/$defs/Child"}}},
                "Child":{"type":"string"},
                "Number":{"type":"integer","minimum":1}
            }
        });
        let (schema, _) = input_schema(Verb::Find, native).unwrap();
        assert_eq!(
            schema["properties"]["first"],
            json!({"type":"array","items":{"$ref":"#/$defs/Shared"}})
        );
        assert_eq!(
            schema["$defs"]["Shared"]["properties"]["child"],
            json!({"type":"string"})
        );
        assert_eq!(schema["$defs"].as_object().unwrap().len(), 2);
        let validator = validator(&schema);
        assert!(validator.is_valid(&json!({"first":[{"child":"a"}],"limited":2})));
        for invalid in [
            json!({"second":{"child":0}}),
            json!({"limited":0}),
            json!({"limited":3}),
        ] {
            assert!(!validator.is_valid(&invalid));
        }
    }

    #[test]
    fn discovery_refuses_a_missing_definition() {
        let mut schema = json!({"properties":{"item":{"$ref":"#/$defs/Item"}}});
        assert!(input_schema(Verb::Find, schema.clone()).is_err());
        schema["$defs"] = json!({"Item":{"items":{"$ref":"#/$defs/Missing"}}});
        assert!(input_schema(Verb::Find, schema).is_err());
    }

    #[test]
    fn nested_property_names_and_literal_values_are_not_annotations() {
        let literal = json!({"description":"a value","title":"a title"});
        let schema = json!({
            "properties":{"item":{"$ref":"#/$defs/Item"}},
            "$defs":{
                "Item":{"type":"object","properties":{
                    "description":{"type":"integer","minimum":1,"description":"the count"},
                    "title":{"const":literal}
                }, "required":["description","title"],"additionalProperties":false},
                "Unused":{"$ref":"#/$defs/Unused"}
            }
        });
        let (advertised, _) = input_schema(Verb::Find, schema).unwrap();
        assert!(advertised["$defs"].get("Unused").is_none());
        let schema = validator(&advertised);
        assert!(schema.is_valid(&json!({"item":{"description":1,"title":literal}})));
        assert!(!schema.is_valid(&json!({"item":{"description":0,"title":literal}})));
        assert!(!schema.is_valid(&json!({"item":{"description":1,"title":{}}})));
    }

    #[test]
    fn authored_operations_validate_their_fields_and_conditions() {
        let args = json!({"plan":{
            "plan":"operations", "vault":{"by":"name","name":"notes"},
            "operations":[
                {"kind":"create_document","id":"new","fields":{"path":"a.md","content":"text"}},
                {"kind":"set_frontmatter","requires":["new"],
                 "fields":{"path":"b.md","field":"status","value":{"title":"a","description":[1.0]}},
                 "conditions":[{"condition":"expected_value","path":"b.md","field":"status","expect":{"state":"absent"}}]}
            ]
        }});
        for (tool, _, _) in super::wire_tools(&ToolList::derive([Verb::Apply]).unwrap()) {
            let schema = validator(&tool.input_schema);
            schema.validate(&args).unwrap();
            for (pointer, bad) in [
                ("/plan/plan", json!("resolved")),
                ("/plan/plan", json!("unknown")),
                ("/plan/operations/0/kind", json!("unknown")),
                ("/plan/operations/0/fields", json!({"path":"a.md"})),
                (
                    "/plan/operations/1/fields",
                    json!({"path":"a.md","where":[{"op":"path","glob":"*.md"}],"field":"a","value":1}),
                ),
                (
                    "/plan/operations/1/conditions/0/expect",
                    json!({"state":"present"}),
                ),
            ] {
                let mut invalid = args.clone();
                *invalid.pointer_mut(pointer).unwrap() = bad;
                assert!(!schema.is_valid(&invalid), "{}: {invalid}", tool.name);
            }
        }
    }

    #[test]
    fn resolved_plans_keep_their_tag_required_fields_and_closed_envelope() {
        for (tool, _, _) in super::wire_tools(&ToolList::derive([Verb::Apply]).unwrap()) {
            let schema = validator(&tool.input_schema);
            let mut args = json!({});
            let key = "plan";
            args[key] = json!({
                "plan":"resolved", "vault":{"by":"name","name":"notes"},
                "root":"00000000000000000000000000000000", "operations":[],
                "transitions":[], "conditions":[]
            });
            schema.validate(&args).unwrap();
            for field in [
                "plan",
                "vault",
                "root",
                "operations",
                "transitions",
                "conditions",
            ] {
                let mut missing = args.clone();
                missing[key].as_object_mut().unwrap().remove(field);
                assert!(!schema.is_valid(&missing), "{}: {missing}", tool.name);
            }
            for tag in ["operations", "unknown"] {
                let mut wrong = args.clone();
                wrong[key]["plan"] = json!(tag);
                assert!(!schema.is_valid(&wrong), "{}: {wrong}", tool.name);
            }
            args[key]["extra"] = json!(true);
            assert!(!schema.is_valid(&args), "{}: {args}", tool.name);
            args[key] = Value::Null;
            assert!(!schema.is_valid(&args), "{}: {args}", tool.name);
        }
    }

    #[test]
    fn schema_guard_refuses_alternative_shapes_or_unknown_properties() {
        for branch in [
            json!({"type":"object"}),
            json!({"required":["missing"]}),
            json!({"properties":{"missing":{"const":true}}}),
            json!({"properties":{"path":{"type":"string"}}}),
            json!({"additionalProperties":false}),
        ] {
            assert!(
                input_schema(
                    Verb::Set,
                    json!({"properties":{"path":{"type":"string"}}, "oneOf":[branch]})
                )
                .is_err()
            );
        }
        let schema = json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false,
            "allOf":[{"not":{"required":["path"],"properties":{"path":{"const":"a.md"}}}}]});
        assert!(input_schema(Verb::Set, schema).unwrap().1);
    }

    /// Preparing the bodies reads the derived list; it derives nothing again.
    /// The served count of derivations is `norn-serve`'s, around its one call.
    #[test]
    fn prepared_lists_reuse_one_derivation() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        let prepared = list.prepare("test");
        for _ in 0..100 {
            assert_eq!(
                serde_json::from_slice::<Value>(&prepared.legacy_body).unwrap()["tools"]
                    .as_array()
                    .unwrap()
                    .len(),
                30
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&prepared.modern_body).unwrap()["tools"]
                    .as_array()
                    .unwrap()
                    .len(),
                30
            );
        }
    }

    #[test]
    fn served_filter_order_groups_and_hints() {
        let list = ToolList::derive([Verb::VaultSet, Verb::New, Verb::Find, Verb::Init]).unwrap();
        assert_eq!(
            list.tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            ["find", "new", "init", "vault_set", "preview", "help"]
        );
        for (tool, group, destructive) in list
            .tools
            .iter()
            .zip(["read", "write", "admin", "admin", "read", "read"])
            .zip([None, Some(false), Some(false), Some(true), None, None])
            .map(|((t, g), d)| (t, g, d))
        {
            assert_eq!(tool.meta, json!({"modgud/groups":[group]}));
            assert_eq!(tool.annotations.read_only_hint, group == "read");
            assert_eq!(tool.annotations.destructive_hint, destructive);
            let encoded = serde_json::to_value(tool).unwrap();
            assert_eq!(encoded["annotations"]["openWorldHint"], false);
            for key in ["title", "icons", "outputSchema"] {
                assert!(encoded.get(key).is_none());
            }
            assert!(encoded["annotations"].get("idempotentHint").is_none());
        }
    }

    fn representative(verb: Verb) -> Value {
        let vault = VaultAddress::name(VaultName::new("notes").unwrap());
        match verb {
            Verb::Find => return serde_json::to_value(FindParams::new(vault)).unwrap(),
            Verb::Search => {
                return serde_json::to_value(SearchParams::new(vault, "notes")).unwrap();
            }
            Verb::Get => {
                return serde_json::to_value(GetParams::new(
                    vault,
                    ResolutionTarget::new("a").unwrap(),
                ))
                .unwrap();
            }
            Verb::Cat => {
                return serde_json::to_value(norn_wire::CatParams::new(
                    vault,
                    ResolutionTarget::new("a").unwrap(),
                ))
                .unwrap();
            }
            Verb::Count => return serde_json::to_value(CountParams::new(vault)).unwrap(),
            Verb::Validate => return serde_json::to_value(ValidateParams::new(vault)).unwrap(),
            Verb::Describe => return serde_json::to_value(DescribeParams::new(vault)).unwrap(),
            Verb::VaultRegister => {
                return serde_json::to_value(RegisterParams::new(Registration::new(
                    VaultName::new("notes").unwrap(),
                    VaultRoot::new("/example/notes").unwrap(),
                )))
                .unwrap();
            }
            Verb::VaultUnregister => {
                return serde_json::to_value(UnregisterParams::new(
                    VaultName::new("notes").unwrap(),
                ))
                .unwrap();
            }
            Verb::VaultList => return serde_json::to_value(ListParams::new()).unwrap(),
            Verb::Audit => {
                let params: norn_wire::AuditParams =
                    serde_json::from_value(json!({"vault": {"by": "name", "name": "notes"}}))
                        .unwrap();
                return serde_json::to_value(params).unwrap();
            }
            Verb::AuditArchives => {
                return serde_json::to_value(norn_wire::AuditArchivesParams::new()).unwrap();
            }
            Verb::VaultSet => {
                return serde_json::to_value(VaultSetParams::new(VaultName::new("notes").unwrap()))
                    .unwrap();
            }
            Verb::VaultResolve => {
                return serde_json::to_value(ResolveParams::new(
                    Directory::new("/example/notes").unwrap(),
                ))
                .unwrap();
            }
            Verb::VaultStatus => {
                return serde_json::to_value(StatusParams::new().with_vault(vault)).unwrap();
            }
            Verb::VaultReload => return serde_json::to_value(ReloadParams::new(vault)).unwrap(),
            Verb::VaultRebuild => {
                return serde_json::to_value(
                    RebuildParams::new(vault).approving("regenerate-0123456789abcdef"),
                )
                .unwrap();
            }
            Verb::DoctorRegistry => {
                return serde_json::to_value(DoctorRegistryParams::new()).unwrap();
            }
            _ => {}
        }
        let mut params = json!({"vault":{"by":"name","name":"notes"}});
        match verb {
            Verb::Search => params["query"] = json!("notes"),
            Verb::Get => params["target"] = json!("a"),
            Verb::Set => {
                params["path"] = json!("a.md");
                params["changes"] = json!([{"change":"set","field":"status","value":"done"}]);
            }
            Verb::Edit => {
                params["path"] = json!("a.md");
                params["edits"] =
                    serde_json::to_value(vec![DocumentEdit::replace_body("text")]).unwrap();
            }
            Verb::New => {
                params["path"] = json!("a.md");
                params["content"] = json!("text");
            }
            Verb::Move => {
                params["from"] = json!("a.md");
                params["to"] = json!("b.md");
            }
            Verb::Delete => params["path"] = json!("a.md"),
            Verb::RewriteWikilink => {
                params["old"] = json!("a");
                params["new"] = json!("b");
            }
            Verb::Apply => {
                params = json!({"plan":PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(VaultName::new("notes").unwrap()),
                vec![Operation::new(OperationKind::create_document(DocumentPath::new("a.md").unwrap(), "text"))]))})
            }
            Verb::VaultRegister => {
                params = json!({"registration":{"name":"notes","root":"/example/notes"}})
            }
            Verb::VaultSet | Verb::VaultUnregister => params = json!({"name":"notes"}),
            Verb::VaultResolve => params = json!({"directory":"/example/notes"}),
            Verb::VaultList | Verb::AuditArchives | Verb::DoctorRegistry => params = json!({}),
            _ => {}
        }
        if verb.takes_mode() {
            params["mode"] = json!("apply");
        }
        let mut params = canonical_params(verb, params);
        if verb.takes_mode() {
            params.as_object_mut().unwrap().remove("mode");
        }
        params
    }

    fn canonical_params(verb: Verb, params: Value) -> Value {
        match verb {
            Verb::Find => {
                serde_json::to_value(serde_json::from_value::<FindParams>(params).unwrap()).unwrap()
            }
            Verb::Search => {
                serde_json::to_value(serde_json::from_value::<SearchParams>(params).unwrap())
                    .unwrap()
            }
            Verb::Get => {
                serde_json::to_value(serde_json::from_value::<GetParams>(params).unwrap()).unwrap()
            }
            Verb::Count => {
                serde_json::to_value(serde_json::from_value::<CountParams>(params).unwrap())
                    .unwrap()
            }
            Verb::Validate => {
                serde_json::to_value(serde_json::from_value::<ValidateParams>(params).unwrap())
                    .unwrap()
            }
            Verb::Describe => {
                serde_json::to_value(serde_json::from_value::<DescribeParams>(params).unwrap())
                    .unwrap()
            }
            Verb::Apply => {
                serde_json::to_value(serde_json::from_value::<ApplyParams>(params).unwrap())
                    .unwrap()
            }
            Verb::Set => {
                serde_json::to_value(serde_json::from_value::<SetParams>(params).unwrap()).unwrap()
            }
            Verb::Edit => {
                serde_json::to_value(serde_json::from_value::<EditParams>(params).unwrap()).unwrap()
            }
            Verb::New => {
                serde_json::to_value(serde_json::from_value::<NewParams>(params).unwrap()).unwrap()
            }
            Verb::Move => {
                serde_json::to_value(serde_json::from_value::<MoveParams>(params).unwrap()).unwrap()
            }
            Verb::Delete => {
                serde_json::to_value(serde_json::from_value::<DeleteParams>(params).unwrap())
                    .unwrap()
            }
            Verb::RewriteWikilink => serde_json::to_value(
                serde_json::from_value::<RewriteWikilinkParams>(params).unwrap(),
            )
            .unwrap(),
            Verb::Repair => {
                serde_json::to_value(serde_json::from_value::<RepairParams>(params).unwrap())
                    .unwrap()
            }
            Verb::Init => {
                serde_json::to_value(serde_json::from_value::<InitParams>(params).unwrap()).unwrap()
            }
            Verb::VaultRegister => {
                serde_json::to_value(serde_json::from_value::<RegisterParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultUnregister => {
                serde_json::to_value(serde_json::from_value::<UnregisterParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultList => {
                serde_json::to_value(serde_json::from_value::<ListParams>(params).unwrap()).unwrap()
            }
            Verb::Audit => serde_json::to_value(
                serde_json::from_value::<norn_wire::AuditParams>(params).unwrap(),
            )
            .unwrap(),
            Verb::AuditArchives => serde_json::to_value(
                serde_json::from_value::<norn_wire::AuditArchivesParams>(params).unwrap(),
            )
            .unwrap(),
            Verb::VaultSet => {
                serde_json::to_value(serde_json::from_value::<VaultSetParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultResolve => {
                serde_json::to_value(serde_json::from_value::<ResolveParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultStatus => {
                serde_json::to_value(serde_json::from_value::<StatusParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultReload => {
                serde_json::to_value(serde_json::from_value::<ReloadParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultRebuild => {
                serde_json::to_value(serde_json::from_value::<RebuildParams>(params).unwrap())
                    .unwrap()
            }
            Verb::VaultMigrate => {
                serde_json::to_value(serde_json::from_value::<MigrateParams>(params).unwrap())
                    .unwrap()
            }
            Verb::DoctorRegistry => serde_json::to_value(
                serde_json::from_value::<DoctorRegistryParams>(params).unwrap(),
            )
            .unwrap(),
            _ => panic!("new verb needs a typed fixture"),
        }
    }

    fn parse_equal<
        T: serde::de::DeserializeOwned + serde::Serialize + PartialEq + std::fmt::Debug,
    >(
        body: &[u8],
        native: &[u8],
    ) {
        let parsed: T = serde_json::from_slice(body).unwrap();
        let expected: T = serde_json::from_slice(native).unwrap();
        assert_eq!(parsed, expected);
    }

    /// The body the wire route parses for the same call: the caller's own
    /// argument bytes with `answer` and `mode` written in by hand, at the end, as a wire
    /// caller would spell them. Independent of the splice under test, which writes
    /// it at the front.
    fn native_bytes(arguments: &str, mode: Option<ApplyMode>) -> Vec<u8> {
        let Some(mode) = mode else {
            return arguments.as_bytes().to_vec();
        };
        let mode = serde_json::to_string(&mode).unwrap();
        let inner = arguments
            .trim()
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap();
        if inner.trim().is_empty() {
            format!(r#"{{"answer":"short","mode":{mode}}}"#).into_bytes()
        } else {
            format!(r#"{{{inner},"answer":"short","mode":{mode}}}"#).into_bytes()
        }
    }

    #[test]
    fn every_wire_tool_round_trips_to_the_native_params_type() {
        for (tool, verb, mode) in super::wire_tools(&ToolList::derive(Verb::ALL).unwrap()) {
            let arguments = representative(verb);
            validator(&tool.input_schema)
                .validate(&arguments)
                .unwrap_or_else(|e| panic!("{}: {e}", tool.name));
            // The arguments as a caller's bytes; the tool reads those bytes, never
            // a value parsed from them.
            let text = serde_json::to_string(&arguments).unwrap();
            let body = tool.wire_body(text.as_bytes()).unwrap();
            let native = &native_bytes(&text, mode);
            match verb {
                Verb::Find => parse_equal::<FindParams>(&body, native),
                Verb::Search => parse_equal::<SearchParams>(&body, native),
                Verb::Get => parse_equal::<GetParams>(&body, native),
                Verb::Cat => parse_equal::<norn_wire::CatParams>(&body, native),
                Verb::Count => parse_equal::<CountParams>(&body, native),
                Verb::Validate => parse_equal::<ValidateParams>(&body, native),
                Verb::Describe => parse_equal::<DescribeParams>(&body, native),
                Verb::Apply => parse_equal::<ApplyParams>(&body, native),
                Verb::Set => parse_equal::<SetParams>(&body, native),
                Verb::Edit => parse_equal::<EditParams>(&body, native),
                Verb::New => parse_equal::<NewParams>(&body, native),
                Verb::Move => parse_equal::<MoveParams>(&body, native),
                Verb::Delete => parse_equal::<DeleteParams>(&body, native),
                Verb::RewriteWikilink => parse_equal::<RewriteWikilinkParams>(&body, native),
                Verb::Repair => parse_equal::<RepairParams>(&body, native),
                Verb::Init => parse_equal::<InitParams>(&body, native),
                Verb::VaultRegister => parse_equal::<RegisterParams>(&body, native),
                Verb::VaultUnregister => parse_equal::<UnregisterParams>(&body, native),
                Verb::VaultList => parse_equal::<ListParams>(&body, native),
                Verb::Audit => parse_equal::<norn_wire::AuditParams>(&body, native),
                Verb::AuditArchives => parse_equal::<norn_wire::AuditArchivesParams>(&body, native),
                Verb::VaultSet => parse_equal::<VaultSetParams>(&body, native),
                Verb::VaultResolve => parse_equal::<ResolveParams>(&body, native),
                Verb::VaultStatus => parse_equal::<StatusParams>(&body, native),
                Verb::VaultReload => parse_equal::<ReloadParams>(&body, native),
                Verb::VaultRebuild => parse_equal::<RebuildParams>(&body, native),
                Verb::VaultMigrate => parse_equal::<MigrateParams>(&body, native),
                Verb::DoctorRegistry => parse_equal::<DoctorRegistryParams>(&body, native),
                _ => panic!("new verb needs a representative"),
            }
        }
    }

    #[test]
    fn all_new_set_delete_presence_combinations_keep_wire_refusals() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        for (tool, verb, _) in super::wire_tools(&list)
            .filter(|(_, verb, _)| matches!(verb, Verb::New | Verb::Set | Verb::Delete))
        {
            let schema = validator(&tool.input_schema);
            let original = validator(&serde_json::to_value(verb.params_schema()).unwrap());
            let variants: Vec<(Value, bool)> = match verb {
                Verb::New => (0..64)
                    .map(|bits| {
                        let keys = [
                            ("path", json!("a.md")),
                            ("content", json!("text")),
                            ("as", json!("note")),
                            ("variables", json!({})),
                            ("fields", json!({})),
                            ("body", json!("text")),
                        ];
                        let mut value = json!({"vault":{"by":"name","name":"notes"}});
                        for (i, (key, v)) in keys.into_iter().enumerate() {
                            if bits & (1 << i) != 0 {
                                value[key] = v;
                            }
                        }
                        let path = bits & 1 != 0;
                        let content = bits & 2 != 0;
                        let rule = bits & 4 != 0;
                        let valid = if path {
                            content && !rule && bits & 56 == 0
                        } else if rule {
                            !content
                        } else {
                            !content && bits & 8 == 0
                        };
                        (value, valid)
                    })
                    .collect(),
                Verb::Set => (0..4)
                    .map(|bits| {
                        let mut value = representative(Verb::Set);
                        value.as_object_mut().unwrap().remove("path");
                        if bits & 1 != 0 {
                            value["path"] = json!("a.md");
                        }
                        if bits & 2 != 0 {
                            value["where"] = json!([{"op":"path","glob":"*.md"}]);
                        }
                        (value, bits == 1 || bits == 2)
                    })
                    .collect(),
                Verb::Delete => [false, true]
                    .into_iter()
                    .flat_map(|rewrite| {
                        [None, Some(false), Some(true)]
                            .into_iter()
                            .map(move |broken| {
                                let mut value = representative(Verb::Delete);
                                if rewrite {
                                    value["rewrite_to"] = json!("b");
                                }
                                if let Some(broken) = broken {
                                    value["allow_broken_links"] = json!(broken);
                                }
                                (value, !(rewrite && broken == Some(true)))
                            })
                    })
                    .collect(),
                _ => unreachable!(),
            };
            for (arguments, valid) in variants {
                // Removed presence constraints remain enforced by the native reader,
                // while every combination still has the advertised property types.
                assert!(schema.is_valid(&arguments), "{} {arguments}", tool.name);
                let body = tool.wire_body(arguments.to_string().as_bytes()).unwrap();
                let parsed: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(
                    original.is_valid(&parsed),
                    valid,
                    "{} {arguments}",
                    tool.name
                );
                let accepted = match verb {
                    Verb::New => serde_json::from_slice::<NewParams>(&body).is_ok(),
                    Verb::Set => serde_json::from_slice::<SetParams>(&body).is_ok(),
                    Verb::Delete => serde_json::from_slice::<DeleteParams>(&body).is_ok(),
                    _ => unreachable!(),
                };
                assert_eq!(accepted, valid, "{} {arguments}", tool.name);
            }
        }
    }

    #[test]
    fn derivation_cost_and_prepared_sizes() {
        let start = std::time::Instant::now();
        let list = ToolList::derive(Verb::ALL).unwrap();
        let prepared = list.prepare("0.0.0+test");
        let elapsed = start.elapsed();
        eprintln!(
            "startup tool preparation: {elapsed:?}; tools={}; legacy_bytes={}; modern_bytes={}",
            list.tools.len(),
            prepared.legacy_body.len(),
            prepared.modern_body.len()
        );
        assert_eq!(list.tools.len(), 30);
    }

    #[test]
    fn every_tool_has_the_contracted_effect_hints() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        for tool in &list.tools {
            let (group, destructive) = match tool.name.as_str() {
                "help" | "preview" | "find" | "search" | "get" | "cat" | "count" | "validate"
                | "describe" | "vault_list" | "vault_resolve" | "vault_status" | "audit"
                | "audit_archives" | "doctor_registry" => ("read", None),
                "new" => ("write", Some(false)),
                "set" | "edit" | "move" | "delete" | "rewrite_wikilink" | "repair" | "apply" => {
                    ("write", Some(true))
                }
                "vault_register" | "vault_reload" | "init" => ("admin", Some(false)),
                "vault_unregister" | "vault_set" | "vault_migrate" | "vault_rebuild" => {
                    ("admin", Some(true))
                }
                name => panic!("unclassified tool {name}"),
            };
            assert_eq!(tool.meta["modgud/groups"], json!([group]), "{}", tool.name);
            assert_eq!(
                tool.annotations.read_only_hint,
                group == "read",
                "{}",
                tool.name
            );
            assert_eq!(
                tool.annotations.destructive_hint, destructive,
                "{}",
                tool.name
            );
            assert!(!tool.annotations.open_world_hint);
        }
    }

    #[test]
    fn tools_fix_mode_and_other_arguments_are_preserved() {
        for (tool, verb, mode) in super::wire_tools(&ToolList::derive(Verb::ALL).unwrap()) {
            if mode.is_none() {
                continue;
            }
            let arguments = representative(verb);
            let body: Value =
                serde_json::from_slice(&tool.wire_body(arguments.to_string().as_bytes()).unwrap())
                    .unwrap();
            assert_eq!(body["mode"], "apply");
            assert_eq!(body["answer"], "short");
            let mut restored = body;
            for key in ["mode", "answer"] {
                restored.as_object_mut().unwrap().remove(key);
            }
            assert_eq!(restored, arguments);
            for supplied in [json!("apply"), json!("preview"), Value::Null, json!(false)] {
                let mut override_attempt = arguments.clone();
                override_attempt["mode"] = supplied;
                assert!(
                    tool.wire_body(override_attempt.to_string().as_bytes())
                        .is_err()
                );
            }
            // A key spelled with an escape is the key it spells.
            assert!(tool.wire_body(br#"{"mod\u0065":"apply"}"#).is_err());
            // A key nested deeper is not the tool's mode.
            assert!(tool.wire_body(br#"{"nested":{"mode":"apply"}}"#).is_ok());
            for not_an_object in [b"[]".as_slice(), b"null", b"\"mode\""] {
                assert!(tool.wire_body(not_an_object).is_err());
            }
        }
    }

    /// **The arguments reach the wire as the caller wrote them.** A `fields` map
    /// keeps the caller's key order, which is not alphabetical here, and a
    /// duplicate key is refused by the wire parser rather than collapsed: the
    /// tool's body parses exactly as the same body sent to the wire route does.
    #[test]
    fn a_fields_map_keeps_its_order_and_a_duplicate_key_is_refused_as_on_the_wire() {
        let list = ToolList::derive(Verb::ALL).unwrap();
        {
            let name = "new";
            let (tool, _, mode) = super::wire_tools(&list)
                .find(|(tool, _, _)| tool.name == name)
                .unwrap();
            let ordered = r#"{"vault":{"by":"name","name":"notes"},"fields":{"title":"T","status":"draft","aardvark":1},"body":"x"}"#;
            let body = tool.wire_body(ordered.as_bytes()).unwrap();
            let native = native_bytes(ordered, mode);
            let parsed: NewParams = serde_json::from_slice(&body).unwrap();
            let expected: NewParams = serde_json::from_slice(&native).unwrap();
            assert_eq!(parsed, expected, "{name}");
            let written = serde_json::to_string(&parsed).unwrap();
            let at = |key: &str| written.find(&format!("\"{key}\"")).unwrap();
            assert!(
                at("title") < at("status") && at("status") < at("aardvark"),
                "{name}: the caller's order is kept: {written}"
            );

            let duplicate = r#"{"vault":{"by":"name","name":"notes"},"fields":{"title":"a","title":"b"},"body":"x"}"#;
            let body = tool.wire_body(duplicate.as_bytes()).unwrap();
            let native = native_bytes(duplicate, mode);
            // Positions differ by the splice; the reason does not.
            let reason = |error: serde_json::Error| {
                let text = error.to_string();
                text[..text.find(" at line").unwrap_or(text.len())].to_string()
            };
            let tool_error = reason(serde_json::from_slice::<NewParams>(&body).unwrap_err());
            let wire_error = reason(serde_json::from_slice::<NewParams>(&native).unwrap_err());
            assert_eq!(
                tool_error, wire_error,
                "{name}: refused for the same reason"
            );
            assert!(tool_error.contains("title"), "{name}: {tool_error}");
        }
    }
}
