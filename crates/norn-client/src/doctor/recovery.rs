//! `norn doctor --recover-audit`: ask the host to make a vault's audit history
//! usable again, or to start a new one.
//!
//! **The one part of `doctor` that changes anything**, and only where it is
//! asked for by name: `--vault` names the vault, and no directory selects it.
//! `--start-new` without `--approve` changes nothing. The host then answers
//! what would stop and the token to give back, as a refusal, so a script
//! cannot take it for a new history. Nothing prompts, and no other flag
//! approves.

use loomcli_core::{Context, Error, Inputs};
use norn_console::literal;
use norn_wire::{
    ErrorDetail, ErrorEnvelope, RegistrationTarget, ReplacedHistory, VaultName,
    VaultRecoverAuditParams, VaultRecoverAuditReport, Verb,
};

use super::super::dispatch::{Client, Effect};
use super::super::select::VaultOption;
use super::super::{Globals, usage};
use super::NO_VAULT;

#[derive(Inputs)]
pub(crate) struct Doctor {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Make the audit history of --vault usable again after a refusal.
    #[option(name = "recover-audit")]
    recover_audit: bool,
    /// With --recover-audit: show what replacing a damaged or lost history
    /// would mean, and the token that approves it.
    #[option(name = "start-new")]
    start_new: bool,
    /// Approve exactly what the command shows without this, by its token.
    #[option]
    approve: Option<String>,
}

impl Doctor {
    /// The recovery the flags ask for, or `None` where they ask for a
    /// diagnosis.
    pub(super) fn recovery(&self) -> Result<Option<VaultRecoverAuditParams>, Error> {
        let vault = self.vault.named()?;
        if !self.recover_audit {
            if self.start_new || self.approve.is_some() {
                return Err(usage(
                    "--start-new and --approve go with --recover-audit --vault NAME. Nothing was \
                     changed.",
                ));
            }
            return match vault {
                None => Ok(None),
                Some(_) => Err(usage(format!(
                    "doctor takes no --vault. {NO_VAULT} --vault goes with --recover-audit."
                ))),
            };
        }
        let Some(vault) = vault else {
            return Err(usage(
                "--recover-audit needs --vault NAME: no directory selects the vault. Nothing was \
                 changed.",
            ));
        };
        let vault = RegistrationTarget::Name(vault);
        match (self.start_new, &self.approve) {
            (false, None) => Ok(Some(VaultRecoverAuditParams::recover(vault))),
            (true, approve) => Ok(Some(VaultRecoverAuditParams::start_new(
                vault,
                approve.clone(),
            ))),
            (false, Some(_)) => Err(usage(
                "--approve goes with --start-new, whose answer gives the token. A recovery needs \
                 none. Nothing was changed.",
            )),
        }
    }
}

/// Send `params` to the host, starting one where an ordinary command would.
pub(super) async fn run<I, R>(
    client: &Client,
    ctx: &Context<I, R>,
    globals: &Globals,
    params: &VaultRecoverAuditParams,
) -> Result<VaultRecoverAuditReport, Error> {
    let effect = match params.changes() {
        true => Effect::of(Verb::VaultRecoverAudit),
        false => Effect::Reads,
    };
    let endpoint = (globals.port.is_some() || globals.config.is_some())
        .then(|| globals.invocation())
        .flatten();
    let next = |error: &ErrorEnvelope| same_host(error, endpoint.as_deref());
    client
        .connect(ctx, globals)
        .await?
        .call_with_next_step(Verb::VaultRecoverAudit, params, None, effect, next)
        .await
}

/// The host's words name the command without the endpoint this one was given.
fn same_host(error: &ErrorEnvelope, endpoint: Option<&str>) -> Option<String> {
    let endpoint = endpoint?;
    let ErrorDetail::AuditRecoveryRefused { .. } = error.detail() else {
        return None;
    };
    Some(format!(
        "To reach the same host, start each norn command above with `{endpoint}`."
    ))
}

pub(super) fn told(report: &VaultRecoverAuditReport) -> String {
    match report {
        VaultRecoverAuditReport::Recovered {
            name,
            history,
            writable,
            cause,
            saved,
            settled,
            log_missing,
            missing_records,
            ..
        } => {
            let mut text = format!(
                "The audit history of \"{}\" is usable.\nWrites: {}\nHistory: {history}\nFound: \
                 {} whole{}\n",
                literal(name.as_str()),
                writes(*writable),
                match log_missing {
                    true => "what is left of the history is",
                    false => "the history is",
                },
                cause.map_or_else(String::new, |cause| format!(
                    " now; writes were refused before ({cause})"
                ))
            );
            text.push_str(&format!(
                "Saved: {}\nSettled as unknown: {}\n",
                counted(*saved, "outcome the host still knew"),
                counted(*settled, "record a stopped host left")
            ));
            if *log_missing {
                text.push_str(
                    "Warning: the history's write-ahead log was gone, cut short or damaged, so \
                     entries saved before this may be missing. The recovery's mark says so.\n",
                );
            }
            if !missing_records.is_empty() {
                text.push_str(&format!(
                    "Warning: the history has no record of {} the host made: {}. The recovery's \
                     mark names each with its outcome.\n",
                    counted(missing_records.len() as u64, "change"),
                    list(missing_records)
                ));
            }
            text
        }
        VaultRecoverAuditReport::StartedNew {
            name,
            history,
            writable,
            replaced,
            ..
        } => format!(
            "\"{}\" has a new audit history.\nWrites: {}\nHistory: {history}\n{}",
            literal(name.as_str()),
            writes(*writable),
            replaced_lines(name, replaced)
        ),
        other => format!("{}\n", super::data(&serde_json::json!(other))),
    }
}

fn writes(writable: bool) -> &'static str {
    match writable {
        true => "accepted, and recorded",
        false => {
            "refused until the registry file's change is confirmed on the disk, which each write \
             tries again"
        }
    }
}

fn replaced_lines(name: &VaultName, replaced: &ReplacedHistory) -> String {
    let files = match replaced.files.is_empty() {
        true => "none left".to_owned(),
        false => replaced
            .files
            .iter()
            .map(|file| format!("{} ({} bytes)", literal(&file.name), file.bytes))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let mut text = format!(
        "Replaced: {} ({}: {})\nIts directory: {}\nIts files, left as they were: {files}\n",
        replaced.history,
        replaced.cause,
        literal(&replaced.detail),
        literal(&replaced.directory),
    );
    if !replaced.unsaved_outcomes.is_empty() {
        text.push_str(&format!(
            "Warning: the earlier history could not take the outcome of {} to \"{}\": {}. The \
             new history's first entry names each with its outcome.\n",
            counted(replaced.unsaved_outcomes.len() as u64, "change"),
            literal(name.as_str()),
            list(&replaced.unsaved_outcomes)
        ));
    }
    text
}

fn list(records: &[norn_wire::RecordId]) -> String {
    let records: Vec<_> = records.iter().map(|record| record.as_str()).collect();
    records.join(", ")
}

/// `count` of `what`, whose first word takes the plural.
fn counted(count: u64, what: &str) -> String {
    let (noun, rest) = what.split_once(' ').unwrap_or((what, ""));
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural} {rest}")
        .trim_end()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use norn_wire::{AuditFault, HistoryId, PreservedFile, RecordId, RecoveryWork};

    use super::*;

    fn name() -> VaultName {
        VaultName::new("notes").unwrap()
    }

    /// A person reads whether writes work, what was found and what may be
    /// missing, and nothing a file's name could do to a terminal.
    #[test]
    fn each_outcome_is_told_in_words() {
        let id = HistoryId::from_bytes([1; 16]);
        let record = RecordId::from_bytes([2; 16]);
        let work = RecoveryWork {
            cause: Some(AuditFault::Lost),
            saved: 1,
            settled: 2,
            log_missing: true,
            missing_records: vec![record.clone()],
        };
        let text = told(&VaultRecoverAuditReport::recovered(
            name(),
            id.clone(),
            work,
        ));
        for part in [
            "Writes: accepted",
            "refused before (lost)",
            "Saved: 1 outcome the host still knew",
            "Settled as unknown: 2 records a stopped host left",
            "what is left of the history is whole now",
            "may be missing",
            record.as_str(),
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let text = told(&VaultRecoverAuditReport::recovered(
            name(),
            id.clone(),
            RecoveryWork::default(),
        ));
        assert!(!text.contains("Warning") && !text.contains("before"));

        let replaced = ReplacedHistory::new(
            id.clone(),
            (AuditFault::Damaged, "torn".to_owned()),
            (
                "/data/audit/x".to_owned(),
                vec![PreservedFile::new("odd\u{1b}[2J", 7)],
            ),
            vec![record.clone()],
        );
        let text = told(&VaultRecoverAuditReport::started_new(
            name(),
            HistoryId::from_bytes([3; 16]),
            false,
            replaced,
        ));
        for part in [
            "refused until",
            "(damaged: torn)",
            "/data/audit/x",
            "7 bytes",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!text.contains('\u{1b}'), "{text:?}");
    }
}
