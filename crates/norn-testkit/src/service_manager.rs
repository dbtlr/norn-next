//! Fake `systemctl` and `launchctl` for every sandbox, so no test reaches the
//! real user's service manager.
//!
//! [`Sandbox`](crate::process::Sandbox) installs both scripts in its own
//! `managers` directory and puts that directory first on a run's `PATH`, so a
//! `norn service` command run in any sandbox finds them before the real
//! programs. Each script is a small user manager of its own: it reads the
//! definition from where the real manager would, never from where the caller's
//! environment points (`systemctl` from its own config base's `systemd/user`,
//! `$HOME/.config` unless [`ServiceManager::set_config_home`] gave it one,
//! which `systemctl --user show-environment` reports; `launchctl` from
//! `$HOME/Library/LaunchAgents`), starts what its `ExecStart` or
//! `ProgramArguments` names with the environment the definition pins in place
//! of the caller's XDG variables, records the process, and stops it with
//! `SIGTERM`, waiting for it to exit as the real managers do. Every call is
//! appended to `state/calls`, one line each.
//!
//! **What is faked is the manager, never the host.** The process started is
//! the real `norn serve` the definition names, so a managed host's takeover,
//! drain and token minting are the shipped code's. The fakes decode the
//! definitions norn writes for paths without `$` or `%` (systemd) and read a
//! LaunchAgent with `plutil`, which the real macOS ships.
//!
//! A suite makes a manager missing by removing its script
//! ([`ServiceManager::remove`]), or makes it unreachable for this user with
//! [`ServiceManager::refuse_session`].

use std::io;
use std::path::{Path, PathBuf};

/// The fake user managers of one sandbox.
pub struct ServiceManager {
    dir: PathBuf,
}

/// The shell helpers both fakes share: liveness, and a bounded stop.
const COMMON: &str = r#"
here=$(cd "$(dirname "$0")" && pwd)
state="$here/state"
mkdir -p "$state"
printf '%s\n' "$(basename "$0") $*" >> "$state/calls"

alive() {
    [ -n "$1" ] || return 1
    kill -0 "$1" 2>/dev/null || return 1
    case "$(ps -o stat= -p "$1" 2>/dev/null)" in
        Z*) return 1 ;;
    esac
    return 0
}

pid_of() {
    [ -f "$state/$1.pid" ] && cat "$state/$1.pid"
}

# Stop the recorded process with SIGTERM and wait for it, as a manager's
# stop does; past the timeout, SIGKILL.
halt() {
    pid=$(pid_of "$1")
    if alive "$pid"; then
        kill -TERM "$pid" 2>/dev/null
        waited=0
        while alive "$pid" && [ "$waited" -lt 600 ]; do
            sleep 0.1
            waited=$((waited + 1))
        done
        alive "$pid" && kill -KILL "$pid" 2>/dev/null
    fi
    rm -f "$state/$1.pid"
}
"#;

const SYSTEMCTL: &str = r#"
[ -f "$state/refuse-session" ] && {
    echo "Failed to connect to bus: No medium found" >&2
    exit 1
}
[ "$1" = "--user" ] || { echo "fake systemctl: only --user is managed" >&2; exit 1; }
shift
command=$1
shift
# The manager's own config base, as a login session's manager has it: the
# caller's XDG_CONFIG_HOME is not the manager's.
own_config="$HOME/.config"
[ -f "$state/config-home" ] && own_config=$(cat "$state/config-home")
units="$own_config/systemd/user"

launch() {
    unit="$units/$1"
    exec_line=$(sed -n 's/^ExecStart=//p' "$unit")
    environment=$(sed -n 's/^Environment=//p' "$unit")
    rm -f "$state/$1.pid" "$state/$1.stopped"
    (
        eval "exec env -u XDG_CONFIG_HOME -u XDG_DATA_HOME -u XDG_STATE_HOME $environment $exec_line"
    ) </dev/null >>"$state/$1.log" 2>&1 &
    echo $! > "$state/$1.pid"
}

case "$command" in
    show-environment)
        echo "HOME=$HOME"
        echo "LANG=C.UTF-8"
        # Quoted as systemd quotes a value a shell would read.
        if [ -f "$state/config-home" ]; then
            case "$own_config" in
                *[!A-Za-z0-9/._-]*)
                    escaped=$(printf '%s' "$own_config" | sed -e 's/\\/\\\\/g' -e "s/'/\\\\'/g")
                    printf "XDG_CONFIG_HOME=\$'%s'\n" "$escaped"
                    ;;
                *) echo "XDG_CONFIG_HOME=$own_config" ;;
            esac
        fi
        ;;
    show)
        unit=$1
        if [ -f "$units/$unit" ]; then echo "LoadState=loaded"; else echo "LoadState=not-found"; fi
        if [ -f "$state/$unit.enabled" ]; then echo "UnitFileState=enabled"
        elif [ -f "$units/$unit" ]; then echo "UnitFileState=disabled"
        else echo "UnitFileState="; fi
        pid=$(pid_of "$unit")
        if alive "$pid"; then
            echo "ActiveState=active"
            echo "MainPID=$pid"
        elif [ -n "$pid" ]; then
            echo "ActiveState=failed"
            echo "MainPID=0"
        else
            echo "ActiveState=inactive"
            echo "MainPID=0"
        fi
        ;;
    daemon-reload) ;;
    enable)
        [ -f "$units/$1" ] || { echo "Unit file $1 does not exist." >&2; exit 1; }
        touch "$state/$1.enabled"
        ;;
    disable) rm -f "$state/$1.enabled" ;;
    start)
        [ -f "$units/$1" ] || { echo "Unit $1 not found." >&2; exit 5; }
        alive "$(pid_of "$1")" || launch "$1"
        ;;
    stop) halt "$1" ;;
    restart)
        [ -f "$units/$1" ] || { echo "Unit $1 not found." >&2; exit 5; }
        halt "$1"
        launch "$1"
        ;;
    *) echo "fake systemctl: unknown command $command" >&2; exit 1 ;;
esac
"#;

const LAUNCHCTL: &str = r#"
[ -f "$state/refuse-session" ] && {
    echo "Could not find domain for user" >&2
    exit 113
}
command=$1
shift

# gui/<uid>/<label> -> <label>
label_of() { echo "${1#gui/*/}"; }

launch() {
    plist=$(cat "$state/$1.loaded")
    program=$(plutil -extract ProgramArguments.0 raw -o - "$plist")
    argument=$(plutil -extract ProgramArguments.1 raw -o - "$plist")
    config=$(plutil -extract EnvironmentVariables.XDG_CONFIG_HOME raw -o - "$plist")
    data=$(plutil -extract EnvironmentVariables.XDG_DATA_HOME raw -o - "$plist")
    statehome=$(plutil -extract EnvironmentVariables.XDG_STATE_HOME raw -o - "$plist")
    log=$(plutil -extract StandardErrorPath raw -o - "$plist")
    (
        exec env XDG_CONFIG_HOME="$config" XDG_DATA_HOME="$data" XDG_STATE_HOME="$statehome" \
            "$program" "$argument"
    ) </dev/null >>"$log" 2>&1 &
    echo $! > "$state/$1.pid"
}

case "$command" in
    print)
        case "$1" in
            gui/*/*)
                label=$(label_of "$1")
                [ -f "$state/$label.loaded" ] || { echo "Could not find service \"$label\"" >&2; exit 113; }
                echo "$1 = {"
                pid=$(pid_of "$label")
                if alive "$pid"; then
                    printf '\tstate = running\n\tpid = %s\n' "$pid"
                else
                    printf '\tstate = not running\n'
                fi
                echo "}"
                ;;
            *) echo "$1 = {"; echo "}" ;;
        esac
        ;;
    print-disabled)
        echo "disabled services = {"
        for marker in "$state"/*.disabled; do
            [ -f "$marker" ] || continue
            printf '\t"%s" => disabled\n' "$(basename "$marker" .disabled)"
        done
        echo "}"
        ;;
    enable) rm -f "$state/$(label_of "$1").disabled" ;;
    disable) touch "$state/$(label_of "$1").disabled" ;;
    bootstrap)
        plist=$2
        label=$(plutil -extract Label raw -o - "$plist")
        [ -f "$state/$label.loaded" ] && { echo "Bootstrap failed: 5: Input/output error" >&2; exit 5; }
        echo "$plist" > "$state/$label.loaded"
        launch "$label"
        ;;
    bootout)
        label=$(label_of "$1")
        [ -f "$state/$label.loaded" ] || { echo "Boot-out failed: 3: No such process" >&2; exit 3; }
        halt "$label"
        rm -f "$state/$label.loaded"
        ;;
    kickstart)
        kill_first=
        if [ "$1" = "-k" ]; then kill_first=1; shift; fi
        label=$(label_of "$1")
        [ -f "$state/$label.loaded" ] || { echo "Could not find service" >&2; exit 113; }
        [ -n "$kill_first" ] && halt "$label"
        alive "$(pid_of "$label")" || launch "$label"
        ;;
    *) echo "fake launchctl: unknown command $command" >&2; exit 1 ;;
esac
"#;

impl ServiceManager {
    /// Install both fakes in `dir`, which a sandbox puts first on `PATH`.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the sandbox's own fake programs.
    pub fn install(dir: &Path) -> io::Result<ServiceManager> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir)?;
        for (name, body) in [("systemctl", SYSTEMCTL), ("launchctl", LAUNCHCTL)] {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{COMMON}{body}"))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(ServiceManager {
            dir: dir.to_path_buf(),
        })
    }

    /// The fakes of a sandbox whose managers directory is `dir`.
    pub fn at(dir: &Path) -> ServiceManager {
        ServiceManager {
            dir: dir.to_path_buf(),
        }
    }

    /// The directory a run's `PATH` starts with.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Every call made so far, one line each: the program, then its words.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: reading back the fakes' record.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("state").join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The process the fake started for `service` (a unit or a label), if it
    /// recorded one.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: reading back the fakes' record.
    pub fn pid(&self, service: &str) -> Option<i32> {
        std::fs::read_to_string(self.dir.join("state").join(format!("{service}.pid")))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// What the started process wrote to its stdout and stderr (systemd;
    /// a LaunchAgent writes where its definition says).
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: reading back the fakes' record.
    pub fn log(&self, service: &str) -> String {
        std::fs::read_to_string(self.dir.join("state").join(format!("{service}.log")))
            .unwrap_or_default()
    }

    /// Remove `program`, so a run finds no fake of it here.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the sandbox's own fake programs.
    pub fn remove(&self, program: &str) -> io::Result<()> {
        std::fs::remove_file(self.dir.join(program))
    }

    /// Give the fake systemd user manager `config_home` as the
    /// `XDG_CONFIG_HOME` of its own environment: it reads units under it, and
    /// reports it.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the sandbox's own fake programs.
    pub fn set_config_home(&self, config_home: &Path) -> io::Result<()> {
        std::fs::create_dir_all(self.dir.join("state"))?;
        std::fs::write(
            self.dir.join("state").join("config-home"),
            config_home.as_os_str().as_encoded_bytes(),
        )
    }

    /// Have both fakes answer as a manager with no session for this user.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the sandbox's own fake programs.
    pub fn refuse_session(&self) -> io::Result<()> {
        std::fs::create_dir_all(self.dir.join("state"))?;
        std::fs::write(self.dir.join("state").join("refuse-session"), "")
    }

    /// Kill what the fakes started and still runs, for a case's cleanup.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: reading back the fakes' record.
    pub fn kill_all(&self) {
        let Ok(entries) = std::fs::read_dir(self.dir.join("state")) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(service) = name.strip_suffix(".pid")
                && let Some(pid) = self.pid(service)
            {
                // SAFETY: a plain signal to a process this sandbox's fake
                // manager started.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
    }
}
