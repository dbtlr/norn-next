//! A bridge can outlive the executable at the path it launches hosts from.

use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;

use super::*;

const ORIGINAL: &str = "0.51.0+aaaaaaaa";
const UPGRADE: &str = "0.52.0+bbbbbbbb";

/// Replace the sandbox's running executable by rename. The new copy runs
/// the real binary with the replacement's identity, even when a bridge of
/// the original build launches it from its own inherited environment.
fn replace(fixture: &Fixture, build: &str) {
    let staged = fixture.binary.with_file_name("staged");
    std::fs::hard_link(&fixture.binary, fixture.binary.with_file_name("test-norn")).unwrap();
    std::fs::write(
        &staged,
        format!(
            "#!/bin/sh\nNORN_TEST_BUILD_IDENTITY={build} exec \"${{0%/*}}/test-norn\" \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(staged, &fixture.binary).unwrap();
}

/// A host launched by the bridge or CLI outlives it. Drain it on teardown.
struct Channel {
    fixture: Fixture,
    port: u16,
}

impl Channel {
    fn new(label: &str, idle: u32) -> Self {
        let fixture = Fixture::new(label);
        let port = free_port();
        let channel = Self { fixture, port };
        channel.set_idle(idle);
        channel
    }

    fn set_idle(&self, idle: u32) {
        let port = self.port;
        self.fixture.write_settings(&format!(
            "[endpoint]\nport = {port}\n[serve]\nauto_exit_after = \"{idle}s\"\n"
        ));
    }

    fn wait_for_idle_exit(&self, count: usize) {
        support::eventually("the on-demand host to idle out", || {
            self.log().matches("stopped: the idle exit").count() == count
        });
    }

    fn other_client(&self, build: &str) -> TcpStream {
        let mut other = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        other.set_read_timeout(Some(ANSWER_WITHIN)).unwrap();
        serving(&mut other, build);
        other
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.fixture.host_log()).unwrap()
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        let drain = || {
            let bearer = self.fixture.default_bearer();
            let stopped = self.log().matches("stopped: a drain request").count();
            let reply =
                support::exchange(self.port, "POST", "/v1/control/drain", Some(&bearer), b"{}");
            assert_eq!(reply.status, 202, "{reply:?}");
            // The listener closes before the final log write. Dropping the
            // sandbox then lets the host recreate its state directory.
            support::eventually("the host's final log line", || {
                self.log().matches("stopped: a drain request").count() > stopped
            });
        };
        if std::thread::panicking() {
            let _ = std::panic::catch_unwind(drain);
        } else {
            drain();
        }
    }
}

fn serving(stream: &mut TcpStream, build: &str) {
    let reply = support::hello_on(stream).expect("the same connection must still serve");
    let hello: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(hello["build"], build, "{hello}");
    assert_eq!(hello["state"], "serving", "{hello}");
    assert_eq!(hello["launch"], "auto", "{hello}");
}

fn initialized(fixture: &Fixture, args: &[&str], build: &str) -> Bridge {
    let mut bridge = Bridge::start_as(fixture, args, Some(build));
    let init = bridge.ask(&legacy_init(1));
    assert_eq!(init["result"]["protocolVersion"], LEGACY, "{init}");
    bridge
}

fn assert_restart(message: &str, replacement: &str) {
    for part in [ORIGINAL, replacement, "Restart the bridge", "was not sent"] {
        assert!(message.contains(part), "{message}");
    }
}

fn assert_unsent(answer: &Value, replacement: &str) {
    let error = &answer["error"];
    assert_eq!(error["code"], -32603, "{answer}");
    assert!(error.get("data").is_none(), "{answer}");
    assert_restart(error["message"].as_str().unwrap(), replacement);
}

#[test]
fn an_existing_bridge_leaves_the_replacement_serving() {
    for replacement in [UPGRADE, "0.50.0+cccccccc", "0.51.0+dddddddd"] {
        check_takeover(replacement);
    }
}

fn check_takeover(replacement: &str) {
    let channel = Channel::new("stdio-takeover", 30);
    let fixture = &channel.fixture;
    let mut bridge = initialized(fixture, &["mcp"], ORIGINAL);
    replace(fixture, replacement);

    // A new command takes over. Keep another client's connection to the
    // replacement open across all of the old bridge's reconnects.
    let (status, stderr) = fixture.run(&["vault", "list"]);
    assert_eq!(status, RunStatus::Exited(0), "{stderr}");
    let mut other = channel.other_client(replacement);
    let root = a_vault(fixture, "unsent");
    for id in [2, 3] {
        let answer = bridge.ask(&call(
            id,
            "vault_register",
            json!({"registration": {"name": "unsent", "root": root}}),
        ));
        assert_unsent(&answer, replacement);
        serving(&mut other, replacement);
    }
    bridge.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    bridge.close_stdin();
    assert_eq!(bridge.wait().code(), Some(0), "{}", bridge.stderr_text());
    assert!(bridge.rest().is_empty());
    let diagnostic = bridge.stderr_text();
    assert!(
        diagnostic.contains("notifications/initialized was not delivered"),
        "{diagnostic}"
    );
    assert_restart(&diagnostic, replacement);

    let log = channel.log();
    assert_eq!(log.matches("draining: a drain request").count(), 1, "{log}");
    serving(&mut other, replacement);
    #[cfg(feature = "counters")]
    {
        let reply = support::get(
            channel.port,
            "/v1/debug/counters",
            Some(&fixture.default_bearer()),
        );
        let counters: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(counters["mcp.messages"], 0, "{counters}");
    }
    // Follow the advice. The restarted bridge can list the vaults, and
    // neither of the old bridge's registration requests reached the host.
    let mut restarted = Bridge::start_with(fixture, &["mcp"]);
    restarted.ask(&legacy_init(1));
    let listed = restarted.ask(&call(2, "vault_list", json!({})));
    assert_eq!(
        listed["result"]["structuredContent"]["registrations"],
        json!([]),
        "{listed}"
    );
    serving(&mut other, replacement);
}

/// After an idle exit the bridge still launches the executable at its path.
/// Only a matching build can carry the message.
#[test]
fn an_idle_exit_relaunches_but_never_drains_the_copy_now_at_the_path() {
    let channel = Channel::new("stdio-idle-replacement", 1);
    let mut bridge = initialized(&channel.fixture, &["mcp"], ORIGINAL);
    let ping = |id| request(id, "ping", json!({}));
    channel.wait_for_idle_exit(1);
    let pong = bridge.ask(&ping(2));
    assert_eq!(pong["result"], json!({}), "{pong}");

    channel.wait_for_idle_exit(2);
    channel.set_idle(30);
    replace(&channel.fixture, UPGRADE);
    assert_unsent(&bridge.ask(&ping(3)), UPGRADE);
    let mut other = channel.other_client(UPGRADE);
    assert_unsent(&bridge.ask(&ping(4)), UPGRADE);
    serving(&mut other, UPGRADE);
    support::eventually("the replacement's listening line", || {
        channel.log().contains(UPGRADE)
    });
    let log = channel.log();
    assert!(!log.contains("draining: a drain request"), "{log}");
    assert_eq!(log.matches("listening:").count(), 3, "{log}");
}

fn start_host(fixture: &Fixture, args: &[&str], port: u16, build: &str) -> Served {
    let mut host = fixture.start_with(args, |command| {
        command.env("NORN_TEST_BUILD_IDENTITY", build);
    });
    assert_eq!(host.listening_port(), port);
    host
}

/// A new bridge with --port cannot take over. One started without an
/// override can, and the first message goes to the new build.
#[test]
fn only_a_launching_startup_can_take_over() {
    let channel = Channel::new("stdio-startup", 30);
    let fixture = &channel.fixture;
    let mut original = start_host(
        fixture,
        &["serve", "--auto-launched"],
        channel.port,
        ORIGINAL,
    );
    let args = ["--port", &channel.port.to_string(), "mcp"];
    let mut refused = Bridge::start_as(fixture, &args, Some(UPGRADE));
    assert_eq!(refused.wait().code(), Some(24), "{}", refused.stderr_text());
    assert!(refused.stderr_text().contains("different build"));
    assert!(refused.rest().is_empty());
    assert!(original.running());

    let mut named = initialized(fixture, &args, ORIGINAL);
    let _new = initialized(fixture, &["mcp"], UPGRADE);
    let (status, lines) = original.wait_within(support::STOP_WITHIN);
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: a drain request"),
        "{lines:?}"
    );
    let mut other = channel.other_client(UPGRADE);
    assert_unsent(&named.ask(&request(2, "ping", json!({}))), UPGRADE);
    serving(&mut other, UPGRADE);
}

/// An explicitly started host survives both a startup mismatch and a
/// reconnect. The old bridge recovers when a matching host returns.
#[test]
fn an_explicit_host_keeps_serving_and_the_bridge_can_recover() {
    let fixture = Fixture::new("stdio-explicit");
    let port = free_port();
    let config = fixture.write_settings(&format!("[endpoint]\nport = {port}\n"));
    let original = start_host(&fixture, &["serve"], port, ORIGINAL);
    let mut bridge = initialized(&fixture, &["mcp"], ORIGINAL);
    let mut named = initialized(
        &fixture,
        &["--config", config.to_str().unwrap(), "mcp"],
        ORIGINAL,
    );
    assert_eq!(original.terminate().0.code(), Some(0));
    let mut absent = named.ask(&request(2, "ping", json!({})));
    if absent["error"]["data"]["error"]["code"] == "serve/outcome-unknown" {
        // It went out on the old connection as that closed. The next one has
        // no connection to go out on.
        absent = named.ask(&request(3, "ping", json!({})));
    }
    assert_eq!(absent["error"]["code"], -32603, "{absent}");
    assert!(
        absent["error"]["message"]
            .as_str()
            .unwrap()
            .contains("was not sent"),
        "{absent}"
    );
    assert!(!fixture.host_log().exists());

    let mut replacement = start_host(&fixture, &["serve"], port, UPGRADE);
    let mut refused = Bridge::start_as(&fixture, &["mcp"], Some(ORIGINAL));
    assert_eq!(refused.wait().code(), Some(24), "{}", refused.stderr_text());
    assert!(refused.stderr_text().contains("started explicitly"));
    assert!(refused.rest().is_empty());
    assert_unsent(&bridge.ask(&request(2, "ping", json!({}))), UPGRADE);
    assert!(replacement.running());
    assert_eq!(replacement.terminate().0.code(), Some(0));

    let restored = start_host(&fixture, &["serve"], port, ORIGINAL);
    let pong = bridge.ask(&request(3, "ping", json!({})));
    assert_eq!(pong["result"], json!({}), "{pong}");
    assert_eq!(restored.terminate().0.code(), Some(0));
}
