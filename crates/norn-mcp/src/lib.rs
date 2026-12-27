//! Pure MCP translation over the native wire vocabulary: the tool
//! definitions derived from it, one tool that previews any write and standalone help
//! ([`ToolList`]), and every message `/mcp`
//! reads and answers ([`message`]). No transport, no async and no I/O.
use norn_wire::{ApplyMode, Verb, VerbEffect};
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt;
use std::sync::Arc;

mod discovery;
mod help;
pub mod message;
mod preview;

pub use help::INSTRUCTIONS;
pub use message::{
    Answer, Call, Headers, LEGACY_VERSION, MODERN_VERSION, Message, Misplaced, Reply, Revision,
    Splice, ToolRoute, handle, wire_body,
};

/// A params schema cannot safely be translated for discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError(pub Verb);
impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} has an unsupported tool input schema", self.0)
    }
}
impl std::error::Error for SchemaError {}

/// Hints describe effects, not the pool a call runs on.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotations {
    pub read_only_hint: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    pub open_world_hint: bool,
}

/// What a call to a tool runs.
#[derive(Clone, Copy, Debug)]
pub enum Target {
    /// One verb, applying where the verb takes a mode.
    Wire { verb: Verb, mode: Option<ApplyMode> },
    /// The verb that the call's `action` names, in its preview mode.
    Preview,
    /// Nothing native: the protocol layer answers it.
    Help,
}

/// One advertised tool and how to answer it.
#[derive(Debug, Serialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
    pub annotations: Annotations,
    #[serde(rename = "_meta")]
    pub meta: Value,
    #[serde(skip)]
    pub target: Target,
}

/// The verbs served on the native wire route and never as MCP tools: the
/// token commands, `transition_prepare`, `vault_set_audit`,
/// `vault_recover_audit`, `audit_export` and `audit_purge`, the named exceptions to the rule that every served verb is a tool.
///
/// Credential management is not offered to every MCP client as a tool,
/// preparing a version change is the operator's step through
/// `norn serve --prepare`, and an audit setting can end access to the record
/// of what an agent did, or start storing private text. So can a recovery,
/// which is a person's decision too, and a purge deletes such evidence for
/// good. An export is a file's worth of text in parts only a program puts
/// together, and `audit` pages through the same selection. So these eight stay on
/// the authenticated native route the CLI uses. That is no access rule: any holder of a stored bearer
/// can send them on that route.
/// [`ToolList::derive`]
/// leaves them out whatever it is handed, so they are absent from
/// `tools/list`, and a `tools/call` naming one resolves no tool and is
/// refused as an unknown tool. The exception is these eight names, not a
/// rule about administrative verbs: every other served verb, the registry
/// verbs included, keeps its tool.
pub const NATIVE_ONLY: [Verb; 8] = [
    Verb::TokenAdd,
    Verb::TokenList,
    Verb::TokenRevoke,
    Verb::TransitionPrepare,
    Verb::VaultSetAudit,
    Verb::VaultRecoverAudit,
    Verb::AuditExport,
    Verb::AuditPurge,
];

/// Tool definitions derived from the served wire vocabulary at startup.
/// Preparing result bytes does not derive these schemas again.
#[derive(Debug)]
pub struct ToolList {
    pub tools: Vec<Tool>,
}

/// What the serving process keeps from one derivation: the two encoded
/// `tools/list` results, the name and target of each tool a call is
/// resolved by, and the server identity every 2026-07-28 result carries.
#[derive(Debug)]
pub struct PreparedToolLists {
    pub legacy_body: Vec<u8>,
    pub modern_body: Vec<u8>,
    /// Each served tool's name and what it runs, in list order.
    pub tools: Vec<ToolRoute>,
    /// The server identity, `{"name":"norn","version":<build>}`, as JSON.
    pub server_info: Arc<str>,
}

impl ToolList {
    /// Derive the served verbs in vocabulary order, excluding [`NATIVE_ONLY`],
    /// then append the tool that previews the writes among them and the
    /// protocol's own help tool.
    pub fn derive(served: impl IntoIterator<Item = Verb>) -> Result<Self, SchemaError> {
        let served: std::collections::BTreeSet<_> =
            served.into_iter().map(|verb| verb.as_str()).collect();
        let (mut tools, mut writers) = (Vec::new(), Vec::new());
        for verb in Verb::ALL {
            if !served.contains(verb.as_str()) || NATIVE_ONLY.contains(&verb) {
                continue;
            }
            let schema = verb.params_schema().to_value();
            let (input_schema, removed) = input_schema(verb, schema)?;
            if verb.takes_mode() {
                writers.push(verb.as_str());
            }
            tools.push(Tool::new(
                verb.as_str().to_owned(),
                discovery::description(verb, removed)?,
                input_schema,
                Target::Wire {
                    verb,
                    mode: verb.takes_mode().then_some(ApplyMode::Apply),
                },
            ));
        }
        if !writers.is_empty() {
            tools.push(preview::tool(&writers));
        }
        tools.push(help::tool());
        Ok(Self { tools })
    }

    /// Encode the revision-specific results using the hello's build identity.
    /// Both bodies serialize the borrowed tools directly: building a JSON tree
    /// of the list first would copy every schema once per revision.
    pub fn prepare(&self, build: &str) -> PreparedToolLists {
        #[derive(Serialize)]
        struct LegacyResult<'a> {
            tools: &'a [Tool],
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct ModernResult<'a> {
            tools: &'a [Tool],
            result_type: &'static str,
            ttl_ms: u64,
            cache_scope: &'static str,
            #[serde(rename = "_meta")]
            meta: Value,
        }
        let server_info = json!({"name": "norn", "version": build});
        let legacy_body =
            serde_json::to_vec(&LegacyResult { tools: &self.tools }).expect("tools serialize");
        let modern_body = serde_json::to_vec(&ModernResult {
            tools: &self.tools,
            result_type: "complete",
            ttl_ms: message::TTL_MS,
            cache_scope: "public",
            meta: json!({"io.modelcontextprotocol/serverInfo": server_info}),
        })
        .expect("tools serialize");
        PreparedToolLists {
            legacy_body,
            modern_body,
            tools: self
                .tools
                .iter()
                .map(|tool| ToolRoute {
                    name: tool.name.clone(),
                    target: tool.target,
                })
                .collect(),
            server_info: server_info.to_string().into(),
        }
    }
}

/// Adapt native params for discovery. The flag tells the tool description
/// to explain presence or constant assertions removed from the root.
pub fn input_schema(verb: Verb, mut schema: Value) -> Result<(Value, bool), SchemaError> {
    let root = schema.as_object_mut().ok_or(SchemaError(verb))?;
    // The native params title and examples describe the wire verb. The
    // tool carries its own instructions, including which calls write.
    root.remove("title");
    root.remove("description");
    if verb.takes_mode() {
        if let Some(properties) = root.get_mut("properties").and_then(Value::as_object_mut) {
            properties.remove("mode");
            properties.insert("answer".into(), answer_field());
            if let Some(approve) = properties.get_mut("approve").and_then(Value::as_object_mut) {
                // The native default is a `null` that the reader refuses.
                approve.remove("default");
                approve.insert(
                    "description".into(),
                    json!("The `approval` that `preview` answered for these arguments."),
                );
            }
            // This native prose offers the pinned address discovery leaves out.
            if verb == Verb::VaultMigrate
                && let Some(vault) = properties.get_mut("vault").and_then(Value::as_object_mut)
            {
                vault.remove("description");
            }
        }
        if let Some(required) = root.get_mut("required").and_then(Value::as_array_mut) {
            required.retain(|key| key != "mode");
        }
    }
    root.remove("$schema");
    let properties = root.get("properties").cloned().unwrap_or(json!({}));
    let mut removed = false;
    for key in ["oneOf", "anyOf", "allOf", "not"] {
        if let Some(assertion) = root.remove(key) {
            let valid = if key == "not" {
                presence(&assertion, &properties)
            } else {
                assertion.as_array().is_some_and(|branches| {
                    !branches.is_empty()
                        && branches.iter().all(|branch| presence(branch, &properties))
                })
            };
            if !valid {
                return Err(SchemaError(verb));
            }
            removed = true;
        }
    }
    root.insert("type".into(), json!("object"));
    discovery::compact(verb, &mut schema)?;
    Ok((schema, removed))
}

/// How much an answer holds, which over MCP is little unless asked for.
fn answer_field() -> Value {
    json!({"enum": ["short", "full"], "default": "short"})
}

fn presence(value: &Value, properties: &Value) -> bool {
    value.as_object().is_some_and(|object| {
        object.iter().all(|(key, value)| match key.as_str() {
            "required" => value.as_array().is_some_and(|keys| {
                keys.iter().all(|key| {
                    key.as_str()
                        .is_some_and(|key| properties.get(key).is_some())
                })
            }),
            "not" => presence(value, properties),
            "anyOf" => value.as_array().is_some_and(|branches| {
                !branches.is_empty() && branches.iter().all(|branch| presence(branch, properties))
            }),
            "properties" => value.as_object().is_some_and(|entries| {
                entries.iter().all(|(key, assertion)| {
                    properties.get(key).is_some()
                        && assertion.as_object().is_some_and(|assertion| {
                            assertion.len() == 1 && assertion.contains_key("const")
                        })
                })
            }),
            _ => false,
        })
    })
}

impl Tool {
    fn new(name: String, description: String, input_schema: Value, target: Target) -> Self {
        let effect = match target {
            Target::Help | Target::Preview => VerbEffect::Reads,
            Target::Wire { verb, .. } => verb.effect(),
        };
        let (group, destructive_hint) = match effect {
            VerbEffect::Reads => ("read", None),
            VerbEffect::Writes { destructive } => ("write", Some(destructive)),
            VerbEffect::Administers { destructive } => ("admin", Some(destructive)),
        };
        Self {
            name,
            description,
            input_schema,
            annotations: Annotations {
                read_only_hint: group == "read",
                destructive_hint,
                open_world_hint: false,
            },
            meta: json!({"modgud/groups": [group]}),
            target,
        }
    }

    /// The native params body for `arguments`, the raw JSON object a caller
    /// sent: the bytes as they arrived, with what the tool settles spliced in
    /// through [`wire_body`]. The arguments are never parsed and re-serialized,
    /// so key order and a duplicate key reach the wire parser exactly as sent.
    /// The tool owns mode; a caller cannot override it.
    pub fn wire_body(&self, arguments: &[u8]) -> Result<Vec<u8>, &'static str> {
        let object = serde_json::from_slice::<&serde_json::value::RawValue>(arguments)
            .map_err(|_| "arguments must be JSON")?;
        if !object.get().starts_with('{') {
            return Err("arguments must be an object");
        }
        let Target::Wire { mode, .. } = self.target else {
            return Err("this tool has no native parameters of its own");
        };
        wire_body(arguments, mode)
            .map(std::borrow::Cow::into_owned)
            .map_err(|_| "mode is fixed by the tool")
    }
}
