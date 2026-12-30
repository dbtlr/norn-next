//! `norn service` on the real binary, each case in an isolated user session:
//! the sandbox's private XDG directories and HOME, and its fake user manager
//! (systemd on Linux, launchd on macOS) first on PATH, which reads the
//! definition the command wrote and starts the real `norn serve` it names
//! (`norn_testkit::service_manager`). No case reaches the real user's
//! manager.
//!
//! Every host a case starts is stopped by the case, and the fake manager's
//! processes are killed when the case ends whatever happened.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: definitions, token files and units a case arranges and reads.

use std::ffi::OsStr;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use norn_config::machine::service::{Manager, ServiceDirs};
use norn_config::machine::tokens;
use norn_testkit::service_manager::ServiceManager;
use norn_wire::TokenLabel;
use serde_json::Value;

use crate::support::{self, Fixture, cli_graph, exchange, free_port};

/// Long enough for a debug build to start, take over and drain.
const CLIENT_WITHIN: Duration = Duration::from_secs(120);

/// The drain cap and the shutdown margin together: the longest a managed
/// stop may take.
const STOP_BOUND: Duration = Duration::from_secs(25);

fn manager() -> Manager {
    Manager::for_platform().expect("a platform norn manages services on")
}

/// One isolated session: a fixture whose channel listens on its own port,
/// the binary at a path with spaces, and its fake manager.
struct Session {
    fixture: Fixture,
    binary: PathBuf,
    port: u16,
    managers: ServiceManager,
}

impl Session {
    fn new(label: &str) -> Session {
        let fixture = Fixture::new(label);
        let port = free_port();
        fixture.write_settings(&format!(
            "[endpoint]\nport = {port}\n[serve]\nauto_exit_after = \"10m\"\ndrain_bound = \"3s\"\n"
        ));
        let apps = fixture.sandbox.work_dir().join("My Apps");
        std::fs::create_dir_all(&apps).unwrap();
        let binary = apps.join("norn");
        std::fs::hard_link(&fixture.binary, &binary).unwrap();
        let managers = fixture.sandbox.service_manager();
        Session {
            fixture,
            binary,
            port,
            managers,
        }
    }

    fn dirs(&self) -> ServiceDirs {
        let environment = self.fixture.sandbox.environment();
        ServiceDirs::new(
            &environment["HOME"],
            &environment["XDG_CONFIG_HOME"],
            &environment["XDG_DATA_HOME"],
            &environment["XDG_STATE_HOME"],
        )
        .unwrap()
    }

    fn definition(&self) -> PathBuf {
        self.dirs().definition(manager())
    }

    /// Run the binary at its spaced path, with the sandbox's environment and
    /// `overrides` over it, and wait for every pipe it held to close: a
    /// managed host never holds one.
    fn run_with(&self, args: &[&str], overrides: &[(&str, &OsStr)]) -> Output {
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .env_clear()
            .envs(self.fixture.sandbox.environment())
            .current_dir(self.fixture.sandbox.work_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .envs(overrides.iter().copied());
        let child = command.spawn().expect("starting norn");
        let (sender, output) = channel();
        std::thread::spawn(move || {
            let _ = sender.send(child.wait_with_output());
        });
        output
            .recv_timeout(CLIENT_WITHIN)
            .expect("norn exited and closed its pipes")
            .expect("reading norn's output")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    /// `norn service ARGS --format json`, expected to exit `code`, and its
    /// report.
    fn service(&self, args: &[&str], code: i32) -> Value {
        let mut words = vec!["service"];
        words.extend(args);
        words.extend(["--format", "json"]);
        let out = self.run(&words);
        assert_eq!(
            out.status.code(),
            Some(code),
            "norn {words:?}: {}",
            self.account(&out)
        );
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
    }

    /// Everything that would explain how a service command ended: its status
    /// and both streams, each call the manager was given, and what the managed
    /// host logged.
    fn account(&self, out: &Output) -> String {
        format!(
            "{}\nstdout: {}\nstderr: {}\nmanager calls: {:#?}\nmanaged host's log: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            self.managers.calls(),
            self.host_output()
        )
    }

    fn status(&self) -> Value {
        self.service(&["status"], 0)["status"].clone()
    }

    /// What the managed host wrote to its stderr.
    fn host_output(&self) -> String {
        match manager() {
            Manager::Systemd => self.managers.log(&manager().service_name()),
            Manager::Launchd => {
                std::fs::read_to_string(self.dirs().agent_log()).unwrap_or_default()
            }
        }
    }

    fn managed_pid(&self) -> Option<i32> {
        self.managers.pid(&manager().service_name())
    }

    /// Drain any auto-launched host left on the port: an explicit host
    /// refuses, and the fake manager's are killed on drop.
    fn drain_auto_host(&self) {
        let Ok(tokens) = tokens::read(&self.fixture.dirs()) else {
            return;
        };
        let Some(token) = tokens.get(&TokenLabel::default_label()) else {
            return;
        };
        let bearer = norn_wire::hex::encode(token.secret());
        let _ = std::panic::catch_unwind(|| {
            exchange(self.port, "POST", "/v1/control/drain", Some(&bearer), b"{}")
        });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.managers.kill_all();
        self.drain_auto_host();
    }
}

fn steps(report: &Value) -> Vec<String> {
    report["steps"]
        .as_array()
        .unwrap_or_else(|| panic!("{report}"))
        .iter()
        .map(|step| step.as_str().unwrap().to_owned())
        .collect()
}

/// The steps a fresh install takes: systemd reads a written unit on reload.
fn installed_steps() -> Vec<&'static str> {
    match manager() {
        Manager::Systemd => vec!["wrote", "reloaded", "enabled", "started"],
        Manager::Launchd => vec!["wrote", "started"],
    }
}

fn host_launch(status: &Value) -> Option<String> {
    (status["host"]["state"] == "verified")
        .then(|| status["host"]["launch"].as_str().unwrap().to_owned())
}

/// The token file's bytes and inode.
fn fingerprint(path: &Path) -> (Vec<u8>, u64) {
    (
        std::fs::read(path).unwrap(),
        std::fs::metadata(path).unwrap().ino(),
    )
}

/// An unrelated definition beside the service's, which no case may change.
fn plant_unrelated(definition: &Path) -> (PathBuf, Vec<u8>) {
    let name = match manager() {
        Manager::Systemd => "unrelated.service",
        Manager::Launchd => "unrelated.plist",
    };
    let path = definition.with_file_name(name);
    std::fs::create_dir_all(definition.parent().unwrap()).unwrap();
    let bytes = b"# someone else's\n".to_vec();
    std::fs::write(&path, &bytes).unwrap();
    (path, bytes)
}

/// Every call names the channel's service or none, and never `--system`.
fn assert_calls_name_only_the_service(managers: &ServiceManager) {
    let name = manager().service_name();
    for call in managers.calls() {
        assert!(!call.contains("unrelated"), "{call}");
        assert!(!call.contains("--system"), "{call}");
        if call.starts_with("systemctl") {
            assert!(call.starts_with("systemctl --user"), "{call}");
        }
        let names_a_unit = call.split(' ').any(|word| {
            word.ends_with(".service") || word.starts_with("gui/") && word.matches('/').count() == 2
        });
        if names_a_unit {
            assert!(call.contains(&name), "{call}");
        }
    }
}

/// **The whole life of a managed host, at a path with spaces.** Install
/// writes the definition, enables it and starts the real host, which answers
/// verified and explicit; a second install changes nothing; restart replaces
/// the process; stop drains within the bound and leaves on-demand startup to
/// launch an auto host; start takes that host over; uninstall removes the
/// definition and keeps every other file. The hand-edited token file keeps
/// its bytes and inode throughout, and an unrelated definition beside the
/// service's is never touched or named.
#[test]
fn a_managed_host_installs_restarts_stops_takes_over_and_uninstalls() {
    let session = Session::new("service-life");
    // A token minted by a foreground host, then hand-edited.
    let (served, _) = session.fixture.serve_on(session.port);
    assert_eq!(served.terminate().0.code(), Some(0));
    let tokens = session.fixture.tokens_file();
    let mut edited = b"# kept by hand\n".to_vec();
    edited.extend(std::fs::read(&tokens).unwrap());
    std::fs::write(&tokens, &edited).unwrap();
    support::settle_token_file(&tokens);
    let before = fingerprint(&tokens);
    let definition = session.definition();
    let (unrelated, unrelated_bytes) = plant_unrelated(&definition);

    let report = session.service(&["install"], 0);
    assert_eq!(steps(&report), installed_steps(), "{report}");
    let status = &report["status"];
    assert_eq!(status["definition"]["state"], "current", "{status}");
    assert_eq!(status["unit"]["enabled"], true, "{status}");
    assert_eq!(status["unit"]["process"]["state"], "running", "{status}");
    assert_eq!(host_launch(status).as_deref(), Some("explicit"), "{status}");
    let text = std::fs::read_to_string(&definition).unwrap();
    assert!(
        text.contains(&session.binary.to_string_lossy().into_owned()),
        "{text}"
    );
    assert!(
        !text.contains(&session.fixture.default_bearer()),
        "a secret in {text}"
    );
    let first = session.managed_pid().expect("a managed process");

    // Again: nothing changes, and the process is the same.
    let report = session.service(&["install"], 0);
    assert!(steps(&report).is_empty(), "{report}");
    assert_eq!(session.managed_pid(), Some(first));
    assert_eq!(
        fingerprint(&tokens),
        before,
        "install changed the token file"
    );

    let report = session.service(&["restart"], 0);
    assert_eq!(steps(&report), ["restarted"], "{report}");
    let second = session.managed_pid().unwrap();
    assert_ne!(second, first);
    assert_eq!(host_launch(&report["status"]).as_deref(), Some("explicit"));

    // Stop drains within the bound; the service stays enabled at login.
    let began = Instant::now();
    let report = session.service(&["stop"], 0);
    assert!(began.elapsed() < STOP_BOUND, "{:?}", began.elapsed());
    assert_eq!(steps(&report), ["stopped"], "{report}");
    let status = &report["status"];
    assert_eq!(status["unit"]["process"]["state"], "stopped", "{status}");
    assert_eq!(status["unit"]["enabled"], true, "{status}");
    assert_eq!(status["host"]["state"], "absent", "{status}");
    assert!(
        session.host_output().contains("draining: SIGTERM"),
        "{}",
        session.host_output()
    );

    // On-demand use launches an auto host as it would with no service.
    let out = session.run(&["vault", "list", "--format", "json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(host_launch(&session.status()).as_deref(), Some("auto"));

    // Start takes the auto host over through its drain.
    let report = session.service(&["start"], 0);
    assert_eq!(steps(&report), ["started"], "{report}");
    assert_eq!(host_launch(&report["status"]).as_deref(), Some("explicit"));

    let report = session.service(&["uninstall"], 0);
    let expected: Vec<&str> = match manager() {
        Manager::Systemd => vec!["stopped", "disabled", "removed", "reloaded"],
        Manager::Launchd => vec!["stopped", "removed"],
    };
    assert_eq!(steps(&report), expected, "{report}");
    assert_eq!(report["status"]["definition"]["state"], "absent");
    assert!(!definition.exists());
    assert_eq!(
        session.service(&["uninstall"], 0)["steps"],
        serde_json::json!([])
    );

    // What stays: the token file as it was, the settings, the unrelated unit.
    assert_eq!(
        fingerprint(&tokens),
        before,
        "the service changed the token file"
    );
    assert!(session.fixture.config_dir().join("config.toml").exists());
    assert_eq!(std::fs::read(&unrelated).unwrap(), unrelated_bytes);
    assert_calls_name_only_the_service(&session.managers);
}

/// **Beside another installation, the unit goes where the manager reads it
/// and pins the command's private bases.** The sandbox's XDG bases are
/// private, as in a side-by-side setup, and its fake manager, like a real
/// one, reads units from its own config base rather than the command's:
/// `~/.config` by default, or the `XDG_CONFIG_HOME` it reports. The managed
/// host serves the private settings' port. A file of the service's name that
/// norn did not write, where the manager reads, is still refused.
#[test]
fn a_side_by_side_install_places_the_unit_where_the_manager_reads_and_pins_private_bases() {
    let session = Session::new("service-side-by-side");
    let environment = session.fixture.sandbox.environment();
    let home = PathBuf::from(&environment["HOME"]);
    let private_config = PathBuf::from(&environment["XDG_CONFIG_HOME"]);
    let definition = session.definition();
    if manager() == Manager::Systemd {
        assert_eq!(
            definition,
            home.join(".config/systemd/user")
                .join(manager().service_name())
        );
    }

    std::fs::create_dir_all(definition.parent().unwrap()).unwrap();
    std::fs::write(&definition, "[Service]\nExecStart=/bin/true\n").unwrap();
    let out = session.run(&["service", "install"]);
    assert_eq!(out.status.code(), Some(22), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(&definition).unwrap(),
        "[Service]\nExecStart=/bin/true\n"
    );
    std::fs::remove_file(&definition).unwrap();

    let report = session.service(&["install"], 0);
    let status = &report["status"];
    assert_eq!(status["definition"]["path"], definition.to_str().unwrap());
    assert_eq!(status["definition"]["state"], "current", "{status}");
    assert_eq!(host_launch(status).as_deref(), Some("explicit"), "{status}");
    assert_eq!(
        status["host"]["address"],
        format!("127.0.0.1:{}", session.port),
        "{status}"
    );
    let text = std::fs::read_to_string(&definition).unwrap();
    assert!(
        text.contains(&private_config.to_string_lossy().into_owned()),
        "{text}"
    );
    assert!(!private_config.join("systemd").exists());
    session.service(&["uninstall"], 0);
    assert!(!definition.exists());

    if manager() == Manager::Systemd {
        let reported = home.join("manager config");
        session.managers.set_config_home(&reported).unwrap();
        let report = session.service(&["install", "--no-start"], 0);
        let placed = reported.join("systemd/user").join(manager().service_name());
        assert_eq!(
            report["status"]["definition"]["path"],
            placed.to_str().unwrap()
        );
        assert_eq!(report["status"]["unit"]["enabled"], true, "{report}");
        assert!(
            std::fs::read_to_string(&placed)
                .unwrap()
                .contains(&private_config.to_string_lossy().into_owned())
        );
        session.service(&["uninstall"], 0);
        assert!(!placed.exists());
    }
    assert_calls_name_only_the_service(&session.managers);
}

/// **Two installations of one channel share one unit name, and neither
/// acts on the other's service.** A second installation, with private XDG
/// bases and its own port, finds the first's definition where the manager
/// reads units: its `install`, `start`, `stop`, `restart` and `uninstall`
/// refuse with exit 22, naming the config base that definition serves, and
/// leave the definition's bytes and the first's managed host as they were;
/// its `status` reports the definition as another installation's. Once the
/// first uninstalls, the second installs, and the first's commands refuse
/// the same way.
#[test]
fn a_second_installation_leaves_the_first_installations_service_alone() {
    let session = Session::new("service-two-installations");
    let definition = session.definition();
    let first_config = session.fixture.sandbox.environment()["XDG_CONFIG_HOME"].clone();
    let other = session
        .fixture
        .sandbox
        .work_dir()
        .join("second installation");
    let bases = [
        ("XDG_CONFIG_HOME", other.join("config")),
        ("XDG_DATA_HOME", other.join("data")),
        ("XDG_STATE_HOME", other.join("state")),
    ];
    for (_, base) in &bases {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(base)
            .unwrap();
    }
    let second_dirs = norn_config::ConfigDirs::new(&bases[0].1, &bases[1].1).unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(second_dirs.config_dir())
        .unwrap();
    let second_port = free_port();
    std::fs::write(
        second_dirs.config_dir().join("config.toml"),
        format!("[endpoint]\nport = {second_port}\n[serve]\ndrain_bound = \"3s\"\n"),
    )
    .unwrap();
    let overrides: Vec<(&str, &OsStr)> = bases
        .iter()
        .map(|(name, base)| (*name, base.as_os_str()))
        .collect();
    let second = |args: &[&str]| {
        let mut words = vec!["service"];
        words.extend(args);
        words.extend(["--format", "json"]);
        session.run_with(&words, &overrides)
    };
    // Each command of `installation` refuses with 22, naming `serves`, and
    // the definition and its managed host stay as they were.
    let assert_refused = |run: &dyn Fn(&[&str]) -> Output, serves: &OsStr| {
        let bytes = std::fs::read(&definition).unwrap();
        let pid = session
            .managed_pid()
            .expect("the other installation's host");
        for command in ["install", "start", "stop", "restart", "uninstall"] {
            let out = run(&[command]);
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.status.code(), Some(22), "{command}: {said}");
            assert!(
                said.contains(serves.to_str().unwrap()) && said.contains("service uninstall"),
                "{command}: {said}"
            );
            assert_eq!(std::fs::read(&definition).unwrap(), bytes, "{command}");
            assert_eq!(session.managed_pid(), Some(pid), "{command}");
        }
    };

    session.service(&["install"], 0);
    assert_refused(&second, &first_config);
    let out = second(&["status"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let found = &report["status"]["definition"];
    assert_eq!(found["state"], "other_installation", "{report}");
    assert_eq!(found["config_home"], first_config.to_str().unwrap());
    let status = session.status();
    assert_eq!(status["definition"]["state"], "current", "{status}");
    assert_eq!(
        host_launch(&status).as_deref(),
        Some("explicit"),
        "{status}"
    );

    // The other way round: the second installation's service, which the
    // first leaves alone.
    session.service(&["uninstall"], 0);
    let out = second(&["install"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let first = |args: &[&str]| {
        let mut words = vec!["service"];
        words.extend(args);
        words.extend(["--format", "json"]);
        session.run(&words)
    };
    assert_refused(&first, bases[0].1.as_os_str());
    assert_eq!(
        session.status()["definition"]["state"],
        "other_installation"
    );
    let out = second(&["uninstall"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(!definition.exists());
    assert_calls_name_only_the_service(&session.managers);
}

/// **`--no-start` enables without starting, and no command writes a token.**
/// With no token file, an install that starts nothing leaves none: the
/// host mints at first start, never the installer.
#[test]
fn no_start_installs_and_enables_without_a_process_or_a_token() {
    let session = Session::new("service-no-start");
    let report = session.service(&["install", "--no-start"], 0);
    let expected: Vec<&str> = match manager() {
        Manager::Systemd => vec!["wrote", "reloaded", "enabled"],
        Manager::Launchd => vec!["wrote"],
    };
    assert_eq!(steps(&report), expected, "{report}");
    let status = &report["status"];
    assert_eq!(status["unit"]["enabled"], true, "{status}");
    assert_eq!(status["unit"]["process"]["state"], "stopped", "{status}");
    assert_eq!(status["host"]["state"], "absent", "{status}");
    assert!(session.managed_pid().is_none());
    assert!(
        !session.fixture.tokens_file().exists(),
        "the installer wrote a token"
    );

    // Its first start mints the token; stop and uninstall keep it.
    let report = session.service(&["start"], 0);
    assert_eq!(host_launch(&report["status"]).as_deref(), Some("explicit"));
    let tokens = session.fixture.tokens_file();
    let minted = fingerprint(&tokens);
    session.service(&["uninstall"], 0);
    assert_eq!(fingerprint(&tokens), minted);
    assert_calls_name_only_the_service(&session.managers);
}

/// **A command that starts a host fails when it cannot know where to verify
/// it.** With a `config.toml` that does not parse, the managed host refuses
/// to start: `install` and `start` exit 24 with the settings' own error,
/// never 0 with no host verified.
#[test]
fn an_unreadable_channel_config_fails_the_commands_that_start_a_host() {
    let session = Session::new("service-bad-config");
    let settings = session.fixture.write_settings("this is not [ toml");
    for args in [&["install"][..], &["start"]] {
        let mut words = vec!["service"];
        words.extend(args);
        words.extend(["--format", "json"]);
        let out = session.run(&words);
        let account = format!("norn {words:?}: {}", session.account(&out));
        assert_eq!(out.status.code(), Some(24), "{account}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        let first = stderr.lines().next().unwrap_or_default();
        let error: Value =
            serde_json::from_str(first).unwrap_or_else(|error| panic!("{error}: {account}"));
        assert_eq!(
            error["error"]["code"], "service-host-unverified",
            "{account}"
        );
        assert!(stderr.contains("repair the TOML syntax"), "{account}");
    }
    std::fs::remove_file(settings).unwrap();
    session.service(&["uninstall"], 0);
}

/// **A missing manager is refused with what to do, and nothing is written.**
/// The manager's program absent from PATH, and one that answers for no
/// session of this user, both exit 25 before the definition is written.
#[test]
fn a_missing_or_unreachable_manager_is_refused_before_anything_is_written() {
    let session = Session::new("service-missing");
    let program = match manager() {
        Manager::Systemd => "systemctl",
        Manager::Launchd => "launchctl",
    };
    // Only the managers directory, with the fake removed: the real program
    // is out of reach too. On macOS `/usr/bin` holds `id`, which names the
    // user's launchd domain, and no `launchctl` (that is `/bin`'s).
    session.managers.remove(program).unwrap();
    let mut path = session.managers.dir().to_string_lossy().into_owned();
    if manager() == Manager::Launchd {
        path.push_str(":/usr/bin");
    }
    let out = session.run_with(
        &["service", "install", "--format", "json"],
        &[("PATH", OsStr::new(&path))],
    );
    assert_eq!(
        out.status.code(),
        Some(25),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let error: Value = serde_json::from_str(stderr.lines().next().unwrap()).unwrap();
    assert_eq!(
        error["error"]["code"], "service-manager-unavailable",
        "{error}"
    );
    assert!(!session.definition().exists());

    let session = Session::new("service-no-session");
    session.managers.refuse_session().unwrap();
    for args in [&["install"][..], &["start"], &["stop"], &["uninstall"]] {
        let mut words = vec!["service"];
        words.extend(args);
        let out = session.run(&words);
        assert_eq!(out.status.code(), Some(25), "{words:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        if manager() == Manager::Systemd {
            assert!(stderr.contains("enable-linger"), "{stderr}");
        }
    }
    assert!(!session.definition().exists());
    // Status still reports what it can read, and exits 0.
    let status = session.status();
    assert_eq!(status["unit"]["state"], "unavailable", "{status}");
    assert_eq!(status["definition"]["state"], "absent", "{status}");
}

/// **An explicit host outside the service is reported, never killed, and
/// the manager is never asked to start a host that cannot get the channel.**
#[test]
fn a_foreground_host_keeps_the_service_from_starting_and_keeps_running() {
    let session = Session::new("service-conflict");
    let mut served = session.fixture.start(&["serve"]);
    assert_eq!(served.listening_port(), session.port);

    let report = session.service(&["install"], 22);
    let expected: Vec<&str> = match manager() {
        Manager::Systemd => vec!["wrote", "reloaded", "enabled"],
        Manager::Launchd => vec!["wrote"],
    };
    assert_eq!(steps(&report), expected, "{report}");
    assert!(
        report["notice"].as_str().unwrap().contains("left running"),
        "{report}"
    );
    let report = session.service(&["start"], 22);
    assert!(steps(&report).is_empty(), "{report}");
    assert!(served.running(), "the foreground host was stopped");
    assert!(
        session.managed_pid().is_none(),
        "the manager started a host"
    );
    assert!(
        !session
            .managers
            .calls()
            .iter()
            .any(|call| call.contains(" start ") || call.contains("bootstrap")),
        "{:?}",
        session.managers.calls()
    );
    assert_eq!(host_launch(&session.status()).as_deref(), Some("explicit"));

    // Once it stops, the service starts.
    assert_eq!(served.terminate().0.code(), Some(0));
    let report = session.service(&["start"], 0);
    assert_eq!(steps(&report), ["started"], "{report}");
    session.service(&["uninstall"], 0);
}

/// **No service command takes `--vault`, in either place** — the retirement
/// of the legacy service-local `--vault` ruling and its two recorded cases
/// (`service status --vault PATH`, and `--vault NAME service status`). The
/// service runs the one host of the channel; no command here selects a
/// vault. `--config` and `--port` are refused too: the service serves the
/// channel's default settings.
#[test]
fn service_commands_refuse_vault_before_the_group_and_after_the_command() {
    let session = Session::new("service-no-vault");
    for args in [
        &["--vault", "notes", "service", "status"][..],
        &["service", "status", "--vault", "notes"],
        &["--vault", "notes", "service", "install"],
        &["service", "uninstall", "--vault=notes"],
    ] {
        let out = session.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("does not take \"--vault\"."), "{stderr}");
        assert!(
            stderr.contains("The service runs the channel's one host"),
            "{args:?}: {stderr}"
        );
    }
    // Between the group and the command, as for `token`: the group refuses it.
    let out = session.run(&["service", "--vault", "notes", "status"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("Command \"service\" does not take \"--vault\".")
    );
    for args in [
        &["service", "status", "--port", "4100"][..],
        &["--config", "x.toml", "service", "install"],
    ] {
        let out = session.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("[endpoint] port"));
    }
    assert!(session.managers.calls().is_empty());
}

/// **The skill's service examples run as taught**, in an order a reader
/// would: install, status, restart, stop, start, uninstall, each exiting 0.
#[test]
fn the_skill_service_examples_run_in_an_isolated_session() {
    let session = Session::new("service-skill");
    let examples: Vec<_> = cli_graph::installed_skill(&session.fixture)
        .iter()
        .flat_map(|(_, text)| cli_graph::examples(text))
        .collect();
    for command in ["install", "status", "restart", "stop", "start", "uninstall"] {
        let example = examples
            .iter()
            .find(|example| {
                example.args.first().map(String::as_str) == Some("service")
                    && example.args.get(1).map(String::as_str) == Some(command)
            })
            .unwrap_or_else(|| panic!("the skill has no example of `service {command}`"));
        let words: Vec<&str> = example.args.iter().map(String::as_str).collect();
        let out = session.run(&words);
        assert_eq!(
            out.status.code(),
            Some(0),
            "`{}`\n{}\n{}",
            example.text,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!session.definition().exists());
}
