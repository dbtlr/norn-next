//! `norn mcp`, the stdio bridge, as a real process over pipes against a
//! disposable host, its configuration, data and state isolated by the
//! sandbox's XDG directories: both revisions forwarded with their headers,
//! every answer the same message `/mcp` gives for the same bytes, malformed
//! input answered by the host's protocol errors without ending the bridge,
//! the token commands still unknown tools, stdout holding only frames, end of
//! input after the last answer exiting 0, a frame over the bound refused
//! without ending the bridge, a closed stdout ending it without a panic, and
//! a message lost with its connection answered and never sent again, the
//! next connection verified before it carries a bearer, a refused bearer
//! never presented again, and a host the bridge launched reaped once it has
//! exited.

#[path = "cat.rs"]
mod cat;

#[path = "help.rs"]
mod help;

#[path = "stdio_takeover.rs"]
mod takeover;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use norn_testkit::process::RunStatus;

use super::support::{Fixture, exchange_with, free_port};
use super::*;

/// Long enough for a debug build to forward a message and answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// A running `norn mcp`, its three streams on pipes.
struct Bridge {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Each stdout line as it arrives; a last line without a newline is
    /// sent marked, so a frame missing its newline fails the case.
    frames: Receiver<String>,
    /// Every stdout line seen so far.
    seen: Vec<String>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_reader: std::thread::JoinHandle<()>,
}

impl Bridge {
    fn start(fixture: &Fixture, port: u16) -> Bridge {
        Bridge::start_with(fixture, &["--port", &port.to_string(), "mcp"])
    }

    /// A running `norn ARGS`, its three streams on pipes.
    fn start_with(fixture: &Fixture, args: &[&str]) -> Bridge {
        Self::start_as(fixture, args, None)
    }

    fn start_as(fixture: &Fixture, args: &[&str], build: Option<&str>) -> Bridge {
        let mut child = Command::new(&fixture.binary)
            .args(args)
            .env_clear()
            .envs(fixture.sandbox.environment())
            .envs(build.map(|identity| ("NORN_TEST_BUILD_IDENTITY", identity)))
            .current_dir(fixture.sandbox.work_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("starting norn mcp");
        let stdout = child.stdout.take().unwrap();
        let (sender, frames) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                let text = match line.strip_suffix(b"\n") {
                    Some(frame) => String::from_utf8(frame.to_vec()).expect("a UTF-8 frame"),
                    None => format!("<no newline> {}", String::from_utf8_lossy(&line)),
                };
                if sender.send(text).is_err() {
                    return;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let mut pipe = child.stderr.take().unwrap();
        let kept = Arc::clone(&stderr);
        let stderr_reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(read) = pipe.read(&mut buffer) {
                if read == 0 {
                    return;
                }
                kept.lock().unwrap().extend_from_slice(&buffer[..read]);
            }
        });
        Bridge {
            stdin: child.stdin.take(),
            child,
            frames,
            seen: Vec::new(),
            stderr,
            stderr_reader,
        }
    }

    fn send_bytes(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn send(&mut self, message: &Value) {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        self.send_bytes(&line);
    }

    /// The next frame, which must be one JSON-RPC message on one line.
    fn frame(&mut self) -> Value {
        let line = self
            .frames
            .recv_timeout(ANSWER_WITHIN)
            .unwrap_or_else(|_| panic!("no frame; stderr: {}", self.stderr_text()));
        self.seen.push(line.clone());
        let value: Value = serde_json::from_str(&line)
            .unwrap_or_else(|_| panic!("stdout held a line that is not JSON: {line}"));
        assert_eq!(value["jsonrpc"], "2.0", "{line}");
        value
    }

    /// Send `message` and read its answer, which must be addressed to it.
    fn ask(&mut self, message: &Value) -> Value {
        self.send(message);
        let answer = self.frame();
        assert_eq!(answer["id"], message["id"], "{answer}");
        answer
    }

    fn close_stdin(&mut self) {
        self.stdin = None;
    }

    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    /// The process can exit before the reader has collected its final diagnostic.
    fn wait(&mut self) -> ExitStatus {
        let began = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap()
                && self.stderr_reader.is_finished()
            {
                return status;
            }
            assert!(
                began.elapsed() < ANSWER_WITHIN,
                "timed out waiting for norn mcp to exit and stderr to drain: {}",
                self.stderr_text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Every stdout line after the process ended: none beyond those read.
    fn rest(&mut self) -> Vec<String> {
        self.frames.iter().collect()
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn legacy_init(id: u64) -> Value {
    request(
        id,
        "initialize",
        json!({"protocolVersion": LEGACY, "capabilities": {},
               "clientInfo": {"name": "stdio-case", "version": "1"}}),
    )
}

fn modern(id: u64, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    request(id, method, params)
}

fn call(id: u64, tool: &str, arguments: Value) -> Value {
    request(
        id,
        "tools/call",
        json!({"name": tool, "arguments": arguments}),
    )
}

/// The same bytes POSTed to `/mcp` by an HTTP client, with the headers that
/// revision's client sends, and the message that came back.
fn direct(port: u16, bearer: &str, body: &[u8]) -> Value {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    let mut headers: Vec<(&str, String)> = Vec::new();
    if let Some(message) = &parsed {
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        if message["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].is_string() {
            headers.push(("MCP-Protocol-Version", MODERN.to_owned()));
            if message["method"] == "tools/call" {
                headers.push((
                    "Mcp-Name",
                    message["params"]["name"].as_str().unwrap().to_owned(),
                ));
            }
            headers.push(("Mcp-Method", method));
        } else if method != "initialize" {
            headers.push(("MCP-Protocol-Version", LEGACY.to_owned()));
        }
    }
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let reply = exchange_with(
        port,
        "POST",
        "/mcp",
        Some(bearer),
        &headers,
        body,
        ANSWER_WITHIN,
    );
    serde_json::from_slice(&reply.body)
        .unwrap_or_else(|_| panic!("/mcp answered no message: {}", reply.body_text()))
}

/// Send `message` through the bridge and to `/mcp`: the two answers are one
/// message, payload and failure channel alike.
fn same_as_direct(bridge: &mut Bridge, port: u16, bearer: &str, message: &Value) -> Value {
    let answer = bridge.ask(message);
    assert_eq!(
        answer,
        direct(port, bearer, message.to_string().as_bytes()),
        "the bridge and /mcp differ for {message}"
    );
    answer
}

/// Exercise the arguments a client can copy from discovery alone. Use a
/// large body to distinguish a projection from a bounded full record.
#[test]
fn discovery_examples_work_over_http_and_stdio() {
    let (fixture, served, port, bearer) = host("mcp-examples");
    let root = a_vault(&fixture, "notes");
    let body = format!("# Alpha\n\n{}", "word ".repeat(18_000));
    let source = format!("---\nstatus: draft\n---\n{body}");
    std::fs::write(root.join("alpha.md"), &source).unwrap();
    let mut legacy = Client::legacy(port, &bearer);
    legacy.call(
        "vault_register",
        json!({"registration":{"name":"notes", "root":root}}),
    );
    wait_for_ready(&mut legacy);
    let mut bridge = Bridge::start(&fixture, port);
    bridge.ask(&legacy_init(1));
    bridge.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let mut id = 1;
    for (mut client, rpc) in [
        (legacy, request as fn(u64, &str, Value) -> Value),
        (Client::modern(port, &bearer), modern),
    ] {
        id += 1;
        let list = same_as_direct(
            &mut bridge,
            port,
            &bearer,
            &rpc(id, "tools/list", json!({})),
        );
        let tools = list["result"]["tools"].as_array().unwrap();
        let example = |name: &str| {
            let tool = tools.iter().find(|t| t["name"] == name).unwrap();
            let description = tool["description"].as_str().unwrap();
            let arguments: Value = description
                .split('`')
                .find(|s| s.starts_with('{'))
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| panic!("{name} needs an argument example: {description}"));
            validator(&tool["inputSchema"])
                .validate(&arguments)
                .unwrap();
            arguments
        };
        id += 1;
        let registrations = same_as_direct(
            &mut bridge,
            port,
            &bearer,
            &rpc(
                id,
                "tools/call",
                json!({"name":"vault_list","arguments":example("vault_list")}),
            ),
        );
        let name = &registrations["result"]["structuredContent"]["registrations"][0]["name"];
        let mut call = |name: &str, args: Value| {
            id += 1;
            let params = json!({"name":name,"arguments":args});
            let frame = bridge.ask(&rpc(id, "tools/call", params));
            let result = client.call(name, args);
            assert!(result.get("isError").is_none(), "{name}: {result}");
            let answer = &result["structuredContent"];
            let previewed = |answer: &Value| match answer["report"]["outcome"].as_str() {
                Some("reviewed") => support::unapproved(answer.clone())["report"].clone(),
                _ => answer["report"].clone(),
            };
            assert_eq!(
                previewed(&frame["result"]["structuredContent"]),
                previewed(answer),
                "{name}"
            );
            assert_eq!(
                frame["result"]["structuredContent"]["unsatisfied"],
                answer["unsatisfied"]
            );
            result
        };
        let mut get = example("get");
        assert_eq!(name, &get["vault"]["name"]);
        let narrow = call("get", get.clone());
        let row = &narrow["structuredContent"]["report"]["document"];
        assert_eq!(row["fields"]["value"]["status"]["raw"], "draft");
        assert!(row.get("body").is_none());
        get["columns"] = json!([]);
        let full = call("get", get);
        let text = &full["structuredContent"]["report"]["document"]["body"]["value"];
        assert_eq!(text["byte_length"], body.len());
        assert_eq!(text["text"], &body[..65_536]);
        assert!(narrow.to_string().len() < full.to_string().len() / 10);

        let mut find = example("find");
        let first = call("find", find.clone());
        let page = &first["structuredContent"]["report"]["page"];
        assert_eq!(page["rows"], json!([{"path":"alpha.md"}]));
        assert!(page["next"].is_string());
        find["after"] = page["next"].clone();
        let second = call("find", find);
        assert_eq!(
            second["structuredContent"]["report"]["page"]["rows"][0]["path"],
            "beta.md"
        );
        let mut unknown = example("find");
        unknown["predicates"] = json!([{"op":"has","key":"no_such_key"}]);
        let partial = call("find", unknown);
        let answer = &partial["structuredContent"];
        assert_eq!(answer["report"]["page"]["rows"], json!([]));
        assert_eq!(answer["unsatisfied"][0]["part"], "unknown_predicate_key");

        let hits = call("search", example("search"));
        assert_eq!(
            hits["structuredContent"]["report"]["page"]["rows"][0]["path"],
            "alpha.md"
        );
        // The example names a move of notes this vault does not hold.
        let mut asked = example("preview");
        assert_eq!(asked["action"], "move");
        asked["arguments"]["from"] = json!("alpha.md");
        let preview = call("preview", asked.clone());
        assert_eq!(
            preview["structuredContent"]["report"]["outcome"],
            "reviewed"
        );
        asked["action"] = json!("repair");
        asked["arguments"] = example("repair");
        call("preview", asked);
        assert_eq!(
            std::fs::read_to_string(root.join("alpha.md")).unwrap(),
            source
        );
    }
    bridge.close_stdin();
    assert!(bridge.wait().success());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A resolved vault address is accepted and not advertised.** In both
/// revisions, over HTTP and stdio, a read, a write preview and an authored
/// plan take the registration `vault_resolve` returned, though the listed
/// schemas offer the name alone, and each is refused once the name serves
/// another root.
#[test]
fn an_unadvertised_resolved_address_still_pins_its_registration() {
    let (fixture, served, port, bearer) = host("mcp-resolved-address");
    let root = a_vault(&fixture, "notes");
    let other = a_vault(&fixture, "other");
    let mut client = Client::legacy(port, &bearer);
    let register = |client: &mut Client, root: &std::path::Path| {
        let result = client.call(
            "vault_register",
            json!({"registration":{"name":"notes","root":root}}),
        );
        assert!(result.get("isError").is_none(), "{result}");
    };
    register(&mut client, &root);
    wait_for_ready(&mut client);
    let found = client.call("vault_resolve", json!({"directory":root}));
    let registration = &found["structuredContent"]["registration"];
    assert_eq!(registration["name"], "notes", "{found}");
    let calls = |vault: &Value| {
        [
            ("find", json!({"vault":vault,"predicates":[],"columns":[]})),
            (
                "set",
                json!({"vault":vault,"path":"beta.md",
                "changes":[{"change":"set","field":"status","value":"done"}]}),
            ),
            (
                "apply",
                json!({"plan":{"plan":"operations","vault":vault,"operations":[{
                "kind":"create_document","fields":{"path":"new.md","content":"text"}}]}}),
            ),
        ]
    };
    let named = calls(&notes());
    let resolved = calls(&json!({"by":"resolved","registration":registration}));

    let mut bridge = Bridge::start(&fixture, port);
    bridge.ask(&legacy_init(1));
    bridge.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let mut id = 1;
    // Each write is asked for as a preview, so the vault stays as it is.
    let mut answers = |tool: &str, arguments: &Value| {
        let previewed = json!({"action":tool,"arguments":arguments});
        let (tool, arguments) = match tool {
            "find" => (tool, arguments),
            _ => ("preview", &previewed),
        };
        [request as fn(u64, &str, Value) -> Value, modern].map(|rpc| {
            id += 1;
            let message = rpc(id, "tools/call", json!({"name":tool,"arguments":arguments}));
            let over_http = direct(port, &bearer, message.to_string().as_bytes());
            let over_stdio = bridge.ask(&message);
            for answer in [&over_http, &over_stdio] {
                assert!(answer.get("error").is_none(), "{tool}: {answer}");
            }
            [over_http, over_stdio].map(|answer| answer["result"].clone())
        })
    };
    let listed = client.tools();
    for ((tool, by_name), (_, pinned)) in named.iter().zip(&resolved) {
        let schema = &listed.iter().find(|t| t["name"] == *tool).unwrap()["inputSchema"];
        let schema = validator(schema);
        schema.validate(by_name).unwrap();
        assert!(
            !schema.is_valid(pinned),
            "{tool} advertises the pinned form"
        );
        for result in answers(tool, pinned).into_iter().flatten() {
            assert!(result.get("isError").is_none(), "{tool}: {result}");
        }
    }

    // The same name now serves another root, which only the pin can tell.
    let gone = client.call(
        "vault_unregister",
        json!({"name":"notes","keep_state":false}),
    );
    assert!(gone.get("isError").is_none(), "{gone}");
    register(&mut client, &other);
    wait_for_ready(&mut client);
    for ((tool, by_name), (_, pinned)) in named.iter().zip(&resolved) {
        for result in answers(tool, pinned).into_iter().flatten() {
            assert_eq!(
                result["structuredContent"]["error"]["code"], "host/registration-changed",
                "{tool}: {result}"
            );
        }
        for result in answers(tool, by_name).into_iter().flatten() {
            assert!(result.get("isError").is_none(), "{tool}: {result}");
        }
    }
    bridge.close_stdin();
    assert!(bridge.wait().success());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **Both revisions, through the bridge, answer exactly as `/mcp` does.**
/// Initialization, the notification that gets no frame, tool discovery, a
/// successful call, a refused call and the token commands' unknown-tool
/// refusals; malformed input answered with the host's parse and
/// invalid-request errors and the bridge serving on; and end of input right
/// after a request, its answer written before an exit 0. Stdout holds one
/// message per line and nothing else throughout, and nothing reaches stderr.
#[test]
fn the_bridge_forwards_both_revisions_and_answers_as_mcp_does() {
    let (fixture, served, port, bearer) = host("stdio-revisions");
    let root = a_vault(&fixture, "notes");
    let mut bridge = Bridge::start(&fixture, port);

    // 2025-11-25: initialize, then a notification that has no answer; the
    // next frame is the ping's.
    let init = same_as_direct(&mut bridge, port, &bearer, &legacy_init(1));
    assert_eq!(init["result"]["protocolVersion"], LEGACY);
    bridge.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let pong = bridge.ask(&request(2, "ping", json!({})));
    assert_eq!(pong["result"], json!({}));
    let listed = same_as_direct(
        &mut bridge,
        port,
        &bearer,
        &request(3, "tools/list", json!({})),
    );
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"find") && names.contains(&"vault_register"));

    // A call that changes the registry, then a successful read and a
    // refused one, each the same message `/mcp` gives.
    let registered = bridge.ask(&call(
        4,
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    ));
    assert!(
        registered["result"].get("isError").is_none(),
        "{registered}"
    );
    let resolved = same_as_direct(
        &mut bridge,
        port,
        &bearer,
        &call(5, "vault_resolve", json!({"directory": root})),
    );
    assert!(resolved["result"].get("isError").is_none(), "{resolved}");
    let refused = same_as_direct(
        &mut bridge,
        port,
        &bearer,
        &call(
            6,
            "vault_status",
            json!({"vault": {"by": "name", "name": "absent"}}),
        ),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused["result"]["structuredContent"]["class"].is_string());

    // The token commands: unknown tools here as at `/mcp`, with no change.
    for (id, name, arguments) in [
        (7, "token_add", json!({"label": "agent"})),
        (8, "token_list", json!({})),
        (9, "token_revoke", json!({"label": "default"})),
    ] {
        let refused = same_as_direct(&mut bridge, port, &bearer, &call(id, name, arguments));
        assert_eq!(refused["error"]["code"], -32602, "{name}: {refused}");
    }
    let labels: Vec<String> = norn_config::machine::tokens::read(&fixture.dirs())
        .unwrap()
        .labels()
        .map(ToString::to_string)
        .collect();
    assert_eq!(labels, ["default"]);

    // 2026-07-28 on the same bridge: the headers come from each message.
    let discovered = same_as_direct(
        &mut bridge,
        port,
        &bearer,
        &modern(10, "server/discover", json!({})),
    );
    assert_eq!(
        discovered["result"]["supportedVersions"],
        json!([MODERN, LEGACY])
    );
    same_as_direct(
        &mut bridge,
        port,
        &bearer,
        &modern(11, "tools/list", json!({})),
    );
    let modern_call = same_as_direct(
        &mut bridge,
        port,
        &bearer,
        &modern(
            12,
            "tools/call",
            json!({"name": "vault_resolve", "arguments": {"directory": root}}),
        ),
    );
    assert_eq!(modern_call["result"]["resultType"], "complete");

    // Malformed input: the host's own protocol errors, and the bridge goes on.
    for (line, code) in [
        (&b"this is not json"[..], -32700),
        (b"[1, 2]", -32600),
        (b"{\"jsonrpc\": \"2.0\", \"id\": 13}", -32600),
    ] {
        let mut framed = line.to_vec();
        framed.push(b'\n');
        bridge.send_bytes(&framed);
        let answer = bridge.frame();
        assert_eq!(answer["error"]["code"], code, "{answer}");
        assert_eq!(answer, direct(port, &bearer, line));
    }
    // A blank line carries no message and gets no frame.
    bridge.send_bytes(b"\n  \r\n");
    bridge.ask(&request(14, "ping", json!({})));

    // End of input straight after a request: its answer, then exit 0.
    bridge.send(&request(15, "tools/list", json!({})));
    bridge.close_stdin();
    assert_eq!(bridge.frame()["id"], 15);
    assert_eq!(bridge.wait().code(), Some(0), "{}", bridge.stderr_text());
    assert_eq!(bridge.rest(), Vec::<String>::new(), "stdout held more");
    assert_eq!(bridge.seen.len(), 17, "one frame per request");
    assert_eq!(bridge.stderr_text(), "", "nothing to report on stderr");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A loopback listener that takes one connection, keeps what arrives on it
/// for a moment, and closes it unanswered: something other than a norn host
/// holding the port.
fn squatter(port: u16) -> std::thread::JoinHandle<Vec<u8>> {
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("binding the freed port");
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut received = Vec::new();
        let mut buffer = [0u8; 4096];
        while let Ok(read) = stream.read(&mut buffer) {
            if read == 0 {
                break;
            }
            received.extend_from_slice(&buffer[..read]);
        }
        received
    })
}

/// **A message lost with its connection is answered and never sent again,
/// and the next connection is verified before it carries a bearer.** The
/// host is frozen with a `new` in flight, then killed: the bridge answers
/// that call with an outcome-unknown error. The next message meets a
/// listener that is no norn host: it receives the hello and no bearer, and
/// the message is answered unsent. A new host then serves the next call over
/// a fresh connection, and the lost call never reaches it: its document does
/// not exist, and the new host counts one call.
#[test]
fn a_message_lost_with_its_connection_is_never_sent_again() {
    let (fixture, mut served, port, bearer) = host("stdio-lost");
    let root = a_vault(&fixture, "notes");
    let mut bridge = Bridge::start(&fixture, port);
    bridge.ask(&legacy_init(1));
    let registered = bridge.ask(&call(
        2,
        "vault_register",
        json!({"registration": {"name": "notes", "root": root}}),
    ));
    assert!(
        registered["result"].get("isError").is_none(),
        "{registered}"
    );

    // In flight on a frozen host, then the host is gone.
    served.send(libc::SIGSTOP);
    bridge.send(&call(
        3,
        "new",
        json!({"vault": notes(), "path": "lost.md", "content": "# Lost\n"}),
    ));
    std::thread::sleep(Duration::from_secs(1));
    let _ = served.signal(libc::SIGKILL);
    let lost = bridge.frame();
    assert_eq!(lost["id"], 3, "{lost}");
    assert_eq!(lost["error"]["code"], -32603, "{lost}");
    assert_eq!(
        lost["error"]["data"]["error"]["detail"]["code"], "serve/outcome-unknown",
        "{lost}"
    );

    // The next connection meets a squatter: the hello, and no bearer.
    let squatted = squatter(port);
    let unsent = bridge.ask(&request(4, "tools/list", json!({})));
    assert_eq!(unsent["error"]["code"], -32603, "{unsent}");
    assert!(unsent["error"].get("data").is_none(), "{unsent}");
    assert!(
        unsent["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with(". The message was not sent."),
        "{unsent}"
    );
    let received = String::from_utf8_lossy(&squatted.join().unwrap()).into_owned();
    assert!(received.starts_with("POST /v1/hello "), "{received}");
    assert!(
        !received.to_ascii_lowercase().contains("authorization") && !received.contains(&bearer),
        "a bearer went to an unverified listener: {received}"
    );

    // A new host on the same port: a fresh, verified connection serves the
    // next call, and the lost one was not sent to it.
    let (restarted, _) = fixture.serve_on(port);
    let listed = bridge.ask(&call(5, "vault_list", json!({})));
    assert!(listed["result"].get("isError").is_none(), "{listed}");
    assert!(!root.join("lost.md").exists(), "the lost call ran");
    #[cfg(feature = "counters")]
    {
        let reply = support::get(port, "/v1/debug/counters", Some(&bearer));
        let counters: std::collections::BTreeMap<String, u64> =
            serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(counters["mcp.calls"], 1, "{counters:?}");
        assert_eq!(counters["mcp.messages"], 1, "{counters:?}");
    }
    bridge.close_stdin();
    assert_eq!(bridge.wait().code(), Some(0), "{}", bridge.stderr_text());
    assert_eq!(restarted.terminate().0.code(), Some(0));
}

/// **A frame over the host's body bound is refused as it streams past**,
/// with an invalid-request error and no id, and the bridge answers the next
/// message.
#[test]
fn a_frame_over_the_bound_is_refused_and_the_bridge_serves_on() {
    let (fixture, served, port, _bearer) = host("stdio-oversized");
    let mut bridge = Bridge::start(&fixture, port);
    bridge.ask(&legacy_init(1));
    let chunk = vec![b'x'; 1 << 20];
    for _ in 0..256 {
        bridge.send_bytes(&chunk);
    }
    bridge.send_bytes(b"x\n");
    let refused = bridge.frame();
    assert_eq!(refused["error"]["code"], -32600, "{refused}");
    assert!(refused.get("id").is_none(), "{refused}");
    bridge.ask(&request(2, "ping", json!({})));
    bridge.close_stdin();
    assert_eq!(bridge.wait().code(), Some(0), "{}", bridge.stderr_text());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **A closed stdout ends the bridge without a panic**, with the output
/// failure's exit.
#[test]
fn a_closed_stdout_ends_the_bridge_without_a_panic() {
    let (fixture, served, port, _bearer) = host("stdio-closed-stdout");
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
    // The reader is gone before the first answer has anywhere to go.
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().unwrap();
    let mut line = legacy_init(1).to_string().into_bytes();
    line.push(b'\n');
    stdin.write_all(&line).unwrap();
    let mut pipe = child.stderr.take().unwrap();
    let (sender, read) = channel();
    std::thread::spawn(move || {
        let mut stderr = String::new();
        let _ = pipe.read_to_string(&mut stderr);
        let _ = sender.send((stderr, child.wait()));
    });
    let (stderr, status) = read
        .recv_timeout(ANSWER_WITHIN)
        .expect("norn mcp exited once its stdout closed");
    let status = status.unwrap();
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **With no host at the named port the bridge never starts**: the client's
/// own report and the start command on stderr, exit 24, nothing on stdout.
#[test]
fn with_no_host_the_bridge_reports_on_stderr_and_writes_no_frame() {
    let fixture = Fixture::new("stdio-no-host");
    fixture.write_settings("");
    let port = free_port();
    let mut bridge = Bridge::start(&fixture, port);
    let status = bridge.wait();
    let stderr = bridge.stderr_text();
    assert_eq!(status.code(), Some(24), "{stderr}");
    assert!(
        stderr.contains(&format!("norn --port {port} serve")),
        "{stderr}"
    );
    assert_eq!(bridge.rest(), Vec::<String>::new());
}

/// **A refused bearer drops the bridge's connection**: the next message
/// dials again, verifies the host by its hello and presents the token the
/// token file holds then. With `other` added and `default` revoked while the
/// bridge is connected, the next message is answered with the host's
/// refusal, once, and the one after it is served.
#[test]
fn a_refused_bearer_is_not_presented_again() {
    let (fixture, served, port, _bearer) = host("stdio-revoked");
    let mut bridge = Bridge::start(&fixture, port);
    bridge.ask(&legacy_init(1));
    bridge.ask(&request(2, "tools/list", json!({})));
    let port = port.to_string();
    for change in [["token", "add", "other"], ["token", "revoke", "default"]] {
        let (status, stderr) = fixture.run(&[&["--port", port.as_str()][..], &change].concat());
        assert_eq!(status, RunStatus::Exited(0), "{change:?}: {stderr}");
    }
    let refused = bridge.ask(&request(3, "tools/list", json!({})));
    assert_eq!(
        refused["error"]["data"]["error"]["code"], "serve/unauthorized",
        "{refused}"
    );
    let listed = bridge.ask(&request(4, "tools/list", json!({})));
    assert!(listed["result"]["tools"].is_array(), "{listed}");
    bridge.close_stdin();
    assert_eq!(bridge.wait().code(), Some(0), "{}", bridge.stderr_text());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The children of `parent`, each with its state from `/proc` (`Z` for one
/// whose exit has begun and that was not reaped) and its threads.
#[cfg(target_os = "linux")]
fn children(parent: u32) -> Vec<(u32, String, usize)> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // After the command's closing parenthesis: the state, then the
            // parent's pid.
            let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
            let state = fields.next()?.to_owned();
            let threads = std::fs::read_dir(format!("/proc/{pid}/task")).ok()?.count();
            (fields.next()?.parse::<u32>().ok()? == parent).then_some((pid, state, threads))
        })
        .collect()
}

/// The children of `parent` that have exited and were not reaped.
#[cfg(target_os = "linux")]
fn defunct_children(parent: u32) -> Vec<u32> {
    children(parent)
        .into_iter()
        .filter_map(|(pid, state, _)| (state == "Z").then_some(pid))
        .collect()
}

/// What a reaping assertion reports: the bridge's children and their
/// states, every answer it wrote and its stderr.
#[cfg(target_os = "linux")]
fn reaping_context(bridge: &Bridge) -> String {
    format!(
        "children (pid, state, threads): {:?}; answers: {:?}; stderr: {}",
        children(bridge.child.id()),
        bridge.seen,
        bridge.stderr_text()
    )
}

/// The one host under the bridge that has exited, once it has, with no
/// other left unreaped. A host shows `Z` once its main thread has exited,
/// but the kernel does not let its parent reap it until its other threads
/// have exited too: until then it has not exited for the bridge's
/// `try_wait`, and only a later message can reap it.
#[cfg(target_os = "linux")]
fn exited_host(bridge: &Bridge) -> u32 {
    let began = Instant::now();
    loop {
        let children = children(bridge.child.id());
        let defunct: Vec<_> = children
            .iter()
            .filter(|(_, state, _)| state == "Z")
            .collect();
        assert!(
            defunct.len() <= 1,
            "exited hosts left unreaped: {defunct:?}; {}",
            reaping_context(bridge)
        );
        if let [(host, _, 1)] = defunct[..] {
            return *host;
        }
        assert!(
            began.elapsed() < ANSWER_WITHIN,
            "no launched host idled out; {}",
            reaping_context(bridge)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// **A host the bridge launched is reaped once it has exited, while the
/// bridge runs on.** Without `--port` the bridge launches its host, as any
/// command may; each host idles out after a second, and the next message
/// reaps it before it launches the next. However many hosts come and go,
/// none that exited before a message is left unreaped after it.
#[cfg(target_os = "linux")]
#[test]
fn a_launched_host_that_exited_is_reaped_by_the_next_message() {
    let fixture = Fixture::new("stdio-reaped");
    fixture.write_settings(&format!(
        "[endpoint]\nport = {}\n[serve]\nauto_exit_after = \"1s\"\n",
        free_port()
    ));
    let mut bridge = Bridge::start_with(&fixture, &["mcp"]);
    for id in 1..=3 {
        let exited = exited_host(&bridge);
        bridge.ask(&request(id, "ping", json!({})));
        let defunct = defunct_children(bridge.child.id());
        assert!(
            !defunct.contains(&exited),
            "message {id} left host {exited} unreaped; {}",
            reaping_context(&bridge)
        );
    }
    // The last host idles out too, and the bridge ends with nothing running
    // under it.
    exited_host(&bridge);
    bridge.close_stdin();
    let status = bridge.wait();
    assert_eq!(status.code(), Some(0), "{}", reaping_context(&bridge));
}

/// **A host launched for a connection that then failed is reaped too.** The
/// suite holds the token file's lock, so the host the next message launches
/// cannot reach listening within the bridge's `--timeout`: that message is
/// answered unsent and its host is left starting. Once the lock is released
/// the host starts and idles out, and the message after reaps it.
#[cfg(target_os = "linux")]
#[test]
fn a_host_launched_for_a_failed_connection_is_reaped_by_the_next_message() {
    let fixture = Fixture::new("stdio-reaped-unsent");
    fixture.write_settings(&format!(
        "[endpoint]\nport = {}\n[serve]\nauto_exit_after = \"1s\"\n",
        free_port()
    ));
    let mut bridge = Bridge::start_with(&fixture, &["--timeout", "6s", "mcp"]);
    exited_host(&bridge);
    let lock = super::support::hold_file_lock(&fixture.config_dir().join(".tokens.toml.lock"));
    let unsent = bridge.ask(&request(1, "ping", json!({})));
    assert_eq!(
        unsent["error"]["code"],
        -32603,
        "{}",
        reaping_context(&bridge)
    );
    assert!(
        unsent["error"].get("data").is_none(),
        "{}",
        reaping_context(&bridge)
    );
    drop(lock);
    let exited = exited_host(&bridge);
    bridge.ask(&request(2, "ping", json!({})));
    let defunct = defunct_children(bridge.child.id());
    assert!(
        !defunct.contains(&exited),
        "message 2 left host {exited} unreaped; {}",
        reaping_context(&bridge)
    );
    exited_host(&bridge);
    bridge.close_stdin();
    let status = bridge.wait();
    assert_eq!(status.code(), Some(0), "{}", reaping_context(&bridge));
}
