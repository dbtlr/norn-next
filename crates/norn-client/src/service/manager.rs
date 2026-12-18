//! The service manager seam: the `systemctl --user` and `launchctl` calls
//! each service command makes, and the readings of what they print.
//!
//! **Every call goes through a [`Runner`].** The shipped one runs the
//! program found on `PATH` with no stdin; this crate's cases script one, and
//! the process suites put a fake manager first on `PATH`, so no test reaches
//! the real user's manager.
//!
//! **Only this channel's service is ever named.** Each call names the unit or
//! the label [`Manager::service_name`] gives, or none (a reload, a probe);
//! no call names another unit, so no other definition is enabled, started,
//! stopped or removed.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use norn_config::machine::service::Manager;

/// What one manager call printed and how it ended.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Ran {
    /// The exit code; `None` for a signal.
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Ran {
    fn succeeded(&self) -> bool {
        self.code == Some(0)
    }
}

/// Runs one manager program to its end.
pub(crate) trait Runner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran>;
}

/// The manager programs this machine's `PATH` finds.
pub(crate) struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
        // No stream of the caller's but stderr's capture: a manager that
        // asks a question would wait on a terminal nobody answers.
        let output = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        Ok(Ran {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Why a manager call did not do what it was asked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Refusal {
    /// The manager's program is not on `PATH`, or no manager answers for
    /// this user: nothing was changed through it.
    Missing(String),
    /// The manager ran and refused, or could not be run.
    Failed(String),
}

impl Refusal {
    pub(crate) fn message(&self) -> &str {
        match self {
            Refusal::Missing(message) | Refusal::Failed(message) => message,
        }
    }
}

/// Whether the service's process runs, as the manager reports it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Process {
    Running {
        pid: Option<u32>,
    },
    /// Started, not yet running; or stopping.
    Changing,
    Stopped,
    /// It ended in failure and the manager is not restarting it.
    Failed,
}

impl Process {
    pub(crate) fn is_running(self) -> bool {
        matches!(self, Process::Running { .. } | Process::Changing)
    }
}

/// What the manager knows of this channel's service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UnitState {
    /// Whether the manager has read the definition: a loaded unit, or a
    /// bootstrapped agent.
    pub(crate) loaded: bool,
    /// Whether it starts at login; `None` where the manager cannot say.
    pub(crate) enabled: Option<bool>,
    /// The manager runs an older read of the definition than its file:
    /// systemd's `NeedDaemonReload`. launchd reads the file at each load.
    pub(crate) needs_reload: bool,
    pub(crate) process: Process,
}

/// One channel's service under one manager.
pub(crate) struct Control<'a> {
    runner: &'a dyn Runner,
    manager: Manager,
    name: String,
    definition: PathBuf,
    /// The user's launchd domain, `gui/<uid>`, once asked for.
    domain: Option<String>,
}

const SYSTEMCTL: &str = "systemctl";
const LAUNCHCTL: &str = "launchctl";

impl<'a> Control<'a> {
    pub(crate) fn new(runner: &'a dyn Runner, manager: Manager, definition: PathBuf) -> Self {
        Control {
            runner,
            manager,
            name: manager.service_name(),
            definition,
            domain: None,
        }
    }

    pub(crate) fn manager(&self) -> Manager {
        self.manager
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn definition(&self) -> &Path {
        &self.definition
    }

    /// Ask the manager whether it answers for this user: `Refusal::Missing`
    /// with what to do when it does not. Changes nothing.
    ///
    /// A systemd user manager answers with its own environment, and so the
    /// `XDG_CONFIG_HOME` it reads user units under, which may not be the
    /// command's: `None` when it names none (it reads `~/.config`), and
    /// always under launchd.
    pub(crate) fn probe(&mut self) -> Result<Option<PathBuf>, Refusal> {
        match self.manager {
            Manager::Systemd => {
                let ran = self.call(SYSTEMCTL, &["--user", "show-environment"])?;
                if ran.succeeded() {
                    systemd_config_home(&ran.stdout).map_err(|value| {
                        Refusal::Failed(format!(
                            "Could not read the systemd user manager's XDG_CONFIG_HOME \
                             ({value}), so the unit's place is unknown. Set it to a plain \
                             absolute path with systemctl --user set-environment, or unset it."
                        ))
                    })
                } else {
                    Err(Refusal::Missing(format!(
                        "No systemd user manager answers for this user ({}). Log in to a \
                         session that runs one, or enable lingering with loginctl \
                         enable-linger, then run the command again. Without a user manager, \
                         run norn serve under your own supervisor.",
                        first_line(&ran)
                    )))
                }
            }
            Manager::Launchd => {
                let domain = self.domain()?;
                let ran = self.call(LAUNCHCTL, &["print", &domain])?;
                if ran.succeeded() {
                    Ok(None)
                } else {
                    Err(Refusal::Missing(format!(
                        "launchd has no {domain} domain for this user ({}). Run the command \
                         from a logged-in session.",
                        first_line(&ran)
                    )))
                }
            }
        }
    }

    /// What the manager knows of the service now. Changes nothing.
    pub(crate) fn state(&mut self) -> Result<UnitState, Refusal> {
        match self.manager {
            Manager::Systemd => {
                let ran = self.call(
                    SYSTEMCTL,
                    &[
                        "--user",
                        "show",
                        &self.name.clone(),
                        "--property=LoadState,UnitFileState,ActiveState,MainPID,NeedDaemonReload",
                    ],
                )?;
                if !ran.succeeded() {
                    return Err(self.failed("show", &ran));
                }
                Ok(systemd_state(&ran.stdout))
            }
            Manager::Launchd => {
                let target = self.target()?;
                let printed = self.call(LAUNCHCTL, &["print", &target])?;
                let domain = self.domain()?;
                let overrides = self.call(LAUNCHCTL, &["print-disabled", &domain])?;
                let disabled = overrides
                    .succeeded()
                    .then(|| launchd_disabled(&overrides.stdout, &self.name));
                let (loaded, process) = if printed.succeeded() {
                    (true, launchd_process(&printed.stdout))
                } else {
                    (false, Process::Stopped)
                };
                Ok(UnitState {
                    loaded,
                    enabled: disabled.map(|disabled| !disabled),
                    needs_reload: false,
                    process,
                })
            }
        }
    }

    /// Have the manager read a definition just written. systemd reloads;
    /// launchd reads the file when it loads the agent.
    pub(crate) fn reload(&mut self) -> Result<(), Refusal> {
        match self.manager {
            Manager::Systemd => self.expect(SYSTEMCTL, &["--user", "daemon-reload"], "reload"),
            Manager::Launchd => Ok(()),
        }
    }

    /// Start the service at login.
    pub(crate) fn enable(&mut self) -> Result<(), Refusal> {
        match self.manager {
            Manager::Systemd => {
                let name = self.name.clone();
                self.expect(SYSTEMCTL, &["--user", "enable", &name], "enable")
            }
            // The agent's file starts it at login; this clears an override
            // that would keep it from loading.
            Manager::Launchd => {
                let target = self.target()?;
                self.expect(LAUNCHCTL, &["enable", &target], "enable")
            }
        }
    }

    /// Stop starting the service at login. An agent's login start ends with
    /// its file, which uninstall removes.
    pub(crate) fn disable(&mut self) -> Result<(), Refusal> {
        match self.manager {
            Manager::Systemd => {
                let name = self.name.clone();
                self.expect(SYSTEMCTL, &["--user", "disable", &name], "disable")
            }
            Manager::Launchd => Ok(()),
        }
    }

    /// Start the service's process. A loaded agent is started where it is;
    /// one not loaded is loaded, which starts it.
    pub(crate) fn start(&mut self, state: UnitState) -> Result<(), Refusal> {
        match self.manager {
            Manager::Systemd => {
                let name = self.name.clone();
                self.expect(SYSTEMCTL, &["--user", "start", &name], "start")
            }
            Manager::Launchd if state.loaded => {
                let target = self.target()?;
                self.expect(LAUNCHCTL, &["kickstart", &target], "start")
            }
            Manager::Launchd => self.bootstrap(),
        }
    }

    /// Stop the process and start it again, from the definition as it now
    /// stands.
    pub(crate) fn restart(&mut self, state: UnitState) -> Result<(), Refusal> {
        match self.manager {
            Manager::Systemd => {
                let name = self.name.clone();
                self.expect(SYSTEMCTL, &["--user", "restart", &name], "restart")
            }
            // An agent is read when it loads, so a changed file needs a
            // fresh load, not only a fresh process.
            Manager::Launchd => {
                if state.loaded {
                    self.bootout()?;
                }
                self.bootstrap()
            }
        }
    }

    /// Stop the process: the host drains, within the manager's stop timeout.
    pub(crate) fn stop(&mut self, state: UnitState) -> Result<(), Refusal> {
        match self.manager {
            Manager::Systemd => {
                let name = self.name.clone();
                self.expect(SYSTEMCTL, &["--user", "stop", &name], "stop")
            }
            Manager::Launchd if state.loaded => self.bootout(),
            Manager::Launchd => Ok(()),
        }
    }

    fn bootstrap(&mut self) -> Result<(), Refusal> {
        let domain = self.domain()?;
        let file = self.definition.to_string_lossy().into_owned();
        self.expect(LAUNCHCTL, &["bootstrap", &domain, &file], "load")
    }

    fn bootout(&mut self) -> Result<(), Refusal> {
        let target = self.target()?;
        self.expect(LAUNCHCTL, &["bootout", &target], "unload")
    }

    /// `gui/<uid>`: the user's launchd domain.
    fn domain(&mut self) -> Result<String, Refusal> {
        if let Some(domain) = &self.domain {
            return Ok(domain.clone());
        }
        let ran = self.call("id", &["-u"])?;
        let uid = ran.stdout.trim();
        if !ran.succeeded() || uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Refusal::Failed(format!(
                "Could not read this user's id with id -u: {}",
                first_line(&ran)
            )));
        }
        let domain = format!("gui/{uid}");
        self.domain = Some(domain.clone());
        Ok(domain)
    }

    fn target(&mut self) -> Result<String, Refusal> {
        Ok(format!("{}/{}", self.domain()?, self.name))
    }

    fn call(&self, program: &str, args: &[&str]) -> Result<Ran, Refusal> {
        self.runner.run(program, args).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                Refusal::Missing(match self.manager {
                    Manager::Systemd => format!(
                        "{program} was not found on PATH, so no systemd user manager can run \
                         the service. On a system without systemd, run norn serve under your \
                         own supervisor."
                    ),
                    Manager::Launchd => format!(
                        "{program} was not found on PATH. Run the command with /bin on PATH."
                    ),
                })
            } else {
                Refusal::Failed(format!("Could not run {program}: {error}"))
            }
        })
    }

    fn expect(&mut self, program: &str, args: &[&str], what: &str) -> Result<(), Refusal> {
        let ran = self.call(program, args)?;
        if ran.succeeded() {
            Ok(())
        } else {
            Err(self.failed(what, &ran))
        }
    }

    fn failed(&self, what: &str, ran: &Ran) -> Refusal {
        let code = ran
            .code
            .map_or_else(|| "a signal".to_owned(), |code| format!("exit {code}"));
        Refusal::Failed(format!(
            "{} could not {what} {} ({code}): {}",
            self.manager.as_str(),
            self.name,
            first_line(ran)
        ))
    }
}

fn first_line(ran: &Ran) -> String {
    let text = if ran.stderr.trim().is_empty() {
        &ran.stdout
    } else {
        &ran.stderr
    };
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it printed nothing")
        .to_owned()
}

/// The `XDG_CONFIG_HOME` in `systemctl --user show-environment`'s
/// `KEY=VALUE` lines, which systemd prints bare or, when the value holds a
/// character a shell would read, `$'…'`-quoted. `Err` with the value as
/// printed for an escape other than `\\` or `\'`, which no plain directory
/// name needs.
fn systemd_config_home(text: &str) -> Result<Option<PathBuf>, String> {
    let Some(printed) = text
        .lines()
        .find_map(|line| line.strip_prefix("XDG_CONFIG_HOME="))
    else {
        return Ok(None);
    };
    let Some(quoted) = printed
        .strip_prefix("$'")
        .and_then(|rest| rest.strip_suffix('\''))
    else {
        return Ok(Some(PathBuf::from(printed)));
    };
    let mut value = String::with_capacity(quoted.len());
    let mut chars = quoted.chars();
    while let Some(character) = chars.next() {
        match character {
            '\\' => match chars.next() {
                Some(escaped @ ('\\' | '\'')) => value.push(escaped),
                _ => return Err(printed.to_owned()),
            },
            other => value.push(other),
        }
    }
    Ok(Some(PathBuf::from(value)))
}

/// `systemctl show`'s `KEY=VALUE` lines.
fn systemd_state(text: &str) -> UnitState {
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or("")
            .trim()
    };
    let loaded = value("LoadState") == "loaded";
    let enabled = match value("UnitFileState") {
        "enabled" | "enabled-runtime" | "linked" | "linked-runtime" | "alias" => Some(true),
        "disabled" | "masked" | "masked-runtime" | "indirect" | "static" => Some(false),
        "" if !loaded => Some(false),
        _ => None,
    };
    let pid = value("MainPID").parse::<u32>().ok().filter(|pid| *pid > 0);
    let process = match value("ActiveState") {
        "active" | "reloading" | "refreshing" => Process::Running { pid },
        "activating" | "deactivating" => Process::Changing,
        "failed" => Process::Failed,
        _ => Process::Stopped,
    };
    UnitState {
        loaded,
        enabled,
        needs_reload: value("NeedDaemonReload") == "yes",
        process,
    }
}

/// `launchctl print <target>`: the job's `state = …` and `pid = …` lines at
/// its own level.
fn launchd_process(text: &str) -> Process {
    let value = |key: &str| {
        text.lines().find_map(|line| {
            let (name, value) = line.trim().split_once(" = ")?;
            (name == key).then(|| value.trim().to_owned())
        })
    };
    let pid = value("pid").and_then(|pid| pid.parse::<u32>().ok());
    match value("state").as_deref() {
        Some("running") => Process::Running { pid },
        Some("spawn scheduled" | "spawning" | "exiting") => Process::Changing,
        _ if pid.is_some() => Process::Running { pid },
        _ => Process::Stopped,
    }
}

/// Whether `launchctl print-disabled` records `label` disabled: a
/// `"label" => disabled` line, or `=> true` from older releases.
fn launchd_disabled(text: &str, label: &str) -> bool {
    let quoted = format!("\"{label}\"");
    text.lines().any(|line| {
        line.trim()
            .strip_prefix(&quoted)
            .and_then(|rest| rest.trim().strip_prefix("=>"))
            .is_some_and(|value| matches!(value.trim(), "disabled" | "true"))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    /// A manager that answers each call from a script, in order, and keeps
    /// every call it was made.
    #[derive(Default)]
    pub(crate) struct Scripted {
        answers: Mutex<VecDeque<(String, io::Result<Ran>)>>,
        pub(crate) calls: Mutex<Vec<String>>,
    }

    impl Scripted {
        /// Answer the next call, which must be `call`, with `code` and
        /// `stdout`.
        pub(crate) fn answer(self, call: &str, code: i32, stdout: &str) -> Self {
            self.answers.lock().unwrap().push_back((
                call.to_owned(),
                Ok(Ran {
                    code: Some(code),
                    stdout: stdout.to_owned(),
                    stderr: if code == 0 {
                        String::new()
                    } else {
                        format!("{call} refused")
                    },
                }),
            ));
            self
        }

        pub(crate) fn missing(self, call: &str) -> Self {
            self.answers.lock().unwrap().push_back((
                call.to_owned(),
                Err(io::Error::from(io::ErrorKind::NotFound)),
            ));
            self
        }

        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        pub(crate) fn finished(&self) {
            let left: Vec<String> = self
                .answers
                .lock()
                .unwrap()
                .iter()
                .map(|(call, _)| call.clone())
                .collect();
            assert!(left.is_empty(), "calls the script expected: {left:?}");
        }
    }

    impl Runner for Scripted {
        fn run(&self, program: &str, args: &[&str]) -> io::Result<Ran> {
            let call = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            self.calls.lock().unwrap().push(call.clone());
            let (expected, answer) = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| panic!("an unscripted call: {call}"));
            assert_eq!(call, expected, "the calls made, in order");
            answer
        }
    }

    #[test]
    fn systemctl_show_reads_load_enablement_and_process() {
        let state = systemd_state(
            "LoadState=loaded\nUnitFileState=enabled\nActiveState=active\nMainPID=42\n",
        );
        assert_eq!(
            state,
            UnitState {
                loaded: true,
                enabled: Some(true),
                needs_reload: false,
                process: Process::Running { pid: Some(42) },
            }
        );
        let state =
            systemd_state("LoadState=not-found\nUnitFileState=\nActiveState=inactive\nMainPID=0\n");
        assert_eq!(
            state,
            UnitState {
                loaded: false,
                enabled: Some(false),
                needs_reload: false,
                process: Process::Stopped,
            }
        );
        assert_eq!(
            systemd_state("LoadState=loaded\nUnitFileState=disabled\nActiveState=failed\n").process,
            Process::Failed
        );
    }

    #[test]
    fn launchctl_print_reads_the_job_state_and_the_disabled_override() {
        let printed = "gui/501/norn = {\n\tactive count = 1\n\tpath = /Users/a/Library/LaunchAgents/norn.plist\n\tstate = running\n\n\tprogram = /opt/norn\n\tpid = 777\n\tendpoints = {\n\t}\n}\n";
        assert_eq!(
            launchd_process(printed),
            Process::Running { pid: Some(777) }
        );
        assert_eq!(
            launchd_process("gui/501/norn = {\n\tstate = not running\n}\n"),
            Process::Stopped
        );
        let overrides =
            "disabled services = {\n\t\"com.other\" => enabled\n\t\"norn\" => disabled\n}\n";
        assert!(launchd_disabled(overrides, "norn"));
        assert!(!launchd_disabled(overrides, "com.other"));
        assert!(!launchd_disabled(overrides, "norn-dev"));
        assert!(launchd_disabled("\t\"norn\" => true\n", "norn"));
    }

    /// **The probe learns where the user manager reads units.** systemd
    /// prints a value a shell would read `$'…'`-quoted.
    #[test]
    fn the_systemd_probe_reads_the_manager_config_home_bare_or_quoted() {
        for (printed, expected) in [
            ("HOME=/home/a\nLANG=C.UTF-8\n", None),
            (
                "HOME=/home/a\nXDG_CONFIG_HOME=/home/a/cfg\n",
                Some("/home/a/cfg"),
            ),
            (
                "XDG_CONFIG_HOME=$'/home/a/my cfg\\'s \\\\x'\n",
                Some("/home/a/my cfg's \\x"),
            ),
        ] {
            let runner =
                Scripted::default().answer("systemctl --user show-environment", 0, printed);
            let mut control =
                Control::new(&runner, Manager::Systemd, PathBuf::from("/u/norn.service"));
            assert_eq!(
                control.probe(),
                Ok(expected.map(PathBuf::from)),
                "{printed}"
            );
        }
        let runner = Scripted::default().answer(
            "systemctl --user show-environment",
            0,
            "XDG_CONFIG_HOME=$'/home/a\\ncfg'\n",
        );
        let mut control = Control::new(&runner, Manager::Systemd, PathBuf::from("/u/norn.service"));
        let Err(Refusal::Failed(message)) = control.probe() else {
            panic!("an escape no directory name needs is not guessed at");
        };
        assert!(message.contains("set-environment"), "{message}");
    }

    #[test]
    fn a_missing_program_is_a_missing_manager_and_a_refusing_one_names_itself() {
        let runner = Scripted::default().missing("systemctl --user show-environment");
        let mut control = Control::new(&runner, Manager::Systemd, PathBuf::from("/u/norn.service"));
        let Err(Refusal::Missing(message)) = control.probe() else {
            panic!("a missing systemctl is a missing manager");
        };
        assert!(
            message.contains("norn serve under your own supervisor"),
            "{message}"
        );

        let runner = Scripted::default().answer("systemctl --user show-environment", 1, "");
        let mut control = Control::new(&runner, Manager::Systemd, PathBuf::from("/u/norn.service"));
        let Err(Refusal::Missing(message)) = control.probe() else {
            panic!("no user manager is a missing manager");
        };
        assert!(message.contains("loginctl enable-linger"), "{message}");

        let runner = Scripted::default().answer("id -u", 0, "501\n").answer(
            "launchctl print gui/501",
            113,
            "",
        );
        let mut control = Control::new(&runner, Manager::Launchd, PathBuf::from("/a.plist"));
        assert!(matches!(control.probe(), Err(Refusal::Missing(_))));
        runner.finished();
    }
}
