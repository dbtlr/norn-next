//! What the `norn serve` process suites share: the real binary started under
//! an isolated home, config and data directory, on a port chosen free for
//! each test and never a channel's default, and a plain HTTP/1.1 exchange
//! with it over a socket of the suite's own.
//!
//! A host that outlives its test is killed by the pid the suite started, and
//! by nothing wider.
//!
//! **An auto-launched host logs to the channel's private log**, not stderr
//! (`norn-config`'s `HostLog`), so a start with the marker is read by tailing
//! that file from where it stood at the start; every other start is read from
//! its stderr.
#![allow(dead_code)] // Each suite uses its own share of this module.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // Harness scaffolding: the settings and token files a case arranges.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub mod cli_graph;

use norn_config::machine::host_log::HostLog;
use norn_config::machine::tokens::{self, TokenLabel};
use norn_config::{ConfigDirs, StateDir};
#[allow(unused_imports)] // Each suite uses its own share of this module.
pub use norn_testkit::ports::{bind_unissued, free_port};
use norn_testkit::process::{Run, RunStatus, Sandbox};
pub use norn_testkit::wait::Observed;
use norn_testkit::wait::{Budget, wait_until_with_interval};

/// Long enough for a debug build to construct an empty host and bind.
pub const START_WITHIN: Duration = Duration::from_secs(30);
pub const STOP_WITHIN: Duration = Duration::from_secs(30);
/// How long the log of a host that has exited may take to end. Its reader
/// ends with the stream, so this bounds only a starved reader, or a process
/// the host left behind holding the stream open.
const LOG_ENDS_WITHIN: Duration = Duration::from_secs(30);

pub struct Fixture {
    pub sandbox: Sandbox,
    pub binary: PathBuf,
}

impl Fixture {
    pub fn new(label: &str) -> Fixture {
        let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label)
            .expect("making the sandbox");
        let source = Path::new(env!("CARGO_BIN_EXE_norn"));
        let dest = sandbox.root().join("bin").join(
            source
                .file_name()
                .expect("CARGO_BIN_EXE_norn has a file name"),
        );
        // Hard-link avoids spawning `cp` and duplicating the ~50+ MB debug
        // binary on every test while never opening a write fd (no ETXTBSY).
        let binary = match std::fs::hard_link(source, &dest) {
            Ok(()) => dest,
            Err(_) => sandbox
                .install_binary(source)
                .expect("installing the binary"),
        };
        Fixture { sandbox, binary }
    }

    /// The directories the started binary resolves from the sandbox's
    /// environment.
    pub fn dirs(&self) -> ConfigDirs {
        let environment = self.sandbox.environment();
        ConfigDirs::new(
            &environment["XDG_CONFIG_HOME"],
            &environment["XDG_DATA_HOME"],
        )
        .expect("the sandbox's directories")
    }

    /// The channel's config directory, made owner-only as `norn-config` makes
    /// it: the token file in it is refused under a directory the group can
    /// enter.
    pub fn config_dir(&self) -> PathBuf {
        let dir = self.dirs().config_dir().to_path_buf();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        dir
    }

    pub fn write_settings(&self, text: &str) -> PathBuf {
        let path = self.config_dir().join("config.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    /// The channel's state directory, as the started binary resolves it.
    pub fn state(&self) -> StateDir {
        StateDir::new(&self.sandbox.environment()["XDG_STATE_HOME"]).expect("the sandbox's state")
    }

    /// The private log an auto-launched host writes.
    pub fn host_log(&self) -> PathBuf {
        HostLog::path(&self.state())
    }

    /// Where the token file sits; the external-reader contract names it.
    pub fn tokens_file(&self) -> PathBuf {
        self.dirs().config_dir().join("tokens.toml")
    }

    /// The `default` token's secret as a bearer spells it.
    pub fn default_bearer(&self) -> String {
        self.bearer(&TokenLabel::default_label())
    }

    pub fn bearer(&self, label: &TokenLabel) -> String {
        let tokens = tokens::read(&self.dirs()).expect("reading the token file");
        let token = tokens
            .get(label)
            .unwrap_or_else(|| panic!("no token labelled `{label}`"));
        norn_wire::hex::encode(token.secret())
    }

    /// A run to completion, for a start expected to refuse.
    pub fn run(&self, args: &[&str]) -> (RunStatus, String) {
        let outcome = Run::new(&self.sandbox, &self.binary)
            .args(args)
            .deadline(START_WITHIN)
            .wait()
            .expect("running norn");
        (outcome.status, outcome.stderr_text())
    }

    /// A host left running, read line by line.
    pub fn start(&self, args: &[&str]) -> Served {
        self.start_with(args, |_| {})
    }

    /// [`start`](Self::start), with `arrange` given the command before it is
    /// spawned: a case that starts the host under an inherited disposition.
    pub fn start_with(&self, args: &[&str], arrange: impl FnOnce(&mut Command)) -> Served {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(&self.binary);
        // SAFETY: `signal` is async-signal-safe, and the closure neither
        // allocates nor locks; the only other hooks in the child between fork
        // and exec are those `arrange` adds. The host honors an inherited
        // SIGHUP ignore (as `nohup` leaves it), so a runner launched that way
        // would otherwise make every case's SIGHUP a no-op. `pre_exec` hooks
        // run in the order they were added, so one `arrange` adds after this
        // may set the ignore back on purpose.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGHUP, libc::SIG_DFL);
                Ok(())
            });
        }
        command
            .args(args)
            .env_clear()
            .envs(self.sandbox.environment())
            .current_dir(self.sandbox.work_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        arrange(&mut command);
        let auto = args.contains(&"--auto-launched");
        let log = self.host_log();
        let from = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
        let mut child = command.spawn().expect("starting norn serve");
        let stderr = child.stderr.take().unwrap();
        let (sender, lines) = channel();
        if auto {
            // The private log is where its lines go; stderr stays drained.
            let drained = std::thread::spawn(move || {
                let _ = std::io::copy(&mut BufReader::new(stderr), &mut std::io::sink());
            });
            std::thread::spawn(move || tail(&log, from, &sender, drained));
        } else {
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        Served {
            child,
            lines,
            seen: Vec::new(),
        }
    }

    /// A host started on `port` and listening, with its `default` bearer.
    pub fn serve_on(&self, port: u16) -> (Served, String) {
        let mut served = self.start(&["serve", "--port", &port.to_string()]);
        assert_eq!(served.listening_port(), port);
        let bearer = self.default_bearer();
        (served, bearer)
    }
}

/// Follow the private log through rotations. Once the child's stderr closes,
/// read the last lines and exit even if the log never appeared.
fn tail(
    path: &Path,
    from: u64,
    sender: &std::sync::mpsc::Sender<String>,
    drained: std::thread::JoinHandle<()>,
) {
    use std::io::{Seek, SeekFrom};
    use std::os::unix::fs::MetadataExt;
    let mut partial = String::new();
    let mut held: Option<std::fs::File> = None;
    let mut offset = from;
    loop {
        let finished = drained.is_finished();
        if held.is_none()
            && let Ok(mut file) = std::fs::File::open(path)
            && file.seek(SeekFrom::Start(offset)).is_ok()
        {
            held = Some(file);
        }
        let Some(file) = held.as_mut() else {
            if finished {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        let mut added = String::new();
        let _ = file.read_to_string(&mut added);
        partial.push_str(&added);
        while let Some(end) = partial.find('\n') {
            let line: String = partial.drain(..=end).collect();
            if sender.send(line.trim_end_matches('\n').to_owned()).is_err() {
                return;
            }
        }
        if added.is_empty() {
            let rotated = match (file.metadata(), std::fs::metadata(path)) {
                (Ok(handle), Ok(name)) => handle.ino() != name.ino(),
                _ => false,
            };
            if rotated {
                held = None;
                offset = 0;
                continue;
            }
            if finished {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub struct Served {
    pub child: Child,
    lines: Receiver<String>,
    pub seen: Vec<String>,
}

impl Served {
    /// The first log line starting with `prefix`, every line before it kept.
    pub fn line_starting(&mut self, prefix: &str) -> String {
        let deadline = Instant::now() + START_WITHIN;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.seen.push(line.clone());
                    if line.starts_with(prefix) {
                        return line;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!(
                        "no `{prefix}` line within {START_WITHIN:?}: {:?}",
                        self.seen
                    )
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let end = self.how_it_ended();
                    panic!(
                        "norn serve closed stderr before `{prefix}` ({end}): {:?}",
                        self.seen
                    )
                }
            }
        }
    }

    /// The child's exit status, for a failure whose stderr has closed. A
    /// process closes its streams a moment before it can be reaped, so this
    /// waits briefly for the status.
    fn how_it_ended(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return format!("the child ended with {status}"),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => return "the child is still running".to_string(),
                Err(error) => return format!("reading the child's status failed: {error}"),
            }
        }
    }

    /// Every line logged so far, without waiting.
    pub fn drain_lines(&mut self) -> &[String] {
        self.seen.extend(self.lines.try_iter());
        &self.seen
    }

    /// The port the `listening` line names.
    pub fn listening_port(&mut self) -> u16 {
        let line = self.line_starting("listening:");
        let port = line
            .split(", ")
            .find_map(|part| part.strip_prefix("port "))
            .unwrap_or_else(|| panic!("`{line}` names no port"));
        port.parse()
            .unwrap_or_else(|_| panic!("`{line}` names no port"))
    }

    /// SIGTERM, then the status and every remaining log line.
    pub fn terminate(self) -> (ExitStatus, Vec<String>) {
        self.signal(libc::SIGTERM)
    }

    pub fn signal(mut self, signal: libc::c_int) -> (ExitStatus, Vec<String>) {
        self.send(signal);
        self.wait_within(STOP_WITHIN)
    }

    /// Send `signal`, and return at once.
    pub fn send(&mut self, signal: libc::c_int) {
        let pid = libc::pid_t::try_from(self.child.id()).unwrap();
        // SAFETY: a plain signal to the child this suite spawned and has not
        // reaped, so the pid still names it.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    }

    /// Whether the process is still running.
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Wait at most `within` for the process to exit, then answer its status
    /// and every remaining log line.
    pub fn wait_within(self, within: Duration) -> (ExitStatus, Vec<String>) {
        self.wait_and_read(within, LOG_ENDS_WITHIN)
    }

    /// [`wait_within`](Self::wait_within), with the log given `log_ends_within`
    /// to end once the process has. Only the end of the log ends the reading:
    /// a quiet moment may be a reader that has not run yet, so a log that
    /// stays open fails here and never answers the lines read so far.
    pub fn wait_and_read(
        mut self,
        within: Duration,
        log_ends_within: Duration,
    ) -> (ExitStatus, Vec<String>) {
        let deadline = Instant::now() + within;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "norn serve did not stop within {within:?}: {:?}",
                self.drain_lines()
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let deadline = Instant::now() + log_ends_within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => self.seen.push(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => panic!(
                    "norn serve ended with {status}, and its log was still open \
                     {log_ends_within:?} later: {:?}",
                    self.seen
                ),
            }
        }
        (status, std::mem::take(&mut self.seen))
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// One HTTP answer, as a plain client reads it.
#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub head: String,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The `code` of an error envelope body, or the empty string.
    pub fn code(&self) -> String {
        serde_json::from_slice::<serde_json::Value>(&self.body)
            .ok()
            .and_then(|value| value["code"].as_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// A header's value, by a case-insensitive name.
    pub fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    }
}

/// One request on a connection of its own, with `Connection: close`.
pub fn exchange(port: u16, method: &str, path: &str, bearer: Option<&str>, body: &[u8]) -> Reply {
    exchange_within(port, method, path, bearer, body, Duration::from_secs(10))
}

/// [`exchange`], waiting at most `within` for the answer: a request whose
/// host work is long, such as an apply of thousands of documents.
pub fn exchange_within(
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: &[u8],
    within: Duration,
) -> Reply {
    exchange_with(port, method, path, bearer, &[], body, within)
}

/// [`exchange_within`], with `headers` written after the bearer.
pub fn exchange_with(
    port: u16,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    headers: &[(&str, &str)],
    body: &[u8],
    within: Duration,
) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connecting to norn serve");
    stream.set_read_timeout(Some(within)).unwrap();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(bearer) = bearer {
        request.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
    }
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    // A refusal may come before the body is read; a write the peer closed
    // under is not this helper's failure.
    let _ = stream.write_all(body);
    let mut answer = Vec::new();
    let read = stream.read_to_end(&mut answer);
    let Some(reply) = parse(&answer) else {
        panic!(
            "no HTTP head in {:?}: {}",
            String::from_utf8_lossy(&answer),
            how_the_read_ended(read, within)
        )
    };
    // A read that failed after the whole reply is not a failure: a host that
    // refuses before it reads the body can reset the connection behind its
    // answer.
    let declared = reply
        .header("content-length")
        .and_then(|length| length.parse::<usize>().ok());
    if let Some(declared) = declared
        && reply.body.len() < declared
    {
        panic!(
            "{} of the {declared} body bytes of a {} reply arrived: {}",
            reply.body.len(),
            reply.status,
            how_the_read_ended(read, within)
        );
    }
    reply
}

/// Why a read of an answer stopped: the peer's close, `within` passing, or
/// another error.
fn how_the_read_ended(read: std::io::Result<usize>, within: Duration) -> String {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    match read {
        Ok(_) => "the peer closed the connection".to_string(),
        Err(error) if matches!(error.kind(), WouldBlock | TimedOut) => {
            format!("the read timed out after {within:?}: {error}")
        }
        Err(error) => format!("the read failed: {error}"),
    }
}

/// The reply in `answer`, or nothing where no whole HTTP head arrived: a
/// connection the host closed unanswered.
pub fn parse(answer: &[u8]) -> Option<Reply> {
    answer
        .windows(4)
        .any(|window| window == b"\r\n\r\n")
        .then(|| parse_reply(answer))
}

fn parse_reply(answer: &[u8]) -> Reply {
    let split = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a whole HTTP head");
    let head = String::from_utf8_lossy(&answer[..split]).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status in `{head}`"));
    Reply {
        status,
        head,
        body: answer[split + 4..].to_vec(),
    }
}

/// A bearer request, `GET` with no body.
pub fn get(port: u16, path: &str, bearer: Option<&str>) -> Reply {
    exchange(port, "GET", path, bearer, b"")
}

/// A hello with this label and a fixed, well-formed nonce.
pub fn hello(port: u16, label: &str) -> Reply {
    let body = serde_json::json!({ "label": label, "nonce": "ab".repeat(32) }).to_string();
    exchange(port, "POST", "/v1/hello", None, body.as_bytes())
}

/// One hello on a kept-alive connection, and its answer read by its declared
/// length, so the connection stays usable for the next request.
pub fn hello_on(stream: &mut std::net::TcpStream) -> Option<Reply> {
    let body = serde_json::json!({ "label": "default", "nonce": "ab".repeat(32) }).to_string();
    write!(
        stream,
        "POST /v1/hello HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        raw.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&raw).into_owned();
    let status = head.split(' ').nth(1)?.parse().ok()?;
    let mut reply = Reply {
        status,
        head,
        body: Vec::new(),
    };
    let length: usize = reply.header("content-length")?.parse().ok()?;
    reply.body = vec![0; length];
    stream.read_exact(&mut reply.body).ok()?;
    Some(reply)
}

/// How long after a write the token file's times must be before a host
/// holds its fingerprint as settled: `norn-config`'s 3 s window, and a margin
/// for the filesystem's clock tick.
pub const TOKEN_FILE_SETTLES_AFTER: Duration = Duration::from_millis(3200);

/// Wait until the token file's later time, of its modification and change
/// times, is [`TOKEN_FILE_SETTLES_AFTER`] old, so a fingerprint taken from
/// now on is settled: an unchanged file then costs a request one fingerprint
/// and no read. The change time cannot be set back, so the wait is real.
pub fn settle_token_file(path: &Path) {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).expect("the token file's times");
    let at = |seconds: i64, nanos: i64| {
        std::time::UNIX_EPOCH
            + Duration::from_secs(u64::try_from(seconds).expect("a time after the epoch"))
            + Duration::from_nanos(u64::try_from(nanos).expect("nanoseconds"))
    };
    let latest = at(metadata.mtime(), metadata.mtime_nsec())
        .max(at(metadata.ctime(), metadata.ctime_nsec()));
    let settled = latest + TOKEN_FILE_SETTLES_AFTER;
    if let Ok(left) = settled.duration_since(std::time::SystemTime::now()) {
        std::thread::sleep(left);
    }
}

/// `answer`, a preview or a review as JSON, without its approval, which every preview must
/// carry and no two share. Two previews of one plan are equal without it.
#[allow(dead_code)] // Not every suite compares two previews.
pub fn unapproved(mut answer: serde_json::Value) -> serde_json::Value {
    fn take(value: &mut serde_json::Value) -> bool {
        if value["outcome"] == "previewed" {
            let approval = value
                .as_object_mut()
                .and_then(|report| report.remove("approval"));
            return approval.is_some_and(|approval| {
                serde_json::from_value::<norn_wire::Approval>(approval).is_ok()
            });
        }
        if value["outcome"] == "reviewed" {
            let review = value["review"].as_object_mut();
            return review.is_some_and(|review| review.remove("approval").is_some());
        }
        value.get_mut("report").is_some_and(take)
    }
    assert!(take(&mut answer), "a preview without an approval: {answer}");
    answer
}

/// Wait, by a bounded poll, until `condition` holds.
pub fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    observed(what, || match condition() {
        true => Observed::Met(()),
        false => Observed::pending("the condition was false"),
    });
}

/// Wait as [`eventually`] does, and answer the very reading that met the
/// condition: a second reading may already find a live host somewhere else. A
/// failure names the last reading that did not meet it.
pub fn observed<T>(what: &str, reading: impl FnMut() -> Observed<T>) -> T {
    let budget = Budget::new(START_WITHIN, START_WITHIN);
    wait_until_with_interval(what, budget, Duration::from_millis(20), reading)
        .unwrap_or_else(|failure| panic!("{failure}"))
}

pub fn assert_refused_start(status: RunStatus, stderr: &str, file: &Path) {
    assert_eq!(status, RunStatus::Exited(1), "{stderr}");
    assert!(stderr.contains("refused:"), "{stderr}");
    assert!(stderr.contains(&file.display().to_string()), "{stderr}");
    assert!(!stderr.contains("listening"), "{stderr}");
}

/// Hold a machine-file lock as a second process would, without changing its
/// contents. The descriptor is close-on-exec, so child starts do not inherit it.
#[allow(clippy::disallowed_types)]
pub fn hold_file_lock(path: &Path) -> std::fs::File {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    // SAFETY: a live descriptor owned by this helper.
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
    file
}

/// Witness the real child blocked on the lock at `lock`, rather than guessing
/// when the work behind it has started: a blocked request on that file's
/// device and inode, by a thread of the child. Linux lists blocked requests
/// with `->`, and names a file as `MAJOR:MINOR:INODE`, the device numbers in
/// hex.
#[cfg(target_os = "linux")]
pub fn wait_for_file_lock(served: &Served, lock: &Path) {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(lock).expect("the lock file the child waits on");
    let device = metadata.dev();
    // glibc's `major` and `minor` over a Linux `dev_t`.
    let major = ((device >> 8) & 0xfff) | ((device >> 32) & !0xfff);
    let minor = (device & 0xff) | ((device >> 12) & !0xff);
    let file = format!("{major:02x}:{minor:02x}:{}", metadata.ino());
    let tasks = format!("/proc/{}/task", served.child.id());
    eventually(
        &format!("the child's blocked lock on {}", lock.display()),
        || {
            let tids: std::collections::HashSet<String> = std::fs::read_dir(&tasks)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            std::fs::read_to_string("/proc/locks")
                .unwrap()
                .lines()
                .any(|line| {
                    let fields: Vec<_> = line.split_whitespace().collect();
                    fields.get(1) == Some(&"->")
                        && fields.get(5).is_some_and(|pid| tids.contains(*pid))
                        && fields.get(6) == Some(&file.as_str())
                })
        },
    );
}
