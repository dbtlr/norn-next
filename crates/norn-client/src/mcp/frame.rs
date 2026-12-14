//! The stdio side of `norn mcp`, as pure functions over bytes: newline-
//! delimited frames read within a bound, the headers an HTTP MCP client
//! would send for a frame, the host's answer turned back into one frame, and
//! the few error frames the bridge composes itself.
//!
//! **Only what forwarding needs is read.** A frame is peeked at for its `id`,
//! `method`, tool `name` and `_meta` protocol version, borrowing raw values
//! from the frame's own bytes; no tree of the message is built and nothing is
//! checked. A frame that does not peek is forwarded as it stands, and the
//! host, which owns every answer, says what is wrong with it.

use std::io::{self, BufRead};

use hyper::header::{HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// The longest frame forwarded, in bytes before its newline: `norn-serve`'s
/// body bound for `/mcp`, restated because the client has no edge to the
/// serving crate. A longer frame would be refused by the host anyway, so the
/// bridge refuses it without holding it.
pub(crate) const FRAME_BYTES: usize = 256 * 1024 * 1024;

/// JSON-RPC's invalid-request code: a frame over [`FRAME_BYTES`].
pub(crate) const INVALID_REQUEST: i32 = -32600;
/// JSON-RPC's internal-error code: a request the bridge could not carry to
/// an answer.
pub(crate) const INTERNAL_ERROR: i32 = -32603;

const PROTOCOL_VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");
const METHOD: HeaderName = HeaderName::from_static("mcp-method");
const NAME: HeaderName = HeaderName::from_static("mcp-name");

/// One read from stdin.
#[derive(Debug)]
pub(crate) enum Input {
    /// A frame's bytes, without its newline.
    Line(Vec<u8>),
    /// A frame over the bound, discarded as it arrived.
    Oversized,
    /// Stdin ended.
    End,
    /// Stdin failed.
    Failed(io::Error),
}

/// Newline-delimited frames from `reader`, each held only up to `bound`
/// bytes: a longer one is discarded as it arrives and reported once.
pub(crate) struct Lines<R> {
    reader: R,
    bound: usize,
}

impl<R: BufRead> Lines<R> {
    pub(crate) fn new(reader: R, bound: usize) -> Self {
        Lines { reader, bound }
    }

    /// The next frame. A last frame with no newline before the end of input
    /// is still a frame.
    pub(crate) fn next_input(&mut self) -> Input {
        let mut line = Vec::new();
        let mut over = false;
        loop {
            let available = match self.reader.fill_buf() {
                Ok(available) => available,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Input::Failed(error),
            };
            if available.is_empty() {
                return match (over, line.is_empty()) {
                    (true, _) => Input::Oversized,
                    (false, true) => Input::End,
                    (false, false) => Input::Line(line),
                };
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let part = &available[..newline.unwrap_or(available.len())];
            if !over {
                if line.len() + part.len() > self.bound {
                    over = true;
                    line = Vec::new();
                } else {
                    line.extend_from_slice(part);
                }
            }
            let used = newline.map_or(available.len(), |at| at + 1);
            self.reader.consume(used);
            if newline.is_some() {
                return if over {
                    Input::Oversized
                } else {
                    Input::Line(line)
                };
            }
        }
    }
}

/// A frame with its `\r` before the newline dropped, or `None` for a blank
/// line, which carries no message.
pub(crate) fn message(mut line: Vec<u8>) -> Option<Vec<u8>> {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    (!line.iter().all(u8::is_ascii_whitespace)).then_some(line)
}

/// What forwarding one frame needs to know of it.
#[derive(Debug, Default)]
pub(crate) struct Outgoing {
    /// The headers an HTTP MCP client sends with this message.
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
    /// The request id as its JSON, where the frame is a request whose id
    /// reads: the address of an error frame the bridge composes.
    pub(crate) id: Option<Box<RawValue>>,
    /// The method, for a diagnostic about a notification.
    pub(crate) method: Option<String>,
    /// A 2025-era `initialize`, whose answer names the negotiated revision.
    pub(crate) initialize: bool,
}

#[derive(Deserialize)]
struct Peek<'a> {
    #[serde(default, borrow)]
    id: Option<&'a RawValue>,
    #[serde(default, borrow)]
    method: Option<&'a RawValue>,
    #[serde(default, borrow)]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct PeekParams<'a> {
    #[serde(default, borrow)]
    name: Option<&'a RawValue>,
    #[serde(rename = "_meta", default, borrow)]
    meta: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct PeekMeta<'a> {
    #[serde(rename = "io.modelcontextprotocol/protocolVersion", default, borrow)]
    protocol_version: Option<&'a RawValue>,
}

fn string(raw: Option<&RawValue>) -> Option<String> {
    serde_json::from_str::<String>(raw?.get()).ok()
}

/// Whether `json` opens an object: a struct would also read from an array.
fn is_object(json: &[u8]) -> bool {
    json.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{')
}

/// Whether `raw` is a JSON-RPC request id: a string or an integer.
fn is_request_id(raw: &str) -> bool {
    raw.starts_with('"')
        || ((raw.starts_with('-') || raw.starts_with(|c: char| c.is_ascii_digit()))
            && !raw.contains(['.', 'e', 'E']))
}

/// Read `frame` for forwarding. A 2026-07-28 message, one whose `_meta`
/// names its protocol version, carries that version, its method and, for a
/// tool call, the tool's name as headers. Any other message is 2025-era: it
/// carries the revision `initialize` negotiated, if one was, except on an
/// `initialize`, which negotiates.
pub(crate) fn outgoing(frame: &[u8], negotiated: Option<&HeaderValue>) -> Outgoing {
    if !is_object(frame) {
        return Outgoing::default();
    }
    let Ok(peek) = serde_json::from_slice::<Peek<'_>>(frame) else {
        return Outgoing::default();
    };
    let id = peek
        .id
        .filter(|id| is_request_id(id.get()))
        .map(ToOwned::to_owned);
    let method = string(peek.method);
    let params = peek
        .params
        .filter(|params| is_object(params.get().as_bytes()))
        .and_then(|params| serde_json::from_str::<PeekParams<'_>>(params.get()).ok());
    let version = params
        .as_ref()
        .and_then(|params| params.meta)
        .filter(|meta| is_object(meta.get().as_bytes()))
        .and_then(|meta| serde_json::from_str::<PeekMeta<'_>>(meta.get()).ok())
        .and_then(|meta| string(meta.protocol_version));
    let mut headers = Vec::new();
    let mut initialize = false;
    match version {
        Some(version) => {
            push(&mut headers, PROTOCOL_VERSION, &version);
            if let Some(method) = &method {
                push(&mut headers, METHOD, method);
                if method == "tools/call"
                    && let Some(name) = string(params.as_ref().and_then(|params| params.name))
                {
                    headers.push((NAME, tool_name(&name)));
                }
            }
        }
        None if method.as_deref() == Some("initialize") => initialize = id.is_some(),
        None => {
            if let Some(negotiated) = negotiated {
                headers.push((PROTOCOL_VERSION, negotiated.clone()));
            }
        }
    }
    Outgoing {
        headers,
        id,
        method,
        initialize,
    }
}

/// Add a header whose value the message supplied, where it can be one: a
/// value no header can carry is left out, and the host says it is missing.
fn push(headers: &mut Vec<(HeaderName, HeaderValue)>, name: HeaderName, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.push((name, value));
    }
}

/// `Mcp-Name` for `name`: as it stands where it is plain visible ASCII,
/// otherwise in the specification's base64 form, which the host decodes.
fn tool_name(name: &str) -> HeaderValue {
    let plain = name.bytes().all(|byte| byte.is_ascii_graphic())
        && !(name.starts_with("=?base64?") && name.ends_with("?="));
    let text = if plain {
        name.to_owned()
    } else {
        format!("=?base64?{}?=", base64(name.as_bytes()))
    };
    HeaderValue::from_str(&text).expect("visible ASCII is a header value")
}

/// Standard-alphabet base64, padded.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().enumerate().fold(0u32, |bits, (i, byte)| {
            bits | (u32::from(*byte) << (16 - 8 * i))
        });
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((bits >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct Initialized<'a> {
    #[serde(borrow)]
    result: InitializeResult<'a>,
}

#[derive(Deserialize)]
struct InitializeResult<'a> {
    #[serde(rename = "protocolVersion", borrow)]
    protocol_version: &'a RawValue,
}

/// The revision a successful `initialize` answer negotiated.
pub(crate) fn negotiated(answer: &[u8]) -> Option<HeaderValue> {
    let answer = serde_json::from_slice::<Initialized<'_>>(answer).ok()?;
    HeaderValue::from_str(&string(Some(answer.result.protocol_version))?).ok()
}

/// What the host's answer comes to on stdout.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Incoming {
    /// A JSON-RPC message: written as one frame.
    Frame(Vec<u8>),
    /// No body: a notification's 202, and nothing to write.
    Nothing,
    /// A body that is not a JSON-RPC message, such as the host's own
    /// refusal envelope before it read the message.
    NotMessage,
}

#[derive(Deserialize)]
struct PeekAnswer<'a> {
    #[serde(default, borrow)]
    jsonrpc: Option<&'a RawValue>,
}

/// Read the host's answer body. A JSON-RPC message is kept byte for byte,
/// except that a line break between its tokens becomes a space: valid JSON
/// holds no raw line break inside a string, so this changes no value and
/// keeps the frame on one line.
pub(crate) fn incoming(body: &[u8]) -> Incoming {
    if body.is_empty() {
        return Incoming::Nothing;
    }
    if !is_object(body) {
        return Incoming::NotMessage;
    }
    match serde_json::from_slice::<PeekAnswer<'_>>(body) {
        Ok(PeekAnswer { jsonrpc: Some(_) }) => Incoming::Frame(
            body.iter()
                .map(|byte| match byte {
                    b'\n' | b'\r' => b' ',
                    other => *other,
                })
                .collect(),
        ),
        _ => Incoming::NotMessage,
    }
}

/// A JSON-RPC error frame the bridge composes: addressed to `id` where one
/// was read and omitted otherwise, as the host omits one.
pub(crate) fn error_frame(
    id: Option<&RawValue>,
    code: i32,
    message: &str,
    data: Option<&impl Serialize>,
) -> Vec<u8> {
    #[derive(Serialize)]
    struct Frame<'a, D> {
        jsonrpc: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<&'a RawValue>,
        error: Body<'a, D>,
    }
    #[derive(Serialize)]
    struct Body<'a, D> {
        code: i32,
        message: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<&'a D>,
    }
    serde_json::to_vec(&Frame {
        jsonrpc: "2.0",
        id,
        error: Body {
            code,
            message,
            data,
        },
    })
    .expect("an error frame serializes")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn read_all(input: &[u8], bound: usize, capacity: usize) -> Vec<String> {
        let reader = io::BufReader::with_capacity(capacity, input);
        let mut lines = Lines::new(reader, bound);
        let mut seen = Vec::new();
        loop {
            match lines.next_input() {
                Input::Line(line) => seen.push(String::from_utf8(line).unwrap()),
                Input::Oversized => seen.push("<oversized>".to_owned()),
                Input::End => return seen,
                Input::Failed(error) => panic!("{error}"),
            }
        }
    }

    /// Frames split at each newline whatever the read size, a frame over the
    /// bound is reported once and the next frame still reads, and a last
    /// frame without a newline is still a frame.
    #[test]
    fn frames_split_at_newlines_and_a_long_one_is_refused_without_being_held() {
        let input = b"{\"a\":1}\n0123456789ab\n\n{\"b\":2}";
        for capacity in [1, 3, 64] {
            assert_eq!(
                read_all(input, 10, capacity),
                ["{\"a\":1}", "<oversized>", "", "{\"b\":2}"],
                "read {capacity} bytes at a time"
            );
        }
        // At the bound exactly, a frame is kept.
        assert_eq!(read_all(b"0123456789\n", 10, 4), ["0123456789"]);
        assert_eq!(read_all(b"0123456789a", 10, 4), ["<oversized>"]);
        assert!(read_all(b"", 10, 4).is_empty());
    }

    #[test]
    fn a_blank_line_is_no_message_and_a_carriage_return_is_dropped() {
        assert_eq!(message(b"  \t".to_vec()), None);
        assert_eq!(message(b"\r".to_vec()), None);
        assert_eq!(message(b"{}\r".to_vec()), Some(b"{}".to_vec()));
        assert_eq!(message(b"x".to_vec()), Some(b"x".to_vec()));
    }

    fn header(outgoing: &Outgoing, name: &str) -> Option<String> {
        outgoing
            .headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.to_str().unwrap().to_owned())
    }

    /// A 2026-07-28 message names its version, method and tool in headers
    /// taken from the message itself.
    #[test]
    fn a_modern_message_carries_its_own_headers() {
        let frame = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
            "name":"count","arguments":{"vault":{"by":"name","name":"notes"}},
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                     "io.modelcontextprotocol/clientCapabilities":{}}}});
        let legacy = HeaderValue::from_static("2025-11-25");
        let out = outgoing(frame.to_string().as_bytes(), Some(&legacy));
        assert_eq!(
            header(&out, "mcp-protocol-version").as_deref(),
            Some("2026-07-28")
        );
        assert_eq!(header(&out, "mcp-method").as_deref(), Some("tools/call"));
        assert_eq!(header(&out, "mcp-name").as_deref(), Some("count"));
        assert_eq!(out.id.as_deref().map(RawValue::get), Some("7"));
        assert!(!out.initialize);

        // No name header outside a tool call.
        let frame = json!({"jsonrpc":"2.0","id":"a","method":"tools/list","params":{
            "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
        let out = outgoing(frame.to_string().as_bytes(), None);
        assert_eq!(header(&out, "mcp-method").as_deref(), Some("tools/list"));
        assert_eq!(header(&out, "mcp-name"), None);
        assert_eq!(out.id.as_deref().map(RawValue::get), Some("\"a\""));
    }

    /// A 2025-era message carries the negotiated revision, except the
    /// `initialize` that negotiates it; before one, it carries none.
    #[test]
    fn a_legacy_message_carries_the_negotiated_revision() {
        let negotiated = HeaderValue::from_static("2025-11-25");
        let init = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}"#;
        let out = outgoing(init, Some(&negotiated));
        assert!(out.initialize);
        assert!(out.headers.is_empty());

        let list = br#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let out = outgoing(list, Some(&negotiated));
        assert_eq!(
            header(&out, "mcp-protocol-version").as_deref(),
            Some("2025-11-25")
        );
        assert_eq!(header(&out, "mcp-method"), None);
        assert!(outgoing(list, None).headers.is_empty());

        // A notification has no id to answer.
        let note = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let out = outgoing(note, Some(&negotiated));
        assert!(out.id.is_none());
        assert_eq!(out.method.as_deref(), Some("notifications/initialized"));
    }

    /// Anything that does not peek is forwarded bare, for the host to name
    /// what is wrong; an id that is not a request id addresses nothing.
    #[test]
    fn a_frame_that_does_not_peek_is_forwarded_bare() {
        for frame in [
            &b"not json"[..],
            b"[1,2]",
            b"\"text\"",
            b"{\"id\":1,\"id\":2}",
        ] {
            let out = outgoing(frame, None);
            assert!(out.headers.is_empty() && out.id.is_none(), "{frame:?}");
        }
        let out = outgoing(br#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#, None);
        assert!(out.id.is_none());
        let out = outgoing(br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, None);
        assert!(out.id.is_none());
    }

    /// A tool name a header cannot carry plainly goes in the base64 form.
    #[test]
    fn a_tool_name_outside_visible_ascii_is_base64_encoded() {
        assert_eq!(tool_name("find"), "find");
        assert_eq!(tool_name("ünïcode"), "=?base64?w7xuw69jb2Rl?=");
        assert_eq!(tool_name("a b"), "=?base64?YSBi?=");
        assert_eq!(
            tool_name("=?base64?eA==?="),
            "=?base64?PT9iYXNlNjQ/ZUE9PT89?="
        );
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }

    #[test]
    fn an_initialize_answer_names_the_negotiated_revision() {
        let answer = br#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{}}}"#;
        assert_eq!(negotiated(answer).unwrap(), "2025-11-25");
        assert!(negotiated(br#"{"jsonrpc":"2.0","id":1,"error":{"code":1}}"#).is_none());
    }

    /// A JSON-RPC answer is written as one line with every value unchanged;
    /// an empty body writes nothing; anything else is not a message.
    #[test]
    fn an_answer_becomes_one_frame_with_its_values_unchanged() {
        let pretty =
            b"{\r\n  \"jsonrpc\": \"2.0\",\n  \"id\": 1,\n  \"result\": {\"text\": \"a\\nb\"}\n}";
        let Incoming::Frame(frame) = incoming(pretty) else {
            panic!("a message");
        };
        assert!(!frame.contains(&b'\n') && !frame.contains(&b'\r'));
        assert_eq!(
            serde_json::from_slice::<Value>(&frame).unwrap(),
            serde_json::from_slice::<Value>(pretty).unwrap()
        );
        assert_eq!(incoming(b""), Incoming::Nothing);
        assert_eq!(
            incoming(br#"{"message":"refused","detail":{}}"#),
            Incoming::NotMessage
        );
        assert_eq!(incoming(b"<html>"), Incoming::NotMessage);
    }

    #[test]
    fn a_composed_error_omits_an_unread_id() {
        let none: Option<&Value> = None;
        let frame = error_frame(None, INVALID_REQUEST, "too long", none);
        assert_eq!(
            serde_json::from_slice::<Value>(&frame).unwrap(),
            json!({"jsonrpc":"2.0","error":{"code":-32600,"message":"too long"}})
        );
        let id = RawValue::from_string("\"x\"".to_owned()).unwrap();
        let frame = error_frame(Some(&id), INTERNAL_ERROR, "lost", Some(&json!({"k": 1})));
        assert_eq!(
            serde_json::from_slice::<Value>(&frame).unwrap(),
            json!({"jsonrpc":"2.0","id":"x","error":{"code":-32603,"message":"lost","data":{"k":1}}})
        );
    }
}
