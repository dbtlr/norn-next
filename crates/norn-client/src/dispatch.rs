//! The one dispatch every host-bound command shares: settings, token, one
//! verified connection, then typed requests on that connection alone.
//!
//! **No bearer before verification.** [`Client::connect`] dials and verifies
//! the hello before anything else crosses, and [`Link::call`] sends every
//! request on that verified connection. A command that resolves its vault
//! first sends the resolve and its own request on the same connection, so
//! selection by working directory costs one more dispatch and no second hello.
//!
//! **The exit follows the request, not the verb alone.** A request that may
//! change registrations or control state is a [`Effect::Mutates`]; one whose
//! answer never arrived ends with exit 7, because it may have taken effect. A
//! read, and a validating reload, end unavailable (24) instead. The Layer 6.3
//! connection lifecycle (NORN-592) extends this seam with launch, progress
//! waits and logs; nothing else opens a connection to the host.

use std::num::NonZeroU16;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use http_body_util::Full;
use hyper::{Request, body::Bytes, header::CONTENT_TYPE};
use loomcli_core::{Context, Error, Failure, FatalError};
use norn_config::{Channel, ConfigDirs, machine::tokens};
use norn_console::literal;
use norn_wire::{
    BuildIdentity, ErrorEnvelope, FaultClass, HelloFailure, HelloState, ReasonCode, Verb,
    VerbEffect,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::time::timeout;

use super::{Globals, hello, resolve_endpoint};

/// The combined connect-and-verify bound (Q34).
const VERIFY_WITHIN: Duration = Duration::from_secs(1);
/// How long one request waits for its answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// What a request may do, which decides the exit of an answer that never came.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Effect {
    /// Observes state; asking again is safe.
    Reads,
    /// May change registrations, control state or documents.
    Mutates,
}

impl Effect {
    /// The effect of applying `verb`. A caller sending a validating request
    /// of a mutating verb (a dry-run reload) passes [`Effect::Reads`].
    pub(crate) const fn of(verb: Verb) -> Self {
        match verb.effect() {
            VerbEffect::Reads => Effect::Reads,
            _ => Effect::Mutates,
        }
    }
}

/// What every host-bound command shares: the build it must match and the
/// exit a finished command reports to the composition root.
#[derive(Clone)]
pub(crate) struct Client {
    build: &'static str,
    status: Arc<OnceLock<u8>>,
}

impl Client {
    pub(crate) fn new(build: &'static str, status: Arc<OnceLock<u8>>) -> Self {
        Client { build, status }
    }

    /// Record the exit of a command that answered.
    pub(crate) fn finish(&self, code: u8) {
        let _ = self.status.set(code);
    }

    /// Read the settings and token, then dial and verify the channel's host.
    pub(crate) async fn connect<I, R>(
        &self,
        ctx: &Context<I, R>,
        globals: &Globals,
    ) -> Result<Link, Error> {
        let dirs =
            ConfigDirs::from_environment().map_err(|e| ctx.out.fatal(literal(&e.to_string())))?;
        let (endpoint, warnings) = resolve_endpoint(
            &dirs,
            globals.config.as_deref(),
            globals.port.and_then(NonZeroU16::new),
        )
        .map_err(|e| ctx.out.fatal(literal(&e.to_string())))?;
        if !matches!(
            ctx.option::<Option<String>>("format")?.as_deref(),
            Some("json" | "jsonl")
        ) {
            for warning in warnings {
                ctx.out
                    .warn(literal(&format!("{}: {}", warning.key, warning.message)))
                    .await?;
            }
        }
        let tokens = tokens::read(&dirs).map_err(|e| ctx.out.fatal(literal(&e.to_string())))?;
        let verified = timeout(
            VERIFY_WITHIN,
            hello::dial(endpoint.address(), Channel::COMPILED.into(), &tokens),
        )
        .await
        .map_err(|_| unavailable("The host did not complete verification within one second."))?
        .map_err(|error| connection_failure(error, globals))?;
        let facts = verified.answer().facts();
        if !facts.is_build(BuildIdentity::new(self.build)) {
            return Err(unavailable(
                "The running host is a different build. Restart it with this version of norn.",
            ));
        }
        if facts.state() == HelloState::Draining {
            return Err(unavailable(
                "The host is draining. Try again after it stops.",
            ));
        }
        Ok(Link {
            verified,
            status: self.status.clone(),
            invocation: globals.invocation(),
        })
    }
}

/// A verified connection to the host. Every request rides it.
pub(crate) struct Link {
    verified: hello::Verified,
    status: Arc<OnceLock<u8>>,
    invocation: Option<String>,
}

impl Link {
    /// Send one typed request and read its typed answer. A host refusal keeps
    /// its whole envelope and sets the exit its class and `effect` decide.
    pub(crate) async fn call<P: Serialize, T: DeserializeOwned>(
        &mut self,
        verb: Verb,
        params: &P,
        effect: Effect,
    ) -> Result<T, Error> {
        self.call_with_next_step(verb, params, effect, |_| None)
            .await
    }

    /// [`call`](Self::call), with a concrete next step for a refusal. The
    /// human view appends it to the host's own message; the machine views
    /// keep the envelope alone.
    pub(crate) async fn call_with_next_step<P: Serialize, T: DeserializeOwned>(
        &mut self,
        verb: Verb,
        params: &P,
        effect: Effect,
        next_step: impl FnOnce(&ErrorEnvelope) -> Option<String>,
    ) -> Result<T, Error> {
        let name = verb.as_str();
        let request = Request::post(format!("/v1/wire/{name}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(
                serde_json::to_vec(params).expect("typed params serialize"),
            )))
            .expect("a fixed wire request");
        let lost = |what: String| match effect {
            Effect::Reads => unavailable(what),
            Effect::Mutates => {
                let check = match &self.invocation {
                    Some(command) => {
                        format!("Check with {command} vault list before asking again.")
                    }
                    None => {
                        "Check the registration on the same host before asking again.".to_owned()
                    }
                };
                outcome_unknown(format!("{what} The change may have taken effect. {check}"))
            }
        };
        let reply = timeout(ANSWER_WITHIN, self.verified.send(request))
            .await
            .map_err(|_| lost(format!("The host did not answer {name} within 60 seconds.")))?
            .map_err(|e| lost(format!("The {name} answer was lost: {e}.")))?;
        let malformed = |_| lost(format!("The host returned an invalid {name} answer."));
        if reply.status().is_success() {
            return serde_json::from_slice(reply.body()).map_err(malformed);
        }
        let error: ErrorEnvelope = serde_json::from_slice(reply.body()).map_err(malformed)?;
        let class = error.fault_class();
        let _ = self.status.set(exit(&error, effect));
        let message = match next_step(&error) {
            Some(step) => format!("{} {step}", error.message()),
            None => error.message().to_owned(),
        };
        Err(norn_console::refusal(
            &message,
            json!({"error":error,"class":class}),
        ))
    }
}

/// The exit for a refusal of a request with `effect` (Q23). Write outcomes
/// take priority over the fault class.
fn exit(error: &ErrorEnvelope, effect: Effect) -> u8 {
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
struct Unavailable {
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
}

fn outcome_unknown(message: impl AsRef<str>) -> Error {
    Error::from_failure(OutcomeUnknown {
        base: FatalError::new(literal(message.as_ref())),
    })
}

/// One shell word, quoted so a shell passes it through unchanged.
pub(crate) fn shell_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn connection_failure(error: HelloFailure, globals: &Globals) -> Error {
    if !matches!(&error, HelloFailure::NoToken)
        && !matches!(&error, HelloFailure::Connect {error,..} if error.kind()==std::io::ErrorKind::ConnectionRefused)
    {
        return unavailable(error.to_string());
    }
    match globals.invocation() {
        Some(command) => unavailable(format!("{error}. Start the host with {command} serve.")),
        None => unavailable(format!(
            "{error}. Start norn serve with the same settings path."
        )),
    }
}

impl Globals {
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
    fn registry_writes_and_activation_mutate_while_lookups_read() {
        for verb in [
            Verb::VaultRegister,
            Verb::VaultUnregister,
            Verb::VaultSet,
            Verb::VaultReload,
        ] {
            assert_eq!(Effect::of(verb), Effect::Mutates, "{verb}");
        }
        for verb in [
            Verb::VaultList,
            Verb::VaultResolve,
            Verb::VaultStatus,
            Verb::Count,
        ] {
            assert_eq!(Effect::of(verb), Effect::Reads, "{verb}");
        }
    }
}
