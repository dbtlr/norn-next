//! The managed service's definition: the one user unit (systemd) or agent
//! (launchd) that runs this channel's host at login.
//!
//! **This crate owns the format; the client drives the manager.** What the
//! definition says, where it sits, how a reading of it is classified, and the
//! writing and removal of its file are here, with every other machine-local
//! format. Running `systemctl` or `launchctl` is the client's.
//!
//! **The definition runs `norn serve` and nothing else.** It names the
//! executable by its absolute path and pins the three XDG bases the
//! installing command resolved, so the managed host serves the same channel
//! directories as the command that installed it, whatever environment the
//! manager starts it in. It carries no token: the host mints its own at first
//! start.
//!
//! **One name per channel.** The unit is `norn.service` and the agent's label
//! `norn` on the live channel; `norn-dev` on the dev channel. The file is
//! `<manager's config base>/systemd/user/<name>.service`, where the systemd
//! user manager reads user units, or `~/Library/LaunchAgents/<name>.plist`.
//! The manager's config base is the `XDG_CONFIG_HOME` of the manager's own
//! environment, by default `~/.config`, not the installing command's: a
//! command run with private XDG bases, beside another installation, still
//! writes where the manager reads, and pins its own bases in the unit.
//!
//! **Restart after a crash, never after the host's own decision.** A host
//! that exits because it met an explicit host, or refused its settings, would
//! meet the same thing again; the manager restarting it would loop. So
//! systemd restarts `on-abnormal` (a signal, a timeout) and launchd keeps the
//! agent alive only after a crash.
//!
//! **A versioned format, read before it is replaced.** Each definition
//! carries a `norn-service-format` marker. A file without one is someone
//! else's and is never overwritten or removed; a file with a newer format
//! than this build writes is refused, so an older build fails closed rather
//! than rewriting what it cannot read. The format changes additively: a
//! later build recognizes every earlier marker.
//!
//! **One installation's definition is not another's.** Two installations of
//! one channel share the definition's name, so a norn definition pinning
//! another `XDG_CONFIG_HOME` than this command's is another installation's
//! service, and is neither replaced nor removed from this one. One pinning
//! the same config base is this installation's, whatever else differs: after
//! the executable moves, installing again rewrites it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::ConfigError;
use crate::file;
use crate::{Channel, absolute_path};

/// The definition format this build writes.
pub const FORMAT: u32 = 1;

/// The marker each definition carries, before its version number.
const MARKER: &str = "norn-service-format:";

/// How long the manager waits for a stopping host before it kills it. Past
/// `norn-serve`'s drain cap and shutdown margin (25 s together), so a managed
/// stop is always the host's own bounded drain.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(45);

/// The wait between a crash and the manager's restart.
const RESTART_DELAY_SECS: u64 = 5;

/// The service managers a definition is written for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Manager {
    /// A systemd user manager: a user unit.
    Systemd,
    /// launchd's per-user domain: a LaunchAgent.
    Launchd,
}

impl Manager {
    /// The manager this platform's user services run under, or `None` where
    /// norn manages no service.
    pub const fn for_platform() -> Option<Manager> {
        if cfg!(target_os = "linux") {
            Some(Manager::Systemd)
        } else if cfg!(target_os = "macos") {
            Some(Manager::Launchd)
        } else {
            None
        }
    }

    /// `systemd` or `launchd`, as reports name the manager.
    pub const fn as_str(self) -> &'static str {
        match self {
            Manager::Systemd => "systemd",
            Manager::Launchd => "launchd",
        }
    }

    /// The name the manager knows this channel's service by: the unit file's
    /// name, or the agent's label.
    pub fn service_name(self) -> String {
        let stem = Channel::COMPILED.app_directory();
        match self {
            Manager::Systemd => format!("{stem}.service"),
            Manager::Launchd => stem.to_owned(),
        }
    }
}

/// The directories a definition is placed in and pins, as one environment
/// names them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceDirs {
    home: PathBuf,
    /// The config base the systemd user manager reads units under: its own
    /// `XDG_CONFIG_HOME`, `~/.config` until it is known.
    manager_config_home: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
}

impl ServiceDirs {
    /// The bases this environment names, by the rules
    /// [`ConfigDirs::from_environment`](crate::ConfigDirs::from_environment)
    /// and [`StateDir::from_environment`](crate::StateDir::from_environment)
    /// read them by, and `HOME`, which a LaunchAgent's directory is under.
    pub fn from_environment() -> Result<Self, ConfigError> {
        let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
        let (config_home, data_home) = crate::resolve(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("XDG_DATA_HOME"),
            home.clone(),
        )?;
        let state_home = crate::resolve_state(std::env::var_os("XDG_STATE_HOME"), home.clone())?;
        let home = home.map(PathBuf::from).ok_or(ConfigError::Environment {
            variable: "HOME",
            problem: "is unset, and the service manager's directories are under it",
        })?;
        ServiceDirs::new(home, config_home, data_home, state_home)
    }

    /// The bases given, each absolute and UTF-8, with a systemd user manager
    /// whose own environment names no `XDG_CONFIG_HOME`.
    pub fn new(
        home: impl Into<PathBuf>,
        config_home: impl Into<PathBuf>,
        data_home: impl Into<PathBuf>,
        state_home: impl Into<PathBuf>,
    ) -> Result<Self, ConfigError> {
        let home = absolute_path(home.into(), "home directory")?;
        Ok(ServiceDirs {
            manager_config_home: home.join(".config"),
            home,
            config_home: absolute_path(config_home.into(), "config base")?,
            data_home: absolute_path(data_home.into(), "data base")?,
            state_home: absolute_path(state_home.into(), "state base")?,
        })
    }

    /// The same bases, with a systemd user manager whose own environment
    /// names `config_home` as its `XDG_CONFIG_HOME`.
    pub fn with_manager_config_home(
        self,
        config_home: impl Into<PathBuf>,
    ) -> Result<Self, ConfigError> {
        Ok(ServiceDirs {
            manager_config_home: absolute_path(
                config_home.into(),
                "service manager's config base",
            )?,
            ..self
        })
    }

    /// Where `manager` reads this channel's definition from.
    pub fn definition(&self, manager: Manager) -> PathBuf {
        let name = manager.service_name();
        match manager {
            Manager::Systemd => self
                .manager_config_home
                .join("systemd")
                .join("user")
                .join(name),
            Manager::Launchd => self
                .home
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{name}.plist")),
        }
    }

    /// The log a LaunchAgent's host writes its stderr to: the channel's state
    /// directory, beside the auto-launched host's own log. A systemd unit's
    /// stderr goes to the journal instead.
    pub fn agent_log(&self) -> PathBuf {
        self.state_dir().join("service.log")
    }

    fn state_dir(&self) -> PathBuf {
        self.state_home.join(Channel::COMPILED.app_directory())
    }

    /// The pinned environment, in the order a definition lists it.
    fn environment(&self) -> [(&'static str, &Path); 3] {
        [
            ("XDG_CONFIG_HOME", &self.config_home),
            ("XDG_DATA_HOME", &self.data_home),
            ("XDG_STATE_HOME", &self.state_home),
        ]
    }
}

/// Why a definition cannot be written for a path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unwritable {
    pub path: String,
    pub why: &'static str,
}

impl fmt::Display for Unwritable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} cannot be named in a service definition: {}",
            self.path, self.why
        )
    }
}

/// The definition this build writes for `executable` under `manager`.
///
/// Refused for a path a definition cannot carry faithfully: one that is not
/// UTF-8, is relative, or holds a control character; and, for systemd, an
/// executable whose path holds `$`, `'`, `"` or `\`, which systemd will not
/// run as a unit's program however they are quoted.
pub fn render(
    manager: Manager,
    executable: &Path,
    dirs: &ServiceDirs,
) -> Result<String, Unwritable> {
    let program = representable(executable)?;
    if manager == Manager::Systemd && program.contains(['$', '\'', '"', '\\']) {
        return Err(Unwritable {
            path: program.to_owned(),
            why: "systemd runs no program whose path holds $, ', \" or \\",
        });
    }
    let environment = dirs
        .environment()
        .into_iter()
        .map(|(name, path)| Ok((name, representable(path)?)))
        .collect::<Result<Vec<_>, Unwritable>>()?;
    Ok(match manager {
        Manager::Systemd => systemd_unit(program, &environment),
        Manager::Launchd => {
            let log = dirs.agent_log();
            launchd_agent(program, &environment, representable(&log)?)
        }
    })
}

fn representable(path: &Path) -> Result<&str, Unwritable> {
    let refuse = |why| Unwritable {
        path: path.to_string_lossy().into_owned(),
        why,
    };
    let text = path.to_str().ok_or_else(|| refuse("it is not UTF-8"))?;
    if !path.is_absolute() {
        return Err(refuse("it is not absolute"));
    }
    if text.chars().any(char::is_control) {
        return Err(refuse("it holds a control character"));
    }
    Ok(text)
}

fn systemd_unit(program: &str, environment: &[(&str, &str)]) -> String {
    let channel = Channel::COMPILED.app_directory();
    let assignments: Vec<String> = environment
        .iter()
        .map(|(name, value)| systemd_quoted(&format!("{name}={value}")))
        .collect();
    format!(
        "# Written by norn service install. norn service uninstall removes it.\n\
         # {MARKER} {FORMAT}\n\
         [Unit]\n\
         Description=Norn host ({channel} channel)\n\
         \n\
         [Service]\n\
         Type=exec\n\
         ExecStart={} serve\n\
         Environment={}\n\
         Restart=on-abnormal\n\
         RestartSec={RESTART_DELAY_SECS}\n\
         TimeoutStopSec={}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        systemd_quoted(program),
        assignments.join(" "),
        STOP_TIMEOUT.as_secs(),
    )
}

/// One word of a unit file setting, double-quoted: a backslash and a quote
/// escaped, and `%` doubled against specifier expansion. `$` is left as it
/// is: `Environment=` expands no variable, and the one word of `ExecStart=`
/// quoted here is the program, where systemd expands none either and `$$`
/// would stay two characters (`render` refuses a program holding `$`).
fn systemd_quoted(word: &str) -> String {
    let mut quoted = String::with_capacity(word.len() + 2);
    quoted.push('"');
    for character in word.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '%' => quoted.push_str("%%"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

fn launchd_agent(program: &str, environment: &[(&str, &str)], log: &str) -> String {
    let label = Manager::Launchd.service_name();
    let variables: String = environment
        .iter()
        .map(|(name, value)| {
            format!(
                "\t\t<key>{name}</key>\n\t\t<string>{}</string>\n",
                xml_escaped(value)
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <!-- Written by norn service install. norn service uninstall removes it. -->\n\
         <!-- {MARKER} {FORMAT} -->\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t\t<string>serve</string>\n\
         \t</array>\n\
         \t<key>EnvironmentVariables</key>\n\
         \t<dict>\n\
         {variables}\
         \t</dict>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>KeepAlive</key>\n\
         \t<dict>\n\
         \t\t<key>Crashed</key>\n\
         \t\t<true/>\n\
         \t</dict>\n\
         \t<key>ThrottleInterval</key>\n\
         \t<integer>{RESTART_DELAY_SECS}</integer>\n\
         \t<key>ExitTimeOut</key>\n\
         \t<integer>{}</integer>\n\
         \t<key>StandardOutPath</key>\n\
         \t<string>{log}</string>\n\
         \t<key>StandardErrorPath</key>\n\
         \t<string>{log}</string>\n\
         </dict>\n\
         </plist>\n",
        xml_escaped(program),
        STOP_TIMEOUT.as_secs(),
        log = xml_escaped(log),
    )
}

fn xml_escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// What stands at a definition's name, judged against what this build would
/// write there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Found {
    /// Nothing.
    Absent,
    /// This build's definition, byte for byte.
    Current,
    /// A norn definition of a format this build reads whose bytes differ
    /// from this build's rendering but which pins the same config base:
    /// another executable, other data or state directories, or a hand edit.
    /// Installing replaces it.
    Stale { format: u32 },
    /// A norn definition of a format this build reads that pins another
    /// config base: another installation's service, which this one neither
    /// replaces nor removes.
    OtherInstallation { config_home: PathBuf },
    /// A norn definition of a format newer than this build writes. This build
    /// changes and removes nothing there.
    Newer { format: u32 },
    /// A file with no norn marker: not norn's to replace or remove.
    Foreign,
}

impl Found {
    /// Whether the file at the name is a norn definition this build may
    /// replace or remove.
    pub fn is_owned(&self) -> bool {
        matches!(self, Found::Current | Found::Stale { .. })
    }
}

/// Classify the file at `path` against `expected`, this build's rendering.
/// Reads only.
pub fn inspect(path: &Path, expected: &str) -> Result<Found, ConfigError> {
    let Some(bytes) = file::read_unlocked(path)? else {
        return Ok(Found::Absent);
    };
    Ok(classify(&bytes, expected))
}

/// Classify the file at `path` by its marker alone, for a reader that has
/// no rendering to compare with: `serve --check`. A norn definition of a
/// format this build reads is reported [`Found::Current`].
pub fn inspect_format(path: &Path) -> Result<Found, ConfigError> {
    let Some(bytes) = file::read_unlocked(path)? else {
        return Ok(Found::Absent);
    };
    Ok(match format_of(&bytes) {
        None => Found::Foreign,
        Some(format) if format > FORMAT => Found::Newer { format },
        Some(_) => Found::Current,
    })
}

fn classify(bytes: &[u8], expected: &str) -> Found {
    match format_of(bytes) {
        None => Found::Foreign,
        Some(format) if format > FORMAT => Found::Newer { format },
        Some(_) if bytes == expected.as_bytes() => Found::Current,
        Some(format) => match (
            pinned_config_home(bytes),
            pinned_config_home(expected.as_bytes()),
        ) {
            (Some(theirs), Some(ours)) if theirs != ours => Found::OtherInstallation {
                config_home: PathBuf::from(theirs),
            },
            _ => Found::Stale { format },
        },
    }
}

/// The `XDG_CONFIG_HOME` a definition pins, unquoted as it was written: the
/// systemd word `"XDG_CONFIG_HOME=…"`, or the launchd string after that key.
/// `None` when the definition pins none, as after a hand edit.
fn pinned_config_home(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    const WORD: &str = "\"XDG_CONFIG_HOME=";
    if let Some(start) = text.find(WORD) {
        let mut value = String::new();
        let mut rest = text[start + WORD.len()..].chars();
        while let Some(character) = rest.next() {
            match character {
                '"' => return Some(value),
                '\\' => value.push(rest.next()?),
                '%' if rest.as_str().starts_with('%') => {
                    rest.next();
                    value.push('%');
                }
                other => value.push(other),
            }
        }
        return None;
    }
    let after_key = &text[text.find("<key>XDG_CONFIG_HOME</key>")?..];
    let start = after_key.find("<string>")? + "<string>".len();
    let end = start + after_key[start..].find("</string>")?;
    Some(
        after_key[start..end]
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

/// The version a definition's marker names: the first line holding the
/// marker, read to its first non-digit. A marker without a number is no
/// marker.
fn format_of(bytes: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.lines().find(|line| line.contains(MARKER))?;
    let after = &line[line.find(MARKER)? + MARKER.len()..];
    let digits: String = after
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// What writing a definition did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Written {
    /// The file already held these bytes, and was left as it stood.
    Unchanged,
    /// The file was created or replaced.
    Replaced,
}

/// Why a definition was not written or removed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DefinitionError {
    /// The file at the name has no norn marker.
    Foreign { path: PathBuf },
    /// The file at the name is a newer build's definition.
    Newer { path: PathBuf, format: u32 },
    /// The file at the name is another installation's definition.
    OtherInstallation { path: PathBuf, config_home: PathBuf },
    /// The file could not be read, written or removed.
    Config(ConfigError),
}

impl fmt::Display for DefinitionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DefinitionError::Foreign { path } => write!(
                f,
                "{} was not written by norn service install, so it is left as it stands",
                path.display()
            ),
            DefinitionError::Newer { path, format } => write!(
                f,
                "{} holds service format {format}, newer than this build's {FORMAT}, so this \
                 build leaves it as it stands",
                path.display()
            ),
            DefinitionError::OtherInstallation { path, config_home } => write!(
                f,
                "{} is the service of another installation, which serves the config base {}, \
                 so this installation leaves it as it stands",
                path.display(),
                config_home.display()
            ),
            DefinitionError::Config(error) => error.fmt(f),
        }
    }
}

impl From<ConfigError> for DefinitionError {
    fn from(error: ConfigError) -> Self {
        DefinitionError::Config(error)
    }
}

/// Write `rendered` at `path` unless it is there already, refusing a file
/// that is not this build's to replace, or is another installation's. An
/// unchanged file keeps its bytes and its inode.
pub fn write(path: &Path, rendered: &str) -> Result<Written, DefinitionError> {
    match inspect(path, rendered)? {
        Found::Current => return Ok(Written::Unchanged),
        Found::Foreign => {
            return Err(DefinitionError::Foreign {
                path: path.to_path_buf(),
            });
        }
        Found::Newer { format } => {
            return Err(DefinitionError::Newer {
                path: path.to_path_buf(),
                format,
            });
        }
        Found::OtherInstallation { config_home } => {
            return Err(DefinitionError::OtherInstallation {
                path: path.to_path_buf(),
                config_home,
            });
        }
        Found::Absent | Found::Stale { .. } => {}
    }
    file::replace_unlocked(path, rendered.as_bytes())?;
    Ok(Written::Replaced)
}

/// Remove the definition at `path` when it is norn's: `false` when nothing
/// was there. A file of another program, or of a newer build, is refused.
/// This reads the marker only: the caller refuses another installation's
/// definition by [`inspect`]ing it first.
pub fn remove(path: &Path) -> Result<bool, DefinitionError> {
    match inspect_format(path)? {
        Found::Absent => Ok(false),
        Found::Foreign => Err(DefinitionError::Foreign {
            path: path.to_path_buf(),
        }),
        Found::Newer { format } => Err(DefinitionError::Newer {
            path: path.to_path_buf(),
            format,
        }),
        Found::Current | Found::Stale { .. } | Found::OtherInstallation { .. } => {
            Ok(file::remove_unlocked(path)?)
        }
    }
}

/// Create the directory the agent's log is written in, owner-only, so the
/// manager can open the log when it starts the host.
pub fn prepare_agent_log(dirs: &ServiceDirs) -> Result<(), ConfigError> {
    file::create_private_directory(&dirs.state_dir())
}

#[cfg(test)]
mod tests;
