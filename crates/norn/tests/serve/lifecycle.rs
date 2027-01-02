//! `norn serve` as a process: the real binary, started under an isolated
//! home, config and data directory, on a port chosen free for each test and
//! never a channel's default.
//!
//! What is held here is the start and the stop: the settings precedence and
//! refusals, the channel lock and the takeover, the port probe, the bind,
//! `listening`, a 404 for every authenticated request to a path no route
//! serves, the start-bound watchdog, the signals and the drain they begin,
//! the lock-name recheck, and an auto-launched host's idle exit. The token
//! mint, the bearer and the hello are held in `serve_tokens` and
//! `serve_hello`; the drain's answers to running writes in
//! `serve_drain`; a host killed outright in `serve_kill`.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: the settings files a start reads.

use crate::support;

use std::time::Duration;

use norn_config::ChannelLock;
use norn_config::machine::default_endpoint;
use norn_testkit::ports::bind_unissued_wildcard;
use norn_testkit::process::{Run, RunStatus};
use support::{Fixture, bind_unissued, free_port, get, hello};

#[test]
fn serve_listens_on_the_resolved_port_answers_an_unrouted_path_404_and_stops_on_sigterm() {
    let fixture = Fixture::new("serve-lifecycle");
    let port = free_port();
    fixture.write_settings(&format!("[endpoint]\nport = {port}\n"));

    let mut served = fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), port);
    let listening = served.seen.last().unwrap().clone();
    assert!(
        listening.contains(&format!(
            "channel {}",
            norn_config::Channel::COMPILED.app_directory()
        )),
        "{listening}"
    );
    // An authenticated `GET` names no route — the wire route is `POST` — so
    // it is 404 `serve/unknown-verb`, and the same request without the bearer
    // a 401.
    let bearer = fixture.default_bearer();
    for path in ["/", "/v1/hello", "/v1/wire/find"] {
        let answer = get(port, path, Some(&bearer));
        assert_eq!(answer.status, 404, "{path}: {answer:?}");
        assert_eq!(answer.code(), "serve/unknown-verb", "{path}: {answer:?}");
        assert_eq!(get(port, path, None).status, 401, "{path}");
    }

    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: SIGTERM"),
        "{lines:?}"
    );
}

/// **An explicit start over a held lock with an explicit host exits 1 at
/// once**: the hello verifies the host at the endpoint, and an explicit host
/// is never displaced.
#[test]
fn a_second_start_while_an_explicit_host_serves_the_channel_exits_1_at_once() {
    let fixture = Fixture::new("serve-lock-held");
    let port = free_port();
    let mut first = fixture.start(&["serve", "--port", &port.to_string()]);
    first.listening_port();

    let started = std::time::Instant::now();
    let (status, stderr) = fixture.run(&["serve", "--port", &port.to_string()]);
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert!(
        stderr.contains("a norn host already serves this channel"),
        "{stderr}"
    );
    assert!(!stderr.contains("listening"), "{stderr}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the start waited on a host it had verified"
    );

    let (status, lines) = first.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
}

#[test]
fn a_port_another_process_holds_refuses_naming_the_port() {
    let fixture = Fixture::new("serve-port-held");
    let squatter = bind_unissued();
    let port = squatter.local_addr().unwrap().port();

    let (status, stderr) = fixture.run(&["serve", "--port", &port.to_string()]);
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "port {port} on 127.0.0.1 is held by another process"
        )),
        "{stderr}"
    );
    assert!(stderr.contains("--port N"), "{stderr}");
    drop(squatter);
}

#[test]
fn a_settings_file_that_is_not_toml_refuses_naming_the_file() {
    let fixture = Fixture::new("serve-bad-file");
    let path = fixture.write_settings("[endpoint\nport = 1\n");

    let (status, stderr) = fixture.run(&["serve", "--port", &free_port().to_string()]);
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert!(stderr.contains("refused:"), "{stderr}");
    assert!(stderr.contains(&path.display().to_string()), "{stderr}");
}

#[test]
fn a_missing_explicit_settings_file_refuses_naming_it() {
    let fixture = Fixture::new("serve-missing-file");
    let path = fixture.sandbox.root().join("nowhere.toml");

    let (status, stderr) = fixture.run(&["serve", "--config", path.to_str().unwrap()]);
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert!(stderr.contains(&path.display().to_string()), "{stderr}");
}

#[test]
fn an_out_of_range_knob_warns_and_the_host_still_starts() {
    let fixture = Fixture::new("serve-bad-knob");
    let port = free_port();
    fixture.write_settings(&format!(
        "[endpoint]\nport = {port}\n[serve]\nread_connections = 1000\n"
    ));

    let mut served = fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), port);
    assert!(
        served
            .seen
            .iter()
            .any(|line| line == "warning: serve.read_connections: invalid value; using default 4"),
        "{:?}",
        served.seen
    );
    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
}

/// The flag beats the file, and the file beats the channel default. The
/// default is asserted through the resolution both sides share rather than by
/// starting a host on it, because a suite never binds a channel's own port.
#[test]
fn the_port_flag_beats_the_settings_file_which_beats_the_default() {
    let fixture = Fixture::new("serve-precedence");
    assert_eq!(
        norn_client::endpoint(&fixture.dirs(), None).unwrap(),
        default_endpoint()
    );

    let in_file = free_port();
    fixture.write_settings(&format!("[endpoint]\nport = {in_file}\n"));
    let mut from_file = fixture.start(&["serve"]);
    assert_eq!(from_file.listening_port(), in_file);
    assert_eq!(from_file.terminate().0.code(), Some(0));

    let on_flag = free_port();
    let mut from_flag = fixture.start(&["serve", "--port", &on_flag.to_string()]);
    assert_eq!(from_flag.listening_port(), on_flag);
    assert_eq!(from_flag.terminate().0.code(), Some(0));
}

/// Exit bar 5's last clause: a host and a client reading the same file agree
/// on the endpoint, for the channel's own file and for one `--config` names.
#[test]
fn the_client_and_the_host_resolve_one_endpoint_from_one_file() {
    let fixture = Fixture::new("serve-shared-endpoint");
    let port = free_port();
    fixture.write_settings(&format!("[endpoint]\nport = {port}\n"));
    let mut served = fixture.start(&["serve"]);
    let listening = served.listening_port();
    assert_eq!(served.terminate().0.code(), Some(0));
    assert_eq!(
        norn_client::endpoint(&fixture.dirs(), None).unwrap().port(),
        listening
    );

    let elsewhere = fixture.sandbox.root().join("elsewhere.toml");
    let named = free_port();
    std::fs::write(&elsewhere, format!("[endpoint]\nport = {named}\n")).unwrap();
    let mut served = fixture.start(&["serve", "--config", elsewhere.to_str().unwrap()]);
    let listening = served.listening_port();
    assert_eq!(served.terminate().0.code(), Some(0));
    assert_eq!(listening, named);
    assert_eq!(
        norn_client::endpoint(&fixture.dirs(), Some(&elsewhere))
            .unwrap()
            .port(),
        listening
    );
}

#[test]
fn the_auto_launch_marker_with_a_port_is_a_usage_error() {
    let fixture = Fixture::new("serve-usage");
    let (status, stderr) = fixture.run(&["serve", "--auto-launched", "--port", "4100"]);
    assert_eq!(status, RunStatus::Exited(2), "{stderr}");
    let (status, stderr) = fixture.run(&["--port", "4100", "serve", "--auto-launched"]);
    assert_eq!(status, RunStatus::Exited(2), "{stderr}");
    let (status, stderr) = fixture.run(&["serve", "--port", "0"]);
    assert_eq!(status, RunStatus::Exited(2), "{stderr}");
}

#[test]
fn bare_and_explicit_help_need_no_settings_or_host() {
    let fixture = Fixture::new("cli-help");
    let help = |args: &[&str]| {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(args.iter().copied())
            .wait()
            .unwrap();
        assert_eq!(out.status, RunStatus::Exited(0), "{}", out.stderr_text());
        assert!(out.stderr_text().is_empty());
        let text = out.stdout_text();
        assert!(
            !text.contains("--auto-launched") && !text.contains("--fields"),
            "{text}"
        );
        text.to_string()
    };
    let bare = help(&[]);
    assert!(bare.contains("serve") && bare.contains("count"), "{bare}");
    for command in [vec![], vec!["serve"], vec!["count"], vec!["doctor"]] {
        let mut args = command;
        args.push("-h");
        let short = help(&args);
        args.pop();
        args.extend(["--config", "missing.toml", "--help"]);
        let long = help(&args);
        assert!(long.len() > short.len(), "{long}");
    }
    assert!(!fixture.tokens_file().exists());
}

/// The launch marker belongs only to the client that starts a host.
#[test]
fn serve_help_names_the_port_and_config_and_hides_the_marker() {
    let fixture = Fixture::new("serve-help");
    let outcome = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["serve", "--help"])
        .wait()
        .expect("running norn");
    assert_eq!(outcome.status, RunStatus::Exited(0));
    let help = outcome.stdout_text();
    assert!(
        help.contains("--port") && help.contains("--config"),
        "{help}"
    );
    assert!(!help.contains("--auto-launched"), "{help}");
}

#[test]
fn invalid_registry_entries_refuse_naming_the_file_and_the_fix() {
    for (name, root) in [("notes", "relative"), ("Notes_1", "/vault")] {
        let fixture = Fixture::new("serve-invalid-registry");
        fixture.write_settings("");
        let path = fixture.config_dir().join("registry.toml");
        std::fs::write(
            &path,
            format!("version = 1\n[vaults.{name}]\nroot = {root:?}\n"),
        )
        .unwrap();
        let (status, stderr) = fixture.run(&["serve"]);
        assert_eq!(status, RunStatus::Exited(1), "{stderr}");
        assert_eq!(
            stderr.matches(&path.display().to_string()).count(),
            1,
            "{stderr}"
        );
        assert!(stderr.contains("repair the registry file"), "{stderr}");
    }
}

#[test]
fn a_registry_fifo_refuses_naming_the_file() {
    use std::os::unix::ffi::OsStrExt;
    let fixture = Fixture::new("serve-registry-fifo");
    fixture.write_settings("");
    let path = fixture.config_dir().join("registry.toml");
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: a live NUL-terminated path; no pointers are retained.
    assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
    let (status, stderr) = fixture.run(&["serve"]);
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert_eq!(
        stderr.matches(&path.display().to_string()).count(),
        1,
        "{stderr}"
    );
    assert!(stderr.contains("not a regular file"), "{stderr}");
}

/// **A signal before listening ends the start with exit 1**, naming it. The
/// suite holds the channel lock, so the start is in its held-lock wait — past
/// exec and the signal mask, and before listening — when the signal lands.
#[test]
fn signals_during_start_refuse_with_a_log_line() {
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let fixture = Fixture::new("serve-early-signal");
        fixture.config_dir();
        let _held = ChannelLock::try_take(&fixture.dirs())
            .unwrap()
            .expect("a free lock");
        let port = free_port().to_string();
        let mut served = if signal == libc::SIGTERM {
            fixture.start(&["--port", &port, "serve"])
        } else {
            fixture.start(&["serve", "--port", &port])
        };
        served.line_starting("the channel lock in");
        let (status, lines) = served.signal(signal);
        assert_eq!(status.code(), Some(1), "{status}: {lines:?}");
        let name = match signal {
            libc::SIGTERM => "SIGTERM",
            libc::SIGINT => "SIGINT",
            _ => "SIGHUP",
        };
        assert!(
            lines
                .iter()
                .any(|line| line
                    == &format!("refused: {name} arrived before the host was listening")),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|line| line.starts_with("listening:")));
    }
}

/// An auto-launched host on `port`, by the settings file, since the marker
/// refuses `--port`.
fn auto_launched(fixture: &Fixture, port: u16, settings: &str) -> support::Served {
    fixture.write_settings(&format!("[endpoint]\nport = {port}\n{settings}"));
    let mut served = fixture.start(&["serve", "--auto-launched"]);
    assert_eq!(served.listening_port(), port);
    served
}

/// **An explicit start takes over a verified auto-launched host**: it drains
/// it, the drained host exits 0, and the explicit start takes the lock it
/// freed and listens on the same port.
#[test]
fn an_explicit_start_takes_over_a_verified_auto_launched_host() {
    let fixture = Fixture::new("serve-takeover");
    let port = free_port();
    let auto = auto_launched(&fixture, port, "");
    let mut explicit = fixture.start(&["serve"]);
    assert_eq!(explicit.listening_port(), port);
    assert!(
        explicit
            .seen
            .iter()
            .any(|line| line.contains("asked to drain")),
        "{:?}",
        explicit.seen
    );
    let (status, lines) = auto.wait_within(support::STOP_WITHIN);
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: a drain request"),
        "{lines:?}"
    );
    assert_eq!(hello(port, "default").status, 200);
    assert_eq!(explicit.terminate().0.code(), Some(0));
}

/// Bar 6e: a launched start meeting a verified serving host exits 10 at once.
#[test]
fn a_launched_start_meeting_a_verified_host_exits_10() {
    let fixture = Fixture::new("serve-launch-race");
    let port = free_port();
    fixture.write_settings(&format!("[endpoint]\nport = {port}\n"));
    let mut explicit = fixture.start(&["serve"]);
    assert_eq!(explicit.listening_port(), port);
    let started = std::time::Instant::now();
    let (status, stderr) = fixture.run(&["serve", "--auto-launched"]);
    // Five seconds allows process launch and a one-second hello on a loaded
    // runner, while remaining below the 10 s drain and 40 s release bounds.
    assert!(started.elapsed() < Duration::from_secs(5), "{stderr}");
    assert_eq!(status, RunStatus::Exited(10), "{stderr}");
    assert!(!stderr.contains("listening"), "{stderr}");
    assert_eq!(explicit.terminate().0.code(), Some(0));
}

// Note: the 40s release-bound facts behavior is unit-tested with fast bounds
// in `norn_serve::start::tests::a_held_lock_with_no_verified_answer_ends_at_the_release_bound_with_the_facts`.

/// **The probe refuses a port another process holds on the wildcard
/// address**, which a loopback bind alone would pass beside on BSD.
#[test]
fn a_port_held_on_the_wildcard_address_refuses_the_start() {
    let fixture = Fixture::new("serve-port-wildcard");
    let squatter = bind_unissued_wildcard();
    let port = squatter.local_addr().unwrap().port();
    let (status, stderr) = fixture.run(&["serve", "--port", &port.to_string()]);
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert!(stderr.contains("is held by another process"), "{stderr}");
    drop(squatter);
}

/// **A restart on the port a stopped host served listens at once**: the
/// stop's connections leave sockets in TIME_WAIT on the port, and the probe
/// passes them.
#[test]
fn a_restart_on_the_port_a_host_just_left_listens() {
    let fixture = Fixture::new("serve-time-wait");
    let port = free_port();
    let mut first = fixture.start(&["serve", "--port", &port.to_string()]);
    first.listening_port();
    // A kept-alive connection the host closes first at its stop.
    let mut open = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let body = serde_json::json!({ "label": "default", "nonce": "ab".repeat(32) }).to_string();
    use std::io::{Read, Write};
    write!(
        open,
        "POST /v1/hello HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = [0u8; 16];
    open.read_exact(&mut answer).unwrap();
    assert_eq!(first.terminate().0.code(), Some(0));
    let mut rest = Vec::new();
    let _ = open.read_to_end(&mut rest);
    drop(open);

    let mut second = fixture.start(&["serve", "--port", &port.to_string()]);
    assert_eq!(second.listening_port(), port);
    assert_eq!(second.terminate().0.code(), Some(0));
}

/// **A deleted `serve.lock` is re-taken without a drain**: within a recheck
/// the host holds a lock at the name again, and it keeps serving.
#[test]
fn a_deleted_channel_lock_is_taken_again_and_the_host_keeps_serving() {
    let fixture = Fixture::new("serve-lock-deleted");
    let port = free_port();
    let mut served = fixture.start(&["serve", "--port", &port.to_string()]);
    served.listening_port();
    let lock = fixture.dirs().config_dir().join("serve.lock");
    std::fs::remove_file(&lock).unwrap();
    served.line_starting("the channel lock file in");
    assert!(
        ChannelLock::try_take(&fixture.dirs()).unwrap().is_none(),
        "the re-made lock is not held"
    );
    assert!(served.running());
    assert_eq!(hello(port, "default").status, 200);
    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("draining: another")),
        "{lines:?}"
    );
}

/// Bar 6i: the start-bound watchdog: a start that holds the lock and cannot reach
/// listening within the start bound exits 1. Its last two lines name what it
/// was waiting on, then the bound. The suite holds the token file's lock, so
/// the mint waits.
///
/// The exit waits up to two seconds for the bound's own line, so a log thread
/// that runs late still writes it.
#[test]
fn a_start_that_passes_its_start_bound_exits_1_naming_its_wait() {
    let fixture = Fixture::new("serve-watchdog");
    let lock = support::hold_file_lock(&fixture.config_dir().join(".tokens.toml.lock"));
    assert!(
        a_start_past_its_bound_names_it(&fixture),
        "the start wrote no line naming its start bound"
    );
    drop(lock);
    let (following, _) = fixture.serve_on(free_port());
    let (status, lines) = following.terminate();
    assert_eq!(status.code(), Some(0));
    assert!(!lines.iter().any(|line| line == START_BOUND_LINE));
}

/// One start under a held token lock, run past its start bound: whether it
/// wrote the bound's line before it exited.
fn a_start_past_its_bound_names_it(fixture: &Fixture) -> bool {
    let started = std::time::Instant::now();
    let mut served = fixture.start(&["serve", "--port", &free_port().to_string()]);
    served.line_starting("starting:");
    let logged = std::time::Instant::now();
    // A suite waiting for `listening` on this start is told the child's status
    // and every line it wrote.
    let failure = failure_of(|| served.line_starting("listening:"));
    assert!(
        failure.starts_with(
            "norn serve closed stderr before `listening:` (the child ended with exit status: 1): "
        ),
        "{failure}"
    );
    let (status, mut lines) = served.wait_within(Duration::from_secs(30));
    let stderr = lines.join("\n");
    assert_eq!(status.code(), Some(1), "{stderr}");
    // The start bound runs from taking the channel lock, which comes after
    // the spawn and before the first `starting:` line: at least the bound
    // from the spawn, and at most the bound from that line, with the two
    // seconds the bound's line may wait to be written and two more for the
    // timer thread's exit to be reaped and seen.
    assert!(started.elapsed() >= Duration::from_secs(10), "{stderr}");
    assert!(
        logged.elapsed() < Duration::from_secs(10 + 2 + 2),
        "{stderr}"
    );
    let named = lines.pop_if(|line| line == START_BOUND_LINE).is_some();
    assert_eq!(failure.contains(START_BOUND_LINE), named, "{failure}");
    assert_eq!(
        lines.last().map(String::as_str),
        Some("starting: taking the token file's lock to mint or read the token"),
        "{stderr}"
    );
    assert!(!stderr.contains("listening"), "{stderr}");
    eprintln!(
        "Bar 6i elapsed: {:?} from the spawn, {:?} from the first starting line, \
         the bound's line written: {named}",
        started.elapsed(),
        logged.elapsed()
    );
    named
}

/// The line the start bound's exit writes.
const START_BOUND_LINE: &str =
    "refused: the host did not start to listen within the 10 s start bound";

/// **A stderr nobody reads never holds the start bound's exit**: the pipe is
/// full before the host starts, so no line it logs can be written.
#[test]
fn a_full_stderr_pipe_does_not_delay_the_start_bounds_exit() {
    let fixture = Fixture::new("serve-watchdog-full-pipe");
    let _lock = support::hold_file_lock(&fixture.config_dir().join(".tokens.toml.lock"));
    let (unread, full) = full_pipe();
    let started = std::time::Instant::now();
    let mut child = std::process::Command::new(&fixture.binary)
        .args(["serve", "--port", &free_port().to_string()])
        .env_clear()
        .envs(fixture.sandbox.environment())
        .current_dir(fixture.sandbox.work_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(full)
        .spawn()
        .expect("starting norn serve");
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("a host whose stderr is full outlived its start bound");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(unread);
    assert_eq!(status.code(), Some(1), "{status}");
    assert!(started.elapsed() >= Duration::from_secs(10), "{status}");
}

/// A pipe holding all it can, so the next write to it blocks until its reader,
/// returned first, reads.
fn full_pipe() -> (std::io::PipeReader, std::io::PipeWriter) {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    let (reader, writer) = std::io::pipe().expect("a pipe");
    let set_flags = |flags: libc::c_int| {
        // SAFETY: a live descriptor, and F_SETFL takes its flags as an integer.
        let set = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, flags) };
        assert_eq!(set, 0);
    };
    set_flags(libc::O_NONBLOCK);
    // Whole pages first, then single bytes into whatever room is left.
    for chunk in [&[b'.'; 4096][..], b"."] {
        loop {
            match (&writer).write(chunk) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("filling the pipe failed: {error}"),
            }
        }
    }
    set_flags(0);
    (reader, writer)
}

/// **A stderr nobody reads never holds a stop**: the host's last lines wait
/// their bound for a log thread that cannot write, and the host then exits
/// with the status of its stop.
#[test]
fn a_full_stderr_pipe_does_not_hold_a_stop() {
    let fixture = Fixture::new("serve-stop-full-pipe");
    let port = free_port();
    let (unread, full) = full_pipe();
    let mut child = std::process::Command::new(&fixture.binary)
        .args(["serve", "--port", &port.to_string()])
        .env_clear()
        .envs(fixture.sandbox.environment())
        .current_dir(fixture.sandbox.work_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(full)
        .spawn()
        .expect("starting norn serve");
    // No line can be read, so the host is listening once it takes a connect.
    support::eventually("the host to listen", || {
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    assert_eq!(hello(port, "default").status, 200);
    let pid = libc::pid_t::try_from(child.id()).unwrap();
    // SAFETY: a plain signal to the child this case spawned and has not
    // reaped, so the pid still names it.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let signalled = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if signalled.elapsed() > support::STOP_WITHIN {
            let _ = child.kill();
            let _ = child.wait();
            panic!("a host whose stderr is full outlived its stop");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(unread);
    assert_eq!(status.code(), Some(0), "{status}");
    // The wait's own bound ended the stop, well before the drain bound and
    // the margin, whose hard exit would give the same status five seconds
    // later still.
    assert!(
        signalled.elapsed() < Duration::from_secs(10),
        "{:?}",
        signalled.elapsed()
    );
}

/// **A host that exits before it listens is named by its status**, so two
/// different ends read differently.
#[test]
fn a_host_that_exits_before_listening_is_named_by_its_status() {
    let fixture = Fixture::new("serve-ends-early");
    fixture.write_settings("not toml [");
    for (args, code) in [(&["serve"][..], 1), (&["serve", "--no-such-flag"][..], 2)] {
        let mut served = fixture.start(args);
        let failure = failure_of(|| served.line_starting("listening:"));
        assert!(
            failure.starts_with(&format!(
                "norn serve closed stderr before `listening:` \
                 (the child ended with exit status: {code}): "
            )),
            "{failure}"
        );
        assert!(!failure.contains(START_BOUND_LINE), "{failure}");
    }
}

/// **A reply that never arrived says how the read ended**: a read that timed
/// out and a connection the peer closed are told apart.
#[test]
fn a_missing_reply_says_whether_the_read_timed_out_or_the_connection_closed() {
    // Nothing accepts: the connection opens from the backlog and stays silent.
    let silent = bind_unissued();
    let port = silent.local_addr().unwrap().port();
    let within = Duration::from_millis(200);
    let failure = failure_of(|| support::exchange_within(port, "GET", "/", None, b"", within));
    assert!(
        failure.starts_with("no HTTP head in \"\": the read timed out after 200ms: "),
        "{failure}"
    );

    let closing = bind_unissued();
    let port = closing.local_addr().unwrap().port();
    let closer = std::thread::spawn(move || {
        use std::io::Read;
        let (mut stream, _) = closing.accept().unwrap();
        // The whole request first: closing over unread bytes resets.
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
    });
    let within = Duration::from_secs(30);
    let failure = failure_of(|| support::exchange_within(port, "GET", "/", None, b"", within));
    closer.join().unwrap();
    assert_eq!(
        failure,
        "no HTTP head in \"\": the peer closed the connection"
    );
}

/// **A host's last lines are read to the end of its log, however late they
/// come**: here a process the exited one left behind writes them, and one that
/// never closes the log is a failure rather than a short list.
#[test]
fn the_lines_of_an_exited_host_are_read_to_the_end_of_its_log() {
    let mut fixture = Fixture::new("serve-late-lines");
    fixture.binary = "/bin/sh".into();
    let served = fixture.start(&["-c", "echo early >&2; (sleep 2; echo late >&2) &"]);
    let (status, lines) = served.wait_within(Duration::from_secs(10));
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert_eq!(lines, ["early", "late"]);

    // The process left behind holds the log open until the case drops the pipe
    // it reads from. A shell gives such a process no stdin of its own.
    let (gate, _held_open) = std::io::pipe().expect("a pipe");
    let script = "exec 3<&0; cat <&3 >&2 & echo early >&2";
    let mut held = fixture.start_with(&["-c", script], |command| {
        command.stdin(gate);
    });
    held.line_starting("early");
    let log_ends_within = Duration::from_millis(500);
    let failure = failure_of(|| held.wait_and_read(Duration::from_secs(10), log_ends_within));
    assert_eq!(
        failure,
        "norn serve ended with exit status: 0, and its log was still open 500ms later: [\"early\"]"
    );
}

/// The message `body` panics with.
fn failure_of<R>(body: impl FnOnce() -> R) -> String {
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body))
        .err()
        .expect("a failure");
    *panic.downcast::<String>().expect("a formatted message")
}

/// **SIGHUP drains and exits 0** — a closed terminal.
#[test]
fn sighup_drains_and_exits_0() {
    let fixture = Fixture::new("serve-sighup");
    let (served, _) = fixture.serve_on(free_port());
    let (status, lines) = served.signal(libc::SIGHUP);
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: SIGHUP"),
        "{lines:?}"
    );
}

/// A host whose log thread writes each line 400 ms late, as on a machine too
/// busy to run it.
#[cfg(feature = "induced-failure")]
fn start_with_a_late_log(fixture: &Fixture, args: &[&str]) -> support::Served {
    fixture.start_with(args, |command| {
        command.env("NORN_TEST_LOG_WRITE_DELAY_MS", "400");
    })
}

/// **A refused start says why, though its log thread runs late.** The line is
/// the only one this start logs.
#[cfg(feature = "induced-failure")]
#[test]
fn a_late_log_thread_still_writes_why_a_start_refused() {
    let fixture = Fixture::new("serve-late-log-refused");
    let path = fixture.write_settings("[endpoint\nport = 1\n");
    let served = start_with_a_late_log(&fixture, &["serve", "--port", &free_port().to_string()]);
    let (status, lines) = served.wait_within(support::STOP_WITHIN);
    assert_eq!(status.code(), Some(1), "{lines:?}");
    assert!(
        lines.iter().any(|line| {
            line.starts_with("refused: ") && line.contains(&path.display().to_string())
        }),
        "{lines:?}"
    );
}

/// **A signal before listening is named, though the log thread runs late.**
/// The suite holds the channel lock, as in
/// `signals_during_start_refuse_with_a_log_line`.
#[cfg(feature = "induced-failure")]
#[test]
fn a_late_log_thread_still_writes_the_signal_that_ended_a_start() {
    let fixture = Fixture::new("serve-late-log-signal");
    fixture.config_dir();
    let _held = ChannelLock::try_take(&fixture.dirs())
        .unwrap()
        .expect("a free lock");
    let mut served =
        start_with_a_late_log(&fixture, &["serve", "--port", &free_port().to_string()]);
    served.line_starting("the channel lock in");
    let (status, lines) = served.signal(libc::SIGTERM);
    assert_eq!(status.code(), Some(1), "{status}: {lines:?}");
    assert!(
        lines
            .iter()
            .any(|line| line == "refused: SIGTERM arrived before the host was listening"),
        "{lines:?}"
    );
}

/// **A start whose signal is being answered serves nothing.** The launcher
/// blocks SIGTERM across exec and sends it to the process with `kill`, so the
/// host's signal thread can take the pending stop. Reaching the exit gate
/// proves it took SIGTERM before listening. The host must answer no request
/// during the second we hold it there, then name SIGTERM and exit 1.
#[cfg(feature = "induced-failure")]
#[test]
fn a_start_whose_signal_is_being_answered_serves_nothing() {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use support::Observed;
    let fixture = Fixture::new("serve-pending-signal");
    let port = free_port();
    let gate = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    gate.set_nonblocking(true).unwrap();
    let gate_port = gate.local_addr().unwrap().port().to_string();
    let served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
        command.env("NORN_TEST_EARLY_SIGNAL_GATE", &gate_port);
        // SAFETY: the libc calls are async-signal-safe. Returning the raw
        // OS error to spawn requires no allocation or lock in the child.
        unsafe {
            command.pre_exec(|| {
                let mut set: libc::sigset_t = std::mem::zeroed();
                if libc::sigemptyset(&mut set) != 0
                    || libc::sigaddset(&mut set, libc::SIGTERM) != 0
                    || libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0
                    || libc::kill(libc::getpid(), libc::SIGTERM) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    });
    let mut held = support::observed("the signal thread to reach its exit gate", || {
        match gate.accept() {
            Ok((stream, _)) => Observed::Met(stream),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Observed::pending("no connection to the exit gate")
            }
            Err(error) => panic!("accepting the signal thread's connection failed with {error}"),
        }
    });
    let began = std::time::Instant::now();
    let mut answered = None;
    while answered.is_none() && began.elapsed() < Duration::from_secs(1) {
        answered = any_answer(port);
        std::thread::sleep(Duration::from_millis(10));
    }
    held.write_all(&[0]).unwrap();
    let (status, lines) = served.wait_within(support::STOP_WITHIN);
    assert_eq!(answered, None, "{lines:?}");
    assert_eq!(status.code(), Some(1), "{status}: {lines:?}");
    assert!(
        lines
            .iter()
            .any(|line| line == "refused: SIGTERM arrived before the host was listening"),
        "{lines:?}"
    );

    /// The first line of whatever a host on `port` answers to a request, if it
    /// answers one within a moment. A listening socket nobody accepts from
    /// answers nothing.
    fn any_answer(port: u16) -> Option<String> {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .ok()?;
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        let text = String::from_utf8_lossy(&answer);
        text.lines().next().map(str::to_owned)
    }
}

/// **A stop is named, though the log thread runs late.** The drain's line and
/// the stop's are both queued when the host comes to exit.
#[cfg(feature = "induced-failure")]
#[test]
fn a_late_log_thread_still_writes_why_a_host_stopped() {
    let fixture = Fixture::new("serve-late-log-stopped");
    let port = free_port();
    let mut served = start_with_a_late_log(&fixture, &["serve", "--port", &port.to_string()]);
    assert_eq!(served.listening_port(), port);
    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: SIGTERM"),
        "{lines:?}"
    );
}

/// **A SIGHUP inherited as ignored stays ignored**, as `nohup` arranges: the
/// host keeps serving through it, and SIGTERM still drains.
#[test]
fn an_inherited_ignored_sighup_stays_ignored() {
    use std::os::unix::process::CommandExt;
    let fixture = Fixture::new("serve-nohup");
    let port = free_port();
    let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |command| {
        // SAFETY: `signal` is async-signal-safe, and nothing else runs in the
        // child between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                Ok(())
            });
        }
    });
    served.listening_port();
    served.send(libc::SIGHUP);
    served.send(libc::SIGHUP);
    assert_eq!(hello(port, "default").status, 200);
    assert!(served.running());
    let (status, lines) = served.terminate();
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: SIGTERM"),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("SIGHUP")),
        "{lines:?}"
    );
}

/// **An auto-launched host exits 0 after `auto_exit_after` without
/// activity; an explicit host never idle-exits.** Both are started with the
/// shortest idle exit; the explicit one is still serving after the
/// auto-launched one has gone, and after it has outlived that exit several
/// times over.
///
/// One second is the setting's floor. Nothing in the case depends on a host
/// staying up across a pause: the auto-launched host is meant to exit, its
/// `listening:` line is read from a buffer whether or not it has already
/// gone, and the explicit host's survival is what the case checks. The
/// negative check waits three times the value, since a host that exits
/// after one idle second must be seen to have outlived it.
#[test]
fn an_auto_launched_host_idles_out_and_an_explicit_one_does_not() {
    const AUTO_EXIT_AFTER: Duration = Duration::from_secs(1);
    // What a loaded runner may add to the exit; the minute this replaced
    // carried the same slack on top of its value.
    const EXIT_SLACK: Duration = Duration::from_secs(60);
    let auto_fixture = Fixture::new("serve-idle-auto");
    let explicit_fixture = Fixture::new("serve-idle-explicit");
    let explicit_port = free_port();
    explicit_fixture.write_settings(&format!(
        "[endpoint]\nport = {explicit_port}\n[serve]\nauto_exit_after = \"1s\"\n"
    ));
    let mut explicit = explicit_fixture.start(&["serve"]);
    explicit.listening_port();
    let explicit_up = std::time::Instant::now();
    let started = std::time::Instant::now();
    let auto = auto_launched(
        &auto_fixture,
        free_port(),
        "[serve]\nauto_exit_after = \"1s\"\n",
    );
    let (status, lines) = auto.wait_within(AUTO_EXIT_AFTER + EXIT_SLACK);
    assert_eq!(status.code(), Some(0), "{lines:?}");
    assert!(started.elapsed() >= AUTO_EXIT_AFTER, "{lines:?}");
    assert!(
        lines.iter().any(|line| line == "stopped: the idle exit"),
        "{lines:?}"
    );
    // Observe the explicit host for longer than the exit it must not take.
    // The explicit host sees no activity here: the hello below comes after.
    while explicit_up.elapsed() < AUTO_EXIT_AFTER * 3 {
        assert!(explicit.running(), "the explicit host idled out");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(explicit.running(), "the explicit host idled out");
    assert_eq!(hello(explicit_port, "default").status, 200);
    assert_eq!(explicit.terminate().0.code(), Some(0));
}

/// **A second SIGINT during a drain `_exit`s 1 at once.** A connection that
/// pipelines hellos and reads none of the answers keeps one answer unflushed,
/// so a request stays in flight and the first SIGINT's drain has its whole
/// bound to run; the second ends it.
///
/// No server-side reading shows that a hello is admitted and its answer
/// unflushed — a build without `counters` serves no counters, and the hello
/// is not in the request log — so the first SIGINT can land before the
/// filled connection has left an answer unflushed. That attempt's drain
/// finds nothing in flight and exits 0, well inside the drain bound, which a
/// host that ignored the second SIGINT could not; it proves nothing, and is
/// made again on a fresh host, within a bound on attempts.
#[test]
fn a_second_sigint_during_a_drain_exits_1_at_once() {
    const ATTEMPTS: usize = 5;
    for attempt in 1..=ATTEMPTS {
        let fixture = Fixture::new(&format!("serve-second-sigint-{attempt}"));
        let port = free_port();
        fixture.write_settings(&format!(
            "[endpoint]\nport = {port}\n[serve]\ndrain_bound = \"20s\"\n"
        ));
        let mut served = fixture.start(&["serve"]);
        served.listening_port();
        let stuck = unread_answers(port);
        served.send(libc::SIGINT);
        served.line_starting("draining: SIGINT");
        let second = std::time::Instant::now();
        served.send(libc::SIGINT);
        // Within half the drain bound: a host held by an unflushed answer
        // that ignored the second SIGINT would still be draining.
        let (status, lines) = served.wait_within(Duration::from_secs(10));
        drop(stuck);
        if status.code() == Some(0) {
            eprintln!("attempt {attempt}: the drain had nothing in flight: {lines:?}");
            continue;
        }
        assert_eq!(status.code(), Some(1), "{lines:?}");
        assert!(second.elapsed() < Duration::from_secs(5), "{lines:?}");
        assert!(
            !lines.iter().any(|line| line == START_BOUND_LINE),
            "{lines:?}"
        );
        return;
    }
    panic!("in {ATTEMPTS} attempts no drain had an unflushed answer in flight");
}

/// A connection that pipelines hellos to `port` with a receive buffer of a
/// few kilobytes and reads nothing, written until the host stops reading it:
/// the host is then blocked flushing an answer.
fn unread_answers(port: u16) -> std::net::TcpStream {
    use std::io::Write;
    use std::os::unix::io::AsRawFd;
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let small: libc::c_int = 4096;
    // SAFETY: a valid descriptor and a pointer to a live `c_int` of the
    // length given.
    let set = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&small as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    assert_eq!(set, 0);
    stream.set_nonblocking(true).unwrap();
    let body = serde_json::json!({ "label": "default", "nonce": "ab".repeat(32) }).to_string();
    let request = format!(
        "POST /v1/hello HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let request = request.as_bytes();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut writer = &stream;
    // Where the next write resumes in the repeating request stream: a short
    // write leaves the rest of its request to go first, so every request
    // the host reads is whole.
    let mut offset = 0;
    loop {
        match writer.write(&request[offset..]) {
            Ok(written) => offset = (offset + written) % request.len(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => panic!("pipelining hellos failed: {error}"),
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the host kept reading a connection whose answers nobody reads"
        );
    }
    stream
}

/// Bar 5c: a bad file port refuses even when a valid flag would override it.
#[test]
fn bad_endpoint_ports_in_the_file_refuse_the_start() {
    for value in ["0", "65536", "\"invalid\""] {
        let fixture = Fixture::new("serve-bad-port");
        let path = fixture.write_settings(&format!("[endpoint]\nport = {value}\n"));
        let (status, stderr) = fixture.run(&["serve", "--port", &free_port().to_string()]);
        support::assert_refused_start(status, &stderr, &path);
    }
}

/// Bar 5e: an unknown serving key warns and is ignored; the known endpoint
/// and the authenticated hello still work.
#[test]
fn an_unknown_setting_warns_and_is_ignored() {
    let fixture = Fixture::new("serve-unknown-setting");
    let port = free_port();
    fixture.write_settings(&format!(
        "[endpoint]\nport = {port}\n[serve]\nunknown_knob = 1\n"
    ));
    let mut served = fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), port);
    assert!(
        served
            .seen
            .iter()
            .any(|line| line.contains("warning:") && line.contains("unknown_knob")),
        "{:?}",
        served.seen
    );
    assert_eq!(hello(port, "default").status, 200);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Bar 6j: B observes A's held channel lock while A is blocked on its mint.
/// Hellos defer a launched host's idle exit. They come on one
/// kept-alive connection, accepted once at the start, so the host stays past
/// its idle bound only if an answered hello counts as activity and not only an
/// accepted connection. Stop activity after two and a half idle bounds, then
/// observe the idle drain and exit. The bound is far longer than the gap
/// between two hellos, since a suite starved for all of it leaves the host
/// idle in truth.
#[test]
fn activity_defers_the_auto_launched_hosts_idle_exit() {
    const IDLE: Duration = Duration::from_secs(3);
    let fixture = Fixture::new("serve-idle-activity");
    let port = free_port();
    let settings = format!("[serve]\nauto_exit_after = \"{}s\"\n", IDLE.as_secs());
    let mut served = auto_launched(&fixture, port, &settings);
    let mut connection = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let started = std::time::Instant::now();
    while started.elapsed() < IDLE * 5 / 2 {
        let answered = support::hello_on(&mut connection).expect("a hello on the kept connection");
        assert_eq!(answered.status, 200, "{}", answered.head);
        assert!(served.running());
        // This is the activity cadence, not a wait for an observable state.
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(served.running());
    drop(connection);
    let (status, lines) = served.wait_within(IDLE + Duration::from_secs(7));
    assert_eq!(status.code(), Some(0), "{lines:?}");
    let logged = |wanted: &str| {
        lines
            .iter()
            .position(|line| line == wanted)
            .unwrap_or_else(|| {
                panic!(
                    "the host's whole log holds no `{wanted}`, so it exited before its log \
                     thread wrote the line: {lines:?}"
                )
            })
    };
    let draining = logged("draining: the idle exit");
    let stopped = logged("stopped: the idle exit");
    assert!(draining < stopped, "{lines:?}");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port))
            .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused)
    );
}

#[test]
fn settings_paths_keep_their_native_bytes_in_both_positions() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let fixture = Fixture::new("serve-native-paths");
    let words = [
        OsString::from_vec(b"bad\xff".to_vec()),
        OsString::from_vec(b"bad\xfe".to_vec()),
        OsString::from("bad�"),
        OsString::from("-settings.toml"),
    ];
    let ports = words.each_ref().map(|word| {
        let port = free_port();
        std::fs::write(
            fixture.sandbox.work_dir().join(word),
            format!("[endpoint]\nport = {port}\n"),
        )
        .unwrap();
        port
    });
    for (i, word) in words.iter().enumerate() {
        let mut host = fixture.start_with(&[], |command| {
            if i % 2 == 0 {
                command.arg("--config").arg(word).arg("serve");
            } else {
                let mut flag = OsString::from("--config=");
                flag.push(word);
                command.arg("serve").arg(flag);
            }
        });
        assert_eq!(host.listening_port(), ports[i]);
        assert_eq!(host.terminate().0.code(), Some(0));
    }
}
