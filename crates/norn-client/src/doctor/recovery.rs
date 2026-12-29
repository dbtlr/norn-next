//! `norn doctor --recover-audit`: ask the host to make a vault's audit history
//! usable again, or to start a new one.
//!
//! **The one part of `doctor` that changes anything**, and only where it is
//! asked for by name: `--vault` names the vault, and no directory selects it.
//! `--start-new` without `--approve` changes nothing. The host then answers
//! what would stop and the token to give back, as a refusal, so a script
//! cannot take it for a new history. Nothing prompts, and no other flag
//! approves.

use loomcli_core::{Context, Error, Inputs, ViewContext};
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

/// What a recovery came to: a status line, its facts as one record block,
/// and a warning line for each thing that may be missing.
pub(super) fn told(report: &VaultRecoverAuditReport, ctx: &ViewContext) -> Result<String, Error> {
    let (status, entries, warnings) = match report {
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
            let found = format!(
                "{} whole{}",
                match log_missing {
                    true => "what is left of the history is",
                    false => "the history is",
                },
                cause.map_or_else(String::new, |cause| format!(
                    " now; writes were refused before ({cause})"
                ))
            );
            let mut warnings = Vec::new();
            if *log_missing {
                warnings.push(
                    "the history's write-ahead log was gone, cut short or damaged, so \
                     entries saved before this may be missing. The recovery's mark says so."
                        .to_owned(),
                );
            }
            if !missing_records.is_empty() {
                warnings.push(format!(
                    "the history has no record of {} the host made: {}. The recovery's \
                     mark names each with its outcome.",
                    counted(missing_records.len() as u64, "change"),
                    list(missing_records)
                ));
            }
            (
                format!(
                    "The audit history of \"{}\" is usable.",
                    literal(name.as_str())
                ),
                vec![
                    ("Writes", writes(*writable).to_owned()),
                    ("History", history.to_string()),
                    ("Found", found),
                    ("Saved", counted(*saved, "outcome the host still knew")),
                    (
                        "Settled as unknown",
                        counted(*settled, "record a stopped host left"),
                    ),
                ],
                warnings,
            )
        }
        VaultRecoverAuditReport::StartedNew {
            name,
            history,
            writable,
            replaced,
            ..
        } => {
            let mut entries = vec![
                ("Writes", writes(*writable).to_owned()),
                ("History", history.to_string()),
            ];
            entries.extend(replaced_entries(replaced));
            (
                format!("\"{}\" has a new audit history.", literal(name.as_str())),
                entries,
                unsaved_warning(name, replaced).into_iter().collect(),
            )
        }
        other => return Ok(format!("{}\n", super::data(&serde_json::json!(other)))),
    };
    let mut text = format!("{status}\n\n{}", super::block(&entries, ctx)?);
    if !warnings.is_empty() {
        text.push('\n');
    }
    for warning in warnings {
        text.push_str(&format!("Warning: {warning}\n"));
    }
    Ok(text)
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

fn replaced_entries(replaced: &ReplacedHistory) -> [(&'static str, String); 3] {
    let files = match replaced.files.is_empty() {
        true => "none left".to_owned(),
        false => replaced
            .files
            .iter()
            .map(|file| format!("{} ({} bytes)", literal(&file.name), file.bytes))
            .collect::<Vec<_>>()
            .join(", "),
    };
    [
        (
            "Replaced",
            format!(
                "{} ({}: {})",
                replaced.history,
                replaced.cause,
                literal(&replaced.detail)
            ),
        ),
        ("Its directory", literal(&replaced.directory)),
        ("Its files, left as they were", files),
    ]
}

/// The outcomes the replaced history of `name` could not take, if any.
fn unsaved_warning(name: &VaultName, replaced: &ReplacedHistory) -> Option<String> {
    (!replaced.unsaved_outcomes.is_empty()).then(|| {
        format!(
            "the earlier history could not take the outcome of {} to \"{}\": {}. The \
             new history's first entry names each with its outcome.",
            counted(replaced.unsaved_outcomes.len() as u64, "change"),
            literal(name.as_str()),
            list(&replaced.unsaved_outcomes)
        )
    })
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
    use loomcli_testing::{ViewValues, view_context};
    use norn_wire::{AuditFault, HistoryId, PreservedFile, RecordId, RecoveryWork};

    use super::*;

    fn name() -> VaultName {
        VaultName::new("notes").unwrap()
    }

    fn text(report: &VaultRecoverAuditReport) -> String {
        let context = view_context(ViewValues::new());
        context.plain(&told(report, &context).unwrap())
    }

    /// A person reads whether writes work, what was found and what may be
    /// missing.
    #[test]
    fn a_recovery_is_a_status_line_a_block_and_its_warnings() {
        let id = HistoryId::from_bytes([1; 16]);
        let record = RecordId::from_bytes([2; 16]);
        let work = RecoveryWork {
            cause: Some(AuditFault::Lost),
            saved: 1,
            settled: 2,
            log_missing: true,
            missing_records: vec![record.clone()],
        };
        assert_eq!(
            text(&VaultRecoverAuditReport::recovered(
                name(),
                id.clone(),
                work
            )),
            format!(
                "The audit history of \"notes\" is usable.\n\
                 \n\
                 Writes              accepted, and recorded\n\
                 History             {id}\n\
                 Found               what is left of the history is whole now; writes were \
                 refused before (lost)\n\
                 Saved               1 outcome the host still knew\n\
                 Settled as unknown  2 records a stopped host left\n\
                 \n\
                 Warning: the history's write-ahead log was gone, cut short or damaged, so \
                 entries saved before this may be missing. The recovery's mark says so.\n\
                 Warning: the history has no record of 1 change the host made: {}. The \
                 recovery's mark names each with its outcome.\n",
                record.as_str()
            )
        );
        let whole = text(&VaultRecoverAuditReport::recovered(
            name(),
            id,
            RecoveryWork::default(),
        ));
        assert!(
            whole.ends_with("Settled as unknown  0 records a stopped host left\n"),
            "{whole}"
        );
        assert!(
            whole.contains("Found               the history is whole\n"),
            "{whole}"
        );
    }

    /// Nothing a file's name holds acts on the terminal.
    #[test]
    fn a_new_history_names_the_one_it_replaced() {
        let old = HistoryId::from_bytes([1; 16]);
        let new = HistoryId::from_bytes([3; 16]);
        let record = RecordId::from_bytes([2; 16]);
        let replaced = ReplacedHistory::new(
            old.clone(),
            (AuditFault::Damaged, "torn".to_owned()),
            (
                "/data/audit/x".to_owned(),
                vec![PreservedFile::new("odd\u{1b}[2J", 7)],
            ),
            vec![record.clone()],
        );
        let report = VaultRecoverAuditReport::started_new(name(), new.clone(), false, replaced);
        assert_eq!(
            text(&report),
            format!(
                "\"notes\" has a new audit history.\n\
                 \n\
                 Writes                        refused until the registry file's change is \
                 confirmed on the disk, which each write tries again\n\
                 History                       {new}\n\
                 Replaced                      {old} (damaged: torn)\n\
                 Its directory                 /data/audit/x\n\
                 Its files, left as they were  odd\\u001b[2J (7 bytes)\n\
                 \n\
                 Warning: the earlier history could not take the outcome of 1 change to \
                 \"notes\": {}. The new history's first entry names each with its outcome.\n",
                record.as_str()
            )
        );
    }
}
