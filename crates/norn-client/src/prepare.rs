//! `norn serve --prepare --report FILE`: the host-owned step a version change
//! runs after the operator reviewed `serve --check`'s report, rendered
//! through the one rendering seam.
//!
//! **This module reads only the report.** The step runs on the serving side,
//! in this process, through the preparation entry the composition root hands
//! the `serve` command ([`PrepareEntry`]): std paths, a port, the reviewed
//! report and the approvals go in, and a `norn-wire` receipt or refusal comes
//! out. No registry, ledger, vault or database is read from here
//! (`docs/architecture.md`, "Version transitions and first use").
//!
//! Exits: 0 with a receipt; a refusal takes its class's exit as every client
//! refusal does, 7 where the outcome is unknown; 1 where the step could
//! neither take the channel lock nor reach a verified host.

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use loomcli_core::{Error, FatalError, ViewContext};
use norn_console::literal;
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

/// The receipt as text: the target build, then one line per record.
pub(crate) fn prepared(receipt: &TransitionReceipt, _: &ViewContext) -> Result<String, Error> {
    let mut text = format!(
        "Prepared the change to build {}\n",
        literal(&receipt.target)
    );
    if receipt.records.is_empty() {
        text.push_str("No registrations to prepare.\n");
    }
    for record in &receipt.records {
        text.push_str(&record_lines(record));
    }
    Ok(text)
}

fn record_lines(record: &PreparedRecord) -> String {
    let from = match &record.previous {
        Some(previous) => format!("from {}", literal(previous)),
        None => "from an unknown build".to_owned(),
    };
    let mut text = format!(
        "{}: {} {from}\n",
        literal(record.name.as_str()),
        direction_words(record.direction)
    );
    if record.offline {
        text.push_str("  root unavailable: the first use after it returns is judged again\n");
    }
    if record.consent {
        text.push_str("  regeneration approved for this build\n");
    }
    text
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
    use super::*;

    #[test]
    fn a_receipt_reads_as_one_line_a_record_with_its_markers() {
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
        let text = records.iter().map(record_lines).collect::<String>();
        assert!(text.contains("notes: upgrade from 0.1.0+a\n"), "{text}");
        assert!(text.contains("regeneration approved"), "{text}");
        assert!(
            text.contains("away: change from an unknown build\n"),
            "{text}"
        );
        assert!(text.contains("root unavailable"), "{text}");
    }
}
