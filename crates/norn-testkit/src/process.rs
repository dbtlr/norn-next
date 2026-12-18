//! Spawning a process under harness isolation, and measuring what it cost.
//!
//! Every run gets a [`Sandbox`]: a fresh private directory, and an
//! environment built from an allowlist rather than inherited wholesale.
//! `HOME`, `TMPDIR` and the XDG variables point inside that directory, so a
//! run reads and writes machine-local state that belongs to it alone. `PATH`
//! is the one variable carried over from the parent, because a child that
//! cannot find a program cannot run at all.
//!
//! # Partitioning is this module's isolation; exclusion is the other door
//!
//! What a sandbox gives a run is state of its own. The other isolation family
//! is exclusion — one machine-wide thing used by one holder at a time — and
//! that is [`crate::isolation`]'s. The two meet in exactly one place, and it is
//! [`Sandbox::environment`]: the resolved lease root is forwarded to the child
//! rather than repointed inside the sandbox, because a child that computed a
//! lease root of its own would queue against nobody and exclude nothing. A
//! private lease root is isolation in name and an unheld watcher in fact, so
//! the one variable a run does *not* get a private copy of is that one.
//!
//! Four properties are the reason this module exists rather than a bare
//! [`std::process::Command`] at each call site:
//!
//! - **Nothing is shared between concurrent runs.** Each sandbox is named for
//!   the process that made it and a counter, so two runs in the same suite
//!   never meet in a cache directory. The lease root above is the stated
//!   exception, and it is shared on purpose.
//! - **A build artifact is never executed where it lies.** [`Sandbox::install_binary`]
//!   copies it to a private path first. A binary that a concurrent build may
//!   rewrite is not a stable thing to exec, and the failure is a spurious one
//!   in whichever suite happens to be running. The copy is written by a child
//!   process, so no fork of the test process can carry a writer to it and
//!   make its exec fail with `ETXTBSY`.
//! - **The child's own peak resident set is measured**, by reaping it through
//!   `wait4` and reading the kernel's accounting rather than sampling. This
//!   measurement includes descendants that the child waited on. It does not
//!   include a grandchild that the child left running. The child is started
//!   and reaped by a measuring launcher — a fresh image of the binary that
//!   starts the run — because on Linux a child spawned directly from a test
//!   process inherits that process's peak as a floor under its own; the
//!   `measured` module records the mechanism.
//! - **Every run owns one process group.** The measuring launcher leads it
//!   and the child joins it. The harness sends `SIGKILL` to the complete group on every end, reaps the
//!   leader, and returns an [`Outcome`] only after the group no longer exists.
//!   A workload that calls `setsid` or changes its process group has left this
//!   contract.
//! - **The measured wait and cleanup are bounded.** Every run carries a
//!   workload deadline. Cleanup has a separate private five-second deadline.
//!   A run that reaches its workload deadline reports [`RunStatus::TimedOut`]
//!   only after the complete process group is gone.
//!
//! The sandbox is removed when it drops, so a suite leaves nothing behind;
//! what a run said is in its [`Outcome`], not in a file to go looking for.
//!
//! **This module is unix-only.** The wait-and-account call is `wait4` and the
//! status decoding is the unix one; there is no Windows path and none is
//! pretended.
//!
//! # Registered development workloads
//!
//! The non-shipping `norn-process supervise` command owns commands started by
//! development scripts and agents. Its resident launcher leads the workload's
//! process group, waits behind a private release pipe, and stays alive after the
//! direct workload exits to pin the registered identity. It is a different
//! process from a [`Run`]'s measuring launcher, which only measures. The supervisor writes
//! and syncs one registry record before it releases the workload. SIGINT and
//! SIGTERM first close the owned group through the same mechanism as [`Run`],
//! then terminate the supervisor with the original signal.
//!
//! The same command scans the durable registry and recovers groups after
//! supervisor loss. A matching supervisor identity remains authoritative even
//! after its deadline. Recovery sends a destructive signal only after it
//! revalidates the registered group identity. It syncs an append-only audit
//! event before it removes the registry record.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::scratch::Scratch;

mod group;
mod identity;
mod measured;
mod recovery;
mod registry;
mod signals;
mod supervisor;

pub use recovery::{AuditReport, RecoveryReport, reap, report, scan};
pub use supervisor::{LaunchRequest, SuperviseRequest, launch, supervise};

/// The environment variables a run is given, beyond `PATH`. Each points into
/// the sandbox, so a run's machine-local state is its own.
pub const ISOLATED_VARIABLES: &[&str] = &[
    "HOME",
    "TMPDIR",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
];

/// The sandbox directory holding the fake service managers.
const MANAGERS: &str = "managers";

/// On macOS the kernel reports a maximum resident set in bytes; elsewhere in
/// kilobytes.
const MAX_RSS_IN_BYTES: bool = cfg!(any(target_os = "macos", target_os = "ios"));

/// A private directory tree that one run owns and that is removed with it.
///
/// The naming and the lifecycle are [`crate::scratch::Scratch`]'s; what this
/// adds is the arrangement a child run reads — one directory per isolated
/// environment variable.
pub struct Sandbox {
    tree: Scratch,
    runs: AtomicU64,
}

impl Sandbox {
    /// A fresh sandbox under `base`, named for `label`.
    ///
    /// The name carries the process id and a counter, so sandboxes made by
    /// concurrent tests — in one process or several — never collide.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the sandbox is this crate's to build.
    pub fn new(base: &Path, label: &str) -> io::Result<Sandbox> {
        let tree = Scratch::under(base, label)?;
        for directory in [
            "home", "tmp", "config", "data", "cache", "state", "bin", "work",
        ] {
            std::fs::create_dir_all(tree.join(directory))?;
        }
        // First on every run's PATH: no run reaches the real user's
        // service manager (`crate::service_manager`).
        crate::service_manager::ServiceManager::install(&tree.join(MANAGERS))?;
        Ok(Sandbox {
            tree,
            runs: AtomicU64::new(0),
        })
    }

    pub fn root(&self) -> &Path {
        self.tree.root()
    }

    /// The fake service managers a run finds first on its `PATH`.
    pub fn service_manager(&self) -> crate::service_manager::ServiceManager {
        crate::service_manager::ServiceManager::at(&self.tree.join(MANAGERS))
    }

    /// The directory a run starts in.
    pub fn work_dir(&self) -> PathBuf {
        self.tree.join("work")
    }

    /// The environment a run is given: the allowlist, pointed inside this
    /// sandbox, plus the parent's `PATH` and this run's resolved lease root.
    ///
    /// **The lease root is resolved here and passed as a value, not left to be
    /// derived again in the child.** [`crate::isolation::root`] falls back to
    /// the system temporary directory when nothing names one, and `TMPDIR`
    /// above points inside this sandbox — so a child left to derive it would
    /// compute a lease root nobody else has, take every lease uncontended, and
    /// report nothing about having done so. Forwarding the parent's resolved
    /// root is what makes a child's real watcher queue behind its parent's.
    pub fn environment(&self) -> BTreeMap<String, OsString> {
        let mut environment: BTreeMap<String, OsString> = BTreeMap::new();
        environment.insert("HOME".to_string(), self.tree.join("home").into());
        environment.insert("TMPDIR".to_string(), self.tree.join("tmp").into());
        environment.insert("XDG_CACHE_HOME".to_string(), self.tree.join("cache").into());
        environment.insert(
            "XDG_CONFIG_HOME".to_string(),
            self.tree.join("config").into(),
        );
        environment.insert("XDG_DATA_HOME".to_string(), self.tree.join("data").into());
        environment.insert("XDG_STATE_HOME".to_string(), self.tree.join("state").into());
        environment.insert(
            crate::isolation::ISOLATION_ROOT.to_string(),
            crate::isolation::root().into(),
        );
        // The fake service managers come first, so a `norn service` run in
        // a sandbox never reaches the real user's manager.
        let mut path = OsString::from(self.tree.join(MANAGERS));
        if let Some(parent) = std::env::var_os("PATH") {
            path.push(":");
            path.push(parent);
        }
        environment.insert("PATH".to_string(), path);
        environment
    }

    /// Copy an executable into this sandbox and hand back the copy's path.
    ///
    /// **A build artifact is executed from here, never from where cargo put
    /// it.** The artifact is a file a concurrent build is entitled to
    /// rewrite, and executing a file while it is being written is a failure
    /// of the harness rather than of the program.
    ///
    /// **The copy is written by a `cp` child, and this process never holds a
    /// writer to it.** The kernel refuses to exec a file that any process
    /// holds open for writing, and a child forked by any thread of this
    /// process holds every descriptor this process held at the fork until
    /// that child execs or exits; close-on-exec does not close the gap,
    /// because the gap ends at the exec. A test process spawns from many
    /// threads, through this harness and around it, so a writer held here
    /// for even the length of the copy can make the copy unexecutable for as
    /// long as some unrelated child sits between its fork and its exec. The
    /// `cp` child's writer is its own and is gone when it has been reaped,
    /// and the child is a [`Run`] of this sandbox, so its wait is bounded
    /// like every other.
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: installing the artifact under test.
    pub fn install_binary(&self, source: &Path) -> io::Result<PathBuf> {
        let name = source.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} names no file", source.display()),
            )
        })?;
        let installed = self.tree.join("bin").join(name);
        // The child starts in the sandbox's work directory, so a relative
        // source is resolved against this process's directory first.
        let source = std::path::absolute(source)?;
        let copied = Run::new(self, "cp")
            .arg("--")
            .arg(&source)
            .arg(&installed)
            .wait()?;
        if copied.status != RunStatus::Exited(0) {
            return Err(io::Error::other(format!(
                "copying {} to {} ended {:?}: {}",
                source.display(),
                installed.display(),
                copied.status,
                copied.stderr_text().trim()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&installed, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(installed)
    }

    fn next_run(&self) -> u64 {
        self.runs.fetch_add(1, Ordering::Relaxed)
    }
}

/// How much of a run's output is read into memory, by default.
///
/// A run that prints without bound is a run under test, not a reason for the
/// process measuring it to die. Output past this is left in the sandbox file
/// and reported as truncated.
pub const DEFAULT_CAPTURE_LIMIT: u64 = 8 * 1024 * 1024;

/// How long a run may take, by default, before the harness ends it.
///
/// A child that never finishes is a subject under test, not a reason for the
/// suite measuring it to wait on the runner's own timeout to decide. At this
/// bound the harness removes the complete owned process group and reports
/// [`RunStatus::TimedOut`]. A run with more work than this to do names its own
/// bound with [`Run::deadline`]. Every run has one: this is what a run that
/// says nothing gets, and there is no constructor that leaves it unset.
pub const DEFAULT_WAIT_DEADLINE: Duration = Duration::from_secs(60);

/// One process to run under a sandbox.
pub struct Run<'a> {
    sandbox: &'a Sandbox,
    program: PathBuf,
    args: Vec<OsString>,
    environment: BTreeMap<String, OsString>,
    capture_limit: u64,
    deadline: Duration,
}

impl<'a> Run<'a> {
    /// A run of `program`, isolated by `sandbox`.
    pub fn new(sandbox: &'a Sandbox, program: impl Into<PathBuf>) -> Self {
        Run {
            sandbox,
            program: program.into(),
            args: Vec::new(),
            environment: sandbox.environment(),
            capture_limit: DEFAULT_CAPTURE_LIMIT,
            deadline: DEFAULT_WAIT_DEADLINE,
        }
    }

    /// Read at most `bytes` of each stream into the [`Outcome`].
    pub fn capture_limit(mut self, bytes: u64) -> Self {
        self.capture_limit = bytes;
        self
    }

    /// End this run after `bound` rather than after
    /// [`DEFAULT_WAIT_DEADLINE`], and report [`RunStatus::TimedOut`] when it
    /// comes to that.
    pub fn deadline(mut self, bound: Duration) -> Self {
        self.deadline = bound;
        self
    }

    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|arg| arg.as_ref().to_os_string()));
        self
    }

    /// Add one variable to the run's environment. The allowlist is what the
    /// run starts with; this is how a suite adds what its subject needs.
    pub fn env(mut self, name: impl Into<String>, value: impl AsRef<OsStr>) -> Self {
        self.environment
            .insert(name.into(), value.as_ref().to_os_string());
        self
    }

    /// Run to completion and report what happened.
    ///
    /// The program is started by the measuring launcher rather than by this
    /// process, so the peak in the [`Outcome`] is the child's own and not a
    /// floor carried over from this process; the `measured` module says why.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: the run's own output files.
    pub fn wait(self) -> io::Result<Outcome> {
        self.wait_inner(None::<fn(libc::pid_t)>)
    }

    /// Run a long-lived measured subject while `control` drives it. The
    /// callback receives the owned process group, which it may signal once
    /// its workload has finished. The launcher shields itself from SIGTERM
    /// and still reaps the subject's peak. The workload deadline runs while
    /// the callback runs, rather than starting after it returns.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // This run's output files.
    pub fn wait_controlled(self, control: impl FnOnce(libc::pid_t)) -> io::Result<Outcome> {
        self.wait_inner(Some(control))
    }

    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // This run's output files.
    fn wait_inner(self, control: Option<impl FnOnce(libc::pid_t)>) -> io::Result<Outcome> {
        let serial = self.sandbox.next_run();
        let out_path = self.sandbox.tree.join(format!("run-{serial}.stdout"));
        let err_path = self.sandbox.tree.join(format!("run-{serial}.stderr"));
        let report_path = self.sandbox.tree.join(format!("run-{serial}.usage"));
        // **A run starts only where no report exists yet**, so a report read
        // after it ends was published by this run's measuring launcher and
        // by no one before it. Neither the report nor the file it is written
        // to first may exist: a planted report would be read as this run's
        // when its measuring launcher is killed before publishing, and a
        // planted partial one blocks publishing.
        for path in [report_path.clone(), measured::partial_path(&report_path)] {
            if path.symlink_metadata().is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "not starting {}: {} already exists, so a report found there could \
                         not be told from this run's",
                        self.program.display(),
                        path.display()
                    ),
                ));
            }
        }

        // Output goes to files rather than pipes: a pipe nobody is reading
        // fills and stops the child, and the harness has to wait on the child
        // to measure it.
        let mut command = Command::new(measured::image()?);
        command
            .arg(measured::LAUNCHER_ARGUMENT)
            .arg(&self.program)
            .args(&self.args)
            .current_dir(self.sandbox.work_dir())
            .env_clear()
            .envs(&self.environment)
            .env(measured::REPORT_VARIABLE, &report_path)
            .stdin(Stdio::null())
            .stdout(Stdio::from(std::fs::File::create(&out_path)?))
            .stderr(Stdio::from(std::fs::File::create(&err_path)?));

        let owned = group::OwnedProcessGroup::spawn(&mut command)?;
        let ended = if let Some(control) = control {
            let pgid = owned.pgid();
            std::thread::scope(|scope| {
                let waiter = scope.spawn(move || owned.wait(self.deadline));
                control(pgid);
                waiter.join().expect("the measured waiter did not panic")
            })?
        } else {
            owned.wait(self.deadline)?
        };
        let launcher = decoded(ended.pid, ended.status)?;
        let report = measured::read_report(&report_path)?;
        // A report that disagrees with how the measuring launcher ended is not
        // this run's: the launcher found the path taken and published nothing.
        // A launcher signalled after it published is the one disagreement
        // that is not a stranger's report.
        let agreed = match (&report, launcher) {
            (Some(measured::Report::Ended { .. }), RunStatus::Exited(code)) => {
                code == measured::REPORTED
            }
            (Some(measured::Report::NotStarted(_)), RunStatus::Exited(code)) => {
                code == measured::NOT_STARTED
            }
            _ => true,
        };
        if !agreed {
            return Err(io::Error::other(format!(
                "the measuring launcher for {} ended {launcher:?}, which is not what the \
                 report at {} says it did; the report is not this run's",
                self.program.display(),
                report_path.display()
            )));
        }
        let (status, max_rss) = match report {
            Some(measured::Report::NotStarted(errno)) => {
                let error = io::Error::from_raw_os_error(errno);
                return Err(io::Error::new(
                    error.kind(),
                    format!("starting {}: {error}", self.program.display()),
                ));
            }
            Some(measured::Report::Ended { status, max_rss }) => {
                (decoded(ended.pid, status)?, max_rss)
            }
            // The measuring launcher was signalled before it published — the
            // harness's own kill at the deadline, a `SIGKILL` sent to the
            // whole group, or a fault of its own — so the child has no
            // reading.
            None if matches!(launcher, RunStatus::Signaled(_)) => (launcher, 0),
            None => {
                let (stderr, _) = capture(&err_path, self.capture_limit)?;
                return Err(io::Error::other(format!(
                    "the measuring launcher for {} ended {launcher:?} without a report: {}",
                    self.program.display(),
                    String::from_utf8_lossy(&stderr).trim()
                )));
            }
        };
        let status = match status {
            RunStatus::Signaled(libc::SIGKILL) if ended.timed_out => RunStatus::TimedOut {
                after: self.deadline,
            },
            status => status,
        };
        let max_rss = max_rss.max(0) as u64;
        let peak_rss_bytes = if MAX_RSS_IN_BYTES {
            max_rss
        } else {
            max_rss * 1024
        };
        let (stdout, stdout_truncated) = capture(&out_path, self.capture_limit)?;
        let (stderr, stderr_truncated) = capture(&err_path, self.capture_limit)?;
        Ok(Outcome {
            status,
            peak_rss_bytes,
            stdout,
            stdout_truncated,
            stderr,
            stderr_truncated,
        })
    }
}

/// How a run ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunStatus {
    Exited(i32),
    Signaled(i32),
    /// The harness ended the run: the leader was still going at the deadline
    /// it names, and the complete owned process group was removed there.
    ///
    /// This is reported for an end the harness caused and for no other. A
    /// child that exited or took a signal of its own reports that, however
    /// close to the bound it was. The one end that cannot be told apart is a
    /// `SIGKILL` from somewhere else landing on the child in the moment the
    /// harness sent its own, which reads as the timeout.
    TimedOut {
        /// The deadline the run was given, which is the bound it passed.
        after: Duration,
    },
}

/// What a run did, and what it cost.
pub struct Outcome {
    pub status: RunStatus,
    /// The child's peak resident set, in bytes, as the kernel accounted it:
    /// the program the run names and every descendant it waited on.
    ///
    /// The reading is the child's own. It is taken by the measuring launcher,
    /// so it carries no floor from the process that started the run's peak;
    /// the floor it does carry is the spawning binary's freshly loaded image,
    /// which varies with the binary (a few megabytes) and bounds how small a
    /// reading can be rather than how large.
    ///
    /// It is zero only when the measuring launcher was killed before it
    /// published the child's reading: by `SIGKILL` — the harness's own at the
    /// deadline, so every [`RunStatus::TimedOut`] run, or one sent to the
    /// run's process group — or by a fault signal (`SIGSEGV`, `SIGBUS`,
    /// `SIGILL`, `SIGFPE`, `SIGTRAP`), or on glibc by one of the two signals
    /// the C library reserves (32 and 33). The measuring launcher ignores
    /// every other signal it can catch, realtime ones included, except
    /// `SIGCHLD`, so a group signal the child survives leaves the reading
    /// intact.
    pub peak_rss_bytes: u64,
    pub stdout: Vec<u8>,
    /// Whether the child wrote more to stdout than the capture limit, so what
    /// is here is a prefix.
    pub stdout_truncated: bool,
    pub stderr: Vec<u8>,
    /// Whether the child wrote more to stderr than the capture limit.
    pub stderr_truncated: bool,
}

impl Outcome {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).to_string()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).to_string()
    }

    pub fn assert_success(&self) {
        assert_eq!(
            self.status,
            RunStatus::Exited(0),
            "the run failed: {}",
            self.stderr_text()
        );
    }
}

/// What a raw wait status says the child did.
///
/// Exit and signal are decided by asking, not by elimination: a status that is
/// neither is a status this code has no reading for.
fn decoded(pid: libc::pid_t, status: libc::c_int) -> io::Result<RunStatus> {
    if libc::WIFEXITED(status) {
        Ok(RunStatus::Exited(libc::WEXITSTATUS(status)))
    } else if libc::WIFSIGNALED(status) {
        Ok(RunStatus::Signaled(libc::WTERMSIG(status)))
    } else {
        Err(io::Error::other(format!(
            "pid {pid} reported wait status {status:#x}, which is neither an exit nor a signal"
        )))
    }
}

/// Read at most `limit` bytes of `path`, and say whether there were more.
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: the run's own output files.
fn capture(path: &Path, limit: u64) -> io::Result<(Vec<u8>, bool)> {
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    let truncated = bytes.len() as u64 > limit;
    bytes.truncate(limit as usize);
    Ok((bytes, truncated))
}

/// How many descriptors this process holds open.
///
/// **A count of this process, taken from the kernel's own listing**: Linux
/// publishes it at `/proc/self/fd` and macOS at `/dev/fd`, and both list one
/// entry per open descriptor. Reading the listing holds a descriptor for the
/// iterator itself and that descriptor is in the listing, so it is subtracted
/// — the answer is what was open before the question was asked.
///
/// A subject whose descriptor cost is the question runs in a child of its own,
/// because a count taken in a test process includes the harness and every case
/// running beside it — and, worse, moves while it is being taken, since a case
/// on another thread opening a file changes the answer. That is also why this
/// function carries no assertion of its own here: a case stating what it counts
/// would be stating it about a process where the number is nobody's to hold
/// still. What holds it is a caller running alone in a process it spawned.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: reads this process's own descriptor listing.
pub fn open_fd_count() -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    const FD_DIRECTORY: &str = "/proc/self/fd";
    #[cfg(target_os = "macos")]
    const FD_DIRECTORY: &str = "/dev/fd";

    let listed = std::fs::read_dir(FD_DIRECTORY)?.count();
    listed.checked_sub(1).ok_or_else(|| {
        io::Error::other(format!(
            "{FD_DIRECTORY} listed nothing, so the iterator's own descriptor is not in its listing"
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Instant;

    use super::*;
    use crate::wait::{Budget, Observed, wait_until};

    fn sandbox(label: &str) -> Sandbox {
        Sandbox::new(&std::env::temp_dir(), label).expect("a sandbox")
    }

    fn shell(sandbox: &Sandbox, script: &str) -> Outcome {
        Run::new(sandbox, "/bin/sh")
            .args(["-c", script])
            .wait()
            .expect("running a shell")
    }

    struct Descendant(libc::pid_t);

    impl Descendant {
        fn from(outcome: &Outcome) -> Self {
            Descendant(
                outcome
                    .stdout_text()
                    .trim()
                    .parse()
                    .expect("the background process pid"),
            )
        }

        fn is_alive(&self) -> bool {
            if unsafe { libc::kill(self.0, 0) } == 0 {
                return true;
            }
            io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
        }
    }

    fn assert_descendant_gone(outcome: &Outcome) {
        let descendant = Descendant::from(outcome);
        assert!(
            !descendant.is_alive(),
            "background pid {} survived its run",
            descendant.0
        );
    }

    #[test]
    fn sandbox_environment_isolation_lease_root_and_cleanup() {
        let sandbox = sandbox("environment");
        let environment = sandbox.environment();
        let names: BTreeSet<&str> = environment.keys().map(String::as_str).collect();
        let mut expected: BTreeSet<&str> = ISOLATED_VARIABLES.iter().copied().collect();
        expected.insert(crate::isolation::ISOLATION_ROOT);
        expected.insert("PATH");
        assert_eq!(names, expected);
        // The fake service managers come first on the parent's PATH.
        let path = environment
            .get("PATH")
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (first, rest) = path.split_once(':').unwrap_or((&path, ""));
        assert_eq!(Path::new(first), sandbox.service_manager().dir());
        assert_eq!(rest, std::env::var("PATH").unwrap_or_default());
        for program in ["systemctl", "launchctl"] {
            let path = sandbox.service_manager().dir().join(program);
            #[allow(clippy::disallowed_methods)] // Harness scaffolding: the sandbox's own fakes.
            let installed = std::fs::metadata(&path).is_ok_and(|m| m.is_file());
            assert!(installed, "{}", path.display());
        }

        for name in ISOLATED_VARIABLES {
            let value = environment.get(*name).unwrap();
            assert!(
                Path::new(value).starts_with(sandbox.root()),
                "{name}={value:?}"
            );
        }
        let forwarded = environment
            .get(crate::isolation::ISOLATION_ROOT)
            .expect("lease root forwarded");
        assert_eq!(PathBuf::from(forwarded), crate::isolation::root());
        assert!(!Path::new(forwarded).starts_with(sandbox.root()));

        let outcome = shell(
            &sandbox,
            &format!(
                "echo \"${{CARGO:-absent}}\"; echo \"$HOME\"; echo \"${{{}:-absent}}\"; echo \"${}\"",
                measured::REPORT_VARIABLE,
                crate::isolation::ISOLATION_ROOT
            ),
        );
        outcome.assert_success();
        let lines: Vec<_> = outcome.stdout_text().lines().map(str::to_owned).collect();
        assert_eq!(lines[0], "absent");
        assert_eq!(lines[1], sandbox.root().join("home").to_string_lossy());
        assert_eq!(lines[2], "absent");
        assert_eq!(PathBuf::from(&lines[3]), crate::isolation::root());

        let other = self::sandbox("environment");
        assert_ne!(sandbox.root(), other.root());
        let root = other.root().to_path_buf();
        drop(other);
        #[allow(clippy::disallowed_methods)]
        let leftover = std::fs::metadata(&root).is_ok();
        assert!(!leftover, "{} outlived its sandbox", root.display());
    }

    #[test]
    fn missing_program_exit_signal_and_capture_limit_outcomes() {
        let sandbox = sandbox("outcomes");
        let error = Run::new(&sandbox, sandbox.root().join("no-such-program"))
            .wait()
            .err()
            .expect("missing program error");
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");

        assert_eq!(shell(&sandbox, "exit 3").status, RunStatus::Exited(3));
        assert_eq!(
            shell(&sandbox, "kill -TERM $$").status,
            RunStatus::Signaled(libc::SIGTERM)
        );
        let self_killed = Run::new(&sandbox, "/bin/sh")
            .args(["-c", "kill -KILL $$"])
            .deadline(Duration::from_secs(10))
            .wait()
            .unwrap();
        assert_eq!(self_killed.status, RunStatus::Signaled(libc::SIGKILL));

        let truncated = Run::new(&sandbox, "/bin/sh")
            .args(["-c", "head -c 4096 /dev/zero | tr '\\0' 'a'"])
            .capture_limit(64)
            .wait()
            .unwrap();
        truncated.assert_success();
        assert_eq!(truncated.stdout.len(), 64);
        assert!(truncated.stdout_truncated);
        assert!(!truncated.stderr_truncated);

        let short = shell(&sandbox, "printf hello");
        assert_eq!(short.stdout_text(), "hello");
        assert!(!short.stdout_truncated);
    }

    #[test]
    fn group_signal_shielding_default_restoration_and_blocked_mask_inheritance() {
        let sandbox = sandbox("signals");
        let signaled = shell(&sandbox, "kill -TERM 0; sleep 10");
        assert_eq!(signaled.status, RunStatus::Signaled(libc::SIGTERM));
        assert!(signaled.peak_rss_bytes > 0);

        for signal in ["TERM", "INT", "HUP"] {
            let survived = shell(
                &sandbox,
                &format!("trap '' {signal}; kill -{signal} 0; echo survived; exit 3"),
            );
            assert_eq!(survived.status, RunStatus::Exited(3), "SIG{signal}");
            assert_eq!(survived.stdout_text(), "survived\n", "SIG{signal}");
            assert!(survived.peak_rss_bytes > 0, "SIG{signal}");
        }

        let default_int = shell(&sandbox, "kill -INT $$; echo survived");
        assert_eq!(default_int.status, RunStatus::Signaled(libc::SIGINT));
        assert_eq!(default_int.stdout_text(), "");

        // Blocked signals on the calling thread pass through to the child.
        let previous = unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            let mut previous: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGUSR1);
            assert_eq!(
                libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut previous),
                0
            );
            previous
        };
        let blocked = shell(&sandbox, "kill -USR1 $$; echo survived; exit 3");
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        }
        assert_eq!(blocked.status, RunStatus::Exited(3));
        assert_eq!(blocked.stdout_text(), "survived\n");
    }

    #[allow(clippy::disallowed_methods)]
    fn run_over_a_planted_file(
        name: &str,
        contents: &str,
        script: &str,
        deadline: Duration,
    ) -> (io::Result<Outcome>, bool) {
        let sandbox = sandbox("planted-report");
        let planted = sandbox.root().join(name);
        std::fs::write(&planted, contents).expect("planting a file");
        let started = sandbox.root().join("started");
        let result = Run::new(&sandbox, "/bin/sh")
            .args(["-c", &format!(": > \"$1\"; {script}"), "sh"])
            .arg(&started)
            .deadline(deadline)
            .wait();
        assert_eq!(std::fs::read_to_string(&planted).unwrap(), contents);
        (result, started.exists())
    }

    #[test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
    fn launcher_report_integrity_and_stray_variable_refusal() {
        // Launcher exiting without publishing a report is an error.
        let sandbox = sandbox("no-report");
        let partial = measured::partial_path(&sandbox.root().join("run-0.usage"));
        let err = Run::new(&sandbox, "/bin/sh")
            .args(["-c", "echo planted > \"$1\"", "sh"])
            .arg(&partial)
            .wait()
            .err()
            .expect("launcher error");
        assert!(err.to_string().contains("without a report"), "{err}");
        assert!(
            err.to_string()
                .contains("norn measuring launcher: report publication failed"),
            "{err}"
        );

        // Existing report or partial prevents the program from running at all.
        for name in ["run-0.usage", "run-0.usage.partial"] {
            let (result, started) =
                run_over_a_planted_file(name, "ended 0 1\n", "exit 7", DEFAULT_WAIT_DEADLINE);
            assert_eq!(
                result.err().expect("already exists").kind(),
                io::ErrorKind::AlreadyExists
            );
            assert!(!started, "{name}: the program ran");
        }

        // Stray report variable without launcher argument fails loudly (exit 127).
        for (index, arguments) in [&["--list"][..], &[], &[measured::LAUNCHER_ARGUMENT]]
            .into_iter()
            .enumerate()
        {
            let report = sandbox.root().join(format!("stray-{index}.usage"));
            let output = Command::new(measured::image().unwrap())
                .args(arguments)
                .env(measured::REPORT_VARIABLE, &report)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(127), "{arguments:?}");
            assert!(output.stdout.is_empty());
            assert!(!report.exists());
        }
    }

    #[test]
    fn an_installed_binary_runs_from_the_sandbox_rather_than_its_source() {
        let sandbox = sandbox("installed");
        let source = std::env::current_exe().expect("this suite's own executable");
        let installed = sandbox
            .install_binary(&source)
            .expect("installing a binary");
        assert!(installed.starts_with(sandbox.root()));
        assert_ne!(installed, source);

        let outcome = Run::new(&sandbox, &installed).arg("--list").wait().unwrap();
        outcome.assert_success();
        assert!(
            outcome
                .stdout_text()
                .contains("an_installed_binary_runs_from_the_sandbox_rather_than_its_source: test")
        );
    }

    #[cfg(target_os = "linux")]
    const HELD_FORK_BOUND: Duration = DEFAULT_WAIT_DEADLINE;

    #[cfg(target_os = "linux")]
    struct HeldForks {
        wait_end: libc::c_int,
        release_end: libc::c_int,
        pids: Vec<libc::pid_t>,
    }

    #[cfg(target_os = "linux")]
    impl HeldForks {
        fn new() -> Self {
            let mut ends = [0; 2];
            let piped = unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) };
            assert_eq!(piped, 0, "a release pipe: {}", io::Error::last_os_error());
            HeldForks {
                wait_end: ends[0],
                release_end: ends[1],
                pids: Vec::new(),
            }
        }

        fn fork_one(&mut self, closing: &[libc::c_int]) {
            let bound =
                libc::c_int::try_from(HELD_FORK_BOUND.as_millis()).unwrap_or(libc::c_int::MAX);
            match unsafe { libc::fork() } {
                0 => unsafe {
                    libc::close(self.release_end);
                    for descriptor in closing {
                        libc::close(*descriptor);
                    }
                    let mut release = libc::pollfd {
                        fd: self.wait_end,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    libc::poll(&mut release, 1, bound);
                    libc::_exit(0);
                },
                -1 => panic!("fork: {}", io::Error::last_os_error()),
                pid => self.pids.push(pid),
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for HeldForks {
        fn drop(&mut self) {
            unsafe { libc::close(self.release_end) };
            for pid in &self.pids {
                let mut status = 0;
                unsafe { libc::waitpid(*pid, &mut status, 0) };
            }
            unsafe { libc::close(self.wait_end) };
        }
    }

    fn budget() -> Budget {
        Budget::new(Duration::from_secs(30), Duration::from_millis(500))
    }

    const PAST_A_PIPES_CAPACITY: usize = 1 << 20;

    #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
    fn install_through_a_pipe<T>(
        sandbox: &Sandbox,
        source: &Path,
        name: &str,
        mid_copy: impl FnOnce(libc::c_int) -> T,
    ) -> (PathBuf, T) {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::OpenOptionsExt;

        let mut bytes = std::fs::File::open(source).expect("opening the source");
        let mut first = vec![0; PAST_A_PIPES_CAPACITY];
        bytes
            .read_exact(&mut first)
            .expect("source longer than pipe");

        let piped = sandbox.root().join("piped");
        std::fs::create_dir(&piped).expect("the pipe's directory");
        let pipe = piped.join(name);
        let named = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(named.as_ptr(), 0o600) }, 0);

        std::thread::scope(|scope| {
            let installing = scope.spawn(|| sandbox.install_binary(&pipe));
            let opened = wait_until("the copier to open the pipe", budget(), || {
                match std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&pipe)
                {
                    Err(error)
                        if error.raw_os_error() == Some(libc::ENXIO)
                            && !installing.is_finished() =>
                    {
                        Observed::pending("nothing holds the pipe to read")
                    }
                    opened => Observed::Met(opened),
                }
            });
            let mut feed = match opened {
                Ok(Ok(feed)) => feed,
                Ok(Err(error)) => ended_early(installing, format!("opening the pipe: {error}")),
                Err(failure) => ended_early(installing, failure),
            };
            let feed_end = feed.as_raw_fd();
            let flags = unsafe { libc::fcntl(feed_end, libc::F_GETFL) };
            let blocking =
                unsafe { libc::fcntl(feed_end, libc::F_SETFL, flags & !libc::O_NONBLOCK) };
            assert!(flags >= 0 && blocking == 0);

            if let Err(error) = feed.write_all(&first) {
                drop(feed);
                ended_early(installing, format!("feeding the pipe: {error}"));
            }
            let during = mid_copy(feed_end);
            if let Err(error) = io::copy(&mut bytes, &mut feed) {
                drop(feed);
                ended_early(installing, format!("feeding the pipe: {error}"));
            }
            drop(feed);
            let installed = installing.join().unwrap().unwrap();
            (installed, during)
        })
    }

    fn ended_early(
        installing: std::thread::ScopedJoinHandle<'_, io::Result<PathBuf>>,
        why: impl std::fmt::Display,
    ) -> ! {
        let install = installing.join().expect("the installing thread");
        panic!("{why}, and the install ended {install:?}")
    }

    #[allow(clippy::unnecessary_cast)]
    fn file_of(descriptor: libc::c_int) -> Option<(u64, u64)> {
        let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::fstat(descriptor, status.as_mut_ptr()) } != 0 {
            return None;
        }
        let status = unsafe { status.assume_init() };
        Some((status.st_dev as u64, status.st_ino as u64))
    }

    #[allow(clippy::disallowed_methods)]
    fn writable_files_held() -> BTreeSet<(u64, u64)> {
        std::fs::read_dir("/dev/fd")
            .unwrap()
            .flatten()
            .filter_map(|entry| {
                let descriptor: libc::c_int = entry.file_name().to_str()?.parse().ok()?;
                let access = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
                if access < 0 || access & libc::O_ACCMODE == libc::O_RDONLY {
                    return None;
                }
                file_of(descriptor)
            })
            .collect()
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn the_installing_process_holds_no_writer_to_a_binary_in_the_middle_of_its_copy() {
        use std::os::unix::fs::MetadataExt;

        let sandbox = sandbox("installed-through-a-pipe");
        let source = std::env::current_exe().unwrap();
        let (installed, (feed, writable)) =
            install_through_a_pipe(&sandbox, &source, "piped", |feed| {
                (file_of(feed), writable_files_held())
            });
        assert!(writable.contains(&feed.unwrap()));
        let copy = std::fs::metadata(&installed).unwrap();
        assert!(!writable.contains(&(copy.dev(), copy.ino())));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_installed_binary_runs_while_a_child_forked_in_the_middle_of_its_copy_is_held_short_of_exec()
     {
        let sandbox = sandbox("installed-beside-a-fork");
        let source = std::env::current_exe().unwrap();
        let (installed, held) = install_through_a_pipe(&sandbox, &source, "forked", |feed| {
            let mut held = HeldForks::new();
            held.fork_one(&[feed]);
            held
        });

        let outcome = Run::new(&sandbox, &installed).arg("--list").wait().unwrap();
        drop(held);
        outcome.assert_success();
    }

    #[test]
    fn completed_failed_and_timed_out_runs_leave_no_descendants() {
        let sandbox = sandbox("descendants");
        let ok = shell(&sandbox, "sleep 5 & echo $!");
        ok.assert_success();
        assert_descendant_gone(&ok);

        let failed = shell(&sandbox, "sleep 5 & echo $!; exit 7");
        assert_eq!(failed.status, RunStatus::Exited(7));
        assert_descendant_gone(&failed);

        let timed_out = Run::new(&sandbox, "/bin/sh")
            .args(["-c", "sleep 5 & echo $!; wait"])
            .deadline(Duration::from_millis(100))
            .wait()
            .unwrap();
        assert_eq!(
            timed_out.status,
            RunStatus::TimedOut {
                after: Duration::from_millis(100)
            }
        );
        assert_descendant_gone(&timed_out);
    }

    #[test]
    fn a_run_past_its_deadline_is_killed_and_inside_deadline_reports_status() {
        const DEADLINE: Duration = Duration::from_millis(300);
        const BOUND: Duration = Duration::from_secs(30);

        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let sandbox = sandbox("deadline");
            let started = Instant::now();
            let outcome = Run::new(&sandbox, "/bin/sh")
                .args(["-c", "env printf hang; exec sleep 3600"])
                .deadline(DEADLINE)
                .wait();
            let _ = sender.send((outcome, started.elapsed()));
        });

        let (outcome, elapsed) = receiver
            .recv_timeout(BOUND)
            .expect("deadline wait returned");
        let outcome = outcome.unwrap();
        assert_eq!(outcome.status, RunStatus::TimedOut { after: DEADLINE });
        assert!(elapsed >= DEADLINE && elapsed < BOUND / 6);
        assert_eq!(outcome.stdout_text(), "hang");
        assert_eq!(outcome.peak_rss_bytes, 0);

        let sandbox = sandbox("inside-deadline");
        let quick = Run::new(&sandbox, "/bin/sh")
            .args(["-c", "exit 7"])
            .deadline(Duration::from_secs(10))
            .wait()
            .unwrap();
        assert_eq!(quick.status, RunStatus::Exited(7));
    }

    #[test]
    fn peak_resident_set_measures_child_memory_independently_of_parent_peak() {
        const PARENT_BALLAST: usize = 128 * 1024 * 1024;
        const CHILD_TOUCHES: u64 = 64 * 1024 * 1024;

        let ballast = vec![1_u8; PARENT_BALLAST];
        std::hint::black_box(&ballast);
        drop(ballast);

        let sandbox = sandbox("memory");
        let idle = shell(&sandbox, "exit 0");
        idle.assert_success();
        assert!(idle.peak_rss_bytes > 64 * 1024);
        assert!(idle.peak_rss_bytes < (PARENT_BALLAST / 2) as u64);

        let hungry = Run::new(&sandbox, "dd")
            .args([
                "if=/dev/zero".to_string(),
                "of=/dev/null".to_string(),
                format!("bs={CHILD_TOUCHES}"),
                "count=1".to_string(),
            ])
            .wait()
            .unwrap();
        hungry.assert_success();
        assert!(
            hungry.peak_rss_bytes >= CHILD_TOUCHES,
            "dd touched {CHILD_TOUCHES} bytes, reported {}",
            hungry.peak_rss_bytes
        );
        assert!(hungry.peak_rss_bytes > idle.peak_rss_bytes + 32 * 1024 * 1024);
    }
}
