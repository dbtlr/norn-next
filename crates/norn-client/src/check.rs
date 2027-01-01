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
use norn_console::{literal, record, record_set, section};
use norn_wire::{
    CheckFinding, CheckLevel, CheckVerdict, Compatibility, CompatibilityReport, EngineSetting,
    InstallationsFileState, LedgerFileState, PlannedWork, RegistrationCheck, RegistryFileState,
    TokenFileState,
};

use super::vault::{Fields, row};

/// What `serve --check` hands the check entry: the settings file and port a
/// start would read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckArgs {
    pub config: Option<PathBuf>,
    pub port: Option<NonZeroU16>,
}

/// The serving side's installation check, handed in by the composition root.
pub type CheckEntry = Arc<dyn Fn(&CheckArgs) -> CompatibilityReport + Send + Sync>;

/// A block of an installation report. It lists properties under plain
/// lowercase phrases, so it has no identifier and highlights nothing
/// (`docs/cli-output.md`).
pub(crate) fn block(entries: &[(&str, String)], ctx: &ViewContext) -> Result<String, Error> {
    record("", entries, ctx)
}

/// The report as text: the verdict and the machine files, then the
/// registrations, then what the check read and what it found wrong with the
/// machine files.
pub(crate) fn checked(report: &CompatibilityReport, ctx: &ViewContext) -> Result<String, Error> {
    let machine = &report.machine;
    let mut entries = vec![
        ("target build", literal(&report.target.identity)),
        (
            "verdict",
            format!(
                "{} (exit {})",
                verdict_words(report.verdict),
                report.verdict.exit_status()
            ),
        ),
        (
            "config directory",
            machine
                .config_directory
                .as_deref()
                .map_or_else(|| "unresolved".to_owned(), literal),
        ),
    ];
    if let Some(directory) = &machine.data_directory {
        entries.push(("data directory", literal(directory)));
    }
    entries.extend([
        ("token file", token_words(machine.tokens).to_owned()),
        ("registry", registry_words(machine.registry)),
        ("transition ledger", ledger_words(machine.ledger)),
        ("installer receipts", receipts_words(machine.installations)),
    ]);
    let mut text = section("Installation check", ctx)?;
    text.push_str(&block(&entries, ctx)?);
    text.push('\n');
    text.push_str(&section("Registrations", ctx)?);
    let rows: Vec<_> = report
        .registrations
        .iter()
        .map(|entry| row(registration(entry, &entry.work)))
        .collect();
    text.push_str(&record_set("name", &rows, ctx)?);
    let cost = &report.cost;
    text.push_str(&format!(
        "Read {} registrations, {} roots, {} control files and {} databases.\n",
        cost.registrations, cost.roots_listed, cost.control_files_read, cost.databases_inspected,
    ));
    for finding in &machine.findings {
        text.push_str(&finding_lines(finding));
    }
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

/// One registration's record: its name, how the target finds it, and each
/// field the registration has something to say under. `work` is the work the
/// report plans for it.
pub(crate) fn registration(registration: &RegistrationCheck, work: &[PlannedWork]) -> Fields {
    let mut entries = vec![
        ("name", literal(registration.name.as_str())),
        (
            "compatibility",
            class_words(registration.compatibility).to_owned(),
        ),
        (
            "root",
            literal(&registration.root.as_path().to_string_lossy()),
        ),
    ];
    if let Some(source) = &registration.schema_source {
        entries.push(("schema_source", literal(source.as_str())));
    }
    entries.push(("schema_path", literal(&registration.schema_path)));
    if registration.poll_backend.is_some() {
        entries.push(("watch", "poll".to_owned()));
    }
    let semantic = match &registration.semantic {
        EngineSetting::Absent => "absent".to_owned(),
        EngineSetting::Enabled => "on".to_owned(),
        EngineSetting::Disabled => "off".to_owned(),
        EngineSetting::Refused { reason } => format!("refused: {}", literal(reason)),
        EngineSetting::Unread => "unread".to_owned(),
    };
    entries.push(("semantic", semantic));
    if let Some(build) = &registration.activated {
        entries.push(("activated", literal(build)));
    }
    let work: Vec<String> = work.iter().map(work_words).collect();
    if !work.is_empty() {
        entries.push(("work", work.join("\n")));
    }
    let findings: String = registration.findings.iter().map(finding_lines).collect();
    if !findings.is_empty() {
        entries.push(("findings", findings.trim_end().to_owned()));
    }
    entries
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

/// A finding as its own lines: how much it weighs, what was checked and what
/// was found, then where and what to do about it, each indented under it.
pub(crate) fn finding_lines(finding: &CheckFinding) -> String {
    let level = match finding.level {
        CheckLevel::Warning => "warning",
        CheckLevel::Ignored => "ignored",
        CheckLevel::Refusal => "refused",
    };
    let mut text = format!(
        "{level} ({}): {}\n",
        literal(&finding.subject),
        literal(&finding.message)
    );
    if let Some(path) = &finding.path {
        text.push_str(&format!("  at {}\n", literal(path)));
    }
    if let Some(remedy) = &finding.remedy {
        text.push_str(&format!("  next: {}\n", literal(remedy)));
    }
    text
}

#[cfg(test)]
mod tests {
    use loomcli_testing::{ViewValues, view_context};
    use norn_wire::{CheckCost, MachineCheck, PollBackend, SchemaSource, VaultName, VaultRoot};

    use super::*;

    fn found(level: CheckLevel, subject: &str) -> CheckFinding {
        CheckFinding::new(level, subject, "it does not read.")
            .at("/v/file\u{1b}[2J")
            .remedy("correct it")
    }

    fn registered(name: &str, compatibility: Compatibility) -> RegistrationCheck {
        RegistrationCheck {
            name: VaultName::new(name).unwrap(),
            root: VaultRoot::new(format!("/v/{name}")).unwrap(),
            schema_source: None,
            schema_path: format!("/v/{name}/.norn/schema.yaml"),
            poll_backend: None,
            semantic: EngineSetting::Absent,
            compatibility,
            findings: Vec::new(),
            work: Vec::new(),
            activated: None,
        }
    }

    fn report(
        findings: Vec<CheckFinding>,
        registrations: Vec<RegistrationCheck>,
    ) -> CompatibilityReport {
        CompatibilityReport::new(
            "0.2.0+b",
            MachineCheck {
                config_directory: Some("/c/norn".to_owned()),
                data_directory: Some("/d/norn".to_owned()),
                tokens: TokenFileState::Empty,
                registry: RegistryFileState::Read { registrations: 2 },
                ledger: LedgerFileState::Refused,
                installations: InstallationsFileState::Read { copies: 0 },
                findings,
            },
            registrations,
            CheckCost {
                registrations: 2,
                roots_listed: 2,
                control_files_read: 1,
                databases_inspected: 0,
            },
        )
    }

    #[test]
    fn a_check_is_a_block_then_its_registrations_then_message_lines() {
        let context = view_context(ViewValues::new());
        let notes = RegistrationCheck {
            schema_source: Some(SchemaSource::new("/s/notes.yaml").unwrap()),
            poll_backend: Some(PollBackend::Poll),
            semantic: EngineSetting::Refused {
                reason: "no model".to_owned(),
            },
            activated: Some("0.1.0+a".to_owned()),
            work: vec![PlannedWork::BuildIndex, PlannedWork::ComputeEmbeddings],
            findings: vec![
                found(CheckLevel::Refusal, "schema"),
                CheckFinding::new(CheckLevel::Ignored, "config", "a later key"),
            ],
            ..registered("notes", Compatibility::Blocked)
        };
        let report = report(
            vec![
                found(CheckLevel::Refusal, "transitions"),
                CheckFinding::new(CheckLevel::Warning, "registry", "an unread key"),
            ],
            vec![notes, registered("work", Compatibility::Compatible)],
        );
        let text = context.plain(&checked(&report, &context).unwrap());
        assert_eq!(
            text,
            "Installation check\n\
             target build        0.2.0+b\n\
             verdict             blocked (exit 9)\n\
             config directory    /c/norn\n\
             data directory      /d/norn\n\
             token file          present, holding no token\n\
             registry            2 registrations\n\
             transition ledger   refused\n\
             installer receipts  0 managed copies\n\
             \n\
             Registrations\n\
             name           notes\n\
             compatibility  blocked\n\
             root           /v/notes\n\
             schema_source  /s/notes.yaml\n\
             schema_path    /v/notes/.norn/schema.yaml\n\
             watch          poll\n\
             semantic       refused: no model\n\
             activated      0.1.0+a\n\
             work           build the index from the vault\n\
             \x20              compute embeddings\n\
             findings       refused (schema): it does not read.\n\
             \x20                at /v/file\\u001b[2J\n\
             \x20                next: correct it\n\
             \x20              ignored (config): a later key\n\
             \n\
             name           work\n\
             compatibility  compatible\n\
             root           /v/work\n\
             schema_path    /v/work/.norn/schema.yaml\n\
             semantic       absent\n\
             \n\
             2 records\n\
             Read 2 registrations, 2 roots, 1 control files and 0 databases.\n\
             refused (transitions): it does not read.\n\
             \x20 at /v/file\\u001b[2J\n\
             \x20 next: correct it\n\
             warning (registry): an unread key\n"
        );
    }

    #[test]
    fn a_check_with_no_registration_still_counts_them() {
        let context = view_context(ViewValues::new());
        let text = context.plain(&checked(&report(vec![], vec![]), &context).unwrap());
        assert!(
            text.contains("\n\nRegistrations\n0 records\nRead "),
            "{text}"
        );
    }

    /// The block lists properties, so only a registration's name is
    /// highlighted.
    #[test]
    fn only_a_registration_s_name_is_highlighted() {
        let context = view_context(ViewValues::new().columns(120).color());
        let registrations = vec![registered("notes", Compatibility::Compatible)];
        let text = checked(&report(vec![], registrations), &context).unwrap();
        let highlighted = |value: &str| text.contains(&context.style.highlight().apply(value));
        assert!(highlighted("notes") && !highlighted("0.2.0+b"), "{text}");
    }
}
