//! `norn serve --check`'s process entry: the start's own validation of the
//! installation, stopped before anything a start does to it.
//!
//! The directories and the serving settings are read exactly as a start's
//! step 1 reads them, and the settings are validated into the host's two
//! policies as a start validates them before it constructs the host. Then the
//! host's judgment ([`norn_host::check_installation`]) reads the token file's
//! format, the registry and every registration. Nothing here takes the
//! channel lock, binds, mints, dials, starts the log thread or constructs a
//! host (`docs/architecture.md`, "The installation check").

use norn_config::ConfigDirs;
use norn_config::machine::settings::{ServingSettings, SettingsSource};
use norn_wire::{
    CheckCost, CheckFinding, CheckLevel, CompatibilityReport, InstallationsFileState,
    LedgerFileState, MachineCheck, RegistryFileState, TokenFileState,
};

use crate::{Serve, policy};

/// Judge the installation `serve` names, as the build `build` would inherit
/// it, and return the typed report.
pub fn check(build: &str, serve: &Serve) -> CompatibilityReport {
    let dirs = match ConfigDirs::from_environment() {
        Ok(dirs) => dirs,
        Err(error) => {
            let finding = CheckFinding::new(CheckLevel::Refusal, "directories", error.to_string())
                .remedy("set HOME, or XDG_CONFIG_HOME and XDG_DATA_HOME, to absolute paths");
            return CompatibilityReport::new(
                build,
                MachineCheck {
                    config_directory: None,
                    data_directory: None,
                    tokens: TokenFileState::Unread,
                    registry: RegistryFileState::Unread,
                    ledger: LedgerFileState::Unread,
                    installations: InstallationsFileState::Unread,
                    findings: vec![finding],
                },
                [],
                CheckCost::default(),
            );
        }
    };
    norn_host::check_installation(build, &dirs, settings_findings(&dirs, serve))
}

/// The serving settings as a start reads them: each warning a warning, a
/// file that does not read a refusal, and settings the host's policies
/// refuse a refusal.
pub(crate) fn settings_findings(dirs: &ConfigDirs, serve: &Serve) -> Vec<CheckFinding> {
    let source = serve
        .config
        .as_deref()
        .map_or(SettingsSource::ChannelDefault, SettingsSource::Explicit);
    let (settings, warnings) = match ServingSettings::read(dirs, source, serve.port) {
        Ok(read) => read,
        Err(error) => {
            return vec![
                CheckFinding::new(CheckLevel::Refusal, "settings", error.fix.clone())
                    .at(error.path.to_string_lossy().into_owned())
                    .remedy("correct the settings file, or remove it to take the defaults"),
            ];
        }
    };
    let mut findings: Vec<CheckFinding> = warnings
        .into_iter()
        .map(|warning| {
            CheckFinding::new(
                CheckLevel::Warning,
                "settings",
                format!("{}: {}", warning.key, warning.message),
            )
        })
        .collect();
    if let Err(error) = policy::lifecycle(&settings).validate() {
        findings.push(unusable(&error.to_string()));
    }
    if let Err(error) = policy::production(&settings) {
        findings.push(unusable(&error.to_string()));
    }
    findings
}

fn unusable(error: &str) -> CheckFinding {
    CheckFinding::new(
        CheckLevel::Refusal,
        "settings",
        format!("the serving settings are not usable: {error}"),
    )
    .remedy("correct the `[serve]` settings")
}
