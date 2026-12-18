//! `norn serve --check`: the installation report this binary's own readers
//! produce, rendered through the one rendering seam.
//!
//! **This module reads nothing.** The judgment runs on the serving side, in
//! this process, through the check entry the composition root hands the
//! `serve` command ([`CheckEntry`]): std paths and a port go in, and the
//! typed [`CompatibilityReport`] comes out. No registry, vault or database is
//! read from here, and nothing is dialed: the invoked binary judges, never a
//! host that is already running (`docs/architecture.md`, "The installation
//! check").
//!
//! The JSON forms are the report itself. The exit status is its verdict's.

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;

use loomcli_core::{Error, ViewContext};
use norn_console::{literal, record};
use norn_wire::{
    CheckFinding, CheckLevel, CheckVerdict, Compatibility, CompatibilityReport, EngineSetting,
    InstallationsFileState, LedgerFileState, PlannedWork, RegistrationCheck, RegistryFileState,
    TokenFileState,
};

/// What `serve --check` hands the check entry: the settings file and port a
/// start would read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckArgs {
    pub config: Option<PathBuf>,
    pub port: Option<NonZeroU16>,
}

/// The serving side's installation check, handed in by the composition root.
pub type CheckEntry = Arc<dyn Fn(&CheckArgs) -> CompatibilityReport + Send + Sync>;

/// The report as text: the verdict and the machine files, then one block per
/// registration, then what the check read.
pub(crate) fn checked(report: &CompatibilityReport, ctx: &ViewContext) -> Result<String, Error> {
    let machine = &report.machine;
    let entries = [
        ("Target build", literal(&report.target.identity)),
        (
            "Verdict",
            format!(
                "{} (exit {})",
                verdict_words(report.verdict),
                report.verdict.exit_status()
            ),
        ),
        (
            "Config directory",
            machine
                .config_directory
                .as_deref()
                .map_or_else(|| "unresolved".to_owned(), literal),
        ),
        ("Token file", token_words(machine.tokens).to_owned()),
        ("Registry", registry_words(machine.registry)),
        ("Transition ledger", ledger_words(machine.ledger)),
        ("Installer receipts", receipts_words(machine.installations)),
    ];
    let mut text = String::from("Installation check\n");
    text.push_str(&record("Target build", &entries, ctx)?);
    for finding in &machine.findings {
        text.push_str(&finding_lines(finding, "  "));
    }
    if !report.registrations.is_empty() {
        text.push_str("\nRegistrations\n");
    }
    for registration in &report.registrations {
        text.push_str(&registration_lines(registration));
    }
    let cost = &report.cost;
    text.push_str(&format!(
        "\nRead {} registrations, {} roots, {} control files and {} databases.\n",
        cost.registrations, cost.roots_listed, cost.control_files_read, cost.databases_inspected,
    ));
    Ok(text)
}

fn verdict_words(verdict: CheckVerdict) -> &'static str {
    match verdict {
        CheckVerdict::Ready => "ready",
        CheckVerdict::DecisionNeeded => "decision needed",
        CheckVerdict::Blocked => "blocked",
    }
}

fn token_words(state: TokenFileState) -> &'static str {
    match state {
        TokenFileState::Absent => "absent: the host writes the first token when it first starts",
        TokenFileState::Empty => "present, holding no token",
        TokenFileState::Ready => "present, holding a token to connect with",
        TokenFileState::Refused => "refused",
        TokenFileState::Unread => "not read",
    }
}

fn registry_words(state: RegistryFileState) -> String {
    match state {
        RegistryFileState::Read { registrations: 1 } => "1 registration".to_owned(),
        RegistryFileState::Read { registrations } => format!("{registrations} registrations"),
        RegistryFileState::Refused => "refused".to_owned(),
        RegistryFileState::Unread => "not read".to_owned(),
    }
}

fn ledger_words(state: LedgerFileState) -> String {
    match state {
        LedgerFileState::Read { records: 1 } => "1 record".to_owned(),
        LedgerFileState::Read { records } => format!("{records} records"),
        LedgerFileState::Refused => "refused".to_owned(),
        LedgerFileState::Unread => "not read".to_owned(),
    }
}

fn receipts_words(state: InstallationsFileState) -> String {
    match state {
        InstallationsFileState::Read { copies: 1 } => "1 managed copy".to_owned(),
        InstallationsFileState::Read { copies } => format!("{copies} managed copies"),
        InstallationsFileState::Refused => "refused".to_owned(),
        InstallationsFileState::Unread => "not read".to_owned(),
    }
}

fn class_words(class: Compatibility) -> &'static str {
    match class {
        Compatibility::Compatible => "compatible",
        Compatibility::LosslessWork => "lossless work",
        Compatibility::EmbeddingsDiscarded => "embeddings discarded",
        Compatibility::Offline => "offline",
        Compatibility::Blocked => "blocked",
    }
}

fn registration_lines(registration: &RegistrationCheck) -> String {
    let mut text = format!(
        "{}: {}\n  root {}\n  schema {}\n",
        literal(registration.name.as_str()),
        class_words(registration.compatibility),
        literal(&registration.root.as_path().to_string_lossy()),
        literal(&registration.schema_path),
    );
    if registration.poll_backend.is_some() {
        text.push_str("  watch poll\n");
    }
    let semantic = match &registration.semantic {
        EngineSetting::Absent => None,
        EngineSetting::Enabled => Some("on".to_owned()),
        EngineSetting::Disabled => Some("off".to_owned()),
        EngineSetting::Refused { .. } => Some("refused".to_owned()),
        EngineSetting::Unread => None,
    };
    if let Some(semantic) = semantic {
        text.push_str(&format!("  semantic search {semantic}\n"));
    }
    for work in &registration.work {
        text.push_str(&format!("  work: {}\n", work_words(work)));
    }
    for finding in &registration.findings {
        text.push_str(&finding_lines(finding, "  "));
    }
    text
}

pub(crate) fn work_words(work: &PlannedWork) -> String {
    match work {
        PlannedWork::BuildIndex => "build the index from the vault".to_owned(),
        PlannedWork::RebuildIndex { reason } => {
            format!("rebuild the index from the vault: {}", literal(reason))
        }
        PlannedWork::ComputeEmbeddings => "compute embeddings".to_owned(),
        PlannedWork::DiscardEmbeddings { reason } => {
            format!("discard and recompute the embeddings: {}", literal(reason))
        }
    }
}

pub(crate) fn finding_lines(finding: &CheckFinding, indent: &str) -> String {
    let level = match finding.level {
        CheckLevel::Warning => "warning",
        CheckLevel::Ignored => "ignored",
        CheckLevel::Refusal => "refused",
    };
    let mut text = format!(
        "{indent}{level} ({}): {}\n",
        finding.subject,
        literal(&finding.message)
    );
    if let Some(path) = &finding.path {
        text.push_str(&format!("{indent}  at {}\n", literal(path)));
    }
    if let Some(remedy) = &finding.remedy {
        text.push_str(&format!("{indent}  next: {}\n", literal(remedy)));
    }
    text
}
