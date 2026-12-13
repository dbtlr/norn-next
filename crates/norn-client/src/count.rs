//! A named count sends one typed request on the connection that passed hello.
use std::num::NonZeroU16;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use super::{Globals, hello, resolve_endpoint, usage};
use http_body_util::Full;
use hyper::{Request, body::Bytes, header::CONTENT_TYPE};
use loomcli_core::{
    Command, Context, Error, Failure, FatalError, Inputs, ValueResult, ViewContext,
};
use norn_config::{Channel, ConfigDirs, machine::tokens};
use norn_console::{
    Column, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, table,
};
use norn_wire::{
    BuildIdentity, CountParams, CountReport, ErrorEnvelope, FaultClass, GroupKey, HelloFailure,
    HelloState, Predicate, Tally, Unsatisfied, VaultAddress, VaultAnswer, VaultName, Verb,
};
use serde_json::json;
use tokio::time::timeout;

type Answer = VaultAnswer<CountReport>;

#[derive(Inputs)]
pub(super) struct Count {
    /// Group documents by this frontmatter field.
    #[option]
    by: String,
    /// Match a literal FIELD:VALUE.
    #[option]
    eq: Option<String>,
    /// Return at most this many groups.
    #[option]
    limit: Option<String>,
    /// Continue from the previous page's cursor.
    #[option]
    cursor: Option<String>,
}

impl Count {
    fn params(&self, globals: &Globals) -> Result<CountParams, Error> {
        let name = globals
            .vault
            .as_deref()
            .ok_or_else(|| usage("Supply --vault NAME to count a registered vault."))?;
        let name = VaultName::new(name).map_err(|e| usage(literal(&e.to_string())))?;
        if self.by.is_empty() {
            return Err(usage("Supply a field name after --by."));
        }
        let mut params =
            CountParams::new(VaultAddress::name(name)).with_by([GroupKey::field(&self.by)]);
        if let Some(pair) = &self.eq {
            let (key, value) = pair
                .split_once(':')
                .filter(|(key, _)| !key.is_empty())
                .ok_or_else(|| usage("Use --eq FIELD:VALUE."))?;
            params = params.with_predicates([Predicate::equal_to(key, value)]);
        }
        if let Some(limit) = &self.limit {
            let limit = limit
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| usage("Supply a positive integer for --limit."))?;
            params = params.with_limit(limit);
        }
        if let Some(cursor) = &self.cursor {
            params = params.with_after(
                serde_json::from_str(cursor)
                    .map_err(|_| usage("Use the cursor from the previous page."))?,
            );
        }
        Ok(params)
    }
}

pub(super) fn command(
    build: &'static str,
    status: Arc<OnceLock<u8>>,
) -> Command<Count, ValueResult<Answer>> {
    let help = HelpCommandFacts::new()
        .details(
            "Select a registered vault with --vault NAME. The host must already be running. \
            A document can occur in several groups. Use --cursor for the next page. \
            See norn --help for global options.",
        )
        .examples([CommandExample::new("count --vault notes --by status")]);
    Command::new("count")
        .description("Count documents grouped by a frontmatter field.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Count>()
        .result(norn_console::page_views(human, |meta| {
            meta["report"].as_object_mut()?.remove("rows")
        }))
        .action(move |ctx: Context<Count, ValueResult<Answer>>| {
            let status = status.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let params = ctx.inputs.params(&globals)?;
                let answer = send(&ctx, globals, params, build, &status).await?;
                let code = if answer.is_complete() { 0 } else { 3 };
                ctx.out.results(answer).await?;
                let _ = status.set(code);
                Ok(())
            }
        })
}

fn human(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let mut text = if answer.report.rows.is_empty() {
        "No groups matched.\n".to_owned()
    } else {
        let groups = Column::new("group")
            .header("Value")
            .format(
                |_, row: &Tally, _| match row.group.first().and_then(Option::as_ref) {
                    Some(value) => literal(&json!(value).to_string()),
                    None => "(absent)".to_owned(),
                },
            );
        table(TableConfig::new().columns(vec![groups, Column::new("count").header("Documents")]))
            .render(&answer.report.rows, ctx)?
    };
    for part in &answer.unsatisfied {
        let reason = match part {
            Unsatisfied::UnknownGroupKey {
                key, did_you_mean, ..
            }
            | Unsatisfied::UnknownPredicateKey {
                key, did_you_mean, ..
            } => {
                let hint = if did_you_mean.is_empty() {
                    "Check its spelling.".to_owned()
                } else {
                    let names = did_you_mean
                        .iter()
                        .map(|name| json!(name).to_string())
                        .collect::<Vec<_>>()
                        .join(" or ");
                    format!("Did you mean {names}?")
                };
                format!("Unknown field {}. {hint}", json!(key))
            }
            _ => json!(part).to_string(),
        };
        text.push_str(&format!("Unsatisfied: {}\n", literal(&reason)));
    }
    for advisory in &answer.advisories {
        text.push_str(&format!(
            "Warning: {}\n",
            literal(&json!(advisory).to_string())
        ));
    }
    if !answer.report.moved.is_empty() {
        text.push_str("Warning: The source changed between pages.\n");
    }
    if let Some(cursor) = &answer.report.next {
        text.push_str(&format!(
            "Continue with --cursor {}\n",
            literal(&shell_word(&json!(cursor).to_string()))
        ));
    }
    Ok(text)
}

#[derive(Debug, Failure)]
#[failure(code = "unavailable", exit_code = 24)]
struct Unavailable {
    #[failure(base)]
    base: FatalError,
}

fn unavailable(message: impl AsRef<str>) -> Error {
    Error::from_failure(Unavailable {
        base: FatalError::new(literal(message.as_ref())),
    })
}

fn shell_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn connection_failure(error: HelloFailure, globals: &Globals) -> Error {
    if !matches!(&error, HelloFailure::NoToken)
        && !matches!(&error, HelloFailure::Connect {error,..} if error.kind()==std::io::ErrorKind::ConnectionRefused)
    {
        return unavailable(error.to_string());
    }
    let mut command = "norn".to_owned();
    if let Some(path) = &globals.config {
        let Some(path) = path.to_str() else {
            return unavailable(format!(
                "{error}. Start norn serve with the same settings path."
            ));
        };
        command.push_str(&format!(" --config {}", shell_word(path)));
    }
    if let Some(port) = globals.port {
        command.push_str(&format!(" --port {port}"));
    }
    unavailable(format!("{error}. Start the host with {command} serve."))
}

async fn send(
    ctx: &Context<Count, ValueResult<Answer>>,
    globals: Globals,
    params: CountParams,
    build: &'static str,
    status: &OnceLock<u8>,
) -> Result<Answer, Error> {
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
    let mut verified = timeout(
        Duration::from_secs(1),
        hello::dial(endpoint.address(), Channel::COMPILED.into(), &tokens),
    )
    .await
    .map_err(|_| unavailable("The host did not complete verification within one second."))?
    .map_err(|error| connection_failure(error, &globals))?;
    let facts = verified.answer().facts();
    if !facts.is_build(BuildIdentity::new(build)) {
        return Err(unavailable(
            "The running host is a different build. Restart it with this version of norn.",
        ));
    }
    if facts.state() == HelloState::Draining {
        return Err(unavailable(
            "The host is draining. Try again after it stops.",
        ));
    }
    let request = Request::post(format!("/v1/wire/{}", Verb::Count.as_str()))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(
            serde_json::to_vec(&params).expect("count params serialize"),
        )))
        .expect("fixed count request");
    let reply = timeout(Duration::from_secs(60), verified.send(request))
        .await
        .map_err(|_| unavailable("The host did not answer count within 60 seconds."))?
        .map_err(|e| unavailable(format!("Reading the count response failed: {e}")))?;
    let malformed =
        |_| unavailable("The host returned an invalid count response. Check the running host.");
    if reply.status().is_success() {
        return serde_json::from_slice(reply.body()).map_err(malformed);
    }
    let error: ErrorEnvelope = serde_json::from_slice(reply.body()).map_err(malformed)?;
    let class = error.fault_class();
    let _ = status.set(exit(class));
    Err(norn_console::refusal(
        error.message(),
        json!({"error":error,"class":class}),
    ))
}

fn exit(class: FaultClass) -> u8 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_refusals_follow_the_fault_class_not_the_http_status() {
        assert_eq!(FaultClass::ALL.map(exit), [2, 20, 21, 22, 23, 24, 25, 26]);
    }
}
