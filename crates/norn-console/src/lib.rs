#![forbid(unsafe_code)]
//! Presentation policy shared by commands. All output goes through Loom.

mod process;
pub use process::options;

pub use loomcli_plugins::help::extension::{CommandExample, HELP_COMMAND, HelpCommandFacts};
pub use loomcli_plugins::help::help;

use loomcli_core::{
    Activation, Error, Failure, FatalError, MiddlewareContext, Next, NoOptions, Out, Outcome,
    Plugin, ResultViews, View, ViewContext, escape, escape_control_characters,
};
use loomcli_plugins::format::{json, json_mapped, jsonl, jsonl_mapped};
use serde::Serialize;
use serde_json::{Value, json};

pub use loomcli_plugins::format::format;
pub use loomcli_plugins::table::{Column, TableConfig, table};

/// Quote terminal and markup control characters in a value supplied as data.
pub fn literal(value: &str) -> String {
    escape(&escape_control_characters(value))
}

/// Whether the terminal can show this word without replacing any characters.
/// The shell cannot recover an original path from display escapes.
pub fn copyable(value: &str) -> bool {
    escape_control_characters(value) == value
}

/// Supply both machine views so the formatter cannot project away metadata.
/// Only the row array moves. Every other field keeps its place in the answer.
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
                    unreachable!("a page has a row array")
                };
                rows.into_iter()
                    .map(|row| json!({"type":"row", "row":row}))
                    .chain([json!({"type":"meta","meta":meta})])
                    .collect::<Vec<_>>()
            }),
        )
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

/// A domain refusal preserves its typed payload instead of reducing it to
/// Loom's local diagnostic fields.
#[derive(Debug, Failure)]
#[failure(code = "refused")]
struct Refusal {
    #[failure(base)]
    base: FatalError,
    report: Value,
    message: String,
}

pub fn refusal(message: &str, report: Value) -> Error {
    Error::from_failure(Refusal {
        base: FatalError::new(literal(message)),
        report,
        message: literal(message),
    })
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
        }
    }
    Ok(())
}
