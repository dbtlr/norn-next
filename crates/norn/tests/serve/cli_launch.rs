//! The CLI's connection lifecycle on the real binary, each case in an
//! isolated sandbox: a command with no host launches one auto-launched host
//! from the same executable, in a separate process holding none of the
//! caller's streams, logging privately in the channel's state directory; an
//! endpoint named with `--config` or `--port` only connects (Q35); a log that
//! cannot be written is reported without stopping the launch; a refused
//! launch names its log; concurrent commands share one host; and the private
//! log rotates under sustained requests within its bound.
//!
//! Every launched host is drained by the case, and any left over is killed by
//! the pid this sandbox's binary runs under, so no case leaks a process.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: settings, logs and modes a case arranges and reads.

use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use norn_config::machine::host_log::{HostLog, ROTATE_AT};
use serde_json::Value;
use support::{Fixture, Observed, eventually, exchange, free_port, hello, observed};

/// Long enough for a debug build to launch a host and answer.
const CLIENT_WITHIN: Duration = Duration::from_secs(60);

/// Run the client with its stdout and stderr on pipes, and wait for both
/// pipes to close: a host that inherited either would hold this past its
/// bound, since every launched host here outlives the case's commands.
fn client(fixture: &Fixture, args: &[&str]) -> Output {
    let child = Command::new(&fixture.binary)
        .args(args)
        .env_clear()
        .envs(fixture.sandbox.environment())
        .current_dir(fixture.sandbox.work_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("starting the client");
    let (sender, output) = channel();
    std::thread::spawn(move || {
        let _ = sender.send(child.wait_with_output());
    });
    output
        .recv_timeout(CLIENT_WITHIN)
        .expect("the client exited and every pipe it held closed")
        .expect("reading the client's output")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A channel whose default settings put its endpoint on `port`, with an
/// auto-launched host that outlives every case.
fn channel_on(fixture: &Fixture, port: u16, serve: &str) {
    fixture.write_settings(&format!(
        "[endpoint]\nport = {port}\n[serve]\nauto_exit_after = \"10m\"\n{serve}"
    ));
}

/// The pids of this sandbox's auto-launched hosts, read from `/proc`.
#[cfg(target_os = "linux")]
fn auto_hosts(fixture: &Fixture) -> Vec<i32> {
    let binary = fixture.binary.to_string_lossy().into_owned();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                return false;
            };
            let args: Vec<_> = cmdline
                .split(|byte| *byte == 0)
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect();
            args.first() == Some(&binary) && args.iter().any(|arg| arg == "--auto-launched")
        })
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn auto_hosts(_: &Fixture) -> Vec<i32> {
    Vec::new()
}

/// Drain the auto-launched host on `port` and wait for every one of this
/// sandbox's to exit, killing any that does not.
fn stop_auto_hosts(fixture: &Fixture, port: u16) {
    if let Ok(bearer) = std::panic::catch_unwind(|| fixture.default_bearer()) {
        let _ = std::panic::catch_unwind(|| {
            exchange(port, "POST", "/v1/control/drain", Some(&bearer), b"{}")
        });
    }
    let deadline = Instant::now() + support::STOP_WITHIN;
    while !auto_hosts(fixture).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = auto_hosts(fixture);
    for pid in &left {
        // SAFETY: a plain signal to a process this sandbox's binary runs as.
        unsafe { libc::kill(*pid, libc::SIGKILL) };
    }
    assert!(
        left.is_empty(),
        "auto-launched hosts left running: {left:?}"
    );
}

/// A command with no host launches one: an auto-launched host of this
/// build, a separate process holding none of the caller's streams, whose log
/// is private and in the channel's state directory. The command's own
/// pipes close when it exits, though the host lives on.
#[test]
fn a_command_with_no_host_launches_a_private_auto_host() {
    let fixture = Fixture::new("cli-launch");
    let port = free_port();
    channel_on(&fixture, port, "");
    let out = client(&fixture, &["vault", "list", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(out.stderr.is_empty(), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["registrations"], serde_json::json!([]), "{report}");

    // The host answering is auto-launched, and still serving.
    let answer: Value = serde_json::from_slice(&hello(port, "default").body).unwrap();
    assert_eq!(answer["launch"], "auto", "{answer}");

    // Its log is private, and holds its lifecycle and nothing secret.
    let log = fixture.host_log();
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(log.parent().unwrap()), 0o700);
    assert_eq!(mode(&log), 0o600);
    eventually("the host's listening line in its log", || {
        std::fs::read_to_string(&log).is_ok_and(|text| text.contains("listening:"))
    });
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("auto start"), "{logged}");
    assert!(!logged.contains(&fixture.default_bearer()), "{logged}");

    #[cfg(target_os = "linux")]
    {
        let hosts = auto_hosts(&fixture);
        assert_eq!(hosts.len(), 1, "{hosts:?}");
        let pid = hosts[0];
        for fd in 0..3 {
            let target = std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).unwrap();
            assert_eq!(target, std::path::Path::new("/dev/null"), "fd {fd}");
        }
        for fd in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap() {
            let target = std::fs::read_link(fd.unwrap().path()).unwrap_or_default();
            assert!(!target.to_string_lossy().starts_with("pipe:"), "{target:?}");
        }
        // Its own process group: the caller's terminal signals miss it.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let group: i32 = stat
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .nth(2)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(group, pid, "{stat}");
    }

    // A second command finds the host and launches nothing more.
    let again = client(&fixture, &["vault", "list"]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    assert_eq!(
        auto_hosts(&fixture).len().min(1),
        auto_hosts(&fixture).len()
    );
    let listening = std::fs::read_to_string(&log)
        .unwrap()
        .matches("listening:")
        .count();
    assert_eq!(listening, 1);
    stop_auto_hosts(&fixture, port);
}

/// Commands racing to launch share one host: every one answers, one host
/// serves, and the losing starts exit after logging why.
#[test]
fn concurrent_commands_with_no_host_share_one_launched_host() {
    let fixture = Fixture::new("cli-launch-race");
    let port = free_port();
    channel_on(&fixture, port, "");
    let fixture = std::sync::Arc::new(fixture);
    let clients: Vec<_> = (0..4)
        .map(|_| {
            let fixture = std::sync::Arc::clone(&fixture);
            std::thread::spawn(move || client(&fixture, &["vault", "list", "--format", "json"]))
        })
        .collect();
    for client in clients {
        let out = client.join().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    }
    eventually("the losing starts to exit", || {
        auto_hosts(&fixture).len() <= 1
    });
    let logged = std::fs::read_to_string(fixture.host_log()).unwrap();
    assert_eq!(logged.matches("listening:").count(), 1, "{logged}");
    assert!(std::fs::metadata(fixture.host_log()).unwrap().len() < ROTATE_AT);
    stop_auto_hosts(&fixture, port);
}

/// Q35: an explicit `--config` connects only, in either global position. With
/// no host it names the shell-safe start command, launches nothing and writes
/// no host log; with a host it answers.
#[test]
fn an_explicit_config_connects_only_and_names_the_start_command() {
    let fixture = Fixture::new("cli-config-only");
    let port = free_port();
    let settings = fixture.sandbox.work_dir().join("my settings.toml");
    std::fs::write(&settings, format!("[endpoint]\nport = {port}\n")).unwrap();
    let path = settings.to_str().unwrap();
    for args in [
        vec!["--config", path, "vault", "list", "--format", "json"],
        vec!["vault", "list", "--config", path, "--format", "json"],
    ] {
        let out = client(&fixture, &args);
        assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
        assert!(out.stdout.is_empty());
        assert_eq!(
            text(&out.stderr).lines().count(),
            1,
            "{}",
            text(&out.stderr)
        );
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        let message = error["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(&format!(
                "Start the host with norn --config '{path}' serve."
            )),
            "{message}"
        );
    }
    // The port override joins the command; nothing was launched.
    let out = client(&fixture, &["--port", &port.to_string(), "vault", "list"]);
    assert_eq!(out.status.code(), Some(24));
    assert!(
        text(&out.stderr).contains(&format!("norn --port {port} serve")),
        "{}",
        text(&out.stderr)
    );
    assert!(auto_hosts(&fixture).is_empty());
    assert!(!fixture.host_log().exists());
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());

    // A live host at that endpoint answers both positions.
    let mut served = fixture.start(&["serve", "--config", path]);
    assert_eq!(served.listening_port(), port);
    for args in [
        vec!["--config", path, "vault", "list"],
        vec!["vault", "list", "--config", path],
    ] {
        let out = client(&fixture, &args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A log the host cannot write is told to the caller, and the launch goes
/// on: a warning in the human view, a tagged line after the report in JSON.
#[test]
fn an_unwritable_host_log_is_reported_and_the_launch_goes_on() {
    let fixture = Fixture::new("cli-launch-no-log");
    let port = free_port();
    channel_on(&fixture, port, "");
    let state = fixture.state();
    std::fs::create_dir_all(state.dir()).unwrap();
    std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = client(&fixture, &["vault", "list", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["registrations"].is_array(), "{report}");
    let lines: Vec<Value> = text(&out.stderr)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{}", text(&out.stderr));
    assert_eq!(lines[0]["type"], "warning");
    assert_eq!(lines[0]["warning"]["source"], "host_log");
    assert!(!fixture.host_log().exists());
    stop_auto_hosts(&fixture, port);
}

/// NORN-q2 and the one-line failure: a launch whose log cannot be opened and
/// whose command then fails prints only the failure line, so `doctor` is
/// where the log is told, and it tells it without making anything.
#[test]
fn a_failed_launch_with_an_unusable_log_stays_one_line_and_doctor_reports_the_log() {
    let fixture = Fixture::new("cli-launch-no-log-fails");
    let port = free_port();
    channel_on(&fixture, port, "");
    let state = fixture.state();
    std::fs::create_dir_all(state.dir()).unwrap();
    std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let failed = client(
        &fixture,
        &[
            "count", "--vault", "nosuch", "--by", "status", "--format", "json",
        ],
    );
    assert_eq!(failed.status.code(), Some(21), "{}", text(&failed.stderr));
    assert!(failed.stdout.is_empty());
    assert_eq!(
        text(&failed.stderr).lines().count(),
        1,
        "{}",
        text(&failed.stderr)
    );

    let out = client(&fixture, &["doctor", "--format", "json"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let log = &report["installation"]["host_log"];
    assert_eq!(log["state"], "unusable", "{report}");
    assert_eq!(log["path"], fixture.host_log().to_str().unwrap());
    assert!(
        log["reason"]
            .as_str()
            .unwrap()
            .contains(state.dir().to_str().unwrap()),
        "{log}"
    );
    let human = client(&fixture, &["doctor"]);
    let human = text(&human.stdout);
    assert!(
        human.contains("Host log") && human.contains("unusable"),
        "{human}"
    );
    assert!(!fixture.host_log().exists());
    assert_eq!(
        std::fs::read_dir(state.dir()).unwrap().count(),
        0,
        "doctor made something"
    );
    stop_auto_hosts(&fixture, port);
}

/// A state base no directory can be made in: the launch runs without its
/// log, and doctor says the log is unusable and why, instead of calling it
/// not created yet.
#[test]
fn doctor_reports_a_log_a_launch_cannot_create_as_unusable() {
    let fixture = Fixture::new("cli-doctor-log-uncreatable");
    let port = free_port();
    channel_on(&fixture, port, "");
    let state = fixture.state();
    let base = state.dir().parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&base).unwrap();
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o500)).unwrap();

    let failed = client(
        &fixture,
        &[
            "count", "--vault", "nosuch", "--by", "status", "--format", "json",
        ],
    );
    let out = client(&fixture, &["doctor", "--format", "json"]);
    let human = client(&fixture, &["doctor"]);
    stop_auto_hosts(&fixture, port);
    std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(failed.status.code(), Some(21), "{}", text(&failed.stderr));
    assert_eq!(
        text(&failed.stderr).lines().count(),
        1,
        "{}",
        text(&failed.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let log = &report["installation"]["host_log"];
    assert_eq!(log["state"], "unusable", "{report}");
    assert!(
        log["reason"]
            .as_str()
            .unwrap()
            .contains(state.dir().to_str().unwrap()),
        "{log}"
    );
    let human = text(&human.stdout);
    assert!(
        human.contains("Host log") && human.contains("unusable"),
        "{human}"
    );
    assert!(!state.dir().exists(), "doctor made the state directory");
}

/// A first run has no state directory: that is no fault, doctor makes
/// nothing, and once a launch has made the log it reads as usable.
#[test]
fn doctor_reports_a_usable_log_and_creates_nothing_on_a_first_run() {
    let fixture = Fixture::new("cli-doctor-log-usable");
    let port = free_port();
    channel_on(&fixture, port, "");
    let state = fixture.state();
    let first = client(&fixture, &["doctor", "--format", "json"]);
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(
        report["installation"]["host_log"]["state"], "not_created_yet",
        "{report}"
    );
    assert!(!state.dir().exists(), "doctor made the state directory");
    assert_launched_nothing(&fixture);

    let out = client(&fixture, &["vault", "list", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let out = client(&fixture, &["doctor", "--format", "json"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let log = &report["installation"]["host_log"];
    assert_eq!(log["state"], "usable", "{report}");
    assert_eq!(log["path"], fixture.host_log().to_str().unwrap());
    stop_auto_hosts(&fixture, port);
}

/// A launched host that refuses to start is reported with the log that
/// says why.
#[test]
fn a_refused_launch_names_its_log() {
    let fixture = Fixture::new("cli-launch-refused");
    let port = free_port();
    channel_on(&fixture, port, "");
    std::fs::write(fixture.config_dir().join("registry.toml"), "not [ toml").unwrap();
    let out = client(&fixture, &["vault", "list"]);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("exited with status 1"), "{stderr}");
    assert!(
        stderr.contains(&fixture.host_log().display().to_string()),
        "{stderr}"
    );
    let logged = std::fs::read_to_string(fixture.host_log()).unwrap();
    assert!(logged.contains("refused:"), "{logged}");
    assert!(auto_hosts(&fixture).is_empty());
}

/// NORN-q2: a recoverable settings warning is one tagged stderr line after a
/// successful machine report, whose stdout stays exactly the report; on a
/// failure stderr stays the one failure line.
#[test]
fn settings_warnings_follow_a_machine_report_and_never_a_failure() {
    let fixture = Fixture::new("cli-settings-warning");
    let port = free_port();
    fixture.write_settings(&format!("[endpoint]\nport = {port}\nbogus = 1\n"));
    let mut served = fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), port);
    let native = exchange(
        port,
        "POST",
        "/v1/wire/vault_list",
        Some(&fixture.default_bearer()),
        b"{}",
    );
    for format in ["json", "jsonl"] {
        let out = client(&fixture, &["vault", "list", "--format", format]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            serde_json::from_slice::<Value>(&native.body).unwrap()
        );
        let warning: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(text(&out.stderr).lines().count(), 1);
        assert_eq!(
            warning,
            serde_json::json!({"type":"warning","warning":{"source":"settings",
                "key":"endpoint.bogus","message":"unknown key; ignored"}})
        );
        let failed = client(
            &fixture,
            &[
                "count", "--vault", "missing", "--by", "status", "--format", format,
            ],
        );
        assert_eq!(failed.status.code(), Some(21));
        assert!(failed.stdout.is_empty());
        assert_eq!(
            text(&failed.stderr).lines().count(),
            1,
            "{}",
            text(&failed.stderr)
        );
        let refusal: Value = serde_json::from_slice(&failed.stderr).unwrap();
        assert_eq!(refusal["error"]["code"], "host/unknown-vault");
    }
    let human = client(&fixture, &["vault", "list"]);
    assert!(
        text(&human.stderr).contains("endpoint.bogus"),
        "{}",
        text(&human.stderr)
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The private log rotates under sustained requests and stays within two
/// files of its bound, both private.
#[test]
fn the_host_log_rotates_under_sustained_requests_within_its_bound() {
    let fixture = Fixture::new("cli-log-rotation");
    let port = free_port();
    channel_on(&fixture, port, "request_log = true\n");
    let state = fixture.state();
    std::fs::create_dir_all(state.dir()).unwrap();
    std::fs::set_permissions(state.dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // A log a few lines short of its bound, as a long-lived host leaves it.
    let filler = "x".repeat(99) + "\n";
    let mut text_so_far = filler.repeat(usize::try_from(ROTATE_AT / 100).unwrap() - 2);
    text_so_far.truncate(usize::try_from(ROTATE_AT).unwrap() - 300);
    std::fs::write(fixture.host_log(), &text_so_far).unwrap();
    std::fs::set_permissions(fixture.host_log(), std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut served = fixture.start(&["serve", "--auto-launched"]);
    assert_eq!(served.listening_port(), port);
    let bearer = fixture.default_bearer();
    for _ in 0..50 {
        let reply = exchange(port, "POST", "/v1/wire/vault_list", Some(&bearer), b"{}");
        assert_eq!(reply.status, 200);
    }
    let previous = HostLog::previous_path(&state);
    eventually("the log to rotate", || previous.exists());
    let current = std::fs::metadata(fixture.host_log()).unwrap();
    let rotated = std::fs::metadata(&previous).unwrap();
    assert!(rotated.len() <= ROTATE_AT && current.len() <= ROTATE_AT);
    assert!(current.len() < 64 * 1024, "{}", current.len());
    assert_eq!(rotated.permissions().mode() & 0o777, 0o600);
    assert_eq!(current.permissions().mode() & 0o777, 0o600);
    // The lines of the start alone may rotate the log, so the requests' lines
    // can still be on their way to the current file.
    let logged = observed("a request's line in the current log", || {
        let logged = std::fs::read_to_string(fixture.host_log()).unwrap();
        if logged.contains("request: vault_list") {
            Observed::Met(logged)
        } else {
            Observed::pending(logged)
        }
    });
    assert!(!logged.contains(&bearer));
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A caller may pass extra open streams beyond stdin, stdout and stderr.
#[cfg(target_os = "linux")]
#[test]
fn a_launched_host_does_not_retain_a_callers_extra_stream() {
    use std::os::unix::process::CommandExt;
    let fixture = Fixture::new("cli-extra-stream");
    let port = free_port();
    channel_on(&fixture, port, "");
    let input = fixture.sandbox.work_dir().join("input");
    std::fs::write(&input, "fixture").unwrap();
    let mut cmd = Command::new(&fixture.binary);
    cmd.args(["vault", "list"])
        .env_clear()
        .envs(fixture.sandbox.environment())
        .current_dir(fixture.sandbox.work_dir())
        .stdin(std::fs::File::open(&input).unwrap());
    // SAFETY: only async-signal-safe fcntl runs before exec. The duplicate
    // deliberately survives that exec to model an inherited stream.
    unsafe {
        cmd.pre_exec(|| {
            if libc::fcntl(0, libc::F_DUPFD, 32) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let hosts = auto_hosts(&fixture);
    let inherited = hosts.iter().any(|pid| {
        std::fs::read_dir(format!("/proc/{pid}/fd"))
            .unwrap()
            .any(|fd| std::fs::read_link(fd.unwrap().path()).is_ok_and(|p| p == input))
    });
    stop_auto_hosts(&fixture, port);
    assert_eq!(hosts.len(), 1);
    assert!(!inherited, "the host kept the caller's input open");
}

#[test]
fn a_busy_log_writer_does_not_block_launch() {
    let fixture = Fixture::new("cli-busy-log");
    let port = free_port();
    channel_on(&fixture, port, "");
    let log = HostLog::prepare(&fixture.state()).unwrap();
    let held = std::fs::File::open(log.with_file_name(".serve.log.lock")).unwrap();
    held.lock().unwrap();
    let (send, recv) = channel();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| send.send(client(&fixture, &["vault", "list"])).unwrap());
        let outcome = recv.recv_timeout(Duration::from_secs(5));
        drop(held);
        outcome
    });
    stop_auto_hosts(&fixture, port);
    let out = result.expect("launch waited on the log writer");
    assert!(out.status.success(), "{}", text(&out.stderr));
}

/// Fail when `fixture` has an auto-launched host, killing any first, so a
/// command that should never launch cannot leave one running past the case.
fn assert_launched_nothing(fixture: &Fixture) {
    let launched = auto_hosts(fixture);
    for pid in &launched {
        // SAFETY: a plain signal to a process this sandbox's binary runs as.
        unsafe { libc::kill(*pid, libc::SIGKILL) };
    }
    assert!(launched.is_empty(), "doctor launched hosts: {launched:?}");
}

/// `doctor` with no host answers its installation half and says why the
/// registry half is unavailable, in both formats, and never starts a host:
/// not on a fresh machine with nothing installed, and not where a stopped
/// host left its token and every other command would launch one. Nothing it
/// reads is created or changed.
#[test]
fn doctor_without_a_host_reports_the_installation_and_launches_nothing() {
    // A fresh machine: no config directory, so no token to dial with.
    let fresh = Fixture::new("cli-doctor-fresh");
    let config_dir = fresh.dirs().config_dir().to_path_buf();
    let port = free_port().to_string();
    let out = client(&fresh, &["--port", &port, "doctor", "--format", "json"]);
    assert_launched_nothing(&fresh);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    assert!(out.stderr.is_empty(), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let installation = &report["installation"];
    assert_eq!(installation["config_directory"]["state"], "absent");
    assert_eq!(
        installation["config_directory"]["path"],
        config_dir.to_str().unwrap()
    );
    assert_eq!(installation["token_file"]["state"], "absent");
    assert_eq!(installation["endpoint"]["state"], "unavailable");
    assert!(installation["endpoint"]["reason"].is_string(), "{report}");
    assert_eq!(report["registry"]["state"], "unavailable");
    assert!(report["registry"]["reason"].is_string(), "{report}");
    assert!(!config_dir.exists(), "doctor created the config directory");
    assert!(!fresh.host_log().exists());

    // A settings file that does not read leaves no endpoint to ask, and the
    // installation half still answers.
    let missing = fresh.sandbox.work_dir().join("missing.toml");
    let out = client(
        &fresh,
        &[
            "--config",
            missing.to_str().unwrap(),
            "--port",
            &port,
            "doctor",
            "--format",
            "json",
        ],
    );
    assert_launched_nothing(&fresh);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["installation"]["endpoint"]["state"], "unresolved");
    assert!(
        report["installation"]["endpoint"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("missing.toml")),
        "{report}"
    );
    assert_eq!(report["installation"]["token_file"]["state"], "absent");
    assert_eq!(report["registry"]["state"], "unavailable");
    assert_eq!(
        report["registry"]["reason"],
        "The settings could not be read, so no host was asked."
    );

    let invalid = fresh.sandbox.work_dir().join("invalid.toml");
    std::fs::write(&invalid, "[endpoint]\nport = \"nope\"\n").unwrap();
    let out = client(&fresh, &["--config", invalid.to_str().unwrap(), "doctor"]);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("The settings could not be read"),
        "{}",
        text(&out.stdout)
    );

    // A TOML syntax error is several lines: the endpoint row shows them as
    // lines, each continuation under the value, while the machine reason
    // keeps the parser's text as it is.
    let malformed = fresh.sandbox.work_dir().join("malformed.toml");
    std::fs::write(&malformed, "[endpoint\nport=1").unwrap();
    let config = ["--config", malformed.to_str().unwrap(), "doctor"];
    let out = client(&fresh, &config);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    let human = text(&out.stdout);
    assert!(!human.contains("\\u000a"), "{human}");
    let row = human
        .lines()
        .position(|line| line.starts_with("Endpoint"))
        .unwrap_or_else(|| panic!("{human}"));
    let lines: Vec<&str> = human.lines().skip(row).collect();
    assert!(
        lines[0].contains("unresolved: ") && lines[0].contains("repair the TOML syntax"),
        "{human}"
    );
    let column = lines[0].find("unresolved").unwrap();
    let continuation: Vec<&str> = lines[1..]
        .iter()
        .take_while(|line| !line.is_empty())
        .copied()
        .collect();
    assert!(continuation.len() >= 2, "{human}");
    for line in &continuation {
        assert!(
            line.len() > column && line[..column].trim().is_empty(),
            "a continuation starts under the value: {human}"
        );
    }
    assert!(
        continuation.iter().any(|line| line.contains("[endpoint")),
        "{human}"
    );
    let out = client(&fresh, &[&config[..], &["--format", "json"]].concat());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let reason = report["installation"]["endpoint"]["reason"]
        .as_str()
        .unwrap();
    assert!(
        reason.contains("repair the TOML syntax") && reason.contains('\n'),
        "{reason}"
    );

    // A stopped host left its token behind: a refused connect that any other
    // command would answer with a launch.
    let fixture = Fixture::new("cli-doctor-offline");
    let port = free_port();
    channel_on(&fixture, port, "");
    let mut served = fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), port);
    assert_eq!(served.terminate().0.code(), Some(0));
    let tokens = std::fs::read(fixture.tokens_file()).unwrap();
    let settings = std::fs::read(fixture.config_dir().join("config.toml")).unwrap();

    let out = client(&fixture, &["doctor", "--format", "json"]);
    assert_launched_nothing(&fixture);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    assert!(out.stderr.is_empty(), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let installation = &report["installation"];
    assert_eq!(installation["config_directory"]["state"], "present");
    assert_eq!(installation["token_file"]["state"], "ready");
    assert_eq!(installation["endpoint"]["state"], "unavailable");
    assert_eq!(
        installation["endpoint"]["address"],
        format!("127.0.0.1:{port}")
    );
    let reason = installation["endpoint"]["reason"].as_str().unwrap();
    assert!(reason.contains("norn serve"), "{reason}");
    assert_eq!(report["registry"]["state"], "unavailable");

    // The human view says the same, and names the start command.
    let out = client(&fixture, &["doctor"]);
    assert_launched_nothing(&fixture);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    let human = text(&out.stdout);
    for expected in [
        "Installation",
        "Config directory",
        "Token file",
        "Endpoint",
        "\n\nRegistry\nReport unavailable: ",
        "norn serve",
    ] {
        assert!(human.contains(expected), "{expected}: {human}");
    }

    // Nothing was started, and nothing doctor read changed.
    assert!(!fixture.host_log().exists());
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(std::fs::read(fixture.tokens_file()).unwrap(), tokens);
    assert_eq!(
        std::fs::read(fixture.config_dir().join("config.toml")).unwrap(),
        settings
    );
    assert!(!fixture.config_dir().join("registry.toml").exists());

    // An ordinary command in the same state does launch, so the case above
    // is one where a launch was possible.
    let out = client(&fixture, &["vault", "list", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let answer: Value = serde_json::from_slice(&hello(port, "default").body).unwrap();
    stop_auto_hosts(&fixture, port);
    assert_eq!(answer["launch"], "auto", "{answer}");
}

/// Another installation's host holds the port, and this one holds no token:
/// a connect-only command makes one bare connect, sends nothing, and says
/// that something it cannot verify listens there, never that starting a host
/// would help. Nothing is launched or created on this side.
#[test]
fn a_held_port_with_no_token_is_reported_without_start_advice() {
    let other = Fixture::new("cli-held-other");
    let port = free_port();
    channel_on(&other, port, "");
    let mut served = other.start(&["serve"]);
    assert_eq!(served.listening_port(), port);

    let fresh = Fixture::new("cli-held-fresh");
    let config_dir = fresh.dirs().config_dir().to_path_buf();
    let port_arg = port.to_string();
    let advice_is_truthful = |reason: &str| {
        assert!(
            reason.contains(&format!("Something is listening at 127.0.0.1:{port}")),
            "{reason}"
        );
        assert!(reason.contains("holds no token"), "{reason}");
        // `--config` names the settings file and does not choose the token
        // file, so it is never the remedy offered.
        assert!(
            reason.contains("run the command as that installation") && reason.contains("--port"),
            "{reason}"
        );
        assert!(!reason.contains("--config"), "{reason}");
        assert!(!reason.contains("serve"), "{reason}");
        assert!(!reason.contains("Start"), "{reason}");
    };

    let out = client(&fresh, &["--port", &port_arg, "doctor", "--format", "json"]);
    assert_launched_nothing(&fresh);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    assert!(out.stderr.is_empty(), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let installation = &report["installation"];
    assert_eq!(installation["token_file"]["state"], "absent");
    assert_eq!(installation["endpoint"]["state"], "unavailable");
    advice_is_truthful(installation["endpoint"]["reason"].as_str().unwrap());
    assert_eq!(report["registry"]["state"], "unavailable");

    // The human token line makes no promise that a host would mint a token.
    let out = client(&fresh, &["--port", &port_arg, "doctor"]);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    let human = text(&out.stdout);
    assert!(!human.contains("first token"), "{human}");
    assert!(!human.contains("norn serve"), "{human}");

    // An ordinary connect-only command fails with the same advice on one
    // stderr line.
    let out = client(
        &fresh,
        &["--port", &port_arg, "vault", "list", "--format", "json"],
    );
    assert_launched_nothing(&fresh);
    assert_eq!(out.status.code(), Some(24), "{}", text(&out.stderr));
    assert!(out.stdout.is_empty());
    assert_eq!(
        text(&out.stderr).lines().count(),
        1,
        "{}",
        text(&out.stderr)
    );
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    advice_is_truthful(error["error"]["message"].as_str().unwrap());

    assert!(
        !config_dir.exists(),
        "the fresh side created its config directory"
    );
    assert!(!fresh.host_log().exists());
    // The other installation's host still serves.
    let answer: Value = serde_json::from_slice(&hello(port, "default").body).unwrap();
    assert_eq!(answer["launch"], "explicit", "{answer}");
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Run the client with `XDG_CONFIG_HOME` pointed at `home`, which may be a
/// path no UTF-8 string spells.
fn client_with_config_home(fixture: &Fixture, home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(&fixture.binary)
        .args(args)
        .env_clear()
        .envs(fixture.sandbox.environment())
        .env("XDG_CONFIG_HOME", home)
        .current_dir(fixture.sandbox.work_dir())
        .stdin(Stdio::null())
        .output()
        .expect("running the client")
}

/// A channel config directory at mode 0775 under `home`, made as a first run
/// that found it open to the group.
fn open_config_dir(home: &std::path::Path) -> std::path::PathBuf {
    let dir = norn_config::ConfigDirs::new(home, home)
        .expect("a config base")
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o775)).unwrap();
    dir
}

/// NORN-649: the refusal stays, and the failure carries the command that
/// fixes it, the path quoted for a shell, in one stderr line for a machine.
#[test]
fn a_config_directory_open_to_the_group_is_refused_with_its_chmod() {
    let fixture = Fixture::new("cli-config-mode");
    for name in ["plain", "with a space"] {
        let home = fixture.sandbox.root().join(name);
        let dir = open_config_dir(&home);
        let quoted = format!("chmod 700 '{}'", dir.display());
        for args in [
            &["vault", "list"][..],
            &["vault", "list", "--format", "json"],
        ] {
            let out = client_with_config_home(&fixture, &home, args);
            let stderr = text(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{stderr}");
            assert!(stderr.contains(&quoted), "{stderr}");
            if args.len() > 2 {
                assert_eq!(stderr.lines().count(), 1, "{stderr}");
            }
        }
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o775,
            "nothing repairs a mode"
        );
    }
}

/// A config base is always UTF-8 (`ConfigDirs::new` refuses any other), so a
/// non-UTF-8 path cannot reach the renderer from the real binary; the unit
/// tests in `norn-client` cover it. A name a terminal would rewrite can, and
/// gets the instruction without a command.
#[test]
fn a_config_directory_a_terminal_would_rewrite_is_refused_without_a_command() {
    let fixture = Fixture::new("cli-config-mode-control");
    let home = fixture.sandbox.root().join("esc-\u{1b}[31m");
    open_config_dir(&home);
    let out = client_with_config_home(&fixture, &home, &["vault", "list"]);
    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("Restrict the directory to its owner."),
        "{stderr}"
    );
    assert!(!stderr.contains("chmod"), "{stderr}");
}
