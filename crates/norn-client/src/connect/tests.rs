//! The connection lifecycle against a fake host that answers the real hello
//! (its MAC under the same token file the dialer reads) and scripts its wire
//! answers, launched by a fake launcher, at a pace scaled from seconds to
//! milliseconds. Every case runs on one current-thread runtime, as the CLI
//! does, with real time.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hmac::{Hmac, KeyInit, Mac};
use http_body_util::BodyExt;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use norn_config::machine::tokens::TokenLabel;
use norn_testkit::ports;
use norn_testkit::scratch::Scratch;
use norn_wire::{
    BuildStep, Drift, EngineSection, EngineStatus, HelloAnswer, HelloFacts, HelloRequest,
    Registration, TrustState, VaultName, VaultRoot, VaultStatus, WarmingPhase,
};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::TcpSocket;

use super::*;

const BUILD: &str = "0.0.0+test";
const SECRET: &[u8] = b"a secret";

const PACE: Pace = Pace {
    verify: Duration::from_millis(300),
    poll: Duration::from_millis(5),
    launch: Duration::from_millis(1500),
    release: Duration::from_millis(600),
    stall: Duration::from_millis(400),
    probe_after: Duration::from_millis(40),
    probe_every: Duration::from_millis(20),
};

/// [`PACE`] for a case that tests no bound: a slow machine cannot end its
/// wait, and a passing run never waits this long.
const PATIENT: Pace = Pace {
    verify: Duration::from_secs(30),
    launch: Duration::from_secs(30),
    release: Duration::from_secs(30),
    stall: Duration::from_secs(30),
    ..PACE
};

/// How long the fake holds a `count` in a case whose result must not depend on
/// when checks run: not at all, so its answer usually comes before the first
/// check, and long enough for several checks to come before it.
const COUNT_DELAYS: [Duration; 2] = [Duration::ZERO, Duration::from_millis(100)];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: the base the token file lives under.
fn tokenless_dirs(scratch: &Scratch) -> ConfigDirs {
    std::fs::create_dir_all(scratch.join("config")).unwrap();
    ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap()
}

fn dirs(scratch: &Scratch, secret: &[u8]) -> ConfigDirs {
    let dirs = tokenless_dirs(scratch);
    tokens::mutate(&dirs, |tokens| {
        tokens.add(&TokenLabel::default_label(), secret)
    })
    .unwrap();
    dirs
}

/// A loopback port a case keeps for itself, on which a connect is refused until
/// the case listens. It is below the ephemeral ranges (`norn_testkit::ports`),
/// so only a program that names it can take it while nothing is bound there.
///
/// On Linux a socket also stays bound to it without listening, so no other bind
/// of the address succeeds, and that socket becomes the first listener. macOS
/// answers nothing to a connect to such a socket, and the dialer would wait
/// where a case needs a refusal, so the port is left unbound there.
#[derive(Clone)]
struct Port {
    address: SocketAddr,
    held: Arc<Mutex<Option<TcpSocket>>>,
}

impl Port {
    fn hold() -> Port {
        loop {
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, ports::free_port()));
            // No `SO_REUSEADDR`: with it, Linux lets a second socket that also
            // sets it bind a port nothing listens on.
            let socket = TcpSocket::new_v4().unwrap();
            if socket.bind(address).is_ok() {
                let held = cfg!(target_os = "linux").then_some(socket);
                return Port {
                    address,
                    held: Arc::new(Mutex::new(held)),
                };
            }
        }
    }

    /// Listen on the port. Call it inside a tokio runtime.
    fn listen(&self) -> tokio::net::TcpListener {
        // `SO_REUSEADDR` lets a later listener bind past this one's closed
        // connections.
        let Some(socket) = self.held.lock().unwrap().take() else {
            let socket = TcpSocket::new_v4().unwrap();
            socket.set_reuseaddr(true).unwrap();
            socket.bind(self.address).unwrap();
            return socket.listen(128).unwrap();
        };
        // The held socket takes the option only once it listens. Before that,
        // it would let another socket listen on the port first.
        let same_socket = socket.as_fd().try_clone_to_owned().unwrap();
        let listener = socket.listen(128).unwrap();
        TcpSocket::from_std_stream(same_socket.into())
            .set_reuseaddr(true)
            .unwrap();
        listener
    }
}

/// What the fake answers one wire request with.
enum Reply {
    Answer(u16, Value),
    After(Duration, u16, Value),
    /// Answer once the case has seen what must come before it.
    AnswerAfter(Arc<tokio::sync::Notify>, u16, Value),
    DrainAfter(Arc<tokio::sync::Notify>),
    Hang,
    Close,
}

type Script = dyn Fn(&str, usize) -> Reply + Send + Sync;

/// A host that answers the hello as its facts say and its wire route as its
/// script says.
struct Fake {
    build: &'static str,
    launch: HelloLaunch,
    state: Mutex<HelloState>,
    secret: Vec<u8>,
    script: Box<Script>,
    calls: Mutex<HashMap<String, usize>>,
    requests: Mutex<Vec<(String, Bytes)>>,
    drains: AtomicUsize,
    /// Stop serving this long after a drain request.
    stop_after_drain: Option<Duration>,
    drain_answer: DrainSays,
    /// Hellos that say the host is draining before one says it is serving, as
    /// a draining host and the one after it would on one port.
    draining_hellos: AtomicUsize,
    loses: Option<Loses>,
    lost: AtomicUsize,
}

/// What the fake says to a drain request.
#[derive(Clone, Copy, PartialEq)]
enum DrainSays {
    Accepted,
    /// As a host whose drain had already begun.
    AlreadyDraining,
    /// It closes the connection unanswered.
    Nothing,
}

/// A host that closes the connections it accepts without answering their
/// hello, as a stopping host's listener does to those it had not yet read.
#[derive(Clone, Copy)]
struct Loses {
    /// How many connections it answers first.
    after: usize,
    /// How many it loses before its listener closes. With none, the listener
    /// closes as soon as the last connection it answers is accepted.
    count: usize,
}

impl Fake {
    fn new(script: impl Fn(&str, usize) -> Reply + Send + Sync + 'static) -> Fake {
        Fake {
            build: BUILD,
            launch: HelloLaunch::Auto,
            state: Mutex::new(HelloState::Serving),
            secret: SECRET.to_vec(),
            script: Box::new(script),
            calls: Mutex::default(),
            requests: Mutex::default(),
            drains: AtomicUsize::new(0),
            stop_after_drain: None,
            drain_answer: DrainSays::Accepted,
            draining_hellos: AtomicUsize::new(0),
            loses: None,
            lost: AtomicUsize::new(0),
        }
    }

    /// A draining host that answers one connection, loses the next `count` and
    /// closes its listener.
    fn losing(count: usize) -> Fake {
        let mut fake = Fake::new(|_, _| Reply::Answer(503, draining()));
        fake.loses = Some(Loses { after: 1, count });
        fake
    }

    fn lost(&self) -> usize {
        self.lost.load(Ordering::SeqCst)
    }

    fn calls(&self, verb: &str) -> usize {
        self.calls.lock().unwrap().get(verb).copied().unwrap_or(0)
    }
}

/// A fake serving on a port until the handle is aborted or dropped.
struct Serving(tokio::task::JoinHandle<()>);

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn serve(fake: Arc<Fake>, port: &Port) -> Serving {
    let listener = port.listen();
    Serving(tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        let stop = Arc::new(tokio::sync::Notify::new());
        let mut accepted_before = 0;
        loop {
            if let Some(Loses { after, count: 0 }) = fake.loses
                && accepted_before >= after
            {
                drop(listener);
                while connections.join_next().await.is_some() {}
                return;
            }
            let (stream, peer) = tokio::select! {
                accepted = listener.accept() => accepted.unwrap(),
                () = stop.notified() => return,
            };
            if let Some(Loses { after, count }) = fake.loses
                && accepted_before >= after
            {
                drop(stream);
                if fake.lost.fetch_add(1, Ordering::SeqCst) + 1 >= count {
                    return;
                }
                continue;
            }
            accepted_before += 1;
            let local = stream.local_addr().unwrap();
            let fake = Arc::clone(&fake);
            let stop = Arc::clone(&stop);
            connections.spawn(async move {
                let service = service_fn(move |request| {
                    let fake = Arc::clone(&fake);
                    let stop = Arc::clone(&stop);
                    async move { answer(&fake, request, local, peer, &stop).await }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    }))
}

async fn answer(
    fake: &Fake,
    request: hyper::Request<hyper::body::Incoming>,
    local: SocketAddr,
    peer: SocketAddr,
    stop: &tokio::sync::Notify,
) -> Result<Response<Full<Bytes>>, std::io::Error> {
    let path = request.uri().path().to_owned();
    let body = request.into_body().collect().await.unwrap().to_bytes();
    let reply = |status: u16, value: Value| {
        Ok(Response::builder()
            .status(status)
            .body(Full::new(Bytes::from(value.to_string())))
            .unwrap())
    };
    if path == "/v1/hello" {
        let hello: HelloRequest = serde_json::from_slice(&body).unwrap();
        let drains_first = fake
            .draining_hellos
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        let state = if drains_first {
            HelloState::Draining
        } else {
            *fake.state.lock().unwrap()
        };
        let facts = HelloFacts::new(
            HelloChannel::Dev,
            BuildIdentity::new(fake.build),
            fake.launch,
            state,
            local,
            peer,
        );
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&fake.secret).unwrap();
        mac.update(&facts.mac_input(&hello.nonce().unwrap()));
        let answer = HelloAnswer::new(facts, mac.finalize().into_bytes().into());
        return reply(200, serde_json::to_value(answer).unwrap());
    }
    if path == DRAIN_PATH {
        fake.drains.fetch_add(1, Ordering::SeqCst);
        *fake.state.lock().unwrap() = HelloState::Draining;
        match fake.drain_answer {
            DrainSays::Accepted => {}
            DrainSays::AlreadyDraining => return reply(503, draining()),
            DrainSays::Nothing => {
                return Err(std::io::Error::other("closing the connection unanswered"));
            }
        }
        if let Some(after) = fake.stop_after_drain {
            tokio::time::sleep(after).await;
            stop.notify_one();
        }
        return reply(202, json!({"version":1,"draining":true}));
    }
    let verb = path.trim_start_matches("/v1/wire/").to_owned();
    fake.requests.lock().unwrap().push((verb.clone(), body));
    let call = {
        let mut calls = fake.calls.lock().unwrap();
        let count = calls.entry(verb.clone()).or_default();
        *count += 1;
        *count
    };
    match (fake.script)(&verb, call) {
        Reply::Answer(status, value) => reply(status, value),
        Reply::After(delay, status, value) => {
            tokio::time::sleep(delay).await;
            reply(status, value)
        }
        Reply::AnswerAfter(observed, status, value) => {
            observed.notified().await;
            reply(status, value)
        }
        Reply::DrainAfter(observed) => {
            observed.notified().await;
            *fake.state.lock().unwrap() = HelloState::Draining;
            reply(503, draining())
        }
        Reply::Hang => {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            reply(500, json!({}))
        }
        Reply::Close => Err(std::io::Error::other("closing the connection unanswered")),
    }
}

/// A launcher whose every launch runs `start` and hands back an exit.
struct FakeLauncher {
    launches: AtomicUsize,
    start: Box<dyn Fn(usize) -> FakeLaunched + Send + Sync>,
}

impl Launcher for FakeLauncher {
    fn launch(&self) -> io::Result<Box<dyn Launched>> {
        let launch = self.launches.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Box::new((self.start)(launch)))
    }
}

/// A launched start that exits with `exit` once `after` has passed, or runs.
struct FakeLaunched {
    began: Instant,
    exit: Option<(Duration, Option<i32>)>,
    _serving: Option<Arc<Mutex<Option<Serving>>>>,
}

impl Launched for FakeLaunched {
    fn exited(&mut self) -> Option<Option<i32>> {
        let (after, code) = self.exit?;
        (self.began.elapsed() >= after).then_some(code)
    }
}

fn running() -> FakeLaunched {
    FakeLaunched {
        began: Instant::now(),
        exit: None,
        _serving: None,
    }
}

fn exits(code: i32) -> FakeLaunched {
    FakeLaunched {
        began: Instant::now(),
        exit: Some((Duration::ZERO, Some(code))),
        _serving: None,
    }
}

fn launcher(start: impl Fn(usize) -> FakeLaunched + Send + Sync + 'static) -> Arc<FakeLauncher> {
    Arc::new(FakeLauncher {
        launches: AtomicUsize::new(0),
        start: Box::new(start),
    })
}

fn never() -> Arc<FakeLauncher> {
    launcher(|_| panic!("this case must not launch"))
}

struct Case {
    scratch: Scratch,
    dirs: ConfigDirs,
    port: Port,
    counters: Arc<Mutex<Counters>>,
}

impl Case {
    fn new(label: &str) -> Case {
        let scratch = Scratch::new(label);
        let dirs = dirs(&scratch, SECRET);
        Case {
            scratch,
            dirs,
            port: Port::hold(),
            counters: Arc::default(),
        }
    }

    /// A case whose token file holds no token.
    fn without_token(label: &str) -> Case {
        let scratch = Scratch::new(label);
        let dirs = tokenless_dirs(&scratch);
        Case {
            scratch,
            dirs,
            port: Port::hold(),
            counters: Arc::default(),
        }
    }

    fn service(
        &self,
        reach: Reach,
        launcher: Arc<dyn Launcher>,
        timeout: Option<Duration>,
    ) -> Service {
        let mut service = Service::new(
            self.port.address,
            self.dirs.clone(),
            HelloChannel::Dev,
            BUILD,
            reach,
            launcher,
            PACE,
            Budget::new(Instant::now(), timeout),
            Arc::clone(&self.counters),
        );
        // A simulated launch must never prepare a log in the caller's
        // state directory. Process tests exercise the real private log.
        service.log = LogState::At(self.scratch.join("serve.log"));
        service
    }

    /// [`Self::service`] for a case that tests no bound.
    fn patient(&self, reach: Reach, launcher: Arc<dyn Launcher>) -> Service {
        let mut service = self.service(reach, launcher, None);
        service.pace = PATIENT;
        service
    }

    /// [`Self::patient`] with the scaled release bound, for a case where a
    /// wrong client would otherwise go on dialing for the patient one.
    fn bounded(&self, reach: Reach, launcher: Arc<dyn Launcher>) -> Service {
        let mut service = self.patient(reach, launcher);
        service.pace.release = PACE.release;
        service
    }

    fn counters(&self) -> Counters {
        self.counters.lock().unwrap().clone()
    }
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").unwrap())
}

fn reading(run: u64, done: u64) -> NotReady {
    NotReady::warming(
        WarmingPhase::Healing,
        run,
        Some(BuildStep::Content),
        done,
        Some(100),
    )
}

/// `vault_status` answering the vault warming at `run` and `done`.
fn status(run: u64, done: u64) -> Value {
    let registration = Registration::new(
        VaultName::new("notes").unwrap(),
        VaultRoot::new("/vault").unwrap(),
    );
    let trust = TrustState::warming(
        WarmingPhase::Healing,
        run,
        Some(BuildStep::Content),
        done,
        Some(100),
    );
    serde_json::to_value(StatusReport::vault(VaultStatus::new(
        registration,
        Published::state(trust),
        Drift::Inactive {},
        EngineStatus::Off {},
        EngineSection::Undelivered {},
    )))
    .unwrap()
}

fn not_ready(reading: NotReady) -> Value {
    serde_json::to_value(ErrorEnvelope::new(
        "The vault is not ready.",
        ErrorDetail::entry_not_ready(reading),
    ))
    .unwrap()
}

fn draining() -> Value {
    serde_json::to_value(ErrorEnvelope::new(
        "The host is stopping.",
        ErrorDetail::draining(),
    ))
    .unwrap()
}

async fn exchange(connection: &mut Connection) -> Result<Answer, Unanswered> {
    connection
        .exchange(
            Verb::Count,
            Bytes::from_static(b"{}"),
            Some(&vault()),
            |_, _| std::future::ready(()),
        )
        .await
}

/// [`exchange`], signalling `progressed` once the client has taken in a
/// reading that advances over its first. The client displays its first reading
/// and then only advances, so its second display is that evidence. That display
/// lasts until the request is answered, so no other check starts before then.
async fn exchange_signalling_progress(
    connection: &mut Connection,
    progressed: &tokio::sync::Notify,
) -> Result<Answer, Unanswered> {
    let mut displays = 0;
    connection
        .exchange(
            Verb::Count,
            Bytes::from_static(b"{}"),
            Some(&vault()),
            |_, _| {
                displays += 1;
                let advanced = displays == 2;
                async move {
                    if advanced {
                        progressed.notify_one();
                        std::future::pending::<()>().await;
                    }
                }
            },
        )
        .await
}

/// The precondition of every case that needs nothing to listen.
#[test]
fn a_cases_port_refuses_connections_until_it_listens() {
    let case = Case::new("norn-connect-held-port");
    let address = case.port.address;
    let connected = std::net::TcpStream::connect(address);
    assert_eq!(
        connected.map(drop).map_err(|error| error.kind()),
        Err(io::ErrorKind::ConnectionRefused)
    );
    // The standard library's bind sets `SO_REUSEADDR` on Unix.
    #[cfg(target_os = "linux")]
    assert_eq!(
        std::net::TcpListener::bind(address)
            .map(drop)
            .map_err(|error| error.kind()),
        Err(io::ErrorKind::AddrInUse)
    );
}

#[test]
fn a_ready_host_costs_one_dial_one_hello_one_dispatch_and_no_check() {
    // No check is due until long after the answer, however late a slow machine
    // delivers it.
    let pace = Pace {
        probe_after: Duration::from_secs(10),
        ..PATIENT
    };
    let case = Case::new("norn-connect-ready");
    runtime().block_on(async {
        let fake = Arc::new(Fake::new(|_, _| Reply::Answer(200, json!({"ok":true}))));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut service = case.service(Reach::Launch, never(), None);
        service.pace = pace;
        let mut connection = Connection::open(service)
            .await
            .map_err(|(_, unreached)| unreached)
            .unwrap();
        assert!(matches!(
            exchange(&mut connection).await,
            Ok(Answer::Report(_))
        ));
        assert_eq!(fake.calls("count"), 1);
        assert_eq!(fake.calls("vault_status"), 0);
    });
    let counters = case.counters();
    assert_eq!(
        (
            counters.connection_attempts,
            counters.verified_hellos,
            counters.dispatches
        ),
        (1, 1, 1)
    );
    assert_eq!(
        (counters.probe_attempts, counters.probes, counters.launches),
        (0, 0, 0)
    );
    assert!(counters.connect_to_verified_ns.is_some());
    assert_eq!(counters.bytes_sent, 2);
    assert_eq!(counters.bytes_received, br#"{"ok":true}"#.len() as u64);
}

/// Q35: a named endpoint with no host is absence, reported, never launched.
#[test]
fn connect_only_reports_absence_and_launches_nothing() {
    let case = Case::new("norn-connect-only");
    let outcome = runtime().block_on(Connection::open(case.service(
        Reach::ConnectOnly,
        never(),
        None,
    )));
    let Err((_, Unreached::Absent(failure))) = outcome else {
        panic!("not absence: {:?}", outcome.err().map(|(_, u)| u));
    };
    assert!(is_absence(&failure));
    assert_eq!(case.counters().launches, 0);
}

/// A listener that is no norn host: it accepts every connection, never
/// answers, and reports each one's byte count once its dialer closes it.
fn squat(port: &Port) -> (Serving, tokio::sync::mpsc::UnboundedReceiver<usize>) {
    use tokio::io::AsyncReadExt;
    let listener = port.listen();
    let (closed, report) = tokio::sync::mpsc::unbounded_channel();
    let serving = Serving(tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let closed = closed.clone();
            tokio::spawn(async move {
                let mut seen = Vec::new();
                let _ = stream.read_to_end(&mut seen).await;
                let _ = closed.send(seen.len());
            });
        }
    }));
    (serving, report)
}

/// With no token, a connect-only dial that something accepts knocks once,
/// sends nothing on that connection, and reports a listener it cannot
/// verify: not absence, and never a launch.
#[test]
fn no_token_with_a_held_listener_knocks_once_and_sends_nothing() {
    let case = Case::without_token("norn-connect-no-token-held");
    runtime().block_on(async {
        let (_squatting, mut closed) = squat(&case.port);
        let outcome = Connection::open(case.service(Reach::ConnectOnly, never(), None)).await;
        let Err((_, Unreached::Unverifiable)) = outcome else {
            panic!("not unverifiable: {:?}", outcome.err().map(|(_, u)| u));
        };
        let sent = tokio::time::timeout(Duration::from_secs(5), closed.recv())
            .await
            .expect("the knock's connection closes");
        assert_eq!(sent, Some(0), "the knock sent bytes");
    });
    let counters = case.counters();
    assert_eq!(counters.knocks, 1);
    assert_eq!(
        (
            counters.connection_attempts,
            counters.verified_hellos,
            counters.launches
        ),
        (0, 0, 0)
    );
}

/// A listener that never accepts or answers still ends the knock at its
/// connect, inside the connect-and-verify bound.
#[test]
fn no_token_with_a_silent_listener_ends_inside_the_verify_bound() {
    let case = Case::without_token("norn-connect-no-token-silent");
    let rt = runtime();
    // Listening and never accepted: the kernel completes the connect alone.
    let _silent = rt.block_on(async { case.port.listen() });
    let began = Instant::now();
    let outcome = rt.block_on(Connection::open(case.service(
        Reach::ConnectOnly,
        never(),
        None,
    )));
    let waited = began.elapsed();
    assert!(
        matches!(outcome, Err((_, Unreached::Unverifiable))),
        "{:?}",
        outcome.err().map(|(_, u)| u)
    );
    assert!(waited < PACE.verify, "{waited:?}");
    assert_eq!(case.counters().knocks, 1);
}

/// With no token and nothing listening, the knock is refused and the
/// outcome stays absence, with no host to verify.
#[test]
fn no_token_with_nothing_listening_stays_absence() {
    let case = Case::without_token("norn-connect-no-token-refused");
    let outcome = runtime().block_on(Connection::open(case.service(
        Reach::ConnectOnly,
        never(),
        None,
    )));
    assert!(
        matches!(outcome, Err((_, Unreached::Absent(HelloFailure::NoToken)))),
        "{:?}",
        outcome.err().map(|(_, u)| u)
    );
    let counters = case.counters();
    assert_eq!((counters.knocks, counters.launches), (1, 0));
}

/// A reach that may launch never knocks: with no token it launches, as
/// before, even where something holds the port.
#[test]
fn a_launching_reach_with_no_token_launches_without_knocking() {
    let case = Case::without_token("norn-connect-no-token-launch");
    runtime().block_on(async {
        let (_squatting, _closed) = squat(&case.port);
        let outcome =
            Connection::open(case.service(Reach::Launch, launcher(|_| exits(CHANNEL_HELD)), None))
                .await;
        assert!(matches!(
            outcome,
            Err((_, Unreached::Launch(LaunchFailure::ChannelHeld)))
        ));
    });
    let counters = case.counters();
    assert_eq!((counters.knocks, counters.launches), (0, 1));
}

/// A listener that fails verification is not absence: nothing launches and
/// the failure keeps its words.
#[test]
fn a_verification_failure_is_reported_and_launches_nothing() {
    let case = Case::new("norn-connect-unverified");
    runtime().block_on(async {
        let mut fake = Fake::new(|_, _| Reply::Answer(200, json!({})));
        fake.secret = b"another secret".to_vec();
        let _serving = serve(Arc::new(fake), &case.port);
        for reach in [Reach::Launch, Reach::BridgeReconnect { launch: true }] {
            let outcome = Connection::open(case.service(reach, never(), None)).await;
            assert!(matches!(
                outcome,
                Err((_, Unreached::Failed(HelloFailure::Verification { .. })))
            ));
        }
    });
    assert_eq!(case.counters().launches, 0);
}

/// No host: one launch, dialed until it listens.
#[test]
fn absence_launches_once_and_dials_until_the_host_listens() {
    let case = Case::new("norn-connect-launch");
    let port = case.port.clone();
    runtime().block_on(async move {
        let launcher = launcher(move |_| {
            let slot = Arc::new(Mutex::new(None));
            let held = Arc::clone(&slot);
            let port = port.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                let fake = Fake::new(|_, _| Reply::Answer(200, json!({})));
                *held.lock().unwrap() = Some(serve(Arc::new(fake), &port));
            });
            FakeLaunched {
                _serving: Some(slot),
                ..running()
            }
        });
        let launched = Arc::clone(&launcher);
        let opened = Connection::open(case.service(Reach::Launch, launched, None)).await;
        assert!(opened.is_ok());
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
        let counters = case.counters();
        assert!(counters.connection_attempts > 1, "{counters:?}");
        assert_eq!(counters.verified_hellos, 1);
        drop(opened);
    });
}

/// A launch that loses its race (exit 10) dials the winner, launching no more.
#[test]
fn a_lost_launch_race_dials_the_winner_without_launching_again() {
    let case = Case::new("norn-connect-race");
    let port = case.port.clone();
    runtime().block_on(async move {
        let winner: Arc<Mutex<Option<Serving>>> = Arc::default();
        let held = Arc::clone(&winner);
        let launcher = launcher(move |_| {
            // Another client's host wins the lock and listens; this start
            // sees it and exits 10.
            *held.lock().unwrap() = Some(serve(
                Arc::new(Fake::new(|_, _| Reply::Answer(200, json!({})))),
                &port,
            ));
            exits(HOST_SERVES)
        });
        let launched = Arc::clone(&launcher);
        assert!(
            Connection::open(case.service(Reach::Launch, launched, None))
                .await
                .is_ok()
        );
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    });
}

/// A held channel with nothing verified (11) and a refused start report
/// themselves; a start that never listens is bounded by the launch bound,
/// which a lost race never renews.
#[test]
fn a_launch_that_fails_reports_how_within_its_bound() {
    let rt = runtime();
    for (code, expected) in [(CHANNEL_HELD, "held"), (1, "refused")] {
        let case = Case::new("norn-connect-launch-fails");
        let outcome = rt.block_on(Connection::open(case.service(
            Reach::Launch,
            launcher(move |_| exits(code)),
            None,
        )));
        match (outcome.err().map(|(_, u)| u), expected) {
            (Some(Unreached::Launch(LaunchFailure::ChannelHeld)), "held") => {}
            (Some(Unreached::Launch(LaunchFailure::Refused(Some(1)))), "refused") => {}
            (other, _) => panic!("{code}: {other:?}"),
        }
    }
    // Every launch exits 0 at once and nothing listens: at most LAUNCHES.
    let case = Case::new("norn-connect-launch-bound");
    let launcher = launcher(|_| exits(0));
    let launched: Arc<dyn Launcher> = Arc::clone(&launcher) as _;
    let began = Instant::now();
    let outcome = rt.block_on(Connection::open(case.service(
        Reach::Launch,
        launched,
        None,
    )));
    let waited = began.elapsed();
    assert!(
        matches!(
            outcome,
            Err((_, Unreached::Launch(LaunchFailure::NotListening)))
        ),
        "{:?} after {waited:?}",
        outcome.err().map(|(_, u)| u)
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), LAUNCHES as usize);
    // A start that runs and never listens ends at the launch bound.
    let case = Case::new("norn-connect-launch-silent");
    let began = Instant::now();
    let outcome = rt.block_on(Connection::open(case.service(
        Reach::Launch,
        launcher_running(),
        None,
    )));
    let waited = began.elapsed();
    assert!(
        matches!(
            outcome,
            Err((_, Unreached::Launch(LaunchFailure::NotListening)))
        ),
        "{:?} after {waited:?}",
        outcome.err().map(|(_, u)| u)
    );
    assert!(
        waited >= PACE.launch && waited < PACE.launch * 2,
        "{waited:?}"
    );
}

fn launcher_running() -> Arc<FakeLauncher> {
    launcher(|_| running())
}

/// The launch bound can end a dial the started host accepted and never
/// answered. That is the launch failing, whatever the dial was waiting for. A
/// dial that ends at its own bound is still a verification that timed out, also
/// where the client was held past the launch bound before it could say so.
#[test]
fn a_launch_bound_that_ends_a_dial_is_the_launch_failing() {
    // The two bounds of a case are far apart, so a slow machine cannot change
    // which of them ends the dial.
    for (verify, launch, held, launch_failed) in [
        (PATIENT.verify, PACE.launch, false, true),
        (PACE.verify, PATIENT.verify, false, false),
        (PACE.verify, Duration::from_secs(4), true, false),
    ] {
        let case = Case::new("norn-connect-launch-mute");
        let port = case.port.clone();
        let outcome = runtime().block_on(async move {
            let mute = Arc::new(Mutex::new(None));
            let listening = Arc::clone(&mute);
            let launcher = launcher(move |_| {
                *listening.lock().unwrap() = Some(squat(&port));
                if held {
                    // The runtime's one thread stands still from the middle of
                    // the dial until the launch bound has passed.
                    tokio::spawn(async move {
                        tokio::time::sleep(PACE.verify / 2).await;
                        std::thread::sleep(launch);
                    });
                }
                running()
            });
            let mut service = case.service(Reach::Launch, launcher, None);
            service.pace.verify = verify;
            service.pace.launch = launch;
            Connection::open(service).await.err().map(|(_, u)| u)
        });
        match (outcome, launch_failed) {
            (Some(Unreached::Launch(LaunchFailure::NotListening)), true) => {}
            (Some(Unreached::VerifyTimeout), false) => {}
            (other, _) => panic!("verify bound {verify:?}, held {held}: {other:?}"),
        }
    }
}

/// The `--timeout` cuts a launch short, reported as the deadline.
#[test]
fn the_timeout_bounds_a_launch() {
    let case = Case::new("norn-connect-launch-timeout");
    let began = Instant::now();
    let outcome = runtime().block_on(Connection::open(case.service(
        Reach::Launch,
        launcher_running(),
        Some(Duration::from_millis(120)),
    )));
    assert!(matches!(outcome, Err((_, Unreached::Deadline))));
    let waited = began.elapsed();
    assert!(
        waited >= Duration::from_millis(120) && waited < Duration::from_millis(400),
        "{waited:?}"
    );
}

/// A draining predecessor is waited out, then replaced by a launch.
#[test]
fn a_draining_host_is_waited_out_then_replaced() {
    let case = Case::new("norn-connect-draining");
    let port = case.port.clone();
    runtime().block_on(async move {
        let old = Fake::new(|_, _| Reply::Answer(200, json!({})));
        *old.state.lock().unwrap() = HelloState::Draining;
        let draining = serve(Arc::new(old), &port);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            drop(draining);
        });
        let next: Arc<Mutex<Option<Serving>>> = Arc::default();
        let held = Arc::clone(&next);
        let replacement = port.clone();
        let launcher = launcher(move |_| {
            *held.lock().unwrap() = Some(serve(
                Arc::new(Fake::new(|_, _| Reply::Answer(200, json!({})))),
                &replacement,
            ));
            running()
        });
        let launched = Arc::clone(&launcher);
        assert!(
            Connection::open(case.service(Reach::Launch, launched, None))
                .await
                .is_ok()
        );
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
        // Connect-only does not wait one out.
        let still = Fake::new(|_, _| Reply::Answer(200, json!({})));
        *still.state.lock().unwrap() = HelloState::Draining;
        drop(next.lock().unwrap().take());
        tokio::time::sleep(Duration::from_millis(10)).await;
        let _serving = serve(Arc::new(still), &port);
        assert!(matches!(
            Connection::open(case.service(Reach::ConnectOnly, never(), None)).await,
            Err((_, Unreached::Draining))
        ));
    });
}

/// A launcher whose host answers every request, kept serving in `held`.
fn replacing(port: &Port, held: &Arc<Mutex<Option<Serving>>>) -> Arc<FakeLauncher> {
    let (port, held) = (port.clone(), Arc::clone(held));
    launcher(move |_| {
        let next = Fake::new(|_, _| Reply::Answer(200, json!({})));
        *held.lock().unwrap() = Some(serve(Arc::new(next), &port));
        running()
    })
}

/// A verified host that said it is draining may lose a later connection as its
/// listener closes. The client dials again and launches once the host is gone,
/// whichever answer told it of the drain.
#[test]
fn a_connection_a_draining_host_loses_is_dialed_again() {
    // The hello says it.
    let case = Case::new("norn-connect-draining-lost");
    runtime().block_on(async {
        let old = Arc::new(Fake::losing(2));
        *old.state.lock().unwrap() = HelloState::Draining;
        let _old = serve(Arc::clone(&old), &case.port);
        let held = Arc::default();
        let next = replacing(&case.port, &held);
        let opened = Connection::open(case.patient(Reach::Launch, next.clone())).await;
        assert!(opened.is_ok(), "{:?}", opened.err().map(|(_, why)| why));
        assert_eq!((old.lost(), next.launches.load(Ordering::SeqCst)), (2, 1));
    });

    // The refusal of a request says it.
    let case = Case::new("norn-connect-refused-lost");
    runtime().block_on(async {
        let old = Arc::new(Fake::losing(2));
        let _old = serve(Arc::clone(&old), &case.port);
        let held = Arc::default();
        let next = replacing(&case.port, &held);
        let Ok(mut connection) = Connection::open(case.patient(Reach::Launch, next.clone())).await
        else {
            panic!("the host serves until it is asked");
        };
        let answer = exchange(&mut connection).await;
        assert!(matches!(answer, Ok(Answer::Report(_))), "{answer:?}");
        assert_eq!((old.lost(), next.launches.load(Ordering::SeqCst)), (2, 1));
    });

    // The refusal of this client's drain request says it, because another
    // client's came first. A host that does not answer may be draining too.
    for says in [DrainSays::AlreadyDraining, DrainSays::Nothing] {
        let case = Case::new("norn-connect-drain-asked-lost");
        runtime().block_on(async {
            let mut old = Fake::losing(2);
            old.build = "0.0.0+older";
            old.drain_answer = says;
            let old = Arc::new(old);
            let _old = serve(Arc::clone(&old), &case.port);
            let held = Arc::default();
            let next = replacing(&case.port, &held);
            let opened = Connection::open(case.patient(Reach::Launch, next.clone())).await;
            assert!(opened.is_ok(), "{:?}", opened.err().map(|(_, why)| why));
            assert_eq!((old.lost(), next.launches.load(Ordering::SeqCst)), (2, 1));
            assert_eq!(old.drains.load(Ordering::SeqCst), 1);
        });
    }
}

/// A draining host met after a dial found nothing listening has a release bound
/// of its own. The first one here is gone at once, and the host launched in its
/// place listens only after that bound would have passed. It is draining too,
/// and is waited out.
#[test]
fn a_later_draining_host_is_waited_out_from_when_it_is_met() {
    for asked_to_drain in [false, true] {
        let case = Case::new("norn-connect-draining-twice");
        runtime().block_on(async {
            let mut old = Fake::losing(0);
            if asked_to_drain {
                old.build = "0.0.0+older";
            }
            let _old = serve(Arc::new(old), &case.port);
            let held: Arc<Mutex<Option<Serving>>> = Arc::default();
            let next = {
                let (port, held) = (case.port.clone(), Arc::clone(&held));
                launcher(move |_| {
                    let (port, held) = (port.clone(), Arc::clone(&held));
                    tokio::spawn(async move {
                        tokio::time::sleep(PACE.release + Duration::from_millis(100)).await;
                        let later = Fake::new(|_, _| Reply::Answer(200, json!({})));
                        later.draining_hellos.store(1, Ordering::SeqCst);
                        *held.lock().unwrap() = Some(serve(Arc::new(later), &port));
                    });
                    running()
                })
            };
            let opened = Connection::open(case.bounded(Reach::Launch, next.clone())).await;
            let mut connection = match opened {
                Ok(connection) => connection,
                Err((_, unreached)) => panic!("asked to drain {asked_to_drain}: {unreached:?}"),
            };
            let answer = exchange(&mut connection).await;
            assert!(
                matches!(answer, Ok(Answer::Report(_))),
                "asked to drain {asked_to_drain}: {answer:?}"
            );
            assert_eq!(next.launches.load(Ordering::SeqCst), 1);
        });
    }
}

/// A listener that keeps losing connections after the drain was seen is given
/// up on at the release bound, as the failure it is, and nothing is launched.
#[test]
fn connections_lost_past_the_release_bound_are_a_failure() {
    let case = Case::new("norn-connect-draining-never-gone");
    runtime().block_on(async {
        let old = Arc::new(Fake::losing(usize::MAX));
        *old.state.lock().unwrap() = HelloState::Draining;
        let _old = serve(Arc::clone(&old), &case.port);
        let mut service = case.bounded(Reach::Launch, never());
        // Only the release bound may end the wait, never this.
        service.budget = Budget::new(Instant::now(), Some(Duration::from_secs(10)));
        let began = Instant::now();
        let Err((_, unreached)) = Connection::open(service).await else {
            panic!("nothing verified serves");
        };
        assert!(
            matches!(unreached, Unreached::Failed(HelloFailure::Exchange { .. })),
            "{unreached:?}"
        );
        // The client went on dialing until the bound.
        assert!(began.elapsed() >= PACE.release);
        assert!(old.lost() > 0);
    });
}

/// A listener that accepts a connection and fails its hello is a failure at
/// the first such dial wherever no verified host is being waited out: at first
/// contact, after a host that was serving, and once the drained host is gone.
#[test]
fn a_lost_hello_outside_a_drain_wait_is_a_failure_at_once() {
    fn lost_once(unreached: &Unreached, host: &Fake) {
        assert!(
            matches!(unreached, Unreached::Failed(HelloFailure::Exchange { .. })),
            "{unreached:?}"
        );
        assert_eq!(host.lost(), 1);
    }
    fn losing_from(after: usize) -> Arc<Fake> {
        let mut host = Fake::losing(usize::MAX);
        host.loses = Some(Loses {
            after,
            count: usize::MAX,
        });
        Arc::new(host)
    }

    let case = Case::new("norn-connect-first-lost");
    runtime().block_on(async {
        let host = losing_from(0);
        let _serving = serve(Arc::clone(&host), &case.port);
        let Err((_, unreached)) = Connection::open(case.bounded(Reach::Launch, never())).await
        else {
            panic!("no hello was answered");
        };
        lost_once(&unreached, &host);
    });

    let case = Case::new("norn-connect-serving-lost");
    runtime().block_on(async {
        let host = losing_from(1);
        let _serving = serve(Arc::clone(&host), &case.port);
        let mut service = case.bounded(Reach::Launch, never());
        assert!(service.verified().await.is_ok());
        let unreached = service.verified().await.unwrap_err();
        lost_once(&unreached, &host);
    });

    let case = Case::new("norn-connect-launched-lost");
    runtime().block_on(async {
        let old = Arc::new(Fake::losing(1));
        *old.state.lock().unwrap() = HelloState::Draining;
        let _old = serve(Arc::clone(&old), &case.port);
        let launched = losing_from(0);
        let held: Arc<Mutex<Option<Serving>>> = Arc::default();
        let next = {
            let (launched, port) = (Arc::clone(&launched), case.port.clone());
            launcher(move |_| {
                *held.lock().unwrap() = Some(serve(Arc::clone(&launched), &port));
                running()
            })
        };
        let Err((_, unreached)) = Connection::open(case.patient(Reach::Launch, next)).await else {
            panic!("the launched host answers no hello");
        };
        assert_eq!(old.lost(), 1);
        lost_once(&unreached, &launched);
    });
}

/// A stale auto-launched host is asked to drain once and replaced; an
/// explicit one of another build is never displaced.
#[test]
fn a_stale_auto_host_is_replaced_and_an_explicit_one_never() {
    let case = Case::new("norn-connect-stale");
    let port = case.port.clone();
    runtime().block_on(async move {
        let mut stale = Fake::new(|_, _| Reply::Answer(200, json!({})));
        stale.build = "0.0.0+older";
        stale.stop_after_drain = Some(Duration::from_millis(30));
        let stale = Arc::new(stale);
        let _old = serve(Arc::clone(&stale), &port);
        let next: Arc<Mutex<Option<Serving>>> = Arc::default();
        let held = Arc::clone(&next);
        let launcher = launcher(move |_| {
            *held.lock().unwrap() = Some(serve(
                Arc::new(Fake::new(|_, _| Reply::Answer(200, json!({})))),
                &port,
            ));
            running()
        });
        let launched = Arc::clone(&launcher);
        assert!(
            Connection::open(case.service(Reach::Launch, launched, None))
                .await
                .is_ok()
        );
        assert_eq!(stale.drains.load(Ordering::SeqCst), 1);
        assert_eq!(case.counters().drains, 1);
    });

    let case = Case::new("norn-connect-explicit");
    runtime().block_on(async {
        let mut explicit = Fake::new(|_, _| Reply::Answer(200, json!({})));
        explicit.build = "0.0.0+older";
        explicit.launch = HelloLaunch::Explicit;
        let explicit = Arc::new(explicit);
        let _serving = serve(Arc::clone(&explicit), &case.port);
        let outcome = Connection::open(case.service(Reach::Launch, never(), None)).await;
        assert!(matches!(
            outcome,
            Err((_, Unreached::Mismatch { explicit: true, .. }))
        ));
        assert_eq!(explicit.drains.load(Ordering::SeqCst), 0);
    });
}

/// A different build is a mismatch on every bridge reconnect, even if
/// that host has already started to drain on its own.
#[test]
fn a_bridge_reconnect_stops_at_the_verified_mismatch() {
    let case = Case::new("norn-connect-replacement");
    runtime().block_on(async {
        let mut host = Fake::new(|_, _| Reply::Answer(200, json!({})));
        host.build = "0.0.0+replacement";
        let host = Arc::new(host);
        let _serving = serve(Arc::clone(&host), &case.port);
        for state in [HelloState::Serving, HelloState::Draining] {
            *host.state.lock().unwrap() = state;
            for launch in [true, false] {
                let reach = Reach::BridgeReconnect { launch };
                let outcome = Connection::open(case.service(reach, never(), None)).await;
                assert!(
                    matches!(
                        outcome,
                        Err((_, Unreached::BridgeMismatch(build))) if build == host.build
                    ),
                    "{state:?}, {reach:?}"
                );
            }
        }
        assert_eq!(host.drains.load(Ordering::SeqCst), 0);
        assert!(host.requests.lock().unwrap().is_empty());
    });
    let counters = case.counters();
    assert_eq!(counters.verified_hellos, 4);
    assert_eq!(counters.drains, 0);
}

/// `serve/draining` (an idle exit's race) is evidence nothing ran: the
/// request goes to the next host, once.
#[test]
fn a_draining_refusal_sends_the_request_to_the_next_host() {
    let case = Case::new("norn-connect-idle-exit");
    runtime().block_on(async {
        // One listener plays both hosts. The second hello verifies the
        // replacement, so no timer has to guess when the refusal arrived.
        let fake = Arc::new(Fake::new(|_, call| match call {
            1 => Reply::Answer(503, draining()),
            _ => Reply::Answer(200, json!({"next":true})),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, u)| u)
            .unwrap();
        let answer = exchange(&mut connection).await;
        assert!(matches!(answer, Ok(Answer::Report(_))), "{answer:?}");
        assert_eq!(fake.calls("count"), 2);
    });
    let counters = case.counters();
    assert_eq!(counters.verified_hellos, 2);
    assert_eq!((counters.dispatches, counters.draining_redials), (2, 1));
}

/// A `Warming` refusal is sent again only after the vault progressed
/// during that attempt.
#[test]
fn a_warming_refusal_is_sent_again_only_after_progress() {
    // Progress: checks see the count advance; the second send answers. The
    // refusal reads higher than any check, so a check after it shows nothing:
    // it waits until the client has taken in the advance.
    let case = Case::new("norn-connect-warming-progress");
    runtime().block_on(async {
        let progressed = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&progressed);
        let fake = Arc::new(Fake::new(move |verb, call| match verb {
            "count" if call == 1 => {
                Reply::AnswerAfter(Arc::clone(&signal), 503, not_ready(reading(1, 50)))
            }
            "count" => Reply::Answer(200, json!({})),
            _ => Reply::Answer(200, status(1, 10 + call as u64)),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut service = case.service(Reach::Launch, never(), None);
        service.pace = PATIENT;
        let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
        let answer = exchange_signalling_progress(&mut connection, &progressed).await;
        assert!(matches!(answer, Ok(Answer::Report(_))), "{answer:?}");
        assert_eq!(fake.calls("count"), 2);
        assert!(fake.calls("vault_status") >= 2);
    });
    let counters = case.counters();
    assert_eq!((counters.dispatches, counters.warming_retries), (2, 1));
    // Checks ride their own verified connection, counted apart.
    assert_eq!(
        (counters.connection_attempts, counters.verified_hellos),
        (1, 1)
    );
    assert_eq!(counters.probe_hellos, 1);

    // No progress: every check repeats one reading, so the refusal stands. A
    // repeat displays nothing, but checks run one at a time: once a third
    // arrives, the client has taken in the second.
    let case = Case::new("norn-connect-warming-flat");
    runtime().block_on(async {
        let repeated = Arc::new(tokio::sync::Notify::new());
        let fake = Arc::new(Fake::new(move |verb, call| match verb {
            "count" if call == 1 => {
                Reply::AnswerAfter(Arc::clone(&repeated), 503, not_ready(reading(1, 10)))
            }
            "count" => Reply::Answer(200, json!({})),
            _ => {
                if call == 3 {
                    repeated.notify_one();
                }
                Reply::Answer(200, status(1, 10))
            }
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut service = case.service(Reach::Launch, never(), None);
        service.pace = PATIENT;
        let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
        let answer = exchange(&mut connection).await;
        assert!(matches!(answer, Ok(Answer::Refused(_))), "{answer:?}");
        assert_eq!(fake.calls("count"), 1);
        assert!(fake.calls("vault_status") >= 3);
    });
    assert_eq!(case.counters().warming_retries, 0);
}

/// A request with no progress for the stall interval is given up as in
/// flight; one whose vault keeps advancing outlives it.
#[test]
fn the_stall_interval_ends_a_flat_wait_and_progress_extends_it() {
    let case = Case::new("norn-connect-stall");
    let began = Instant::now();
    let outcome = runtime().block_on(async {
        let fake = Arc::new(Fake::new(|verb, _| match verb {
            "count" => Reply::Hang,
            _ => Reply::Answer(200, status(1, 10)),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, u)| u)
            .unwrap();
        let outcome = exchange(&mut connection).await;
        assert_eq!(fake.calls("count"), 1);
        outcome
    });
    let waited = began.elapsed();
    assert!(
        matches!(outcome, Err(Unanswered::InFlight(Cut::Stalled, Some(_)))),
        "{outcome:?}"
    );
    assert!(
        waited >= PACE.stall && waited < PACE.stall * 2,
        "{waited:?}"
    );

    let case = Case::new("norn-connect-progressing");
    let began = Instant::now();
    runtime().block_on(async {
        let fake = Arc::new(Fake::new(|verb, call| match verb {
            "count" => Reply::After(PACE.stall * 2, 200, json!({})),
            _ => Reply::Answer(200, status(1, call as u64)),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, u)| u)
            .unwrap();
        assert!(matches!(
            exchange(&mut connection).await,
            Ok(Answer::Report(_))
        ));
    });
    assert!(began.elapsed() >= PACE.stall * 2);
}

/// The `--timeout` is a hard deadline: progress does not extend it.
#[test]
fn the_timeout_ends_a_pending_request_even_while_it_progresses() {
    let case = Case::new("norn-connect-deadline");
    let began = Instant::now();
    let outcome = runtime().block_on(async {
        let fake = Arc::new(Fake::new(|verb, call| match verb {
            "count" => Reply::Hang,
            _ => Reply::Answer(200, status(1, call as u64)),
        }));
        let _serving = serve(fake, &case.port);
        let mut connection = Connection::open(case.service(
            Reach::Launch,
            never(),
            Some(Duration::from_millis(150)),
        ))
        .await
        .map_err(|(_, u)| u)
        .unwrap();
        exchange(&mut connection).await
    });
    assert!(
        matches!(outcome, Err(Unanswered::InFlight(Cut::Deadline, _))),
        "{outcome:?}"
    );
    let waited = began.elapsed();
    assert!(
        waited >= Duration::from_millis(150) && waited < Duration::from_millis(400),
        "{waited:?}"
    );
}

/// A connection lost with the request in flight is an unknown outcome and
/// is never sent again.
#[test]
fn a_lost_connection_is_never_sent_again() {
    let case = Case::new("norn-connect-lost");
    runtime().block_on(async {
        let fake = Arc::new(Fake::new(|_, _| Reply::Close));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, u)| u)
            .unwrap();
        let outcome = exchange(&mut connection).await;
        assert!(
            matches!(outcome, Err(Unanswered::InFlight(Cut::Lost(_), _))),
            "{outcome:?}"
        );
        assert_eq!(fake.calls("count"), 1);
    });
    assert_eq!(case.counters().dispatches, 1);
}

#[test]
fn an_unattached_refusal_is_not_retried_even_after_a_progress_probe() {
    let case = Case::new("norn-connect-unattached");
    runtime().block_on(async {
        let progressed = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&progressed);
        let fake = Arc::new(Fake::new(move |verb, call| match verb {
            "count" if call == 1 => {
                Reply::AnswerAfter(Arc::clone(&signal), 503, not_ready(NotReady::unattached()))
            }
            "count" => Reply::Answer(200, json!({})),
            _ => Reply::Answer(200, status(1, call as u64)),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut service = case.service(Reach::Launch, never(), None);
        service.pace = PATIENT;
        let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
        let result = exchange_signalling_progress(&mut connection, &progressed).await;
        assert!(fake.calls("vault_status") >= 2);
        assert_eq!(fake.calls("count"), 1, "{result:?}");
        assert!(matches!(result, Ok(Answer::Refused(_))));
    });
}

#[test]
fn an_expired_budget_sends_no_new_request_on_an_open_connection() {
    let case = Case::new("norn-connect-expired");
    runtime().block_on(async {
        let fake = Arc::new(Fake::new(|_, _| Reply::Answer(200, json!({}))));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, u)| u)
            .unwrap();
        connection.service.budget = Budget::new(Instant::now(), Some(Duration::ZERO));
        let answer = exchange(&mut connection).await;
        assert!(
            matches!(answer, Err(Unanswered::NotSent(Unreached::Deadline))),
            "{answer:?}"
        );
        assert_eq!(case.counters().dispatches, 0);
    });
}

/// A short host window can return Warming before the first probe. Its
/// count is only a baseline. A second observation must justify a resend.
///
/// A first reply slower than the client's first check would let that check set
/// the baseline instead. So the fake leaves unanswered every check that reaches
/// it before it has sent the refusal. The client drops that check when the
/// refusal arrives and asks again.
#[test]
fn an_early_warming_refusal_waits_for_evidence_before_resending() {
    for (label, next, retry) in [
        ("advance", status(7, 11), true),
        ("flat", status(7, 10), false),
        ("restart", status(8, 11), false),
        (
            "ready",
            {
                let mut value = status(7, 10);
                value["status"]["published"]["state"] = json!({"state":"ready"});
                value
            },
            true,
        ),
    ] {
        let case = Case::new(&format!("norn-short-window-{label}"));
        runtime().block_on(async {
            let refused = AtomicBool::new(false);
            let answered = Arc::new(AtomicUsize::new(0));
            let checks = Arc::clone(&answered);
            let fake = Arc::new(Fake::new(move |verb, call| match verb {
                "count" if call == 1 => {
                    refused.store(true, Ordering::SeqCst);
                    Reply::Answer(503, not_ready(reading(7, 10)))
                }
                "count" => Reply::Answer(200, json!({})),
                _ if !refused.load(Ordering::SeqCst) => Reply::Hang,
                _ => {
                    checks.fetch_add(1, Ordering::SeqCst);
                    Reply::Answer(200, next.clone())
                }
            }));
            let _serving = serve(Arc::clone(&fake), &case.port);
            let mut service = case.service(Reach::Launch, never(), None);
            service.pace = PATIENT;
            let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
            let result = exchange(&mut connection).await;
            assert!(answered.load(Ordering::SeqCst) >= 1, "{label}: {result:?}");
            assert_eq!(
                fake.calls("count"),
                if retry { 2 } else { 1 },
                "{label}: {result:?}"
            );
            assert_eq!(
                matches!(result, Ok(Answer::Report(_))),
                retry,
                "{label}: {result:?}"
            );
        });
    }
}

/// The fake has five seconds to return the refusal. The first check is due
/// five seconds after the deadline, so the client should return the refusal
/// without waiting for either timer.
#[test]
fn an_early_warming_refusal_cannot_renew_the_hard_deadline() {
    let pace = Pace {
        probe_after: Duration::from_secs(10),
        ..PATIENT
    };
    let case = Case::new("norn-short-window-budget");
    runtime().block_on(async {
        let fake = Arc::new(Fake::new(|verb, _| match verb {
            "count" => Reply::Answer(503, not_ready(reading(7, 10))),
            _ => Reply::Answer(200, status(7, 11)),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut service = case.service(Reach::Launch, never(), None);
        service.pace = pace;
        let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
        let budget = Budget::new(Instant::now(), Some(pace.probe_after / 2));
        connection.service.budget = budget;
        let result = exchange(&mut connection).await;
        assert!(!budget.expired(Instant::now()), "{result:?}");
        assert_eq!(connection.service.budget.deadline(), budget.deadline());
        assert!(matches!(result, Ok(Answer::Refused(_))), "{result:?}");
        assert_eq!(fake.calls("count"), 1);
        assert_eq!(fake.calls("vault_status"), 0);
    });
}

#[test]
fn a_redial_that_outlasts_the_stall_interval_never_resends() {
    let case = Case::new("norn-connect-redial-stall");
    runtime().block_on(async {
        let fake = Arc::new(Fake::new(|_, call| match call {
            1 => Reply::Answer(503, draining()),
            _ => Reply::Answer(200, json!({})),
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut service = case.service(Reach::Launch, never(), None);
        service.pace.stall = Duration::from_millis(80);
        let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
        *fake.state.lock().unwrap() = HelloState::Draining;
        let (answer, ()) = tokio::join!(exchange(&mut connection), async {
            tokio::time::sleep(Duration::from_millis(180)).await;
            *fake.state.lock().unwrap() = HelloState::Serving;
        });
        assert!(matches!(answer, Err(Unanswered::NotSent(_))), "{answer:?}");
        assert_eq!(case.counters().dispatches, 1);
    });
}

#[test]
fn a_redial_takes_a_fresh_warming_baseline() {
    for delay in COUNT_DELAYS {
        let case = Case::new("norn-connect-new-run");
        runtime().block_on(async {
            // Only an advance in the serving host's own run licenses another
            // attempt. Any number of checks may run, so every check advances.
            // Checks report the second host's run once the second count, which
            // the first host refuses as draining, has arrived. That refusal
            // and the second host's own are answered at once: a check between
            // them would hand the client the fresh baseline that it must take
            // from the refusal itself.
            let counts = AtomicUsize::new(0);
            let fake = Arc::new(Fake::new(move |verb, call| {
                if verb == "vault_status" {
                    let done = call as u64;
                    return Reply::Answer(
                        200,
                        match counts.load(Ordering::SeqCst) {
                            0 | 1 => status(7, 50 + done),
                            _ => status(8, 2 + done),
                        },
                    );
                }
                counts.store(call, Ordering::SeqCst);
                match call {
                    1 => Reply::After(delay, 503, not_ready(reading(7, 50))),
                    2 => Reply::Answer(503, draining()),
                    3 => Reply::Answer(503, not_ready(reading(8, 2))),
                    _ => Reply::After(delay, 200, json!({})),
                }
            }));
            let _serving = serve(Arc::clone(&fake), &case.port);
            let mut service = case.service(Reach::Launch, never(), None);
            service.pace = PATIENT;
            let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
            let answer = exchange(&mut connection).await;
            assert!(
                matches!(answer, Ok(Answer::Report(_))),
                "{delay:?}: {answer:?}"
            );
            assert_eq!(fake.calls("count"), 4, "{delay:?}");
            assert!(fake.calls("vault_status") >= 2, "{delay:?}");
            assert_eq!(case.counters().warming_retries, 2, "{delay:?}");
        });
    }
}

#[test]
fn a_stall_while_redialing_reports_the_last_reading() {
    let case = Case::new("norn-connect-stalled-reading");
    runtime().block_on(async {
        // Hold the count until the client has seen the reading on its
        // probe connection, regardless of which connection runs first.
        let observed = Arc::new(tokio::sync::Notify::new());
        let signal = Arc::clone(&observed);
        let fake = Arc::new(Fake::new(move |verb, _| match verb {
            "count" => Reply::DrainAfter(Arc::clone(&signal)),
            "vault_status" => Reply::Answer(200, status(7, 51)),
            _ => panic!("unexpected request: {verb}"),
        }));
        let _serving = serve(fake, &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, u)| u)
            .unwrap();
        let answer = connection
            .exchange(
                Verb::Count,
                Bytes::from_static(b"{}"),
                Some(&vault()),
                |_, _| {
                    observed.notify_one();
                    std::future::ready(())
                },
            )
            .await;
        let Err(Unanswered::NotSent(Unreached::Stalled(last))) = answer else {
            panic!("expected a stall before resending, got {answer:?}");
        };
        assert_eq!(last, Some(reading(7, 51)));
        assert_eq!(case.counters().draining_redials, 1);
    });
}

/// A redial retains the original precondition. Even a successful probe for
/// the same name on a different root cannot authorize another warming retry.
#[test]
fn a_redial_and_its_progress_checks_keep_the_resolved_registration() {
    for (same, delay) in [false, true]
        .into_iter()
        .flat_map(|same| COUNT_DELAYS.map(|delay| (same, delay)))
    {
        let case = Case::new("norn-connect-selected");
        runtime().block_on(async {
            // Every check advances, so only the root decides the retry,
            // however many checks run.
            let fake = Arc::new(Fake::new(move |verb, call| match (verb, call) {
                ("count", 1) => Reply::After(delay, 503, draining()),
                ("count", 2) => Reply::After(delay, 503, not_ready(reading(7, 50))),
                ("vault_status", _) => Reply::Answer(200, status(7, 50 + call as u64)),
                ("count", 3) => Reply::After(delay, 200, json!({})),
                _ => panic!("unexpected request: {verb}"),
            }));
            let _serving = serve(Arc::clone(&fake), &case.port);
            let mut service = case.service(Reach::Launch, never(), None);
            service.pace = PATIENT;
            let mut connection = Connection::open(service).await.map_err(|(_, u)| u).unwrap();
            let root = if same { "/vault" } else { "/original" };
            let address = VaultAddress::resolved(Registration::new(
                VaultName::new("notes").unwrap(),
                VaultRoot::new(root).unwrap(),
            ));
            let body = serde_json::to_vec(&norn_wire::CountParams::new(address.clone())).unwrap();
            let answer = connection
                .exchange(Verb::Count, Bytes::from(body), Some(&address), |_, _| {
                    std::future::ready(())
                })
                .await;
            if same {
                assert!(
                    matches!(answer, Ok(Answer::Report(_))),
                    "{delay:?}: {answer:?}"
                );
            } else {
                let Ok(Answer::Refused(refusal)) = answer else {
                    panic!("the replacement authorized a retry: {delay:?}: {answer:?}")
                };
                assert_eq!(refusal.code(), &ReasonCode::HostEntryNotReady);
            }
            assert_eq!(fake.calls("count"), if same { 3 } else { 2 });
            assert!(fake.calls("vault_status") >= 1);
            assert_eq!(case.counters().verified_hellos, 2);
            for (verb, body) in fake.requests.lock().unwrap().iter() {
                let value: Value = serde_json::from_slice(body).unwrap();
                assert_eq!(value["vault"], json!(address), "{verb}");
            }
        });
    }
}

/// A stopped worker's 503 is not the pre-admission draining refusal, even
/// for a resolved plan. Reissuing either kind of plan could undo a revert.
#[test]
fn worker_loss_never_repeats_an_authored_or_resolved_plan() {
    use norn_wire::{
        ApplyMode, ApplyParams, AuthoredPlan, PlanDocument, ResolvedPlan, RootIdentity,
    };
    let case = Case::new("norn-connect-worker-loss");
    runtime().block_on(async {
        let resolved = ResolvedPlan::new(
            vault(),
            RootIdentity::from_device_and_inode(1, 2),
            vec![],
            vec![],
            vec![],
        );
        let planned = resolved.clone();
        let fake = Arc::new(Fake::new(move |_, call| {
            let detail = if call == 1 {
                ErrorDetail::outcome_unknown()
            } else {
                ErrorDetail::apply_outcome_unknown(planned.clone())
            };
            Reply::Answer(503, json!(ErrorEnvelope::new("Worker stopped.", detail)))
        }));
        let _serving = serve(Arc::clone(&fake), &case.port);
        let mut connection = Connection::open(case.service(Reach::Launch, never(), None))
            .await
            .map_err(|(_, error)| error)
            .unwrap();
        for (plan, expected) in [
            (
                PlanDocument::operations(AuthoredPlan::new(vault(), vec![])),
                ReasonCode::ServeOutcomeUnknown,
            ),
            (
                PlanDocument::resolved(resolved),
                ReasonCode::HostApplyOutcomeUnknown,
            ),
        ] {
            let params = ApplyParams::new(ApplyMode::Apply, plan);
            let response = connection
                .exchange(
                    Verb::Apply,
                    Bytes::from(serde_json::to_vec(&params).unwrap()),
                    Some(params.plan.vault()),
                    |_, _| std::future::ready(()),
                )
                .await
                .unwrap();
            let Answer::Refused(error) = response else {
                panic!("worker loss must be a refusal")
            };
            assert_eq!(error.code(), &expected);
        }
        assert_eq!(fake.calls("apply"), 2);
        assert_eq!(case.counters().connection_attempts, 1);
    });
}

/// **A launch runs the managed path after a replacement.** Linux reports a
/// running executable whose file was renamed over as `<path> (deleted)`;
/// the launch then runs `<path>`, the replacement an installer put there.
/// A path without the suffix, or whose suffixed name really exists, is run
/// as it is.
#[test]
#[allow(clippy::disallowed_methods)] // Arranging an executable whose name ends as Linux marks a replaced one.
fn a_launch_after_a_replacement_runs_the_managed_path() {
    let scratch = Scratch::new("launch-path");
    let managed = scratch.root().join("my bin").join("norn");
    let replaced = PathBuf::from(format!("{} (deleted)", managed.display()));
    assert_eq!(launch_path(replaced.clone()), managed);
    assert_eq!(launch_path(managed.clone()), managed);

    std::fs::create_dir_all(replaced.parent().unwrap()).unwrap();
    std::fs::write(&replaced, b"a file really named so").unwrap();
    assert_eq!(launch_path(replaced.clone()), replaced);
}
