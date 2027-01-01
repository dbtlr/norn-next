//! The calls each service command makes under systemd and under launchd,
//! through a scripted manager: on any platform, so both managers' sequences
//! are held here whatever machine runs the suite.
#![allow(clippy::disallowed_methods)] // Arranging and reading back definitions in a scratch tree.

use std::path::Path;

use loomcli_testing::{ViewValues, view_context};
use norn_testkit::scratch::Scratch;

use super::manager::tests::Scripted;
use super::*;

const SHOW: &str = "--property=LoadState,UnitFileState,ActiveState,MainPID,NeedDaemonReload";

fn unit_name() -> String {
    Manager::Systemd.service_name()
}

fn label() -> String {
    Manager::Launchd.service_name()
}

fn show(name: &str) -> String {
    format!("systemctl --user show {name} {SHOW}")
}

fn shown(load: &str, file: &str, active: &str, pid: u32) -> String {
    format!("LoadState={load}\nUnitFileState={file}\nActiveState={active}\nMainPID={pid}\n")
}

struct Tree {
    _scratch: Scratch,
    dirs: ServiceDirs,
}

fn tree(label: &str) -> Tree {
    let scratch = Scratch::new(label);
    let root = scratch.root().join("with space");
    let dirs = ServiceDirs::new(
        root.join("home"),
        root.join("config"),
        root.join("data"),
        root.join("state"),
    )
    .unwrap();
    Tree {
        _scratch: scratch,
        dirs,
    }
}

fn rendered(manager: Manager, dirs: &ServiceDirs) -> String {
    definition::render(manager, Path::new("/opt/My Apps/norn"), dirs).unwrap()
}

fn facts(found: Found, unit: UnitState, outside_host: bool) -> Facts {
    Facts {
        found,
        unit,
        outside_host,
    }
}

const STOPPED_UNKNOWN: UnitState = UnitState {
    loaded: false,
    enabled: Some(false),
    needs_reload: false,
    process: Process::Stopped,
};

const RUNNING_ENABLED: UnitState = UnitState {
    loaded: true,
    enabled: Some(true),
    needs_reload: false,
    process: Process::Running { pid: Some(42) },
};

const STOPPED_ENABLED: UnitState = UnitState {
    loaded: true,
    enabled: Some(true),
    needs_reload: false,
    process: Process::Stopped,
};

#[test]
fn a_systemd_install_writes_reloads_enables_and_starts_then_a_repeat_changes_nothing() {
    let tree = tree("client-service-systemd-install");
    let path = tree.dirs.definition(Manager::Systemd);
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let name = unit_name();
    let runner = Scripted::default()
        .answer("systemctl --user daemon-reload", 0, "")
        .answer(&show(&name), 0, &shown("loaded", "disabled", "inactive", 0))
        .answer(&format!("systemctl --user enable {name}"), 0, "")
        .answer(&format!("systemctl --user start {name}"), 0, "");
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Absent, STOPPED_UNKNOWN, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(
        done.steps,
        [Step::Wrote, Step::Reloaded, Step::Enabled, Step::Started]
    );
    assert!(done.awaits_host && !done.conflict);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), unit);

    // Again, with the service running from that definition: no call at all.
    let runner = Scripted::default();
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Current, RUNNING_ENABLED, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap();
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
    assert!(done.steps.is_empty());
    assert!(done.awaits_host);
}

#[test]
fn a_moved_executable_rewrites_the_definition_and_restarts_a_running_service() {
    let tree = tree("client-service-systemd-moved");
    let path = tree.dirs.definition(Manager::Systemd);
    let old = definition::render(Manager::Systemd, Path::new("/old/norn"), &tree.dirs).unwrap();
    definition::write(&path, &old).unwrap();
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let name = unit_name();
    let runner = Scripted::default()
        .answer("systemctl --user daemon-reload", 0, "")
        .answer(&show(&name), 0, &shown("loaded", "enabled", "active", 42))
        .answer(&format!("systemctl --user restart {name}"), 0, "");
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Stale { format: 1 }, RUNNING_ENABLED, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(done.steps, [Step::Wrote, Step::Reloaded, Step::Restarted]);

    // With --no-start the running service keeps its definition, and is told.
    definition::write(&path, &old).unwrap();
    let runner = Scripted::default()
        .answer("systemctl --user daemon-reload", 0, "")
        .answer(&show(&name), 0, &shown("loaded", "enabled", "active", 42));
    let mut control = Control::new(&runner, Manager::Systemd, path);
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Stale { format: 1 }, RUNNING_ENABLED, false),
        &unit,
        true,
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(done.steps, [Step::Wrote, Step::Reloaded]);
    assert!(done.notice.unwrap().contains("norn service restart"));
    assert!(!done.awaits_host);
}

/// A reload that failed after the definition was rewritten leaves systemd
/// running the old executable from a file that now reads current: the retry
/// asks systemd whether it needs a reload, and reloads and restarts.
#[test]
fn a_retry_after_a_failed_reload_reloads_and_restarts_the_running_service() {
    let tree = tree("client-service-systemd-retry");
    let path = tree.dirs.definition(Manager::Systemd);
    let old = definition::render(Manager::Systemd, Path::new("/old/norn"), &tree.dirs).unwrap();
    definition::write(&path, &old).unwrap();
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let name = unit_name();
    let runner = Scripted::default().answer("systemctl --user daemon-reload", 1, "");
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Stale { format: 1 }, RUNNING_ENABLED, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap_err();
    runner.finished();
    assert_eq!(done.steps, [Step::Wrote]);

    let outdated = format!(
        "{}NeedDaemonReload=yes\n",
        shown("loaded", "enabled", "active", 42)
    );
    let reloaded = format!(
        "{}NeedDaemonReload=no\n",
        shown("loaded", "enabled", "active", 42)
    );
    let runner = Scripted::default()
        .answer(&show(&name), 0, &outdated)
        .answer("systemctl --user daemon-reload", 0, "")
        .answer(&show(&name), 0, &reloaded)
        .answer(&format!("systemctl --user restart {name}"), 0, "");
    let mut control = Control::new(&runner, Manager::Systemd, path);
    let state = control.state().unwrap();
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Current, state, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(done.steps, [Step::Reloaded, Step::Restarted]);
    assert!(done.awaits_host);
}

#[test]
fn no_start_enables_without_starting_and_an_outside_host_is_left_alone() {
    let tree = tree("client-service-systemd-nostart");
    let path = tree.dirs.definition(Manager::Systemd);
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let name = unit_name();
    let runner = Scripted::default()
        .answer("systemctl --user daemon-reload", 0, "")
        .answer(&show(&name), 0, &shown("loaded", "disabled", "inactive", 0))
        .answer(&format!("systemctl --user enable {name}"), 0, "");
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Absent, STOPPED_UNKNOWN, true),
        &unit,
        true,
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(done.steps, [Step::Wrote, Step::Reloaded, Step::Enabled]);
    assert!(!done.awaits_host && !done.conflict);

    // A start with an explicit host outside the service makes no call.
    for command in [start, restart] {
        let runner = Scripted::default();
        let mut control = Control::new(&runner, Manager::Systemd, path.clone());
        let mut done = Done::default();
        command(
            &mut control,
            &facts(Found::Current, STOPPED_ENABLED, true),
            &mut done,
        )
        .unwrap();
        assert!(runner.calls().is_empty(), "{:?}", runner.calls());
        assert!(done.conflict && !done.awaits_host);
        assert!(done.notice.unwrap().contains("left running"));
    }
}

#[test]
fn systemd_start_stop_restart_and_uninstall_name_only_the_channel_unit() {
    let tree = tree("client-service-systemd-actions");
    let path = tree.dirs.definition(Manager::Systemd);
    let unit = rendered(Manager::Systemd, &tree.dirs);
    definition::write(&path, &unit).unwrap();
    let name = unit_name();
    let check = |command: fn(&mut Control, &Facts, &mut Done) -> Result<(), Stop>,
                 unit_state: UnitState,
                 calls: &[String],
                 steps: &[Step]| {
        let mut runner = Scripted::default();
        for call in calls {
            runner = runner.answer(call, 0, "");
        }
        let mut control = Control::new(&runner, Manager::Systemd, path.clone());
        let mut done = Done::default();
        command(
            &mut control,
            &facts(Found::Current, unit_state, false),
            &mut done,
        )
        .unwrap();
        runner.finished();
        assert_eq!(done.steps, steps);
    };
    check(
        start,
        STOPPED_ENABLED,
        &[format!("systemctl --user start {name}")],
        &[Step::Started],
    );
    check(start, RUNNING_ENABLED, &[], &[]);
    check(
        stop,
        RUNNING_ENABLED,
        &[format!("systemctl --user stop {name}")],
        &[Step::Stopped],
    );
    check(stop, STOPPED_ENABLED, &[], &[]);
    check(
        restart,
        RUNNING_ENABLED,
        &[format!("systemctl --user restart {name}")],
        &[Step::Restarted],
    );
    check(
        restart,
        STOPPED_ENABLED,
        &[format!("systemctl --user start {name}")],
        &[Step::Started],
    );
    check(
        uninstall,
        RUNNING_ENABLED,
        &[
            format!("systemctl --user stop {name}"),
            format!("systemctl --user disable {name}"),
            "systemctl --user daemon-reload".to_owned(),
        ],
        &[Step::Stopped, Step::Disabled, Step::Removed, Step::Reloaded],
    );
    assert!(!path.exists());
    // Nothing installed: nothing to do, and nothing asked.
    let runner = Scripted::default();
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    uninstall(
        &mut control,
        &facts(Found::Absent, STOPPED_UNKNOWN, false),
        &mut done,
    )
    .unwrap();
    assert!(runner.calls().is_empty() && done.steps.is_empty());
    for command in [start, stop, restart] {
        let mut done = Done::default();
        let stopped = command(
            &mut control,
            &facts(Found::Absent, STOPPED_UNKNOWN, false),
            &mut done,
        )
        .unwrap_err();
        assert!(matches!(stopped, Stop::NotInstalled(_)), "{stopped:?}");
    }
}

#[test]
fn a_definition_norn_did_not_write_is_never_replaced_operated_on_or_removed() {
    let tree = tree("client-service-foreign");
    let path = tree.dirs.definition(Manager::Systemd);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let foreign = "[Service]\nExecStart=/usr/bin/legacy-norn\n";
    std::fs::write(&path, foreign).unwrap();
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let runner = Scripted::default();
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    let stopped = install(
        &mut control,
        &facts(Found::Foreign, RUNNING_ENABLED, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap_err();
    assert!(matches!(stopped, Stop::Foreign(_)), "{stopped:?}");
    for command in [start, stop, restart, uninstall] {
        let stopped = command(
            &mut control,
            &facts(Found::Foreign, RUNNING_ENABLED, false),
            &mut done,
        )
        .unwrap_err();
        assert!(matches!(stopped, Stop::Foreign(_)), "{stopped:?}");
        let stopped = command(
            &mut control,
            &facts(Found::Newer { format: 9 }, RUNNING_ENABLED, false),
            &mut done,
        )
        .unwrap_err();
        assert!(matches!(stopped, Stop::Newer(_)), "{stopped:?}");
    }
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), foreign);
}

/// Another installation's definition, pinning another config base, is
/// refused by every command that changes something, before the manager is
/// asked anything, and the refusal names that base and where to uninstall.
#[test]
fn another_installations_definition_is_never_replaced_operated_on_or_removed() {
    let tree = tree("client-service-other-installation");
    let path = tree.dirs.definition(Manager::Systemd);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let base = Path::new("/srv/other installation/config");
    let theirs = ServiceDirs::new("/home/a", base, "/srv/d", "/srv/s").unwrap();
    let other = rendered(Manager::Systemd, &theirs);
    std::fs::write(&path, &other).unwrap();
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let found = definition::inspect(&path, &unit).unwrap();
    assert_eq!(
        found,
        Found::OtherInstallation {
            config_home: base.to_path_buf()
        }
    );
    let runner = Scripted::default();
    let mut control = Control::new(&runner, Manager::Systemd, path.clone());
    let mut done = Done::default();
    let refused = |stopped: Stop| match stopped {
        Stop::Foreign(message) => assert!(
            message.contains(base.to_str().unwrap()) && message.contains("service uninstall"),
            "{message}"
        ),
        other => panic!("{other:?}"),
    };
    let facts = facts(found, RUNNING_ENABLED, false);
    refused(install(&mut control, &facts, &unit, false, &mut done).unwrap_err());
    for command in [start, stop, restart, uninstall] {
        refused(command(&mut control, &facts, &mut done).unwrap_err());
    }
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
    assert!(done.steps.is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), other);
}

#[test]
fn a_unit_the_user_manager_does_not_load_is_reported_with_its_remedy() {
    let tree = tree("client-service-not-loaded");
    let path = tree.dirs.definition(Manager::Systemd);
    let unit = rendered(Manager::Systemd, &tree.dirs);
    let name = unit_name();
    let runner = Scripted::default()
        .answer("systemctl --user daemon-reload", 0, "")
        .answer(&show(&name), 0, &shown("not-found", "", "inactive", 0));
    let mut control = Control::new(&runner, Manager::Systemd, path);
    let mut done = Done::default();
    let stopped = install(
        &mut control,
        &facts(Found::Absent, STOPPED_UNKNOWN, false),
        &unit,
        false,
        &mut done,
    )
    .unwrap_err();
    let Stop::Manager(Refusal::Missing(message)) = stopped else {
        panic!("{stopped:?}");
    };
    assert!(
        message.contains("systemd-analyze --user verify"),
        "{message}"
    );
    assert_eq!(done.steps, [Step::Wrote, Step::Reloaded]);
}

#[test]
fn a_launchd_install_loads_the_agent_and_a_restart_reloads_it() {
    let tree = tree("client-service-launchd");
    let path = tree.dirs.definition(Manager::Launchd);
    let agent = rendered(Manager::Launchd, &tree.dirs);
    let label = label();
    let file = path.to_string_lossy().into_owned();
    let runner = Scripted::default().answer("id -u", 0, "501\n").answer(
        &format!("launchctl bootstrap gui/501 {file}"),
        0,
        "",
    );
    let mut control = Control::new(&runner, Manager::Launchd, path.clone());
    let mut done = Done::default();
    let unloaded = UnitState {
        loaded: false,
        enabled: Some(true),
        needs_reload: false,
        process: Process::Stopped,
    };
    install(
        &mut control,
        &facts(Found::Absent, unloaded, false),
        &agent,
        false,
        &mut done,
    )
    .unwrap();
    runner.finished();
    // An agent enabled already is not enabled again; launchd reads the file
    // at load, so there is no reload step.
    assert_eq!(done.steps, [Step::Wrote, Step::Started]);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), agent);

    let loaded = UnitState {
        loaded: true,
        enabled: Some(true),
        needs_reload: false,
        process: Process::Running { pid: Some(9) },
    };
    let runner = Scripted::default()
        .answer("id -u", 0, "501\n")
        .answer(&format!("launchctl bootout gui/501/{label}"), 0, "")
        .answer(&format!("launchctl bootstrap gui/501 {file}"), 0, "");
    let mut control = Control::new(&runner, Manager::Launchd, path.clone());
    let mut done = Done::default();
    restart(
        &mut control,
        &facts(Found::Current, loaded, false),
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(done.steps, [Step::Restarted]);

    // A rewritten agent that is loaded with its process ended is loaded
    // afresh, not started from the definition it was loaded with.
    let idle = UnitState {
        process: Process::Stopped,
        ..loaded
    };
    let moved = definition::render(Manager::Launchd, Path::new("/moved/norn"), &tree.dirs).unwrap();
    let runner = Scripted::default()
        .answer("id -u", 0, "501\n")
        .answer(&format!("launchctl bootout gui/501/{label}"), 0, "")
        .answer(&format!("launchctl bootstrap gui/501 {file}"), 0, "");
    let mut control = Control::new(&runner, Manager::Launchd, path.clone());
    let mut done = Done::default();
    install(
        &mut control,
        &facts(Found::Stale { format: 1 }, idle, false),
        &moved,
        false,
        &mut done,
    )
    .unwrap();
    runner.finished();
    assert_eq!(done.steps, [Step::Wrote, Step::Restarted]);
    definition::write(&path, &agent).unwrap();

    // A loaded agent whose process ended, its definition unchanged, is
    // started where it is.
    let runner = Scripted::default().answer("id -u", 0, "501\n").answer(
        &format!("launchctl kickstart gui/501/{label}"),
        0,
        "",
    );
    let mut control = Control::new(&runner, Manager::Launchd, path.clone());
    let mut done = Done::default();
    start(&mut control, &facts(Found::Current, idle, false), &mut done).unwrap();
    runner.finished();

    // Stop unloads it; uninstall unloads it and removes the file.
    for command in [stop, uninstall] {
        definition::write(&path, &agent).unwrap();
        let runner = Scripted::default().answer("id -u", 0, "501\n").answer(
            &format!("launchctl bootout gui/501/{label}"),
            0,
            "",
        );
        let mut control = Control::new(&runner, Manager::Launchd, path.clone());
        let mut done = Done::default();
        command(
            &mut control,
            &facts(Found::Current, loaded, false),
            &mut done,
        )
        .unwrap();
        runner.finished();
        assert_eq!(done.steps[0], Step::Stopped);
    }
    assert!(!path.exists());
}

#[test]
fn launchd_state_reads_the_job_and_the_login_override() {
    let path = Path::new("/Users/a/Library/LaunchAgents/x.plist").to_path_buf();
    let label = label();
    let runner = Scripted::default()
        .answer("id -u", 0, "501\n")
        .answer(
            &format!("launchctl print gui/501/{label}"),
            0,
            "x = {\n\tstate = running\n\tpid = 12\n}\n",
        )
        .answer(
            "launchctl print-disabled gui/501",
            0,
            &format!("disabled services = {{\n\t\"{label}\" => disabled\n}}\n"),
        );
    let mut control = Control::new(&runner, Manager::Launchd, path);
    assert_eq!(
        control.state().unwrap(),
        UnitState {
            loaded: true,
            enabled: Some(false),
            needs_reload: false,
            process: Process::Running { pid: Some(12) },
        }
    );
    runner.finished();
}

/// launchd starts an agent at login from its file: with none, status says it
/// is not enabled, though launchd holds no override against it; with the
/// file, the override decides.
#[tokio::test]
async fn launchd_status_is_enabled_at_login_only_with_the_agent_file() {
    let tree = tree("client-service-launchd-login");
    let path = tree.dirs.definition(Manager::Launchd);
    let agent = rendered(Manager::Launchd, &tree.dirs);
    let root = tree._scratch.root();
    let dirs = ConfigDirs::new(root.join("config"), root.join("data")).unwrap();
    let unreadable = root.join("unreadable.toml");
    std::fs::write(&unreadable, "this is not [ toml").unwrap();
    let endpoint = crate::endpoint(&dirs, Some(&unreadable)).map(|endpoint| endpoint.address());
    assert!(endpoint.is_err(), "no host is probed");
    let label = label();
    for (file, words) in [(false, "not enabled"), (true, "enabled")] {
        if file {
            definition::write(&path, &agent).unwrap();
        }
        let runner = Scripted::default()
            .answer("id -u", 0, "501\n")
            .answer("launchctl print gui/501", 0, "")
            .answer(&format!("launchctl print gui/501/{label}"), 113, "")
            .answer(
                "launchctl print-disabled gui/501",
                0,
                "disabled services = {\n}\n",
            );
        let mut control = Control::new(&runner, Manager::Launchd, path.clone());
        let status = gather(&mut control, &dirs, &endpoint, &agent).await;
        runner.finished();
        assert_eq!(login_words(&status.unit), words, "{status:?}");
    }
}

/// A status line only where a command could change something, then the block,
/// then what the operator should know.
#[test]
fn a_report_is_a_status_line_a_block_and_its_notice() {
    let context = view_context(ViewValues::new());
    let block = "service     norn.service (systemd)\n\
         definition  /c/norn.service (installed)\n\
         at login    enabled\n\
         process     stopped\n\
         host        none answering at 127.0.0.1:1\n";
    let told = |action, steps: &[Step], notice: Option<&str>| {
        let report = Report {
            action,
            steps: steps.to_vec(),
            notice: notice.map(str::to_owned),
            status: Status {
                manager: "systemd",
                service: "norn.service".to_owned(),
                definition: DefinitionCheck {
                    path: "/c/norn.service".to_owned(),
                    state: DefinitionState::Current,
                },
                unit: UnitCheck::Known {
                    enabled: Some(true),
                    process: ProcessCheck::Stopped,
                },
                host: HostCheck::Absent {
                    address: "127.0.0.1:1".to_owned(),
                },
            },
        };
        context.plain(&reported(&report, &context).unwrap())
    };
    assert_eq!(told(Action::Status, &[], None), block);
    assert_eq!(
        told(Action::Stop, &[], None),
        format!("Service stop: nothing to change.\n\n{block}")
    );
    assert_eq!(
        told(
            Action::Install,
            &[Step::Wrote, Step::Reloaded],
            Some("It waits for a restart.")
        ),
        format!(
            "Service install: wrote the definition, reloaded the manager.\n\n{block}\n\
             It waits for a restart.\n"
        )
    );
}
