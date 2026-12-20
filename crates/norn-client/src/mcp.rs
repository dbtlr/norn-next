//! `norn mcp`: a stdio bridge from an MCP client to this channel's host. It
//! reads one JSON-RPC message per line on stdin, POSTs each to the host's
//! `/mcp` endpoint, and writes the host's answer as one line on stdout.
//!
//! **Framing only.** The host owns every tool definition and every answer:
//! the bridge declares no tool, reads no argument and renders nothing. From
//! each frame it reads only what an HTTP MCP client puts in headers
//! (`frame.rs`): the protocol revision, the method and a tool call's name,
//! and the revision a 2025-era `initialize` negotiated, which it carries on
//! every later 2025-era message. So a frame's answer is exactly the host's,
//! a protocol error stays the host's frame, and the token commands stay
//! unreachable here as they are at `/mcp`.
//!
//! **Verified dialing, shared and nothing else.** Every connection, the first
//! and every one opened again after a loss, comes from the dialing every
//! host-bound command uses ([`Client::open`]): its own hello before the
//! bearer, launch only where the invocation may (Q35), and a failed
//! verification that is never taken for an absent host. Only startup can
//! take over an on-demand host of another build.
//!
//! **No message is sent twice.** Messages are forwarded one at a time, in
//! order. A connection that closed while idle is replaced before a message is
//! sent on it. Once a message is sent, a lost connection or a missing answer
//! is answered with an error frame saying it may have run, the connection is
//! dropped, and the next message dials afresh.
//!
//! **Stdout holds frames only.** Each write is one whole message and its
//! newline. Diagnostics, which only a notification's lost delivery and a
//! launch's unwritable log need, go to stderr. The first connection is made
//! before any frame is read: a host that cannot be reached ends the bridge
//! with the same report and exit as any command, on stderr.
//!
//! **Bounded.** A frame is held only up to the host's own body bound, and a
//! longer one is refused with an error frame as it streams past. A forwarded
//! message waits for its answer up to the `--timeout`, or else the stall
//! interval, since the bridge sees no progress of its own; waiting for the
//! next frame is never bounded. End of input ends the bridge, exit 0, once
//! every answer is written; a closed stdout ends it with exit 1.

mod frame;

use std::io::{self, Write};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{ACCEPT, CONTENT_TYPE, HeaderValue};
use hyper::{Request, StatusCode};
use loomcli_core::{Command, Context, Error, FatalError, NoInputs};
use norn_config::ConfigDirs;
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{ErrorDetail, ErrorEnvelope, FaultClass};
use serde::Serialize;
use tokio::sync::mpsc;

use self::frame::{FRAME_BYTES, INTERNAL_ERROR, INVALID_REQUEST, Incoming, Input, Lines, Outgoing};
use super::Globals;
use super::connect::{Launched, Reach};
use super::dispatch::{Client, Link, Unreachable};
use super::hello::Verified;
use super::wait::Pace;

/// Why `mcp` declares no `--vault`: the hint under Loom's refusal of it
/// (`lib.rs`).
pub(super) const NO_VAULT: &str =
    "The bridge serves every registered vault: name one in each tool call's arguments.";

/// The host's MCP endpoint.
const MCP_PATH: &str = "/mcp";

pub(super) fn command(client: Client) -> Command<NoInputs> {
    Command::new("mcp")
        .description("Bridge an MCP client on stdin and stdout to this channel's host.")
        .extend([HELP_COMMAND.value(
            HelpCommandFacts::new()
                .details(
                    "For an MCP client that starts its servers as commands. Reads one JSON-RPC \
                     message per line on stdin, sends each to the host's /mcp endpoint, and \
                     writes the host's answer as one line on stdout. The host serves the tools; \
                     name a vault in each tool call's arguments, since mcp takes no --vault. \
                     Stdout carries protocol messages only; diagnostics go to stderr. A \
                     message lost with the host connection is answered with an error and never \
                     sent again. --timeout bounds each message, not the time between them. End \
                     of input stops the bridge. See norn --help for global options.",
                )
                .examples([
                    CommandExample::new("mcp"),
                    CommandExample::new("mcp --port 4100"),
                ]),
        )])
        .action(move |ctx: Context<NoInputs>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let dirs = Client::dirs(&ctx)?;
                let endpoint = client
                    .endpoint(&ctx, &globals, &dirs)
                    .await?
                    .map_err(|e| ctx.out.fatal(literal(&e.to_string())))?;
                let mut bridge = Bridge {
                    reach: globals.reach(),
                    client: &client,
                    ctx: &ctx,
                    globals: &globals,
                    dirs,
                    endpoint,
                    verified: None,
                    negotiated: None,
                    launched: Vec::new(),
                };
                let first = bridge.connect(Instant::now()).await;
                bridge.verified = Some(first.map_err(Unreachable::into_error)?);
                // The executable at our path may change while we read stdin.
                // Even a host we launch from here on may be another build.
                bridge.reach = Reach::BridgeReconnect {
                    launch: bridge.reach.may_launch(),
                };
                bridge.run(read_stdin()).await?;
                client.finish(&ctx, 0).await
            }
        })
}

/// One bridge's dialing facts and the connection it forwards on.
struct Bridge<'a> {
    client: &'a Client,
    ctx: &'a Context<NoInputs>,
    globals: &'a Globals,
    dirs: ConfigDirs,
    endpoint: SocketAddr,
    reach: Reach,
    /// The open connection; `None` once a message was lost on it.
    verified: Option<Verified>,
    /// The revision a 2025-era `initialize` negotiated.
    negotiated: Option<HeaderValue>,
    /// The hosts this bridge launched that may still run. Each is reaped
    /// once it has exited, never waited on or stopped while it runs.
    launched: Vec<Box<dyn Launched>>,
}

/// Why a message got no answer from the host.
enum Unanswered {
    /// It was never sent: no verified host could be reached.
    NotSent(String),
    /// It was sent, and the connection was lost or its wait ran out.
    InFlight(String),
}

impl Bridge<'_> {
    /// A newly verified connection, through the dialing every host-bound
    /// command shares, its `--timeout` counted from `began`.
    async fn connect(&mut self, began: Instant) -> Result<Verified, Unreachable> {
        let (verified, launched) = self
            .client
            .open(
                self.ctx,
                self.globals,
                began,
                self.dirs.clone(),
                self.endpoint,
                self.reach,
            )
            .await
            .map(Link::into_verified)?;
        self.launched.extend(launched);
        Ok(verified)
    }

    /// Forward each frame in order and write its answer, until stdin ends.
    async fn run(&mut self, mut inputs: mpsc::Receiver<Input>) -> Result<(), Error> {
        while let Some(input) = inputs.recv().await {
            let frame = match input {
                Input::Line(line) => match frame::message(line) {
                    Some(message) => self.forward(message).await?,
                    None => None,
                },
                Input::Oversized => Some(frame::error_frame(
                    None,
                    INVALID_REQUEST,
                    "The message is over 256 MiB, the most the host reads. It was not sent.",
                    None::<&()>,
                )),
                Input::End => break,
                Input::Failed(error) => {
                    return Err(fatal(format!(
                        "Reading the MCP client's input failed: {error}."
                    )));
                }
            };
            if let Some(frame) = frame {
                write_frame(&frame).map_err(|error| {
                    fatal(format!("Writing to the MCP client failed: {error}."))
                })?;
            }
        }
        Ok(())
    }

    /// Send one message and turn what came back into the frame to write, if
    /// any. Only a local failure is an `Err`; everything the host or the
    /// connection did is a frame or, for a notification, a diagnostic.
    async fn forward(&mut self, message: Vec<u8>) -> Result<Option<Vec<u8>>, Error> {
        let outgoing = frame::outgoing(&message, self.negotiated.as_ref());
        let (status, body) = match self.exchange(&outgoing, message).await? {
            Ok(answer) => answer,
            Err(Unanswered::NotSent(reason)) => {
                let reason = reason.trim_end();
                let stop = if reason.ends_with(['.', '!', '?']) {
                    ""
                } else {
                    "."
                };
                let message = format!("{reason}{stop} The message was not sent.");
                return self.composed(&outgoing, &message, None::<&()>).await;
            }
            Err(Unanswered::InFlight(cause)) => {
                let message =
                    format!("{cause} It may have run on the host; norn mcp did not send it again.");
                let envelope = ErrorEnvelope::new(message.clone(), ErrorDetail::outcome_unknown());
                let data = Failure::of(&envelope);
                return self.composed(&outgoing, &message, Some(&data)).await;
            }
        };
        if outgoing.initialize
            && status == 200
            && let Some(version) = frame::negotiated(&body)
        {
            self.negotiated = Some(version);
        }
        match frame::incoming(&body) {
            Incoming::Frame(frame) => Ok(Some(frame)),
            Incoming::Nothing if outgoing.id.is_none() => Ok(None),
            Incoming::Nothing => {
                let message = format!("The host answered with status {status} and no message.");
                self.composed(&outgoing, &message, None::<&()>).await
            }
            // The host's own refusal before it read the message, such as a
            // revoked bearer or a full or draining host: its envelope, as a
            // failed tool call carries one.
            Incoming::NotMessage => match serde_json::from_slice::<ErrorEnvelope>(&body) {
                Ok(envelope) => {
                    let data = Failure::of(&envelope);
                    self.composed(&outgoing, envelope.message(), Some(&data))
                        .await
                }
                Err(_) => {
                    let message = format!(
                        "The host returned an answer that is not an MCP message (status \
                         {status}). The message may have run on the host."
                    );
                    self.composed(&outgoing, &message, None::<&()>).await
                }
            },
        }
    }

    /// Carry one message to the host's answer: a verified connection first,
    /// replacing one that closed while idle, then one send, never repeated.
    async fn exchange(
        &mut self,
        outgoing: &Outgoing,
        message: Vec<u8>,
    ) -> Result<Result<(u16, Bytes), Unanswered>, Error> {
        let began = Instant::now();
        // A launched host that idled out, drained or was taken over has
        // exited: reap it, or it stays a zombie for the bridge's lifetime.
        self.launched.retain_mut(|host| host.exited().is_none());
        let mut verified = match self.verified.take().filter(|open| !open.is_closed()) {
            Some(open) => open,
            None => match self.connect(began).await {
                Ok(verified) => verified,
                Err(Unreachable::Local(error)) => return Err(error),
                Err(Unreachable::Host(reason, launched)) => {
                    self.launched.extend(launched);
                    return Ok(Err(Unanswered::NotSent(reason.message)));
                }
            },
        };
        let mut request = Request::post(MCP_PATH)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(Full::new(Bytes::from(message)))
            .expect("a fixed MCP request");
        request
            .headers_mut()
            .extend(outgoing.headers.iter().cloned());
        let (limit, waited) = match self.globals.timeout {
            Some(timeout) => (
                timeout.saturating_sub(began.elapsed()),
                format!("the --timeout of {}", seconds(timeout)),
            ),
            None => (
                Pace::CHANNEL.stall,
                format!("{} seconds", Pace::CHANNEL.stall.as_secs()),
            ),
        };
        // On any outcome but an answer, and on a refused bearer, `verified`
        // is dropped here: its connection closes, and nothing it carried is
        // sent again. The bearer is fixed when the connection is dialed, so
        // only a fresh dial presents the token file's current token.
        Ok(
            match tokio::time::timeout(limit, verified.send(request)).await {
                Ok(Ok(reply)) => {
                    if reply.status() != StatusCode::UNAUTHORIZED {
                        self.verified = Some(verified);
                    }
                    Ok((reply.status().as_u16(), reply.into_body()))
                }
                Ok(Err(error)) => Err(Unanswered::InFlight(format!(
                    "The host connection was lost before it answered: {error}."
                ))),
                Err(_) => Err(Unanswered::InFlight(format!(
                    "The host did not answer within {waited}."
                ))),
            },
        )
    }

    /// An error frame for a request, or for a notification, which has no
    /// answer, the same words on stderr.
    async fn composed(
        &self,
        outgoing: &Outgoing,
        message: &str,
        data: Option<&impl Serialize>,
    ) -> Result<Option<Vec<u8>>, Error> {
        match outgoing.id.as_deref() {
            Some(id) => Ok(Some(frame::error_frame(
                Some(id),
                INTERNAL_ERROR,
                message,
                data,
            ))),
            None => {
                let method = outgoing.method.as_deref().unwrap_or("a notification");
                self.ctx
                    .out
                    .warn(literal(&format!("{method} was not delivered: {message}")))
                    .await?;
                Ok(None)
            }
        }
    }
}

/// A host refusal as `data`, in the shape a failed tool call's
/// `structuredContent` has.
#[derive(Serialize)]
struct Failure<'a> {
    error: &'a ErrorEnvelope,
    class: FaultClass,
}

impl<'a> Failure<'a> {
    fn of(envelope: &'a ErrorEnvelope) -> Self {
        Failure {
            error: envelope,
            class: envelope.fault_class(),
        }
    }
}

fn seconds(timeout: Duration) -> String {
    if timeout.subsec_millis() == 0 {
        format!("{}s", timeout.as_secs())
    } else {
        format!("{}ms", timeout.as_millis())
    }
}

fn fatal(message: String) -> Error {
    Error::from_failure(FatalError::new(literal(&message)))
}

/// Stdin's frames, read on a thread of their own so a blocked read never
/// holds the runtime, at most two frames ahead of the one being forwarded:
/// one waiting in the channel and one read behind it. The thread
/// is never joined: the process may end while it waits on input.
fn read_stdin() -> mpsc::Receiver<Input> {
    let (sender, inputs) = mpsc::channel(1);
    std::thread::spawn(move || {
        let mut lines = Lines::new(io::stdin().lock(), FRAME_BYTES);
        loop {
            let input = lines.next_input();
            let last = matches!(input, Input::End | Input::Failed(_));
            if sender.blocking_send(input).is_err() || last {
                return;
            }
        }
    });
    inputs
}

/// The bridge's one stdout write: a whole frame and its newline, flushed.
/// Protocol frames go straight to the transport so terminal formatting
/// cannot change their bytes.
#[allow(clippy::disallowed_methods)]
fn write_frame(frame: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(frame)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use serde_json::value::RawValue;

    use super::*;

    #[test]
    fn a_lost_message_carries_an_outcome_unknown_envelope() {
        let envelope = ErrorEnvelope::new("lost", ErrorDetail::outcome_unknown());
        let value = serde_json::to_value(Failure::of(&envelope)).unwrap();
        assert_eq!(value["error"]["detail"]["code"], "serve/outcome-unknown");
        assert_eq!(value["class"], "unavailable");
        let id = RawValue::from_string("3".to_owned()).unwrap();
        let frame = frame::error_frame(Some(&id), INTERNAL_ERROR, "lost", Some(&value));
        assert!(!frame.contains(&b'\n'));
    }
}
