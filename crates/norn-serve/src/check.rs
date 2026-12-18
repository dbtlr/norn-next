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
//!
//! The managed service's definition is classified beside the settings
//! ([`service_findings`]): its format is `norn-config`'s, and one newer than
//! this build writes is reported, since this build's service commands leave
//! it as it stands.

use norn_config::ConfigDirs;
use norn_config::machine::service::{self, Found, Manager, ServiceDirs};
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
    norn_host::check_installation(build, &dirs, installation_findings(&dirs, serve))
}

/// What a start reads before the host judges the registry: the serving
/// settings, and the managed service's definition.
pub(crate) fn installation_findings(dirs: &ConfigDirs, serve: &Serve) -> Vec<CheckFinding> {
    let mut findings = settings_findings(dirs, serve);
    if let (Some(manager), Ok(service_dirs)) =
        (Manager::for_platform(), ServiceDirs::from_environment())
    {
        findings.extend(service_findings(manager, &service_dirs));
    }
    findings
}

/// The managed service's definition, classified by its format marker. The
/// check asks no service manager, so it looks where a systemd user manager
/// whose own environment names no `XDG_CONFIG_HOME` reads units. A
/// newer format is a warning: the host it runs is unaffected, and this
/// build's service commands refuse to change it. A file with no marker is
/// not norn's and is not reported.
pub(crate) fn service_findings(manager: Manager, dirs: &ServiceDirs) -> Option<CheckFinding> {
    let path = dirs.definition(manager);
    let at = path.to_string_lossy().into_owned();
    match service::inspect_format(&path) {
        Ok(Found::Newer { format }) => Some(
            CheckFinding::new(
                CheckLevel::Warning,
                "service",
                format!(
                    "the service definition holds format {format}, newer than this build's {}; \
                     this build's service commands leave it as it stands",
                    service::FORMAT
                ),
            )
            .at(at)
            .remedy("manage the service with the build that installed it"),
        ),
        Ok(_) => None,
        Err(error) => Some(
            CheckFinding::new(
                CheckLevel::Warning,
                "service",
                format!("the service definition could not be read: {error}"),
            )
            .at(at)
            .remedy("make the definition readable, or remove it and install the service again"),
        ),
    }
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

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods)] // Arranging a definition in a scratch tree.

    use std::path::Path;

    use norn_testkit::scratch::Scratch;

    use super::*;

    /// **A newer service format is reported; this build's, someone else's
    /// and none are not.**
    #[test]
    fn the_check_reports_a_newer_service_definition_and_only_that() {
        let scratch = Scratch::new("norn-serve-check-service");
        let dirs = ServiceDirs::new(
            scratch.join("home"),
            scratch.join("config"),
            scratch.join("data"),
            scratch.join("state"),
        )
        .unwrap();
        for manager in [Manager::Systemd, Manager::Launchd] {
            let path = dirs.definition(manager);
            assert_eq!(service_findings(manager, &dirs), None, "absent");
            let current = service::render(manager, Path::new("/opt/norn"), &dirs).unwrap();
            service::write(&path, &current).unwrap();
            assert_eq!(service_findings(manager, &dirs), None, "current");
            let newer = current.replace(
                &format!("norn-service-format: {}", service::FORMAT),
                "norn-service-format: 99",
            );
            std::fs::write(&path, &newer).unwrap();
            let finding = service_findings(manager, &dirs).expect("a newer format");
            assert_eq!(finding.level, CheckLevel::Warning);
            assert!(finding.message.contains("format 99"), "{finding:?}");
            std::fs::write(&path, "[Service]\nExecStart=/bin/true\n").unwrap();
            assert_eq!(service_findings(manager, &dirs), None, "foreign");
        }
    }
}
