#![forbid(unsafe_code)]
//! Presentation policy shared by commands. All output goes through Loom, but
//! for a document's source ([`source`]), which no view may touch.

mod process;
pub use process::{options, options_with_argv};

pub use loomcli_plugins::help::extension::{CommandExample, HELP_COMMAND, HelpCommandFacts};
pub use loomcli_plugins::help::help;
pub use loomcli_plugins::interaction::interaction;

use std::io::{self, Write};

use loomcli_core::{
    Activation, Context, Error, Failure, FatalError, MiddlewareContext, Next, NoOptions, Out,
    Outcome, Plugin, ResultViews, View, ViewContext, escape, escape_control_characters,
};
use loomcli_plugins::format::{json, json_mapped, jsonl, jsonl_mapped};
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};

pub use loomcli_plugins::format::format;
use loomcli_plugins::records::{Field as RecordField, RecordsConfig, records};
pub use loomcli_plugins::table::{Column, TableConfig, table};

/// Quote terminal and markup control characters in a value supplied as data.
pub fn literal(value: &str) -> String {
    escape(&escape_control_characters(value))
}

/// The view for a file another program reads, such as a completion script
/// or a manual page: its bytes exactly, with Loom's markup delimiters
/// escaped so none is resolved, and no newline added.
pub fn generated_text() -> View<String> {
    View::new(|text: &String, _context: &ViewContext| escape(text))
}

/// Write a document's source on stdout: its bytes and nothing else, flushed.
///
/// **No view stands between them.** Every Loom view renders under the
/// destination's terminal policy, which may rewrite a control sequence, and a
/// message gains a newline it lacks, so the one output that promises exact
/// bytes writes them itself.
#[allow(clippy::disallowed_methods)] // The one stdout write that no view may rewrite.
pub fn source(text: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()
}

/// Whether the terminal can show this word without replacing any characters.
/// The shell cannot recover an original path from display escapes.
pub fn copyable(value: &str) -> bool {
    escape_control_characters(value) == value
}

/// Views for one page of a host answer: JSON writes it whole. JSON Lines
/// writes one `{"type":"row","row":…}` line per row that `take_rows` removes,
/// then one `{"type":"meta","meta":…}` line holding every other field in its
/// place, even for an empty page. When `take_rows` finds no page (a nonpaged
/// shape of the same verb), the answer is one line.
pub fn page_views<T: Serialize + 'static>(
    human: impl Fn(&T, &ViewContext) -> Result<String, Error> + Send + Sync + 'static,
    take_rows: impl Fn(&mut Value) -> Option<Value> + Send + Sync + 'static,
) -> ResultViews<T> {
    ResultViews::new()
        .view("table", View::new(human))
        .view("json", json())
        .view(
            "jsonl",
            jsonl_mapped(move |answer: &T| {
                let mut meta = serde_json::to_value(answer).expect("a page serializes");
                let Some(Value::Array(rows)) = take_rows(&mut meta) else {
                    return vec![meta];
                };
                rows.into_iter()
                    .map(|row| json!({"type":"row", "row":row}))
                    .chain([json!({"type":"meta","meta":meta})])
                    .collect::<Vec<_>>()
            }),
        )
}

/// Text that keeps its line breaks and tabs, with every other control
/// character and markup quoted as [`literal`] quotes it: a body or section
/// shown as data.
pub fn literal_text(value: &str) -> String {
    // Keep standalone carriage returns escaped, including one at end of input.
    value
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| line.split('\t').map(literal).collect::<Vec<_>>().join("\t"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One object as a Loom record: each `(label, value)` pair a line, labels
/// dim and aligned, `identifier` highlighted. Values are text the caller has
/// already made literal; a value may hold line breaks ([`literal_text`]), and
/// each line after its first starts under the value.
pub fn record(
    identifier: &str,
    entries: &[(&str, String)],
    context: &ViewContext,
) -> Result<String, Error> {
    // On a terminal Loom starts every continuation line under the value. Off
    // one it writes the value as one unit, so an authored line would start
    // at column 0 and read as a line of its own: indent it as a terminal
    // does, to the label column and Loom's two-space gap.
    let indent = match context.columns {
        Some(_) => None,
        None => entries
            .iter()
            .map(|(label, _)| context.width(label))
            .max()
            .map(|width| format!("\n{}", " ".repeat(width + 2))),
    };
    let row: serde_json::Map<String, Value> = entries
        .iter()
        .map(|(label, value)| {
            let value = match &indent {
                Some(indent) => value.replace('\n', indent),
                None => value.clone(),
            };
            ((*label).to_owned(), Value::String(value))
        })
        .collect();
    let fields = entries
        .iter()
        .map(|(label, _)| {
            RecordField::new(label).format(
                |value: &Value, _: &serde_json::Map<String, Value>, _: &ViewContext| {
                    value.as_str().unwrap_or_default().to_owned()
                },
            )
        })
        .collect();
    let view = records(RecordsConfig::new(identifier).field_list(fields));
    let mut text = view.render_row(&row, 0, context)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

/// Views for one unpaged host report: the human text, and the report itself
/// as one JSON object or one JSON Lines line. `machine` picks the report out
/// of a result that carries local context for the human view.
pub fn report_views<T: Serialize + 'static, M: Serialize + 'static>(
    human: impl Fn(&T, &ViewContext) -> Result<String, Error> + Send + Sync + 'static,
    machine: impl Fn(&T) -> M + Clone + Send + Sync + 'static,
) -> ResultViews<T> {
    ResultViews::new()
        .view("table", View::new(human))
        .view("json", json_mapped(machine.clone()))
        .view("jsonl", jsonl_mapped(machine))
}

/// Write `value` as one JSON line on stderr: how the machine formats carry a
/// local warning beside a report, as they carry a failure.
pub async fn json_line<R>(out: &Out<R>, value: &Value) -> Result<(), Error> {
    out.draw(value, &jsonl()).await.map(drop)
}

/// Preserve authored JSON for data a caller can submit again. A generic
/// JSON tree can reorder map keys, and Loom's JavaScript number formatting
/// would turn floats like 3.0 into integers. The Loom view still handles
/// terminal escaping and line framing.
pub fn exact_json<T: Serialize>(value: &T) -> Box<RawValue> {
    serde_json::value::to_raw_value(value).expect("wire data serializes")
}

/// A domain refusal preserves its typed payload instead of reducing it to
/// Loom's local diagnostic fields.
#[derive(Debug, Failure)]
#[failure(code = "refused")]
struct Refusal {
    #[failure(base)]
    base: FatalError,
    report: Box<RawValue>,
    recovery: Option<Box<RawValue>>,
    message: String,
}

pub fn refusal(message: &str, report: impl Serialize, recovery: Option<&impl Serialize>) -> Error {
    Error::from_failure(Refusal {
        base: FatalError::new(literal(message)),
        report: exact_json(&report),
        recovery: recovery.map(exact_json),
        message: literal(message),
    })
}

/// Loom's local error shape: `{"error":{code, exitCode, message, hints}}`, then
/// `detail` inside it. Loom's own form has no detail field and its constructor
/// is crate-private, so the shape is built here; its key order is pinned by a
/// test against a real Loom failure line.
#[derive(Serialize)]
struct LocalFailure<'a, D> {
    error: LocalFailureBody<'a, D>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalFailureBody<'a, D> {
    code: &'a str,
    exit_code: u8,
    message: String,
    hints: [&'a str; 0],
    detail: D,
}

fn local_failure_envelope<'a, D: Serialize>(
    code: &'a str,
    exit_code: u8,
    message: &str,
    detail: D,
) -> LocalFailure<'a, D> {
    LocalFailure {
        error: LocalFailureBody {
            code,
            exit_code,
            // Loom's machine message escapes control characters but keeps
            // markup characters as they are.
            message: escape_control_characters(message),
            hints: [],
            detail,
        },
    }
}

/// A failure the machine formats print as Loom's local error fields plus a
/// `detail` value, and the human view prints as `message`. The caller owns the
/// process exit: this sets none.
pub fn local_failure<D: Serialize>(code: &str, exit_code: u8, message: &str, detail: D) -> Error {
    refusal(
        message,
        local_failure_envelope(code, exit_code, message, detail),
        None::<&()>,
    )
}

/// Whether a human refusal already includes its recovery document.
pub fn has_recovery(error: &Error) -> bool {
    error
        .downcast_failure::<Refusal>()
        .is_some_and(|failure| failure.recovery.is_some())
}

/// Handle the domain envelope on the selected view's error stream. All
/// syntax, validation, and local failures stay with the normal formatter.
pub fn refusals() -> Plugin {
    Plugin::new("norn/refusals").middleware(Activation::Always, render_refusal)
}

async fn render_refusal(context: MiddlewareContext<NoOptions>, next: Next) -> Outcome {
    if let Err(error) = next.run().await {
        let Some(refusal) = error.downcast_failure::<Refusal>() else {
            return Err(error);
        };
        if matches!(context.view().as_deref(), Some("json" | "jsonl")) {
            context.out.draw(&refusal.report, &jsonl()).await?;
        } else {
            context.out.error(refusal.message.clone()).await?;
            if let Some(value) = &refusal.recovery {
                context.out.draw(value, &jsonl()).await?;
            }
        }
    }
    Ok(())
}

/// Whether the command selected a machine-readable result. A command that
/// declares no result, such as the stdio bridge, has no `--format` and so no
/// machine view.
pub fn machine_view<I, R>(ctx: &Context<I, R>) -> Result<bool, Error> {
    if ctx.command.result.is_none() {
        return Ok(false);
    }
    Ok(matches!(
        ctx.option::<Option<String>>("format")?.as_deref(),
        Some("json" | "jsonl")
    ))
}

/// A reusable value as one JSON line on stderr.
pub async fn document<R>(out: &Out<R>, value: &impl Serialize) -> Result<(), Error> {
    out.draw(&exact_json(value), &jsonl()).await.map(drop)
}

/// Show the proposed result on stderr even when stdout is redirected or
/// machine-readable. Keep rendering outside the time excluded for operator input.
pub async fn preview<I, R: 'static, T: Serialize + Sync + 'static>(
    ctx: &Context<I, R>,
    preview: &T,
    human: impl Fn(&T, &ViewContext) -> Result<String, Error> + Send + Sync + 'static,
) -> Result<(), Error> {
    if machine_view(ctx)? {
        // This is the only copy a caller may get if the final reply is lost.
        ctx.out.print("Preview").await?;
        document(&ctx.out, preview).await?;
    } else {
        ctx.out.draw(preview, &View::new(human)).await?;
    }
    Ok(())
}

/// Ask for approval. An empty answer always declines.
pub async fn confirm<I, R: 'static>(ctx: &Context<I, R>, question: &str) -> Result<bool, Error> {
    loomcli_prompts::confirm(
        ctx,
        loomcli_prompts::ConfirmSettings::new(question).default(false),
    )
    .await
}

/// Ask for one line of text, checked by `validator` before it is accepted.
/// The question has no default: an empty answer reaches the validator, which
/// decides what it means.
pub async fn ask<I, R: 'static, V: loomcli_core::Validator>(
    ctx: &Context<I, R>,
    question: &str,
    validator: V,
) -> Result<V::Output, Error> {
    loomcli_prompts::text(ctx, loomcli_prompts::TextSettings::new(question), validator).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_failure_keeps_loom_key_order_with_detail_last() {
        let line = serde_json::to_string(&local_failure_envelope(
            "outcome-unknown",
            7,
            "it \u{1b}[31m stalled\n",
            json!({"plan": {"z": 3.0, "a": 1}}),
        ))
        .unwrap();
        assert_eq!(
            line,
            r#"{"error":{"code":"outcome-unknown","exitCode":7,"message":"it \\u001b[31m stalled\\u000a","hints":[],"detail":{"plan":{"z":3.0,"a":1}}}}"#
        );
    }

    #[test]
    fn local_failure_message_escapes_controls_and_keeps_markup() {
        let line =
            serde_json::to_value(local_failure_envelope("c", 1, "a\u{7}<b>[x]", ())).unwrap();
        assert_eq!(
            line["error"]["message"],
            escape_control_characters("a\u{7}<b>[x]")
        );
        assert!(!line["error"]["message"].as_str().unwrap().contains('\u{7}'));
    }
}
