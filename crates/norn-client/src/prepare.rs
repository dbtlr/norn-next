//! `norn serve --prepare --report FILE`: the host-owned step a version change
//! runs after the operator reviewed `serve --check`'s report, rendered
//! through the one rendering seam.
//!
//! **This module reads only the report.** The step runs on the serving side,
//! in this process, through the preparation entry the composition root hands
//! the `serve` command ([`PrepareEntry`]): std paths, a port, the reviewed
//! report and the approvals go in, and a `norn-wire` receipt or refusal comes
//! out. No registry, ledger, vault or database is read from here
//! (the rules in `norn-host`'s `transition` module).
//!
//! Exits: 0 with a receipt; a refusal takes its class's exit as every client
//! refusal does, 7 where the outcome is unknown; 1 where the step could
//! neither take the channel lock nor reach a verified host.

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use loomcli_core::{Error, FatalError, ViewContext};
use norn_console::{Entries, literal, record_set, section};
use norn_wire::{
    CompatibilityReport, ErrorEnvelope, FaultClass, PreparedRecord, TransitionDirection,
    TransitionReceipt, VaultName,
};
use serde::Serialize;

use super::dispatch::{Effect, exit};

/// What `serve --prepare` hands the preparation entry: the settings file and
/// port a start would read, the reviewed report, and the approvals.
#[derive(Clone, Debug)]
pub struct PrepareArgs {
    pub config: Option<PathBuf>,
    pub port: Option<NonZeroU16>,
    pub report: CompatibilityReport,
    /// `--allow-offline`.
    pub allow_offline: bool,
    /// Each `--approve-regeneration NAME`.
    pub approve_regeneration: Vec<VaultName>,
}

/// How the serving side's preparation ended.
#[derive(Clone, Debug)]
pub enum PrepareOutcome {
    /// Every record was written, as the receipt names them.
    Receipt(TransitionReceipt),
    /// A refusal, before anything was sent or from the owning host.
    Refused(ErrorEnvelope),
    /// Neither the channel lock nor a verified host was reached, or the
    /// settings did not read: the facts, in one line.
    Unreached(String),
}

/// The serving side's preparation, handed in by the composition root.
pub type PrepareEntry = Arc<dyn Fn(&PrepareArgs) -> PrepareOutcome + Send + Sync>;

/// The receipt `outcome` carries, or the failure it ends the command with,
/// with the exit that failure sets in `status`.
pub(crate) fn finished(
    outcome: PrepareOutcome,
    status: &OnceLock<u8>,
) -> Result<TransitionReceipt, Error> {
    match outcome {
        PrepareOutcome::Receipt(receipt) => Ok(receipt),
        PrepareOutcome::Refused(error) => {
            let _ = status.set(exit(&error, Effect::Mutates));
            #[derive(Serialize)]
            struct Refusal<'a> {
                error: &'a ErrorEnvelope,
                class: FaultClass,
            }
            let class = error.fault_class();
            Err(norn_console::refusal(
                error.message(),
                Refusal {
                    error: &error,
                    class,
                },
                None::<&()>,
            ))
        }
        PrepareOutcome::Unreached(line) => {
            Err(Error::from_failure(FatalError::new(literal(&line))))
        }
    }
}

/// The receipt as text: the target build, then each record it wrote.
pub(crate) fn prepared(receipt: &TransitionReceipt, ctx: &ViewContext) -> Result<String, Error> {
    Ok(format!("{}\n\n{}", title(receipt), records(receipt, ctx)?))
}

fn title(receipt: &TransitionReceipt) -> String {
    format!("Prepared the change to build {}", literal(&receipt.target))
}

fn records(receipt: &TransitionReceipt, ctx: &ViewContext) -> Result<String, Error> {
    let rows: Vec<Entries> = receipt.records.iter().map(entries).collect();
    let mut text = record_set("name", &rows, ctx)?;
    if rows.is_empty() {
        text.push_str("No registrations to prepare.\n");
    }
    Ok(text)
}

/// What follows the block of a command that replaced the executable: the
/// `transition` it prepared, under a header, then its message `lines`.
pub(crate) fn after_block(
    transition: Option<&TransitionReceipt>,
    lines: &[String],
    ctx: &ViewContext,
) -> Result<String, Error> {
    let mut text = String::new();
    if let Some(receipt) = transition {
        text.push('\n');
        text.push_str(&section(&title(receipt), ctx)?);
        text.push_str(&records(receipt, ctx)?);
    } else if !lines.is_empty() {
        text.push('\n');
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    Ok(text)
}

/// One registration's record: the change it is prepared for, and a field for
/// each approval or absence the preparation recorded.
fn entries(record: &PreparedRecord) -> Entries {
    let from = match &record.previous {
        Some(previous) => format!("from {}", literal(previous)),
        None => "from an unknown build".to_owned(),
    };
    let mut entries = vec![
        ("name", literal(record.name.as_str())),
        (
            "transition",
            format!("{} {from}", direction_words(record.direction)),
        ),
    ];
    if record.offline {
        entries.push((
            "offline",
            "root unavailable: the first use after it returns is judged again".to_owned(),
        ));
    }
    if record.consent {
        entries.push(("consent", "regeneration approved for this build".to_owned()));
    }
    entries
        .into_iter()
        .map(|(label, value)| (label.to_owned(), value))
        .collect()
}

fn direction_words(direction: TransitionDirection) -> &'static str {
    match direction {
        TransitionDirection::Upgrade => "upgrade",
        TransitionDirection::Downgrade => "downgrade",
        TransitionDirection::SameVersion => "same version",
        TransitionDirection::Unknown => "change",
    }
}

#[cfg(test)]
mod tests {
    use loomcli_testing::{ViewValues, view_context};

    use super::*;

    #[test]
    fn a_receipt_is_a_status_line_and_a_record_for_each_registration() {
        let records = [
            PreparedRecord::new(
                VaultName::new("notes").unwrap(),
                Some("0.1.0+a".into()),
                "0.2.0+b",
                TransitionDirection::Upgrade,
                false,
                true,
            ),
            PreparedRecord::new(
                VaultName::new("away").unwrap(),
                None,
                "0.2.0+b",
                TransitionDirection::Unknown,
                true,
                false,
            ),
        ];
        let context = view_context(ViewValues::new());
        let receipt = TransitionReceipt::new("0.2.0+b", records.to_vec());
        let text = prepared(&receipt, &context).unwrap();
        assert_eq!(
            context.plain(&text),
            "Prepared the change to build 0.2.0+b\n\
             \n\
             name        notes\n\
             transition  upgrade from 0.1.0+a\n\
             consent     regeneration approved for this build\n\
             \n\
             name        away\n\
             transition  change from an unknown build\n\
             offline     root unavailable: the first use after it returns is judged again\n\
             \n\
             2 records\n"
        );
    }

    #[test]
    fn a_receipt_with_no_record_says_so() {
        let context = view_context(ViewValues::new());
        let text = prepared(&TransitionReceipt::new("0.2.0+b", vec![]), &context).unwrap();
        assert_eq!(
            context.plain(&text),
            "Prepared the change to build 0.2.0+b\n\n0 records\nNo registrations to prepare.\n"
        );
    }
}
