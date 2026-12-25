//! The one dispatch every host-bound command shares: settings, token, one
//! verified connection, then typed requests on that connection alone.
//!
//! **No bearer before verification.** [`Client::connect`] dials and verifies
//! the hello before anything else crosses, and [`Link::call`] sends every
//! request on that verified connection. A command that resolves its vault
//! first sends the resolve and its own request on the same connection, so
//! selection by working directory costs one more dispatch and no second hello.
//! The connection lifecycle under it — launch, re-dial, progress checks, the
//! stall interval and the `--timeout` — is `connect.rs`'s; this module turns
//! what that lifecycle reports into a command's answer and exit.
//!
//! **The exit follows the request, not the verb alone.** A request that may
//! change documents, registrations or control state has [`Effect::Mutates`]. One whose
//! answer never arrived ends with exit 7, because it may have taken effect. A
//! read, preview or validating reload ends unavailable (24). A request that
//! never reached a host that could run it is unavailable whatever its effect.
//!
//! **Local warnings and the machine formats (NORN-q2).** A recoverable
//! settings warning, or a host log a launch cannot write, is shown at once in
//! the human view. JSON and JSON Lines hold them until the command has written
//! its report, then write one `{"type":"warning","warning":…}` line each on
//! stderr, so stdout stays exactly the host's report and a failure stays one
//! stderr line.

use std::net::SocketAddr;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use hyper::body::Bytes;
use loomcli_core::{Context, Error, Failure, FatalError, Out};
use norn_config::machine::settings::{SettingsError, SettingsWarning};
use norn_config::{Channel, ConfigDirs, ConfigError};
use norn_console::literal;
use norn_wire::{
    ApplyMode, BuildStep, ErrorEnvelope, FaultClass, HelloFailure, NotReady, ReasonCode,
    VaultAddress, Verb, VerbEffect, WarmingPhase,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::connect::{
    Answer, Connection, Counters, Cut, LaunchFailure, Launched, Launcher, LogState,
    ProcessLauncher, Reach, Service, Unanswered, Unreached,
};
use super::hello::Verified;
use super::wait::{Budget, Pace};
use super::{Globals, resolve_endpoint};

/// What a request may do, which decides the exit of an answer that never came.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Effect {
    /// Observes state; asking again is safe.
    Reads,
    /// May change registrations, control state or documents.
    Mutates,
}

impl Effect {
    /// A preview of a write command only observes the vault.
    pub(crate) const fn plan(mode: ApplyMode) -> Self {
        match mode {
            ApplyMode::Preview => Self::Reads,
            ApplyMode::Apply => Self::Mutates,
        }
    }

    /// The effect of applying `verb`. A caller sending a validating request
    /// of a mutating verb (a dry-run reload) passes [`Effect::Reads`].
    pub(crate) const fn of(verb: Verb) -> Self {
        match verb.effect() {
            VerbEffect::Reads => Effect::Reads,
            _ => Effect::Mutates,
        }
    }
}

/// What every host-bound command shares: the build it must match, the exit
/// a finished command reports to the composition root, the warnings a
/// machine format holds until success, and the dialing counters.
#[derive(Clone)]
pub(crate) struct Client {
    build: &'static str,
    status: Arc<OnceLock<u8>>,
    held: Arc<Mutex<Vec<Value>>>,
    counters: Arc<Mutex<Counters>>,
    launcher: Arc<dyn Launcher>,
    pace: Pace,
}

impl Client {
    pub(crate) fn new(
        build: &'static str,
        status: Arc<OnceLock<u8>>,
        counters: Arc<Mutex<Counters>>,
    ) -> Self {
        Client {
            build,
            status,
            held: Arc::default(),
            counters,
            launcher: Arc::new(ProcessLauncher),
            pace: Pace::CHANNEL,
        }
    }

    /// Record the exit of a command that wrote its report, then write the
    /// warnings a machine format held until now.
    pub(crate) async fn finish<I, R>(&self, ctx: &Context<I, R>, code: u8) -> Result<(), Error> {
        let _ = self.status.set(code);
        let held = std::mem::take(&mut *self.held.lock().unwrap_or_else(|e| e.into_inner()));
        for warning in held {
            norn_console::json_line(&ctx.out, &warning).await?;
        }
        Ok(())
    }

    /// Show `warning` now in the human view; hold it for a machine format.
    async fn warn<R>(&self, out: &Out<R>, machine: bool, warning: Warning) -> Result<(), Error> {
        if machine {
            self.held
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(warning.tagged());
            Ok(())
        } else {
            out.warn(literal(&warning.human())).await
        }
    }

    /// Read the settings, then dial and verify the channel's host, launching
    /// one where this invocation may (`connect.rs`).
    pub(crate) async fn connect<I, R>(
        &self,
        ctx: &Context<I, R>,
        globals: &Globals,
    ) -> Result<Link<R>, Error> {
        let began = Instant::now();
        let dirs = Self::dirs(ctx)?;
        let endpoint = self
            .endpoint(ctx, globals, &dirs)
            .await?
            .map_err(|e| ctx.out.fatal(literal(&e.to_string())))?;
        self.open(ctx, globals, began, dirs, endpoint, globals.reach())
            .await
            .map_err(Unreachable::into_error)
    }

    /// The machine directories this environment names.
    pub(crate) fn dirs<I, R>(ctx: &Context<I, R>) -> Result<ConfigDirs, Error> {
        ConfigDirs::from_environment().map_err(|e| ctx.out.fatal(literal(&e.to_string())))
    }

    /// The endpoint the settings select, with each recoverable settings
    /// warning shown or held. A refused settings file is the inner error, so
    /// a caller that reports rather than fails can keep it as data.
    pub(crate) async fn endpoint<I, R>(
        &self,
        ctx: &Context<I, R>,
        globals: &Globals,
        dirs: &ConfigDirs,
    ) -> Result<Result<SocketAddr, SettingsError>, Error> {
        let (endpoint, warnings) = match resolve_endpoint(
            dirs,
            globals.config.as_deref(),
            globals.port.and_then(NonZeroU16::new),
        ) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(Err(error)),
        };
        let machine = norn_console::machine_view(ctx)?;
        for warning in warnings {
            self.warn(&ctx.out, machine, Warning::Setting(warning))
                .await?;
        }
        Ok(Ok(endpoint.address()))
    }

    /// Dial and verify the host at `endpoint` under `reach`. Why no verified
    /// host answered stays data until the caller decides it is a failure.
    pub(crate) async fn open<I, R>(
        &self,
        ctx: &Context<I, R>,
        globals: &Globals,
        began: Instant,
        dirs: ConfigDirs,
        endpoint: SocketAddr,
        reach: Reach,
    ) -> Result<Link<R>, Unreachable> {
        let machine = norn_console::machine_view(ctx).map_err(Unreachable::Local)?;
        let service = Service::new(
            endpoint,
            dirs,
            Channel::COMPILED.into(),
            self.build,
            reach,
            Arc::clone(&self.launcher),
            self.pace,
            Budget::new(began, globals.timeout),
            Arc::clone(&self.counters),
        );
        let guidance = Guidance {
            invocation: globals.invocation(),
            timeout: globals.timeout,
        };
        let mut opened = Connection::open(service).await;
        let notes = match &mut opened {
            Ok(connection) => &mut connection.service.notes,
            Err((service, _)) => &mut service.notes,
        };
        for (path, message) in std::mem::take(notes) {
            self.warn(&ctx.out, machine, Warning::HostLog { path, message })
                .await
                .map_err(Unreachable::Local)?;
        }
        match opened {
            Ok(connection) => Ok(Link {
                connection,
                client: self.clone(),
                out: ctx.out.clone(),
                machine,
                guidance,
            }),
            Err((service, unreached)) => Err(Unreachable::Host(
                unreachable_reason(
                    &unreached,
                    &guidance,
                    &service.log,
                    service.endpoint,
                    self.build,
                ),
                service.launched,
            )),
        }
    }
}

/// Why [`Client::open`] has no link.
pub(crate) enum Unreachable {
    /// No verified host of this build answered, for this reason. A host
    /// this attempt launched may still be starting: its handle, for a caller
    /// that outlives it to reap once it has exited.
    Host(Reason, Option<Box<dyn Launched>>),
    /// Writing a local warning failed.
    Local(Error),
}

impl Unreachable {
    pub(crate) fn into_error(self) -> Error {
        match self {
            Unreachable::Host(reason, _) => reason.into_error(),
            Unreachable::Local(error) => error,
        }
    }
}

/// Why no verified host is reachable, in words, and whether the cause is
/// local (an unreadable token file) rather than the host's.
pub(crate) struct Reason {
    pub(crate) message: String,
    local: bool,
    /// Something holds the endpoint, and this installation holds no token to
    /// verify what: no host this installation starts would get the port.
    pub(crate) unverifiable: bool,
}

impl Reason {
    fn host(message: impl Into<String>) -> Self {
        Reason {
            message: message.into(),
            local: false,
            unverifiable: false,
        }
    }

    fn into_error(self) -> Error {
        if self.local {
            Error::from_failure(FatalError::new(literal(&self.message)))
        } else {
            unavailable(self.message)
        }
    }
}

/// What a message tells a person to do next: the same endpoint options, and
/// the `--timeout` an expiry names.
#[derive(Clone)]
struct Guidance {
    invocation: Option<String>,
    timeout: Option<Duration>,
}

impl Guidance {
    /// What the operator can check after losing a possible write.
    fn write_check(&self, verb: Verb, vault: Option<&VaultAddress>) -> String {
        if verb.takes_mode()
            && let Some(vault) = vault
        {
            return format!(
                "Inspect the affected files in {} to see what changed. Do not repeat the original operations.",
                vault.registered_name()
            );
        }
        if let (Verb::VaultReload | Verb::VaultRebuild, Some(vault)) = (verb, vault) {
            let name = vault.registered_name();
            return match &self.invocation {
                Some(command) => {
                    format!("Check with {command} vault status --vault {name} before asking again.")
                }
                None => {
                    format!("Check the status of \"{name}\" on the same host before asking again.")
                }
            };
        }
        if matches!(verb, Verb::TokenAdd | Verb::TokenRevoke) {
            return match &self.invocation {
                Some(command) => format!("Check with {command} token list before asking again."),
                None => "Check the stored tokens on the same host before asking again.".to_owned(),
            };
        }
        match &self.invocation {
            Some(command) => format!("Check with {command} vault list before asking again."),
            None => "Check the registration on the same host before asking again.".to_owned(),
        }
    }
}

/// A local warning, as the human view says it and as a machine format tags it.
enum Warning {
    Setting(SettingsWarning),
    HostLog {
        path: Option<PathBuf>,
        message: String,
    },
}

impl Warning {
    fn human(&self) -> String {
        match self {
            Warning::Setting(warning) => format!("{}: {}", warning.key, warning.message),
            Warning::HostLog { message, .. } => {
                format!("The started host cannot write its log: {message}. It runs without one.")
            }
        }
    }

    fn tagged(&self) -> Value {
        match self {
            Warning::Setting(warning) => json!({"type":"warning","warning":{
                "source":"settings","key":warning.key,"message":warning.message}}),
            Warning::HostLog { path, message } => json!({"type":"warning","warning":{
                "source":"host_log","path":path.as_deref().map(Path::to_string_lossy),
                "message":message}}),
        }
    }
}

/// A verified connection to the host. Every request rides it.
pub(crate) struct Link<R> {
    connection: Connection,
    client: Client,
    out: Out<R>,
    machine: bool,
    guidance: Guidance,
}

impl<R> Link<R> {
    /// The human view prints the submitted plan when the outcome is unknown
    /// and the reply carries no plan of its own. The machine views carry it
    /// at `error.detail.plan` instead.
    async fn recover_if_unknown(&mut self, error: &Error, plan: &norn_wire::ResolvedPlan) {
        if !self.machine
            && (error.downcast_failure::<OutcomeUnknown>().is_some()
                || (self.client.status.get() == Some(&7) && !norn_console::has_recovery(error)))
        {
            // A diagnostic write cannot change an unknown outcome.
            let _ = self.out.print("Submitted plan for inspection").await;
            let _ = norn_console::document(&self.out, plan).await;
        }
    }

    /// A local unknown outcome of a submitted plan, as the machine formats
    /// print it: Loom's own error fields plus the plan at `detail.plan`, so a
    /// pipeline that lost its copy recovers it from the one stderr line.
    fn local_unknown_with_plan(&self, error: Error, plan: &norn_wire::ResolvedPlan) -> Error {
        let Some(unknown) = error.downcast_failure::<OutcomeUnknown>() else {
            return error;
        };
        // The refusal view ends the run normally, so the exit rides the status.
        let _ = self.client.status.set(7);
        let detail = std::collections::BTreeMap::from([("plan", plan)]);
        norn_console::local_failure("outcome-unknown", 7, &unknown.text, detail)
    }

    /// What the verified host said of itself in its hello.
    pub(crate) fn facts(&self) -> &norn_wire::HelloFacts {
        self.connection.facts()
    }

    /// The verified connection alone, for the stdio bridge, which forwards
    /// MCP messages on it rather than typed requests, and the host it
    /// launched, which the bridge outlives and so must reap.
    pub(crate) fn into_verified(self) -> (Verified, Option<Box<dyn Launched>>) {
        self.connection.into_verified()
    }

    pub(crate) fn exclude_prompt(&mut self, began: Instant) {
        self.connection
            .service
            .budget
            .exclude(began, Instant::now());
    }

    /// Send one typed request and read its typed answer. A host refusal keeps
    /// its whole envelope and sets the exit its class and `effect` decide.
    /// Pass the request's vault for progress checks, including a plan's
    /// address for apply. Registry operations have no vault to probe.
    pub(crate) async fn call<P: Serialize, T: DeserializeOwned>(
        &mut self,
        verb: Verb,
        params: &P,
        vault: Option<&VaultAddress>,
        effect: Effect,
    ) -> Result<T, Error> {
        self.call_with_next_step(verb, params, vault, effect, |_| None)
            .await
    }

    /// [`call`](Self::call), with a concrete next step for a refusal. The
    /// human view appends it to the host's own message; the machine views
    /// keep the envelope alone.
    pub(crate) async fn call_with_next_step<P: Serialize, T: DeserializeOwned>(
        &mut self,
        verb: Verb,
        params: &P,
        vault: Option<&VaultAddress>,
        effect: Effect,
        next_step: impl FnOnce(&ErrorEnvelope) -> Option<String>,
    ) -> Result<T, Error> {
        self.call_submitting(verb, params, vault, effect, None, next_step)
            .await
    }

    /// [`call_with_next_step`](Self::call_with_next_step) for a request that
    /// may submit a resolved plan. When the outcome is unknown, the human view
    /// prints `plan` and the machine views carry it at `error.detail.plan`.
    /// The plan is never sent again. With no `plan`, nothing is added.
    pub(crate) async fn call_submitting<P: Serialize, T: DeserializeOwned>(
        &mut self,
        verb: Verb,
        params: &P,
        vault: Option<&VaultAddress>,
        effect: Effect,
        plan: Option<&norn_wire::ResolvedPlan>,
        next_step: impl FnOnce(&ErrorEnvelope) -> Option<String>,
    ) -> Result<T, Error> {
        let error = match self.answer(verb, params, vault, effect).await {
            Ok(Ok(report)) => return Ok(report),
            Ok(Err(envelope)) => self.refusal_of(verb, vault, effect, &envelope, plan, next_step),
            Err(error) => error,
        };
        let Some(plan) = plan else {
            return Err(error);
        };
        let error = if self.machine {
            self.local_unknown_with_plan(error, plan)
        } else {
            error
        };
        self.recover_if_unknown(&error, plan).await;
        Err(error)
    }

    /// Send one typed request and keep a host refusal as its envelope, for a
    /// command whose later stage must not erase an earlier success. A request
    /// that never got an answer is still the command's failure.
    pub(crate) async fn answer<P: Serialize, T: DeserializeOwned>(
        &mut self,
        verb: Verb,
        params: &P,
        vault: Option<&VaultAddress>,
        effect: Effect,
    ) -> Result<Result<T, ErrorEnvelope>, Error> {
        let name = verb.as_str();
        let body = Bytes::from(serde_json::to_vec(params).expect("typed params serialize"));
        let lost = |what: String| match effect {
            Effect::Reads => unavailable(what),
            Effect::Mutates => {
                let check = self.guidance.write_check(verb, vault);
                outcome_unknown(format!("{what} The change may have taken effect. {check}"))
            }
        };
        let out = &self.out;
        let machine = self.machine;
        let notify = |vault: String, reading: NotReady| async move {
            if !machine {
                // Reporting is best effort. The primary answer always wins.
                let _ = out
                    .info(literal(&format!("{vault}: {}", standing(&reading, false))))
                    .await;
            }
        };
        let result = self.connection.exchange(verb, body, vault, notify).await;
        // A retry after a draining refusal may have launched a host.
        for (path, message) in std::mem::take(&mut self.connection.service.notes) {
            self.client
                .warn(out, machine, Warning::HostLog { path, message })
                .await?;
        }
        let answer = match result {
            Ok(answer) => answer,
            Err(Unanswered::NotSent(unreached)) => {
                let service = &self.connection.service;
                return Err(unreachable(
                    &unreached,
                    &self.guidance,
                    &service.log,
                    service.endpoint,
                    "",
                ));
            }
            Err(Unanswered::InFlight(cut, reading)) => {
                let known = last_known(reading.as_ref());
                return Err(lost(match cut {
                    Cut::Lost(error) => format!("The {name} answer was lost: {error}.{known}"),
                    Cut::Stalled => format!(
                        "The host showed no progress on {name} for {} seconds.{known}",
                        self.connection.service.pace.stall.as_secs()
                    ),
                    Cut::Deadline => format!(
                        "The --timeout of {} ended before the host answered {name}.{known}",
                        seconds(self.guidance.timeout)
                    ),
                    Cut::Malformed => format!("The host returned an invalid {name} answer."),
                }));
            }
        };
        let malformed = |_| lost(format!("The host returned an invalid {name} answer."));
        match answer {
            Answer::Report(body) => serde_json::from_slice(&body).map(Ok).map_err(malformed),
            Answer::Refused(error) => Ok(Err(error)),
        }
    }

    /// The command's failure for a host refusal: its exit follows the class
    /// and `effect`, and the human view appends `next_step`.
    pub(crate) fn refused(
        &self,
        verb: Verb,
        vault: Option<&VaultAddress>,
        effect: Effect,
        error: &ErrorEnvelope,
        next_step: impl FnOnce(&ErrorEnvelope) -> Option<String>,
    ) -> Error {
        self.refusal_of(verb, vault, effect, error, None, next_step)
    }

    /// [`refused`](Self::refused), for a request that submitted `plan`.
    fn refusal_of(
        &self,
        verb: Verb,
        vault: Option<&VaultAddress>,
        effect: Effect,
        error: &ErrorEnvelope,
        plan: Option<&norn_wire::ResolvedPlan>,
        next_step: impl FnOnce(&ErrorEnvelope) -> Option<String>,
    ) -> Error {
        let machine = self.machine;
        let class = error.fault_class();
        let _ = self.client.status.set(exit(error, effect));
        let recovery = (!machine).then(|| super::plan::recovery(error)).flatten();
        let next = if machine {
            None
        } else if verb.takes_mode()
            && *error.code() == ReasonCode::ServeOutcomeUnknown
            && effect == Effect::Mutates
        {
            Some(self.guidance.write_check(verb, vault))
        } else {
            next_step(error).or_else(|| super::vault::refusal_next_step(error))
        };
        let mut message = match next {
            Some(step) => format!("{}. {step}", error.message().trim_end_matches('.')),
            None => error.message().to_owned(),
        };
        if !machine && let Some(record) = super::plan::refused_record_text(error) {
            message = format!("{}. {record}", message.trim_end().trim_end_matches('.'));
        }
        if recovery.is_some() {
            message.push(' ');
            message.push_str(&super::plan::recovery_advice(
                error,
                self.guidance.invocation.as_deref(),
            ));
        }
        #[derive(Serialize)]
        struct Refusal<E> {
            error: E,
            class: FaultClass,
        }
        // The host's `serve/outcome-unknown` to a submitted plan says nothing
        // of the plan, yet a pipeline needs it at the `error.detail.plan` that
        // `host/apply-outcome-unknown` already uses. In this one case the
        // printed error is a superset of the host's refusal.
        #[derive(Serialize)]
        struct WithPlan<'a> {
            code: &'a ReasonCode,
            message: &'a str,
            detail: PlanDetail<'a>,
        }
        #[derive(Serialize)]
        struct PlanDetail<'a> {
            #[serde(flatten)]
            host: &'a norn_wire::ErrorDetail,
            plan: &'a norn_wire::ResolvedPlan,
        }
        if let (true, Some(plan), ReasonCode::ServeOutcomeUnknown, Effect::Mutates) =
            (machine, plan, error.code(), effect)
        {
            let error = WithPlan {
                code: error.code(),
                message: error.message(),
                detail: PlanDetail {
                    host: error.detail(),
                    plan,
                },
            };
            return norn_console::refusal(&message, Refusal { error, class }, recovery);
        }
        norn_console::refusal(&message, Refusal { error, class }, recovery)
    }
}

fn last_known(reading: Option<&NotReady>) -> String {
    reading
        .map(|reading| format!(" {}", standing(reading, true)))
        .unwrap_or_default()
}

/// Where a warming vault stood, for a message that reports what is known.
fn standing(reading: &NotReady, past: bool) -> String {
    match reading {
        NotReady::Warming {
            phase,
            step,
            healed,
            total_estimate,
            ..
        } => {
            let tense = if past { "was" } else { "is" };
            let work = match (phase, step) {
                (WarmingPhase::InstallingCoverage, _) => "preparing to index".to_owned(),
                (WarmingPhase::ReleasingCoverage, _) => "releasing its index".to_owned(),
                (_, Some(step)) => format!("building {}", step_name(*step)),
                (_, None) => "checking documents".to_owned(),
            };
            match total_estimate {
                Some(total) => format!("The vault {tense} {work}: {healed} of about {total} done."),
                None => format!("The vault {tense} {work}: {healed} done."),
            }
        }
        _ => "The vault was not attached.".to_owned(),
    }
}

fn step_name(step: BuildStep) -> &'static str {
    match step {
        BuildStep::Names => "names",
        BuildStep::Content => "content",
        BuildStep::Structure => "structure",
        BuildStep::LinkHealth => "link health",
        BuildStep::FullText => "full text",
        _ => "the index",
    }
}

fn seconds(timeout: Option<Duration>) -> String {
    match timeout {
        Some(timeout) if timeout.subsec_millis() == 0 => format!("{}s", timeout.as_secs()),
        Some(timeout) => format!("{}ms", timeout.as_millis()),
        None => "this command".to_owned(),
    }
}

/// The failure for a host this invocation could not reach.
fn unreachable(
    unreached: &Unreached,
    guidance: &Guidance,
    log: &LogState,
    endpoint: SocketAddr,
    build: &str,
) -> Error {
    unreachable_reason(unreached, guidance, log, endpoint, build).into_error()
}

/// Why this invocation could not reach a host (Q35: a named endpoint with no
/// host is a start command; a verification failure stays one; a listener
/// there that no token can verify is never a start command).
fn unreachable_reason(
    unreached: &Unreached,
    guidance: &Guidance,
    log: &LogState,
    endpoint: SocketAddr,
    build: &str,
) -> Reason {
    let see_log = match log {
        LogState::At(path) => format!(" See the host log at {}.", literal_path(path)),
        LogState::Unwritable(reason) => format!(" The host could write no log: {reason}."),
        LogState::Unknown => String::new(),
    };
    match unreached {
        Unreached::Absent(failure) => connection_failure(failure, guidance),
        Unreached::Failed(failure) => Reason::host(failure.to_string()),
        Unreached::VerifyTimeout => {
            Reason::host("The host did not complete verification within one second.")
        }
        Unreached::Unverifiable => Reason {
            unverifiable: true,
            ..Reason::host(unverifiable(endpoint))
        },
        Unreached::Tokens(message) => Reason {
            message: message.clone(),
            local: true,
            unverifiable: false,
        },
        Unreached::BridgeMismatch(theirs) => Reason::host(format!(
            "The running host is a different build ({theirs}) from this norn mcp bridge \
             ({build}). Restart the bridge with the same build as the running host."
        )),
        Unreached::Mismatch {
            build: theirs,
            explicit,
        } => {
            let mut message = format!("The running host is a different build ({theirs}");
            if !build.is_empty() {
                message.push_str(&format!("; this norn is {build}"));
            }
            message.push_str(if *explicit {
                "). It was started explicitly, so norn does not replace it. Restart it with \
                 this version of norn."
            } else {
                "). Restart it with this version of norn."
            });
            Reason::host(message)
        }
        Unreached::Draining => Reason::host("The host is draining. Try again after it stops."),
        Unreached::Stalled(reading) => Reason::host(format!(
            "The wait for progress expired before the request could be retried.{} Try again.",
            last_known(reading.as_ref())
        )),
        Unreached::Deadline => Reason::host(format!(
            "The --timeout of {} ended before a verified host answered at {endpoint}.{see_log}",
            seconds(guidance.timeout)
        )),
        Unreached::Launch(failure) => Reason::host(match failure {
            LaunchFailure::Spawn(error) => {
                format!("This norn could not start a host: {error}. Start one with norn serve.")
            }
            LaunchFailure::Refused(Some(status)) => {
                format!("The host this command started exited with status {status}.{see_log}")
            }
            LaunchFailure::Refused(None) => {
                format!("The host this command started was stopped by a signal.{see_log}")
            }
            LaunchFailure::ChannelHeld => format!(
                "Another norn host holds this channel, and no verified host answers at \
                 {endpoint}.{see_log}"
            ),
            LaunchFailure::NotListening => format!(
                "The host this command started did not answer at {endpoint} in time.{see_log}"
            ),
        }),
    }
}

/// A path as a message names it: shown as text, never as markup.
fn literal_path(path: &Path) -> String {
    literal(&path.to_string_lossy())
}

/// The exit for a refusal of a request with `effect` (Q23). Write outcomes
/// take priority over the fault class.
pub(crate) fn exit(error: &ErrorEnvelope, effect: Effect) -> u8 {
    match (error.code(), effect) {
        (ReasonCode::VaultPlanInterrupted, _) => 6,
        (ReasonCode::HostApplyOutcomeUnknown, _) => 7,
        (ReasonCode::ServeOutcomeUnknown, Effect::Mutates) => 7,
        _ => class_exit(error.fault_class()),
    }
}

fn class_exit(class: FaultClass) -> u8 {
    match class {
        FaultClass::Request => 2,
        FaultClass::Unauthorized => 20,
        FaultClass::Missing => 21,
        FaultClass::Conflict => 22,
        FaultClass::TooLarge => 23,
        FaultClass::Unavailable => 24,
        FaultClass::Operator => 25,
        FaultClass::Defect => 26,
    }
}

#[derive(Debug, Failure)]
#[failure(code = "unavailable", exit_code = 24)]
pub(super) struct Unavailable {
    #[failure(base)]
    base: FatalError,
}

pub(crate) fn unavailable(message: impl AsRef<str>) -> Error {
    Error::from_failure(Unavailable {
        base: FatalError::new(literal(message.as_ref())),
    })
}

#[derive(Debug, Failure)]
#[failure(code = "outcome-unknown", exit_code = 7)]
struct OutcomeUnknown {
    #[failure(base)]
    base: FatalError,
    /// The message before it is made literal, for the machine error.
    text: String,
}

fn outcome_unknown(message: impl AsRef<str>) -> Error {
    Error::from_failure(OutcomeUnknown {
        base: FatalError::new(literal(message.as_ref())),
        text: message.as_ref().to_owned(),
    })
}

/// One shell word, quoted so a shell passes it through unchanged.
pub(crate) fn shell_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// A config error as a person reads it. A path whose mode reaches beyond its
/// owner is refused and never repaired, so the words add the command that
/// repairs it ([`config_error_text`]); every other error is shown as it is.
pub(crate) fn config_error_message(error: &ConfigError, dirs: &ConfigDirs) -> String {
    let is_dir = match error {
        ConfigError::InsecurePermissions { path, .. } => path == dirs.config_dir(),
        _ => false,
    };
    config_error_text(error, is_dir)
}

/// The error, and for a refused mode the fix: `chmod 700` for a directory,
/// `chmod 600` for a file, the path quoted for a shell. A path that is not
/// UTF-8 is checked before `copyable`, whose lossy view would pass it, and
/// one a terminal would rewrite gets the instruction without a command that
/// could act on a different path.
fn config_error_text(error: &ConfigError, is_dir: bool) -> String {
    let ConfigError::InsecurePermissions { path, .. } = error else {
        return error.to_string();
    };
    let (kind, mode) = if is_dir {
        ("directory", "700")
    } else {
        ("file", "600")
    };
    match path.to_str().filter(|path| norn_console::copyable(path)) {
        Some(path) => format!(
            "{error}. Restrict it to its owner with: chmod {mode} {}",
            shell_word(path)
        ),
        None => format!("{error}. Restrict the {kind} to its owner."),
    }
}

/// Something holds `endpoint`, and there is no token to verify it with. It
/// may be another installation's host or no norn at all, so the words claim
/// neither, and never advise starting a host there: the port is held.
fn unverifiable(endpoint: SocketAddr) -> String {
    format!(
        "Something is listening at {endpoint}, and this installation holds no token to \
         verify what it is, so nothing was sent to it. If it is the norn host of another \
         installation, run the command as that installation, with its user and config \
         directory; otherwise use another --port."
    )
}

fn connection_failure(error: &HelloFailure, guidance: &Guidance) -> Reason {
    match &guidance.invocation {
        Some(command) => Reason::host(format!("{error}. Start the host with {command} serve.")),
        None => Reason::host(format!(
            "{error}. Start norn serve with the same settings path."
        )),
    }
}

impl Globals {
    /// Q35: an endpoint named for this invocation is connected to, never
    /// launched at.
    pub(crate) fn reach(&self) -> Reach {
        if self.config.is_some() || self.port.is_some() {
            Reach::ConnectOnly
        } else {
            Reach::Launch
        }
    }

    /// Start a follow-up command on the same endpoint. A path the display
    /// would rewrite must never turn into a command for a different host.
    pub(crate) fn invocation(&self) -> Option<String> {
        let mut command = "norn".to_owned();
        if let Some(path) = &self.config {
            let path = path.to_str()?;
            if !norn_console::copyable(path) {
                return None;
            }
            command.push_str(&format!(" --config {}", shell_word(path)));
        }
        if let Some(port) = self.port {
            command.push_str(&format!(" --port {port}"));
        }
        Some(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::{ErrorDetail, VaultName};

    fn envelope(detail: ErrorDetail) -> ErrorEnvelope {
        ErrorEnvelope::new("refused", detail)
    }

    fn insecure(path: impl Into<PathBuf>) -> ConfigError {
        ConfigError::InsecurePermissions {
            path: path.into(),
            mode: 0o775,
        }
    }

    #[test]
    fn a_directory_open_beyond_its_owner_is_told_the_chmod_that_closes_it() {
        let text = config_error_text(&insecure("/test/my config/norn"), true);
        assert!(
            text.starts_with("/test/my config/norn must be private"),
            "{text}"
        );
        assert!(text.ends_with("chmod 700 '/test/my config/norn'"), "{text}");
    }

    #[test]
    fn a_file_open_beyond_its_owner_is_told_chmod_600() {
        let text = config_error_text(&insecure("/test/norn/tokens.toml"), false);
        assert!(
            text.ends_with("chmod 600 '/test/norn/tokens.toml'"),
            "{text}"
        );
    }

    #[test]
    fn a_path_with_a_quote_is_quoted_for_a_shell() {
        let text = config_error_text(&insecure("/test/it's/norn"), true);
        assert!(text.ends_with(r"chmod 700 '/test/it'\''s/norn'"), "{text}");
    }

    #[test]
    fn a_path_that_is_not_utf8_or_not_copyable_gets_words_and_no_command() {
        use std::os::unix::ffi::OsStrExt;
        let raw = PathBuf::from(std::ffi::OsStr::from_bytes(b"/test/\xff/norn"));
        let escape = PathBuf::from("/test/\u{1b}[31m/norn");
        for (path, is_dir, words) in [
            (raw, true, "Restrict the directory to its owner."),
            (escape, false, "Restrict the file to its owner."),
        ] {
            let text = config_error_text(&insecure(path), is_dir);
            assert!(text.ends_with(words), "{text}");
            assert!(!text.contains("chmod"), "{text}");
        }
    }

    #[test]
    fn another_config_error_is_shown_as_it_is() {
        let error = ConfigError::LastToken {
            label: "default".into(),
        };
        assert_eq!(config_error_text(&error, false), error.to_string());
    }

    #[test]
    fn reload_recovery_checks_the_selected_vault_on_the_same_host() {
        let mut guidance = Guidance {
            invocation: Some("norn --config '/test/my settings.toml' --port 47001".into()),
            timeout: None,
        };
        let vault = VaultAddress::name(VaultName::new("inner").unwrap());
        let advice = guidance.write_check(Verb::VaultReload, Some(&vault));
        assert!(
            advice.contains(
                "norn --config '/test/my settings.toml' --port 47001 vault status --vault inner"
            ),
            "{advice}"
        );
        assert!(!advice.contains("vault list"));
        guidance.invocation = None;
        let advice = guidance.write_check(Verb::VaultReload, Some(&vault));
        assert!(
            advice.contains("inner") && advice.contains("same host"),
            "{advice}"
        );
        assert!(!advice.contains("norn "));
    }

    /// A lost rebuild points at the selected vault's status, as a lost
    /// reload does.
    #[test]
    fn rebuild_recovery_checks_the_selected_vault_on_the_same_host() {
        let guidance = Guidance {
            invocation: Some("norn --port 47001".into()),
            timeout: None,
        };
        let vault = VaultAddress::name(VaultName::new("inner").unwrap());
        let advice = guidance.write_check(Verb::VaultRebuild, Some(&vault));
        assert!(
            advice.contains("norn --port 47001 vault status --vault inner"),
            "{advice}"
        );
    }

    /// A lost token change points at `token list`, the read that shows
    /// whether it landed, never at sending it again.
    #[test]
    fn a_lost_token_change_is_checked_with_token_list() {
        let guidance = Guidance {
            invocation: Some("norn --port 47001".into()),
            timeout: None,
        };
        for verb in [Verb::TokenAdd, Verb::TokenRevoke] {
            let advice = guidance.write_check(verb, None);
            assert!(
                advice.contains("norn --port 47001 token list before asking again"),
                "{advice}"
            );
        }
    }

    #[test]
    fn ordinary_refusals_follow_the_fault_class_not_the_http_status() {
        assert_eq!(
            FaultClass::ALL.map(class_exit),
            [2, 20, 21, 22, 23, 24, 25, 26]
        );
    }

    /// A host that stops before answering leaves a possible mutation unknown
    /// (7), and a read or a validating reload unavailable (24).
    #[test]
    fn an_unknown_outcome_is_7_only_for_a_possible_mutation() {
        let unknown = envelope(ErrorDetail::outcome_unknown());
        assert_eq!(exit(&unknown, Effect::Mutates), 7);
        assert_eq!(exit(&unknown, Effect::Reads), 24);
        let held = envelope(ErrorDetail::entry_held(VaultName::new("notes").unwrap()));
        assert_eq!(exit(&held, Effect::Mutates), 24);
    }

    #[test]
    fn plans_classify_worker_loss_by_mode_and_not_run_by_cause() {
        use norn_wire::{ApplyMode, UntrustedReason};
        let lost = envelope(ErrorDetail::outcome_unknown());
        assert_eq!(exit(&lost, Effect::plan(ApplyMode::Preview)), 24);
        assert_eq!(exit(&lost, Effect::plan(ApplyMode::Apply)), 7);
        for (detail, code) in [
            (ErrorDetail::draining(), 24),
            (ErrorDetail::registry_unwritable("read only"), 25),
            (
                ErrorDetail::entry_untrusted(UntrustedReason::leg_unwound("stopped")),
                26,
            ),
        ] {
            let not_run = envelope(ErrorDetail::apply_not_run(envelope(detail), None));
            assert_eq!(exit(&not_run, Effect::plan(ApplyMode::Apply)), code);
        }
    }

    #[test]
    fn registry_writes_and_activation_mutate_while_lookups_read() {
        for verb in [
            Verb::VaultRegister,
            Verb::VaultUnregister,
            Verb::VaultSet,
            Verb::VaultSetAudit,
            Verb::VaultRecoverAudit,
            Verb::AuditPurge,
            Verb::VaultReload,
            Verb::VaultRebuild,
            Verb::TokenAdd,
            Verb::TokenRevoke,
        ] {
            assert_eq!(Effect::of(verb), Effect::Mutates, "{verb}");
        }
        for verb in [
            Verb::VaultList,
            Verb::Audit,
            Verb::AuditExport,
            Verb::AuditArchives,
            Verb::VaultResolve,
            Verb::VaultStatus,
            Verb::Count,
            Verb::TokenList,
        ] {
            assert_eq!(Effect::of(verb), Effect::Reads, "{verb}");
        }
    }
}
