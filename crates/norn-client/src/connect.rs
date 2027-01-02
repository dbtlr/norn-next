//! The connection lifecycle every host-bound command shares: dial and verify,
//! launch where no host answers, dial again after a lost race, a draining or
//! stale auto-launched host or an idle exit, and one request carried to its
//! answer under the stall interval and the `--timeout` (Q24–Q26, Q34, Q35).
//!
//! **Every connection is verified before it carries a bearer**:
//! each dial here — the first, every re-dial and every progress check — runs
//! the hello on its own new connection through [`hello::dial`], within one
//! connect-and-verify bound that never outlives the `--timeout`.
//!
//! **Who may launch.** An invocation naming its endpoint with `--config` or
//! `--port` connects only ([`Reach::ConnectOnly`]): a host that does not
//! answer is reported with the command that starts one there. With no token
//! to verify with, it first knocks: one bare connect that sends nothing
//! ([`hello::knock`]). A refused knock is absence as before; an accepted one
//! is a listener this installation cannot verify ([`Unreached::Unverifiable`]),
//! reported without the start command, because starting a host there would
//! find the port held. The knock proves nothing about the listener and makes
//! no later dial more willing to send a bearer. Otherwise a
//! refused connection, or a token file holding no token yet, launches this
//! same executable as `norn serve --auto-launched` in a separate process
//! ([`ProcessLauncher`]): its own process group, no stream of the caller's,
//! the root directory as its working directory. After an update renamed a
//! new copy over this executable's file, "this same executable" is the
//! managed path, which now holds the new copy ([`launch_path`]). Its exit says whether it lost
//! a launch race (10: a verified host serves, so dial again) or met a held
//! channel with nothing verified answering (11). Only a refused or reset connect and
//! no token are absence; a listener that fails verification is a
//! verification failure and never launches anything.
//!
//! **Who is displaced.** A command allowed to launch can ask a verified
//! auto-launched host of another build to drain once, wait it out and
//! replace it. An explicit host is never displaced. A bridge can outlive
//! its executable, so only its startup connection may request a drain.
//!
//! **Who is waited out.** A verified host says it is draining in its hello, in
//! a `serve/draining` refusal or in its answer to a drain request. A drain
//! request with no answer counts as well, because the drain may have begun.
//! The host's listener may still be open then, so a dial can connect and lose
//! its connection unanswered. While this dialing waits such a host out, a
//! connection lost within the release bound is dialed again. That dial starts
//! one poll later and keeps its own connect-and-verify bound, so it can end
//! after the release bound. The wait ends when a dial finds nothing listening,
//! and a draining host met after that has a bound of its own. One that takes
//! the port between two dials shares the bound of the host before it. Outside
//! the wait, a listener that accepts a connection and fails its hello is a
//! failure at once.
//!
//! **What is sent again.** A request is sent once, unless its answer is
//! explicit evidence it did not run: `serve/draining` (dial again and send it
//! to the next host), or a `Warming` refusal after the request's vault showed
//! progress during that attempt. A lost connection, the stall interval or the
//! `--timeout` passing while a request is in flight is an unknown outcome and
//! is never retried ([`Unanswered::InFlight`]).
//!
//! **Progress checks ride their own connection.** While a request is pending
//! past [`Pace::probe_after`], `vault_status` for its vault runs on a second
//! verified connection, one at a time, and the request's answer is never held
//! for one. Checks, their connection and their hellos are counted apart from
//! the request's own.

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::CONTENT_TYPE;
use hyper::{Request, Response};
use norn_config::machine::host_log::HostLog;
use norn_config::machine::tokens;
use norn_config::{ConfigDirs, StateDir};
use norn_wire::{
    BuildIdentity, DrainReply, DrainRequest, ErrorDetail, ErrorEnvelope, HelloChannel, HelloFacts,
    HelloFailure, HelloLaunch, HelloState, NotReady, Published, ReasonCode, StatusParams,
    StatusReport, TrustState, VaultAddress, Verb,
};
use serde::Serialize;
use tokio::time::timeout;

use crate::hello::{self, Verified};
use crate::wait::{Budget, Pace, Probes, Progress};

/// A launched start's status: a verified host serves this channel. The
/// same build's `norn-serve` exits with it, so it needs no cross-release
/// stability.
const HOST_SERVES: i32 = 10;
/// A launched start's status: the channel lock is held and no verified host
/// answers at this endpoint.
const CHANNEL_HELD: i32 = 11;
/// The drain request's path on the authenticated control route.
const DRAIN_PATH: &str = "/v1/control/drain";
/// The most launches one invocation makes, however many races it loses.
const LAUNCHES: u32 = 4;

/// What this dial may do when a host is absent or of another build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reach {
    /// `--config` or `--port` named the endpoint: connect, never launch.
    ConnectOnly,
    /// The channel's own endpoint: launch or take over an on-demand host.
    Launch,
    /// After bridge startup, retain launch permission but never take over.
    BridgeReconnect { launch: bool },
}

impl Reach {
    pub(crate) fn may_launch(self) -> bool {
        match self {
            Self::ConnectOnly => false,
            Self::Launch => true,
            Self::BridgeReconnect { launch } => launch,
        }
    }
}

/// Starts a host process; the seam this crate's cases launch fakes through.
pub(crate) trait Launcher: Send + Sync {
    fn launch(&self) -> io::Result<Box<dyn Launched>>;
}

/// A launched start, until it exits.
pub(crate) trait Launched: Send + Sync {
    /// `None` while it runs; its exit code once it has exited, `Some(None)`
    /// for a signal.
    fn exited(&mut self) -> Option<Option<i32>>;
}

/// `norn serve --auto-launched` from this same executable.
pub(crate) struct ProcessLauncher;

/// What Linux appends to a running executable's path once its file is
/// renamed over or removed.
const REPLACED_SUFFIX: &str = " (deleted)";

/// The path to launch for this process's executable as `current` reports
/// it. After `norn install` or `norn self-update` renamed a new copy over
/// the file a long-running process (a `norn mcp` bridge) runs from, Linux
/// reports `<path> (deleted)`: the launch runs `<path>`, the managed
/// destination the new copy now holds, so the bridge keeps starting hosts.
/// A path whose suffixed name really exists is run as it is. Other
/// platforms report the path itself, which this leaves alone.
pub(crate) fn launch_path(current: PathBuf) -> PathBuf {
    #[allow(clippy::disallowed_methods)] // A look at the executable's own path; nothing is opened.
    let exists = |path: &std::path::Path| std::fs::symlink_metadata(path).is_ok();
    match current
        .to_str()
        .and_then(|text| text.strip_suffix(REPLACED_SUFFIX))
    {
        Some(managed) if !exists(&current) => PathBuf::from(managed),
        _ => current,
    }
}

impl Launcher for ProcessLauncher {
    fn launch(&self) -> io::Result<Box<dyn Launched>> {
        launch_serve(&launch_path(std::env::current_exe()?))
    }
}

/// Start `executable` as `norn serve --auto-launched`, detached from this
/// process's streams, directory and terminal signals.
pub(crate) fn launch_serve(executable: &std::path::Path) -> io::Result<Box<dyn Launched>> {
    use std::os::unix::process::CommandExt;
    let child = Command::new(executable)
        .args(["serve", "--auto-launched"])
        // No stream of the caller's: a pipe the caller reads to its end
        // must not stay open for the host's lifetime.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Neither the caller's directory, which it may want to unmount, nor
        // its terminal's signals: a Ctrl-C meant for this command does not
        // reach the host it started.
        .current_dir("/")
        .process_group(0)
        .spawn()?;
    Ok(Box::new(Child(child)))
}

/// `norn serve --auto-launched` from the executable at a path: the managed
/// copy an update just put in place, which a takeover launches as the
/// replaced host's successor.
pub(crate) struct PathLauncher(pub(crate) PathBuf);

impl Launcher for PathLauncher {
    fn launch(&self) -> io::Result<Box<dyn Launched>> {
        launch_serve(&self.0)
    }
}

/// A launched child, reaped when its owner next checks it after it has exited.
struct Child(std::process::Child);

impl Launched for Child {
    fn exited(&mut self) -> Option<Option<i32>> {
        match self.0.try_wait() {
            Ok(Some(status)) => Some(status.code()),
            Ok(None) => None,
            Err(_) => Some(None),
        }
    }
}

/// What one invocation's dialing did, apart from the host's own counts.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Counters {
    /// Connects attempted for requests: each one a dial with a token.
    pub(crate) connection_attempts: u64,
    /// Those whose hello verified.
    pub(crate) verified_hellos: u64,
    /// From the first dial's start to its first verified hello, in
    /// nanoseconds, launches and lost races included.
    pub(crate) connect_to_verified_ns: Option<u64>,
    /// The verified dial's own connect and hello, in nanoseconds.
    pub(crate) verified_dial_ns: Option<u64>,
    /// Hosts launched.
    pub(crate) launches: u64,
    /// Drain requests sent to a stale auto-launched host.
    pub(crate) drains: u64,
    /// Wire requests sent, first sends and permitted sends again alike.
    pub(crate) dispatches: u64,
    /// Sends again after `Warming` with progress.
    pub(crate) warming_retries: u64,
    /// Sends again to the next host after `serve/draining`.
    pub(crate) draining_redials: u64,
    /// Request bodies sent, in bytes.
    pub(crate) bytes_sent: u64,
    /// Answer bodies received, in bytes.
    pub(crate) bytes_received: u64,
    /// Bare connects attempted, with no token to verify with, by a
    /// connect-only dial: each one sends nothing.
    pub(crate) knocks: u64,
    /// Connects attempted for progress checks.
    pub(crate) probe_attempts: u64,
    /// Those whose hello verified.
    pub(crate) probe_hellos: u64,
    /// Progress checks sent.
    pub(crate) probes: u64,
}

/// Where a host launched now would log, as the launch found it.
#[derive(Clone, Debug)]
pub(crate) enum LogState {
    /// Nothing launched yet.
    Unknown,
    /// The log a launched host writes.
    At(PathBuf),
    /// Why the launched host can write no log.
    Unwritable(String),
}

/// Why no verified host is reachable.
#[derive(Debug)]
pub(crate) enum Unreached {
    /// Nothing answered, and this invocation may not launch.
    Absent(HelloFailure),
    /// A listener answered and failed verification, or the dial failed other
    /// than by refusal.
    Failed(HelloFailure),
    /// The token file holds no token, and a bare connect to the endpoint
    /// was accepted or did not finish within the bound: something holds the
    /// port, and this installation cannot verify what. Nothing was sent.
    Unverifiable,
    /// Connect and verify did not finish within their bound.
    VerifyTimeout,
    /// The token file did not read: the error as a person reads it, with the
    /// fix for a refused mode ([`crate::dispatch::config_error_message`]).
    Tokens(String),
    /// A verified host of another build, which this invocation may not or
    /// could not replace.
    Mismatch { build: String, explicit: bool },
    /// A running bridge met another build. Restart the bridge, not the host.
    BridgeMismatch(String),
    /// A verified host is draining, and this invocation may not wait it out
    /// or waited past the release bound.
    Draining,
    /// The launch did not produce a verified host.
    Launch(LaunchFailure),
    /// The `--timeout` passed first.
    Deadline,
    /// The stall interval elapsed before the next attempt could be sent.
    Stalled(Option<NotReady>),
}

/// How a launch failed.
#[derive(Debug)]
pub(crate) enum LaunchFailure {
    Spawn(io::Error),
    /// The launched start exited this way without a verified host serving.
    Refused(Option<i32>),
    /// The channel lock is held and nothing verified answers.
    ChannelHeld,
    /// No verified host answered within the launch bound.
    NotListening,
}

/// One dial's result.
enum Dialed {
    Verified(Box<Verified>),
    Absent(HelloFailure),
    Failed(HelloFailure),
    TimedOut,
}

/// What a request's answer was.
#[derive(Debug)]
pub(crate) enum Answer {
    /// A successful report's body.
    Report(Bytes),
    /// A host refusal's envelope.
    Refused(ErrorEnvelope),
}

/// Why a request has no answer.
#[derive(Debug)]
pub(crate) enum Unanswered {
    /// It was sent and may have run.
    InFlight(Cut, Option<NotReady>),
    /// It never reached a host that could run it.
    NotSent(Unreached),
}

/// What ended a request in flight.
#[derive(Debug)]
pub(crate) enum Cut {
    Lost(String),
    Stalled,
    Deadline,
    Malformed,
}

/// The endpoint, the reach and the clocks one invocation dials under.
pub(crate) struct Service {
    pub(crate) endpoint: SocketAddr,
    dirs: ConfigDirs,
    channel: HelloChannel,
    build: &'static str,
    pub(crate) reach: Reach,
    launcher: Arc<dyn Launcher>,
    pub(crate) pace: Pace,
    pub(crate) budget: Budget,
    counters: Arc<Mutex<Counters>>,
    first_dial: Option<Instant>,
    pub(crate) launched: Option<Box<dyn Launched>>,
    launches: u32,
    launch_by: Option<Instant>,
    drained_stale: bool,
    pub(crate) log: LogState,
    /// What the launch has to tell the caller: a log it cannot write.
    pub(crate) notes: Vec<(Option<PathBuf>, String)>,
}

impl Service {
    #[allow(clippy::too_many_arguments)] // One invocation's dialing facts, each its own.
    pub(crate) fn new(
        endpoint: SocketAddr,
        dirs: ConfigDirs,
        channel: HelloChannel,
        build: &'static str,
        reach: Reach,
        launcher: Arc<dyn Launcher>,
        pace: Pace,
        budget: Budget,
        counters: Arc<Mutex<Counters>>,
    ) -> Self {
        Service {
            endpoint,
            dirs,
            channel,
            build,
            reach,
            launcher,
            pace,
            budget,
            counters,
            first_dial: None,
            launched: None,
            launches: 0,
            launch_by: None,
            drained_stale: false,
            log: LogState::Unknown,
            notes: Vec::new(),
        }
    }

    fn count(&self, update: impl FnOnce(&mut Counters)) {
        update(&mut self.counters.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// A verified connection to a host of this build, launching or waiting
    /// where this invocation may.
    pub(crate) async fn verified(&mut self) -> Result<Verified, Unreached> {
        self.verified_after(None).await
    }

    /// [`Self::verified`], where a verified host may already have said, at
    /// `waiting_since`, that it is draining. The value is set for as long as
    /// that host is waited out.
    async fn verified_after(
        &mut self,
        mut waiting_since: Option<Instant>,
    ) -> Result<Verified, Unreached> {
        loop {
            let now = Instant::now();
            let mut bound = self
                .budget
                .bound(now, self.pace.verify)
                .ok_or(Unreached::Deadline)?;
            let mut launch_cuts = false;
            if let Some(by) = self.launch_by {
                if now >= by {
                    return Err(Unreached::Launch(LaunchFailure::NotListening));
                }
                launch_cuts = by - now <= bound;
                bound = bound.min(by - now);
            }
            let result = self.dial(bound, false).await?;
            if self.budget.expired(Instant::now()) {
                return Err(Unreached::Deadline);
            }
            match result {
                Dialed::Verified(mut verified) => {
                    let facts = verified.answer().facts();
                    let mismatch = !facts.is_build(BuildIdentity::new(self.build));
                    // Even if the other build is already draining, the
                    // bridge cannot assume its own build should follow it.
                    if mismatch && matches!(self.reach, Reach::BridgeReconnect { .. }) {
                        return Err(Unreached::BridgeMismatch(facts.build().to_owned()));
                    }
                    let explicit = facts.launch() == HelloLaunch::Explicit;
                    if facts.state() == HelloState::Draining {
                        if !self.reach.may_launch() {
                            return Err(Unreached::Draining);
                        }
                        let since = *waiting_since.get_or_insert(now);
                        if now >= since + self.pace.release {
                            return Err(Unreached::Draining);
                        }
                        drop(verified);
                        self.pause().await?;
                        continue;
                    }
                    if mismatch {
                        let build = facts.build().to_owned();
                        if self.reach == Reach::Launch && !explicit && !self.drained_stale {
                            self.drained_stale = true;
                            self.count(|c| c.drains += 1);
                            let remaining = self
                                .budget
                                .bound(Instant::now(), bound)
                                .ok_or(Unreached::Deadline)?;
                            waiting_since = drain(&mut verified, remaining).await.then_some(now);
                            continue;
                        }
                        return Err(Unreached::Mismatch { build, explicit });
                    }
                    self.launch_by = None;
                    return Ok(*verified);
                }
                Dialed::Absent(HelloFailure::NoToken) if !self.reach.may_launch() => {
                    return Err(self.knock(now + bound).await);
                }
                Dialed::Absent(failure) => {
                    if !self.reach.may_launch() {
                        return Err(Unreached::Absent(failure));
                    }
                    waiting_since = None;
                    self.await_launch().await?;
                }
                // The draining host's listener closed under this connection,
                // or is about to close.
                Dialed::Failed(HelloFailure::Exchange { .. })
                    if waiting_since
                        .is_some_and(|since| Instant::now() < since + self.pace.release) =>
                {
                    self.pause().await?;
                }
                Dialed::Failed(failure) => return Err(Unreached::Failed(failure)),
                Dialed::TimedOut if self.budget.expired(Instant::now()) => {
                    return Err(Unreached::Deadline);
                }
                // The launch bound cut this dial short: what ran out is the
                // started host's time to answer, not the dial's own.
                Dialed::TimedOut if launch_cuts => {
                    return Err(Unreached::Launch(LaunchFailure::NotListening));
                }
                Dialed::TimedOut => return Err(Unreached::VerifyTimeout),
            }
        }
    }

    /// One dial and hello within `bound`, the token file read afresh: a host
    /// this invocation launched may have minted the first token.
    async fn dial(&mut self, bound: Duration, probe: bool) -> Result<Dialed, Unreached> {
        let began = Instant::now();
        let first = *self.first_dial.get_or_insert(began);
        let tokens = tokens::read(&self.dirs).map_err(|error| {
            Unreached::Tokens(super::dispatch::config_error_message(&error, &self.dirs))
        })?;
        if tokens.dialer_token().is_none() {
            return Ok(Dialed::Absent(HelloFailure::NoToken));
        }
        self.count(|c| {
            if probe {
                c.probe_attempts += 1;
            } else {
                c.connection_attempts += 1;
            }
        });
        Ok(
            match tokio::time::timeout_at(
                (began + bound).into(),
                hello::dial(self.endpoint, self.channel, &tokens),
            )
            .await
            {
                Ok(Ok(verified)) => {
                    let ended = Instant::now();
                    self.count(|c| {
                        if probe {
                            c.probe_hellos += 1;
                        } else {
                            c.verified_hellos += 1;
                            c.connect_to_verified_ns.get_or_insert(nanos(ended - first));
                            c.verified_dial_ns.get_or_insert(nanos(ended - began));
                        }
                    });
                    Dialed::Verified(Box::new(verified))
                }
                Ok(Err(failure)) if is_absence(&failure) => Dialed::Absent(failure),
                Ok(Err(failure)) => Dialed::Failed(failure),
                Err(_) => Dialed::TimedOut,
            },
        )
    }

    /// With no token to verify with, one bare connect by `by`: whether
    /// anything holds the endpoint. Only a connect-only dial knocks; a reach
    /// that may launch launches instead, as it always has.
    async fn knock(&self, by: Instant) -> Unreached {
        self.count(|c| c.knocks += 1);
        match tokio::time::timeout_at(by.into(), hello::knock(self.endpoint)).await {
            Ok(Ok(())) => Unreached::Unverifiable,
            // Refused, reset, or failed some other way: nothing was found
            // holding the port, so absence and its start command stand.
            Ok(Err(_)) => Unreached::Absent(HelloFailure::NoToken),
            Err(_) if self.budget.expired(Instant::now()) => Unreached::Deadline,
            // On loopback a refusal is immediate: a connect still pending is
            // a listener whose queue is full.
            Err(_) => Unreached::Unverifiable,
        }
    }

    /// Launch where nothing launched is still starting, check on what is, and
    /// pause before the next dial. A lost race dials again; a launch bound is
    /// never renewed.
    async fn await_launch(&mut self) -> Result<(), Unreached> {
        let now = Instant::now();
        if let Some(launched) = self.launched.as_mut() {
            match launched.exited() {
                None => {}
                // A verified host serves, or the launched one already
                // stopped: dial again first, and launch again only if that
                // dial finds nothing either.
                Some(Some(HOST_SERVES | 0)) => {
                    self.launched = None;
                    return self.pause().await;
                }
                Some(Some(CHANNEL_HELD)) => {
                    return Err(Unreached::Launch(LaunchFailure::ChannelHeld));
                }
                Some(status) => return Err(Unreached::Launch(LaunchFailure::Refused(status))),
            }
        }
        if self.launch_by.is_some_and(|by| now >= by) {
            return Err(Unreached::Launch(LaunchFailure::NotListening));
        }
        if self.launched.is_none() {
            if self.launches >= LAUNCHES {
                return Err(Unreached::Launch(LaunchFailure::NotListening));
            }
            self.launch_by.get_or_insert(now + self.pace.launch);
            self.prepare_log();
            if self.budget.expired(Instant::now()) {
                return Err(Unreached::Deadline);
            }
            let launched = self
                .launcher
                .launch()
                .map_err(|error| Unreached::Launch(LaunchFailure::Spawn(error)))?;
            self.launched = Some(launched);
            self.launches += 1;
            self.count(|c| c.launches += 1);
        }
        self.pause().await
    }

    /// Open the log the launched host will write, once, so a log it cannot
    /// write is told to the caller instead of lost with its null stderr.
    fn prepare_log(&mut self) {
        if !matches!(self.log, LogState::Unknown) {
            return;
        }
        self.log = match StateDir::from_environment() {
            Ok(state) => match HostLog::prepare(&state) {
                Ok(path) => LogState::At(path),
                Err(error) => {
                    let reason = error.to_string();
                    self.notes
                        .push((Some(HostLog::path(&state)), reason.clone()));
                    LogState::Unwritable(reason)
                }
            },
            Err(error) => {
                let reason = error.to_string();
                self.notes.push((None, reason.clone()));
                LogState::Unwritable(reason)
            }
        };
    }

    /// The poll interval, or what remains of the budget if less.
    async fn pause(&self) -> Result<(), Unreached> {
        let wait = self
            .budget
            .bound(Instant::now(), self.pace.poll)
            .ok_or(Unreached::Deadline)?;
        let wait = self.launch_by.map_or(wait, |by| {
            wait.min(by.saturating_duration_since(Instant::now()))
        });
        tokio::time::sleep(wait).await;
        Ok(())
    }

    /// One progress check's connection: a single verified dial, never a
    /// launch and never a wait.
    async fn probe_dial(&mut self) -> Option<Verified> {
        let bound = self.budget.bound(Instant::now(), self.pace.verify)?;
        match self.dial(bound, true).await {
            Ok(Dialed::Verified(verified)) => Some(*verified),
            _ => None,
        }
    }
}

/// Only a connect the endpoint refused, or reset as a stopping host's
/// listener closed under it, or no token to dial with, is no host. A
/// listener that accepted and then failed the hello is never absence. While a
/// draining host is waited out, a dial that loses its connection within the
/// release bound is repeated, and only a later one that finds nothing listening
/// may launch.
fn is_absence(failure: &HelloFailure) -> bool {
    match failure {
        HelloFailure::NoToken => true,
        HelloFailure::Connect { error, .. } => matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
        ),
        _ => false,
    }
}

fn nanos(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX)
}

/// Ask a stale auto-launched host to drain, on its verified connection.
/// Answers whether to wait the host out: it accepted, its drain had already
/// begun, or it gave no answer, since a drain that began may answer late or
/// not at all. Any other answer leaves a host that is not draining, and the
/// next dial sees it.
async fn drain(verified: &mut Verified, bound: Duration) -> bool {
    let body = serde_json::to_vec(&DrainRequest::new()).expect("a drain request serializes");
    let request = Request::post(DRAIN_PATH)
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("the drain request is well formed");
    match timeout(bound, verified.send(request)).await {
        Ok(Ok(reply)) => matches!(
            DrainReply::read(reply.status().as_u16(), reply.body()),
            DrainReply::Draining | DrainReply::AlreadyDraining
        ),
        Ok(Err(_)) | Err(_) => true,
    }
}

/// A verified connection and the service it re-dials through.
pub(crate) struct Connection {
    pub(crate) service: Service,
    verified: Verified,
}

impl Connection {
    /// Dial `service` and verify, launching where it may.
    #[expect(
        clippy::result_large_err,
        reason = "Both outcomes return the service to the caller. Boxing only the error would still leave it inline on success."
    )]
    pub(crate) async fn open(mut service: Service) -> Result<Connection, (Service, Unreached)> {
        match service.verified().await {
            Ok(verified) => Ok(Connection { service, verified }),
            Err(unreached) => Err((service, unreached)),
        }
    }

    /// What the verified host said of itself in its hello.
    pub(crate) fn facts(&self) -> &HelloFacts {
        self.verified.answer().facts()
    }

    /// The verified connection, without the service that re-dials it, and
    /// the host the service launched, if any, for the caller to reap once it
    /// has exited.
    pub(crate) fn into_verified(self) -> (Verified, Option<Box<dyn Launched>>) {
        (self.verified, self.service.launched)
    }

    /// Send one wire request and carry it to its answer. `vault` is the
    /// vault whose progress a pending request is checked against.
    pub(crate) async fn exchange<F: Future<Output = ()>>(
        &mut self,
        verb: Verb,
        body: Bytes,
        vault: Option<&VaultAddress>,
        mut notify: impl FnMut(String, NotReady) -> F,
    ) -> Result<Answer, Unanswered> {
        // A person can spend longer considering a preview than the host
        // keeps an idle connection. Reconnect only before the first send.
        if self.verified.is_closed() {
            self.verified = self.service.verified().await.map_err(Unanswered::NotSent)?;
        }
        let pace = self.service.pace;
        let sent = Instant::now();
        let mut progress = Progress::new(sent);
        let mut probes = Probes::new(sent, &pace);
        let mut checking: Option<Verified> = None;
        loop {
            let now = Instant::now();
            if self.service.budget.expired(now) {
                return Err(Unanswered::NotSent(Unreached::Deadline));
            }
            if now >= progress.stalls_at(pace.stall) {
                return Err(Unanswered::NotSent(Unreached::Stalled(
                    progress.last_reading().cloned(),
                )));
            }
            progress.begin_attempt();
            let request = Request::post(format!("/v1/wire/{}", verb.as_str()))
                .header(CONTENT_TYPE, "application/json")
                .body(Full::new(body.clone()))
                .expect("a fixed wire request");
            self.service.count(|c| {
                c.dispatches += 1;
                c.bytes_sent += body.len() as u64;
            });
            let Connection { service, verified } = self;
            let outcome = tokio::select! {
                biased;
                reply = verified.send(request) => Ok(reply),
                cut = watch(service, vault, &mut progress, &mut probes, &mut checking, &mut notify) => Err(cut),
            };
            let reply: Response<Bytes> = match outcome {
                Err(cut) => {
                    return Err(Unanswered::InFlight(cut, progress.last_reading().cloned()));
                }
                Ok(Err(error)) => {
                    return Err(Unanswered::InFlight(
                        Cut::Lost(error.to_string()),
                        progress.last_reading().cloned(),
                    ));
                }
                Ok(Ok(reply)) => reply,
            };
            self.service
                .count(|c| c.bytes_received += reply.body().len() as u64);
            if reply.status().is_success() {
                return Ok(Answer::Report(reply.into_body()));
            }
            let Ok(error) = serde_json::from_slice::<ErrorEnvelope>(reply.body()) else {
                return Err(Unanswered::InFlight(Cut::Malformed, None));
            };
            let now = Instant::now();
            match error.code() {
                // Nothing ran; the next host may run it.
                ReasonCode::ServeDraining if self.service.reach.may_launch() => {
                    self.service.count(|c| c.draining_redials += 1);
                    checking = None;
                    let stalls = progress.stalls_at(pace.stall);
                    let next = self.service.verified_after(Some(now));
                    self.verified = tokio::time::timeout_at(stalls.into(), next)
                        .await
                        .unwrap_or_else(|_| {
                            Err(Unreached::Stalled(progress.last_reading().cloned()))
                        })
                        .map_err(Unanswered::NotSent)?;
                    progress.change_host();
                }
                // Nothing ran, and the vault is still warming.
                ReasonCode::HostEntryNotReady => {
                    let ErrorDetail::EntryNotReady {
                        state: state @ NotReady::Warming { .. },
                        ..
                    } = error.detail()
                    else {
                        return Ok(Answer::Refused(error));
                    };
                    if !progress.accepts_refusal(state, now) {
                        return Ok(Answer::Refused(error));
                    }
                    // The readiness window can end before we have two
                    // samples. The refusal is a baseline, never a reason
                    // by itself to repeat a request.
                    if !progress.may_retry(now, pace.stall) {
                        let Some(vault) = vault else {
                            return Ok(Answer::Refused(error));
                        };
                        let limit = self.service.budget.cap(progress.stalls_at(pace.stall));
                        let next =
                            sample(&mut self.service, vault, &mut probes, &mut checking, limit)
                                .await;
                        match next {
                            Some(TrustState::Ready) => {}
                            Some(state) => {
                                let Some(reading) = state.not_ready() else {
                                    return Ok(Answer::Refused(error));
                                };
                                if !progress.observe(&reading, Instant::now()) {
                                    return Ok(Answer::Refused(error));
                                }
                                let display = notify(vault.registered_name().to_string(), reading);
                                let _ = tokio::time::timeout_at(limit.into(), display).await;
                            }
                            None => return Ok(Answer::Refused(error)),
                        }
                        if Instant::now() >= limit {
                            return Ok(Answer::Refused(error));
                        }
                    }
                    self.service.count(|c| c.warming_retries += 1);
                }
                _ => return Ok(Answer::Refused(error)),
            }
        }
    }
}

/// Run while a request is pending: its progress checks, the stall interval
/// and the hard deadline. Ends only when one of the two passes.
async fn watch<F: Future<Output = ()>>(
    service: &mut Service,
    vault: Option<&VaultAddress>,
    progress: &mut Progress,
    probes: &mut Probes,
    checking: &mut Option<Verified>,
    notify: &mut impl FnMut(String, NotReady) -> F,
) -> Cut {
    loop {
        let stalls = progress.stalls_at(service.pace.stall);
        let limit = service.budget.cap(stalls);
        let wake = match vault {
            Some(_) => limit.min(probes.due()),
            None => limit,
        };
        tokio::time::sleep_until(wake.into()).await;
        let now = Instant::now();
        if service.budget.expired(now) {
            return Cut::Deadline;
        }
        if now >= progress.stalls_at(service.pace.stall) {
            return Cut::Stalled;
        }
        let Some(vault) = vault else { continue };
        if now < probes.due() {
            continue;
        }
        if let Some(state) = sample(service, vault, probes, checking, limit).await
            && let Some(reading) = state.not_ready()
        {
            let first = progress.last_reading().is_none();
            let advanced = progress.observe(&reading, Instant::now());
            if advanced || (first && progress.last_reading().is_some()) {
                let until = service.budget.cap(progress.stalls_at(service.pace.stall));
                let display = notify(vault.registered_name().to_string(), reading);
                let _ = tokio::time::timeout_at(until.into(), display).await;
            }
        }
    }
}

/// Keep the original probe cadence and both deadlines, including when the
/// request ended with a refusal before the first scheduled sample.
async fn sample(
    service: &mut Service,
    vault: &VaultAddress,
    probes: &mut Probes,
    checking: &mut Option<Verified>,
    limit: Instant,
) -> Option<TrustState> {
    if probes.due() >= limit {
        return None;
    }
    if Instant::now() < probes.due() {
        tokio::time::sleep_until(probes.due().into()).await;
    }
    let now = Instant::now();
    if now >= limit {
        return None;
    }
    probes.started(now);
    let state = tokio::time::timeout_at(limit.into(), check(service, vault, checking)).await;
    probes.finished(Instant::now());
    state.ok().flatten()
}

/// Read the selected vault's state. Take the connection out until its reply
/// arrives, so cancellation cannot leave a half-read reply for the next probe.
async fn check(
    service: &mut Service,
    vault: &VaultAddress,
    checking: &mut Option<Verified>,
) -> Option<TrustState> {
    let mut connection = match checking.take() {
        Some(connection) => connection,
        None => service.probe_dial().await?,
    };
    let body = serde_json::to_vec(&StatusParams::new().with_vault(vault.clone()))
        .expect("status params serialize");
    let request = Request::post(format!("/v1/wire/{}", Verb::VaultStatus.as_str()))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("a fixed wire request");
    service.count(|c| c.probes += 1);
    let reply = match connection.send(request).await {
        Ok(reply) if reply.status().is_success() => reply,
        // A closed or refusing check connection is dialed afresh next time.
        _ => {
            *checking = None;
            return None;
        }
    };
    *checking = Some(connection);
    match serde_json::from_slice::<StatusReport>(reply.body()).ok()? {
        StatusReport::Vault { status, .. } if vault.matches(&status.registration) => {
            match status.published {
                Published::State { state, .. } => Some(state),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
