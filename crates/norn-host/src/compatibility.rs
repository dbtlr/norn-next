//! The installation check's judgment: what this build's own readers make of
//! the installation it would inherit (`norn serve --check`, `docs/architecture.md`,
//! "The installation check").
//!
//! **Read only, and bounded by registrations.** Each registration costs one
//! stat and listing of its root, the two control files an attach reads, and
//! the pinned metadata of its store and, where its engine is enabled, its
//! sidecar — never a document and never an embedding. Nothing here takes a
//! lock, starts a watcher, opens a database writably or writes a file: the
//! databases are judged at rest (`norn_db::inspect_at_rest`), and the control
//! files through [`ReloadCandidate::read_at`], the reader an attach uses, so
//! the check judges with the readers the build would serve with.
//!
//! **Every audit history is judged here and nowhere else.** The judgment sits
//! beside the per-registration one the first-use guard shares
//! ([`judge_registration`]), because a vault opens and answers reads whatever
//! its history holds: only its writes need one.
//!
//! The classes are the contract's: a read failure is never an empty vault,
//! only an unavailable root is offline, a missing default file is its
//! default, and optional settings keep the severity an attach gives them.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

use norn_config::registry::HistoryId;
use norn_config::{ConfigDirs, ConfigError};
use norn_embed::{Embedder, StubEmbedder};
use norn_store::AtRest;
use norn_store::audit::{Absence, DurableRefusal, DurableStanding};
use norn_wire::{
    AuditFault, CheckCost, CheckFinding, CheckLevel, Compatibility, CompatibilityReport,
    EngineSetting, InstallationsFileState, LedgerFileState, MachineCheck, PlannedWork,
    RegistrationCheck, RegistryFileState, TokenFileState,
};

use crate::Registration;
use crate::planner::control::SchemaSite;
use crate::production::STORE_FILE;
use crate::reload::ReloadCandidate;
use crate::semantic::{SEMANTIC_ENGINE, SIDECAR_FILE};

/// Judge the installation under `dirs`, as `build` would inherit it.
///
/// `settings` are the findings the serving settings' reading left, taken by
/// the process entry exactly as a start reads them; a refusal among them
/// blocks the verdict as every machine refusal does.
pub fn check_installation(
    build: &str,
    dirs: &ConfigDirs,
    settings: Vec<CheckFinding>,
) -> CompatibilityReport {
    judge_installation(build, dirs, settings).0
}

/// [`check_installation`], with the identity each registration's root
/// answered with, in the report's order and `None` where the root was
/// unavailable: what `norn serve --prepare` carries in its request, so the
/// host that writes the records confirms it is the root the check judged.
pub fn check_installation_with_identities(
    build: &str,
    dirs: &ConfigDirs,
    settings: Vec<CheckFinding>,
) -> (CompatibilityReport, Vec<Option<norn_wire::RootIdentity>>) {
    let (report, identities) = judge_installation(build, dirs, settings);
    let identities = identities
        .into_iter()
        .map(|identity| {
            identity.map(|identity| {
                norn_wire::RootIdentity::from_device_and_inode(identity.dev, identity.ino)
            })
        })
        .collect();
    (report, identities)
}

fn judge_installation(
    build: &str,
    dirs: &ConfigDirs,
    settings: Vec<CheckFinding>,
) -> (CompatibilityReport, Vec<Option<norn_fs::Identity>>) {
    let mut findings = settings;
    let mut cost = CheckCost::default();
    let tokens = match norn_config::machine::tokens::presence(dirs) {
        Ok(norn_config::machine::tokens::Presence::Absent) => TokenFileState::Absent,
        Ok(norn_config::machine::tokens::Presence::Empty) => TokenFileState::Empty,
        Ok(norn_config::machine::tokens::Presence::Ready) => TokenFileState::Ready,
        Err(error) => {
            findings.push(machine_refusal("tokens", &error));
            TokenFileState::Refused
        }
    };
    // The file itself and not [`crate::RegistryRead`], which drops the keys
    // this build does not read.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    let read_registry = norn_config::registry::read(dirs);
    let (registry, registrations) = match &read_registry {
        Ok(registry) => {
            let entries: Vec<Registration> = registry.entries().cloned().collect();
            (
                RegistryFileState::Read {
                    registrations: entries.len() as u64,
                },
                entries,
            )
        }
        Err(error) => {
            findings.push(machine_refusal(REGISTRY_SUBJECT, error));
            (RegistryFileState::Refused, Vec::new())
        }
    };
    // The ledger is the host's file, read here with the host's reader and
    // never locked or written: the check reports what a start would meet.
    #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
    let read_ledger = norn_config::transitions::read(dirs);
    let activated = |name: &norn_wire::VaultName| {
        read_ledger
            .as_ref()
            .ok()
            .and_then(|ledger| ledger.get(name))
            .and_then(|record| record.activated.clone())
    };
    let ledger = match &read_ledger {
        Ok(ledger) => LedgerFileState::Read {
            records: ledger.records().count() as u64,
        },
        Err(error) => {
            findings.push(
                machine_refusal(crate::transition::LEDGER_SUBJECT, error).at(
                    crate::transition::ledger_path(dirs)
                        .to_string_lossy()
                        .into_owned(),
                ),
            );
            LedgerFileState::Refused
        }
    };
    // The installer's receipts: never this build's to act on, but a file of a
    // later build (or one this build cannot read) blocks a switch to it, as
    // every machine file does, so a downgrade cannot strand them.
    let installations = match norn_config::installations::read(dirs) {
        Ok(installations) => InstallationsFileState::Read {
            copies: installations.copies().count() as u64,
        },
        Err(error) => {
            findings.push(
                machine_refusal(INSTALLATIONS_SUBJECT, &error).at(
                    norn_config::installations::path(dirs)
                        .to_string_lossy()
                        .into_owned(),
                ),
            );
            InstallationsFileState::Refused
        }
    };
    // A refused registry names no history, so nothing says which are live and
    // none is judged. The refusal blocks the switch by itself.
    let live: BTreeMap<&norn_wire::VaultName, &HistoryId> = read_registry
        .iter()
        .flat_map(|registry| registry.histories())
        .collect();
    if read_registry.is_ok() {
        judge_archives(dirs, &live, &mut findings, &mut cost);
    }
    let registry_path = path_text(&dirs.config_dir().join(REGISTRY_FILE));
    let (checks, identities): (Vec<RegistrationCheck>, Vec<_>) = registrations
        .iter()
        .map(|registration| {
            let (mut check, identity) = judge_registration(dirs, registration, &mut cost);
            check.activated = activated(&registration.name);
            let sharing = read_registry
                .iter()
                .flat_map(|registry| crate::audit::sharing(registry, &registration.name))
                .collect::<Vec<_>>();
            if !sharing.is_empty() {
                check.compatibility = Compatibility::Blocked;
                check.findings.push(
                    CheckFinding::new(
                        CheckLevel::Refusal,
                        HISTORY_SUBJECT,
                        crate::audit::shared_told(&registration.name, &sharing),
                    )
                    .at(registry_path.clone())
                    .remedy("correct the registry file, then check again"),
                );
            }
            if let Some(history) = live.get(&registration.name) {
                judge_live_history(dirs, history, &mut check, &mut cost);
            }
            let unread = read_registry
                .iter()
                .flat_map(|registry| registry.unread_keys(&registration.name));
            check.findings.extend(unread.map(|key| {
                ignored(
                    REGISTRY_SUBJECT,
                    &registry_path,
                    &format!("`{key}` is a key this build does not read"),
                )
            }));
            (check, identity)
        })
        .unzip();
    let report = CompatibilityReport::new(
        build,
        MachineCheck {
            config_directory: Some(dirs.config_dir().to_string_lossy().into_owned()),
            data_directory: Some(dirs.data_dir().to_string_lossy().into_owned()),
            tokens,
            registry,
            ledger,
            installations,
            findings,
        },
        checks,
        cost,
    );
    (report, identities)
}

/// The subject of a finding about the registry file or an entry in it.
const REGISTRY_SUBJECT: &str = "registry";

/// The registry file's name in the config directory, for a finding that names
/// it.
const REGISTRY_FILE: &str = "registry.toml";

/// The subject of a finding about the installations file.
pub(crate) const INSTALLATIONS_SUBJECT: &str = "installations";

/// A machine file this build refuses, with the remedy its refusal calls for.
///
/// The first-use guard parks every registration on a refused ledger with the
/// remedy named here, so the check and the park say one thing.
pub(crate) fn machine_refusal(subject: &str, error: &ConfigError) -> CheckFinding {
    let remedy = match error {
        ConfigError::VersionAhead { .. } => {
            "a later build wrote this file: keep that build, or move the file aside for this \
             build to start without it"
        }
        ConfigError::InsecurePermissions { .. } => {
            "restrict it to its owner (chmod 600 for a file, chmod 700 for a directory)"
        }
        _ if subject == crate::transition::LEDGER_SUBJECT => {
            "repair the ledger file, or move it aside: its registrations then attach as ones no \
             build has activated, and the first-use guard judges each again"
        }
        _ if subject == INSTALLATIONS_SUBJECT => {
            "repair the file, or move it aside: the copies it recorded are then unmanaged, \
             and the installer can enroll each again"
        }
        _ if subject == REGISTRY_SUBJECT => {
            "repair the registry file, or move it aside to start with no vaults"
        }
        _ => "repair or restore the file; this check never rewrites it",
    };
    CheckFinding::new(CheckLevel::Refusal, subject, error.to_string()).remedy(remedy)
}

/// What one registration's class and findings come to, gathered as the
/// check goes.
struct Judgment {
    compatibility: Compatibility,
    findings: Vec<CheckFinding>,
    work: Vec<PlannedWork>,
}

impl Judgment {
    fn raise(&mut self, to: Compatibility) {
        self.compatibility = self.compatibility.max(to);
    }

    fn refuse(&mut self, finding: CheckFinding) {
        self.raise(Compatibility::Blocked);
        self.findings.push(finding);
    }
}

/// Judge one registration as the check judges each: its class, findings and
/// planned work, with the identity its root answered with where it stands.
///
/// **The one per-registration judgment.** The installation check runs it over
/// every registration; the first-use guard runs it over the one registration
/// an attach is about to open, under that vault's maintainer lock, so a
/// judgment made before an executable was replaced is never what the open
/// trusts. The installation check alone then adds what it read beside the
/// registration: the build that last opened it, and the keys of its registry
/// entry this build does not read.
pub(crate) fn judge_registration(
    dirs: &ConfigDirs,
    registration: &Registration,
    cost: &mut CheckCost,
) -> (RegistrationCheck, Option<norn_fs::Identity>) {
    cost.registrations += 1;
    let root = registration.root.as_path();
    let schema_path = SchemaSite::of(registration).file_at(root);
    let mut judgment = Judgment {
        compatibility: Compatibility::Compatible,
        findings: Vec::new(),
        work: Vec::new(),
    };
    let (semantic, root_identity) = judge_inputs(registration, &mut judgment, cost);
    if !matches!(
        judgment.compatibility,
        Compatibility::Offline | Compatibility::Blocked
    ) {
        judge_derived(dirs, registration, &semantic, &mut judgment, cost);
    }
    let check = RegistrationCheck {
        name: registration.name.clone(),
        root: registration.root.clone(),
        schema_source: registration.schema_source.clone(),
        schema_path: schema_path.to_string_lossy().into_owned(),
        poll_backend: registration.poll_backend,
        semantic,
        compatibility: judgment.compatibility,
        findings: judgment.findings,
        work: judgment.work,
        activated: None,
    };
    (check, root_identity)
}

/// The root and the authored control files, read as an attach reads them,
/// with the identity the root answered with where it stands.
fn judge_inputs(
    registration: &Registration,
    judgment: &mut Judgment,
    cost: &mut CheckCost,
) -> (EngineSetting, Option<norn_fs::Identity>) {
    let root = registration.root.as_path();
    cost.roots_listed += 1;
    let identity = match norn_fs::readable_directory(root) {
        Ok(identity) => identity,
        Err(norn_fs::Refusal::Environment {
            kind: ErrorKind::NotFound,
            ..
        }) => {
            judgment.raise(Compatibility::Offline);
            judgment.findings.push(
                CheckFinding::new(
                    CheckLevel::Warning,
                    "root",
                    "nothing stands at the vault root, so the vault is offline",
                )
                .at(path_text(root))
                .remedy(
                    "reconnect or restore the root and check again; the vault is checked \
                     again when it returns",
                ),
            );
            return (EngineSetting::Unread, None);
        }
        Err(refusal) => {
            judgment.refuse(
                CheckFinding::new(
                    CheckLevel::Refusal,
                    "root",
                    format!("the vault root is not a readable directory: {refusal}"),
                )
                .at(path_text(root))
                .remedy("make the root a directory this user can list, then check again"),
            );
            return (EngineSetting::Unread, None);
        }
    };
    cost.control_files_read += 2;
    let candidate = match ReloadCandidate::read_at(registration, root) {
        Ok(candidate) => candidate,
        Err(error) => {
            let (subject, path) = match error.file() {
                crate::ReloadFile::Schema => ("schema", SchemaSite::of(registration).file_at(root)),
                crate::ReloadFile::Config => {
                    ("config", root.join(norn_config::IN_VAULT_CONFIG_PATH))
                }
            };
            judgment.refuse(
                CheckFinding::new(CheckLevel::Refusal, subject, error.to_string())
                    .at(path_text(&path))
                    .remedy(format!(
                        "restore or correct the {subject} file this registration reads; this \
                         build does not serve the vault until it reads"
                    )),
            );
            return (EngineSetting::Unread, Some(identity));
        }
    };
    if let Some(why) = candidate.undeclarable() {
        judgment.refuse(
            CheckFinding::new(
                CheckLevel::Refusal,
                "schema",
                format!("this build cannot act on the vault schema: {why}"),
            )
            .at(path_text(&SchemaSite::of(registration).file_at(root)))
            .remedy(
                "migrate the schema to a version and grammar this build reads, or keep the \
                 installed build",
            ),
        );
    }
    let config_path = path_text(&root.join(norn_config::IN_VAULT_CONFIG_PATH));
    for key in candidate.ignored_config_keys() {
        judgment.findings.push(ignored(
            "config",
            &config_path,
            &format!("`{key}` is a key this build does not read"),
        ));
    }
    for name in candidate.config().engine_names() {
        if name != SEMANTIC_ENGINE {
            judgment.findings.push(ignored(
                "config",
                &config_path,
                &format!("`engine.{name}` names no engine this build runs"),
            ));
        }
    }
    let Some(section) = candidate.config().engine(SEMANTIC_ENGINE) else {
        return (EngineSetting::Absent, Some(identity));
    };
    for key in norn_semantic::Settings::unread_keys(section.table()) {
        judgment.findings.push(ignored(
            "config",
            &config_path,
            &format!("`engine.{SEMANTIC_ENGINE}.{key}` is a key this build does not read"),
        ));
    }
    let setting = match norn_semantic::Settings::from_section(section.table()) {
        Ok(settings) if settings.enabled => EngineSetting::Enabled,
        Ok(_) => EngineSetting::Disabled,
        Err(error) => {
            // An attach serves the vault with the engine off over a refused
            // section, so the refusal is a warning here too.
            judgment.findings.push(
                CheckFinding::new(
                    CheckLevel::Warning,
                    "engine.semantic",
                    format!("{error}; the vault serves with semantic search off"),
                )
                .at(config_path.clone())
                .remedy("correct the `[engine.semantic]` section to turn semantic search on"),
            );
            EngineSetting::Refused {
                reason: error.to_string(),
            }
        }
    };
    (setting, Some(identity))
}

fn ignored(subject: &str, path: &str, message: &str) -> CheckFinding {
    CheckFinding::new(CheckLevel::Ignored, subject, message)
        .at(path)
        .remedy("a later build may read it; remove it if it is not meant for one")
}

/// The derived store and, where the engine runs, its sidecar, judged by
/// their metadata as an open would judge them.
fn judge_derived(
    dirs: &ConfigDirs,
    registration: &Registration,
    semantic: &EngineSetting,
    judgment: &mut Judgment,
    cost: &mut CheckCost,
) {
    let derived = dirs.derived_dir(&registration.name);
    let store = derived.join(STORE_FILE);
    cost.databases_inspected += 1;
    match norn_store::Store::inspect_at_rest(&store, crate::DERIVATION_VERSION) {
        Ok(AtRest::Kept) => {}
        Ok(AtRest::Absent | AtRest::Empty) => {
            judgment.raise(Compatibility::LosslessWork);
            judgment.work.push(PlannedWork::BuildIndex);
        }
        Ok(AtRest::Rebuilt(reason)) => {
            judgment.raise(Compatibility::LosslessWork);
            judgment.work.push(PlannedWork::RebuildIndex {
                reason: reason.to_string(),
            });
        }
        Err(error) => judgment.refuse(unreadable("store", &store, &error.to_string())),
    }
    if *semantic != EngineSetting::Enabled {
        return;
    }
    let sidecar = derived.join(SIDECAR_FILE);
    cost.databases_inspected += 1;
    // The embedder this composition opens an engine with.
    let model = StubEmbedder::new().model().clone();
    match norn_semantic::Engine::inspect_at_rest(&sidecar, &model) {
        Ok(AtRest::Kept) => {}
        Ok(AtRest::Absent | AtRest::Empty) => judgment.work.push(PlannedWork::ComputeEmbeddings),
        Ok(AtRest::Rebuilt(reason)) => {
            judgment.raise(Compatibility::EmbeddingsDiscarded);
            judgment.work.push(PlannedWork::DiscardEmbeddings {
                reason: reason.to_string(),
            });
        }
        Err(error) => judgment.refuse(unreadable("sidecar", &sidecar, &error.to_string())),
    }
}

/// The subject of a finding about a registration's audit history.
const HISTORY_SUBJECT: &str = "audit history";

/// The subject of a finding about a history no registration names.
const ARCHIVE_SUBJECT: &str = "audit archive";

/// Judge the audit history the registration of `check` names.
///
/// One this build cannot use blocks: after the switch every write to the vault
/// would be refused. So does one this look could not judge, though it may
/// still open. An older format does not, since the first use of the history
/// migrates it without loss: everything but a check, a status or a
/// `norn doctor` without a recovery is one. It is a
/// warning, because the installed build could not read the history after that. None of these is planned work: a history has no
/// part in whether the vault opens, which is what the class and the work
/// describe.
fn judge_live_history(
    dirs: &ConfigDirs,
    history: &HistoryId,
    check: &mut RegistrationCheck,
    cost: &mut CheckCost,
) {
    cost.databases_inspected += 1;
    let standing = crate::audit::judge_at_rest(dirs, history);
    let Some(finding) = live_history_finding(&check.name, standing) else {
        return;
    };
    if finding.level == CheckLevel::Refusal {
        check.compatibility = Compatibility::Blocked;
    }
    check
        .findings
        .push(finding.at(path_text(&dirs.history_dir(history))));
}

/// What a live history's standing is reported as, where it is anything but
/// this build's own format.
fn live_history_finding(
    name: &norn_wire::VaultName,
    standing: Result<DurableStanding, norn_store::audit::DurableRefusal>,
) -> Option<CheckFinding> {
    Some(match standing {
        Ok(DurableStanding::Current) => return None,
        Ok(DurableStanding::Older { found }) => CheckFinding::new(
            CheckLevel::Warning,
            HISTORY_SUBJECT,
            format!(
                "the vault's audit history is format {found}: the first use of it by this build, \
                 a read of its records included, migrates it without loss, and an earlier build \
                 can then no longer write to the vault. Only this check, the vault's status and \
                 `norn doctor` without a recovery leave it as it is"
            ),
        )
        .remedy("back up the history's directory first if you may return to an earlier build"),
        // Only a change, a recovery or a read of its records opens a history to
        // write: starting a host does not.
        Err(refusal) if crate::audit::fault(&refusal) == AuditFault::Io => CheckFinding::new(
            CheckLevel::Refusal,
            HISTORY_SUBJECT,
            format!(
                "the vault's audit history could not be judged, so whether this build can use it \
                 is not known: {refusal}"
            ),
        )
        .remedy(format!(
            "delete none of the history's files; run `{}` with the installed Norn, or restore a \
             complete copy of the history's directory; then check again",
            crate::refusal::recovery_command(name)
        )),
        Err(refusal) => CheckFinding::new(
            CheckLevel::Refusal,
            HISTORY_SUBJECT,
            format!(
                "this build cannot use the vault's audit history, so it would refuse every write \
                 to the vault: {refusal}"
            ),
        )
        .remedy(history_remedy(&refusal, Some(name))),
    })
}

/// Judge every history on disk that no registration names. No vault uses one,
/// so whatever is wrong with it is reported and blocks nothing. An older format
/// is not wrong, and is reported as a live history's is: the build being
/// replaced could not read the archive once this one has.
fn judge_archives(
    dirs: &ConfigDirs,
    live: &BTreeMap<&norn_wire::VaultName, &HistoryId>,
    findings: &mut Vec<CheckFinding>,
    cost: &mut CheckCost,
) {
    let warning =
        |message: String| CheckFinding::new(CheckLevel::Warning, ARCHIVE_SUBJECT, message);
    let on_disk = match norn_store::audit::History::ids_under(&dirs.audit_dir()) {
        Ok(on_disk) => on_disk,
        Err(error) => {
            findings.push(
                warning(format!(
                    "the archived histories could not be listed: {error}"
                ))
                .at(path_text(&dirs.audit_dir()))
                .remedy("make the directory readable to its owner, then check again"),
            );
            return;
        }
    };
    let live: BTreeSet<&HistoryId> = live.values().copied().collect();
    for history in on_disk.iter().filter(|history| !live.contains(history)) {
        cost.databases_inspected += 1;
        let finding = match crate::audit::judge_archive(dirs, history) {
            Ok(DurableStanding::Current) => continue,
            // One being purged is on its way out, by a person's approval.
            Err(DurableRefusal::Absent(Absence::Purged)) => continue,
            Ok(DurableStanding::Older { found }) => warning(format!(
                "an archived audit history, which no vault uses, is format {found}: the first \
                 query or export of it by this build, or the deletion of its old records, \
                 migrates it without loss, and an earlier build can then no longer read it. The \
                 list of archives and this check leave it as it is"
            ))
            .remedy("back up the history's directory first if you may return to an earlier build"),
            Err(refusal) => warning(format!(
                "this build cannot read an archived audit history, which no vault uses: {refusal}"
            ))
            .remedy(history_remedy(&refusal, None)),
        };
        findings.push(finding.at(path_text(&dirs.history_dir(history))));
    }
}

/// `recoverable` names the vault whose history it is, and `None` an archive.
fn history_remedy(
    refusal: &norn_store::audit::DurableRefusal,
    recoverable: Option<&norn_wire::VaultName>,
) -> String {
    let remedy = crate::refusal::audit_remedy(crate::audit::fault(refusal), recoverable);
    format!("{remedy}; then check again")
}

/// Derived state that could not be read, so its risk is unknown.
fn unreadable(subject: &str, path: &Path, error: &str) -> CheckFinding {
    CheckFinding::new(
        CheckLevel::Refusal,
        subject,
        format!(
            "the derived state could not be read, so what an open would do is unknown: {error}"
        ),
    )
    .at(path_text(path))
    .remedy("make sure the database files are complete and readable, then check again")
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the vaults, control files and derived state a check judges.
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroUsize;
    use std::path::PathBuf;
    use std::sync::Arc;

    use norn_embed::Model;
    use norn_store::{DerivationVersion, Store, StoredPathOrder};
    use norn_testkit::scratch::Scratch;
    use norn_wire::{CheckVerdict, SchemaSource, VaultName, VaultRoot};

    use super::*;

    /// One installation under a scratch tree: config and data directories,
    /// and a work directory the vaults live in.
    struct Installation {
        scratch: Scratch,
        dirs: ConfigDirs,
    }

    impl Installation {
        fn new(label: &str) -> Self {
            let scratch = Scratch::new(&format!("installation-check-{label}"));
            let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
            Installation { scratch, dirs }
        }

        /// A vault of `documents` notes, with `schema` and `config` as its
        /// control files where given.
        fn vault(&self, name: &str, documents: usize, schema: Option<&str>, config: Option<&str>) {
            let root = self.root(name);
            std::fs::create_dir_all(root.join(".norn")).unwrap();
            for index in 0..documents {
                std::fs::write(root.join(format!("note-{index}.md")), "# Note\n\nbody\n").unwrap();
            }
            if let Some(schema) = schema {
                std::fs::write(root.join(".norn/schema.yaml"), schema).unwrap();
            }
            if let Some(config) = config {
                std::fs::write(root.join(".norn/config.toml"), config).unwrap();
            }
            self.register(name, None);
        }

        fn root(&self, name: &str) -> PathBuf {
            self.scratch.join("vaults").join(name)
        }

        fn register(&self, name: &str, schema_source: Option<PathBuf>) {
            let mut entry = Registration::new(
                VaultName::new(name).unwrap(),
                VaultRoot::new(self.root(name)).unwrap(),
            );
            entry.schema_source = schema_source.map(|path| SchemaSource::new(path).unwrap());
            norn_config::registry::mutate(&self.dirs, |registry| {
                registry.insert(entry);
                Ok(())
            })
            .unwrap();
        }

        fn derived(&self, name: &str) -> PathBuf {
            self.dirs.derived_dir(&VaultName::new(name).unwrap())
        }

        /// A finished store for `name`, written by `derivation`.
        fn store(&self, name: &str, derivation: DerivationVersion) {
            let mut store = Store::open(
                self.derived(name).join(STORE_FILE),
                StoredPathOrder::Sensitive,
                derivation,
            )
            .unwrap();
            store.finish_construction().unwrap();
            store.close().unwrap();
        }

        /// A sidecar for `name`, written for `model`.
        fn sidecar(&self, name: &str, model: Model) {
            let embedder = if model == the_model() {
                StubEmbedder::new()
            } else {
                StubEmbedder::with_model(model, NonZeroUsize::new(8).unwrap()).unwrap()
            };
            drop(
                norn_semantic::Engine::open(
                    self.derived(name).join(SIDECAR_FILE),
                    Arc::new(embedder),
                )
                .unwrap(),
            );
        }

        /// Run the check, holding the whole tree's bytes to what they were.
        fn check(&self) -> CompatibilityReport {
            let before = tree(&self.scratch.join(""));
            let report = check_installation("0.0.0+test", &self.dirs, Vec::new());
            assert_eq!(
                tree(&self.scratch.join("")),
                before,
                "the check changed the tree"
            );
            report
        }
    }

    /// Every path under `root`, with its bytes for a file.
    fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut seen = BTreeMap::new();
        let mut pending = vec![root.to_owned()];
        while let Some(path) = pending.pop() {
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                for entry in std::fs::read_dir(&path).unwrap() {
                    pending.push(entry.unwrap().path());
                }
                seen.insert(path, None);
            } else {
                seen.insert(path.clone(), std::fs::read(&path).ok());
            }
        }
        seen
    }

    fn only(report: &CompatibilityReport) -> &RegistrationCheck {
        assert_eq!(report.registrations.len(), 1, "{report:?}");
        &report.registrations[0]
    }

    fn the_model() -> Model {
        StubEmbedder::new().model().clone()
    }

    const ENABLED: &str = "[engine.semantic]\nenabled = true\n";

    /// A vault whose store and sidecar this build wrote, for the model it
    /// embeds with, is compatible and owes no work; the check reads one root,
    /// two control files and two databases.
    #[test]
    fn derived_state_this_build_wrote_is_compatible() {
        let installation = Installation::new("compatible");
        installation.vault("notes", 3, Some("version: 1\n"), Some(ENABLED));
        installation.store("notes", crate::DERIVATION_VERSION);
        installation.sidecar("notes", the_model());
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Compatible, "{notes:?}");
        assert_eq!(notes.semantic, EngineSetting::Enabled);
        assert!(
            notes.work.is_empty() && notes.findings.is_empty(),
            "{notes:?}"
        );
        assert_eq!(report.verdict, CheckVerdict::Ready);
        assert_eq!(
            report.cost,
            CheckCost {
                registrations: 1,
                roots_listed: 1,
                control_files_read: 2,
                databases_inspected: 2,
            }
        );
    }

    /// A schema stating `paths.exclude` is a declaration this build reads:
    /// over derived state it wrote, it is compatible and owes no work, and a
    /// pattern the grammar refuses blocks with the located refusal. A build
    /// that does not know the key refuses the schema as a key its grammar
    /// does not hold, so the format fails closed there.
    #[test]
    fn a_schema_exclusion_is_read_and_a_refused_pattern_blocks() {
        let installation = Installation::new("exclusion");
        installation.vault(
            "notes",
            3,
            Some("version: 1\npaths:\n  exclude: [\"archive/**\"]\n"),
            Some(ENABLED),
        );
        installation.store("notes", crate::DERIVATION_VERSION);
        installation.sidecar("notes", the_model());
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Compatible, "{notes:?}");
        assert!(notes.findings.is_empty(), "{notes:?}");

        let installation = Installation::new("refused-exclusion");
        installation.vault(
            "notes",
            1,
            Some("version: 1\npaths:\n  exclude: [\"archive//old\"]\n"),
            None,
        );
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        assert_eq!(notes.findings[0].subject, "schema");
        assert!(
            notes.findings[0].message.contains("`paths.exclude`"),
            "{:?}",
            notes.findings[0]
        );
    }

    /// A schema stating `paths.validation_exempt` is a declaration this build
    /// reads: over derived state it wrote, it is compatible and owes no
    /// work, and a pattern the grammar refuses blocks with the located
    /// refusal. A build that does not know the key refuses the schema as a
    /// key its grammar does not hold, so the format fails closed there, and
    /// a store an earlier derivation wrote owes the rebuild that writes each
    /// row's exemption.
    #[test]
    fn a_schema_exemption_is_read_and_a_refused_pattern_blocks() {
        let installation = Installation::new("exemption");
        installation.vault(
            "notes",
            3,
            Some("version: 1\npaths:\n  validation_exempt: [\"templates/**\"]\n"),
            Some(ENABLED),
        );
        installation.store("notes", crate::DERIVATION_VERSION);
        installation.sidecar("notes", the_model());
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Compatible, "{notes:?}");
        assert!(notes.findings.is_empty(), "{notes:?}");

        // A store the derivation before the exemption wrote holds no row's
        // exemption, so it owes the lossless rebuild that writes them.
        let installation = Installation::new("exemption-earlier-store");
        installation.vault(
            "notes",
            1,
            Some("version: 1\npaths:\n  validation_exempt: [\"templates/**\"]\n"),
            None,
        );
        let earlier = DerivationVersion::new(crate::DERIVATION_VERSION.get() - 1);
        installation.store("notes", earlier);
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(
            notes.compatibility,
            Compatibility::LosslessWork,
            "{notes:?}"
        );
        assert!(
            notes
                .work
                .iter()
                .any(|work| matches!(work, PlannedWork::RebuildIndex { .. })),
            "{notes:?}"
        );

        let installation = Installation::new("refused-exemption");
        installation.vault(
            "notes",
            1,
            Some("version: 1\npaths:\n  validation_exempt: [\"templates//old\"]\n"),
            None,
        );
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        assert_eq!(notes.findings[0].subject, "schema");
        assert!(
            notes.findings[0]
                .message
                .contains("`paths.validation_exempt`"),
            "{:?}",
            notes.findings[0]
        );
    }

    /// A schema stating a rule's `target_type` is a declaration this build
    /// reads: over an index it wrote, it is compatible and owes no work, and a
    /// constraint the grammar refuses blocks with the located refusal. An
    /// index an earlier store schema wrote holds no constrained link, so it
    /// owes the lossless rebuild.
    #[test]
    fn a_target_type_is_read_and_an_earlier_index_rebuilds() {
        let stating = |allowed: &str| {
            format!("version: 1\nrules:\n  task:\n    target_type: {{ project: {allowed} }}\n")
        };
        let installation = Installation::new("target-type");
        installation.vault("notes", 1, Some(&stating("project")), None);
        installation.store("notes", crate::DERIVATION_VERSION);
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Compatible, "{notes:?}");
        assert!(notes.findings.is_empty(), "{notes:?}");

        #[cfg(feature = "induced-failure")]
        {
            let mut store = norn_store::Store::open(
                installation.derived("notes").join(STORE_FILE),
                norn_store::StoredPathOrder::Sensitive,
                crate::DERIVATION_VERSION,
            )
            .unwrap();
            norn_store::induced_failure::record_store_schema_out_of_band(
                &mut store,
                norn_store::ddl::STORE_SCHEMA_VERSION - 1,
                &norn_store::ddl::fingerprint(),
            )
            .unwrap();
            drop(store);
            let report = installation.check();
            let notes = only(&report);
            assert_eq!(
                notes.compatibility,
                Compatibility::LosslessWork,
                "{notes:?}"
            );
            assert!(
                matches!(notes.work[..], [PlannedWork::RebuildIndex { .. }]),
                "{notes:?}"
            );
        }

        let installation = Installation::new("refused-target-type");
        installation.vault("notes", 1, Some(&stating("[]")), None);
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        assert_eq!(notes.findings[0].subject, "schema");
        assert!(
            notes.findings[0].message.contains("target_type"),
            "{:?}",
            notes.findings[0]
        );
    }

    /// **The cost follows registrations, never documents**: a vault a hundred
    /// times larger costs the same reads.
    #[test]
    fn the_cost_does_not_grow_with_the_documents() {
        let cost = |documents| {
            let installation = Installation::new(&format!("bounded-{documents}"));
            installation.vault("notes", documents, Some("version: 1\n"), Some(ENABLED));
            installation.store("notes", crate::DERIVATION_VERSION);
            installation.sidecar("notes", the_model());
            installation.check().cost
        };
        assert_eq!(cost(3), cost(300));
    }

    /// A sidecar written for another model is rebuilt from zero by an open,
    /// so its embeddings are discarded: a decision, with the reason the open
    /// gives.
    #[test]
    fn a_model_mismatch_discards_the_embeddings() {
        let installation = Installation::new("model");
        installation.vault("notes", 1, None, Some(ENABLED));
        installation.store("notes", crate::DERIVATION_VERSION);
        installation.sidecar("notes", Model::new("other", "9"));
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::EmbeddingsDiscarded);
        let model = the_model();
        assert_eq!(
            notes.work,
            [PlannedWork::DiscardEmbeddings {
                reason: format!(
                    "the sidecar was written for model other/9 and this engine embeds with {}/{}",
                    model.id(),
                    model.version()
                )
            }]
        );
        assert_eq!(report.verdict, CheckVerdict::DecisionNeeded);
    }

    /// A store a later derivation wrote is rebuilt from the vault, which is
    /// lossless; with no sidecar the enabled engine computes embeddings.
    #[test]
    fn a_later_store_derivation_is_a_lossless_rebuild() {
        let installation = Installation::new("future-store");
        installation.vault("notes", 1, None, Some(ENABLED));
        let later = DerivationVersion::new(crate::DERIVATION_VERSION.get() + 1);
        installation.store("notes", later);
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::LosslessWork);
        assert_eq!(
            notes.work,
            [
                PlannedWork::RebuildIndex {
                    reason: format!(
                        "the store's rows were written by derivation version `{later}` and this \
                         build derives under `{}`",
                        crate::DERIVATION_VERSION
                    )
                },
                PlannedWork::ComputeEmbeddings,
            ]
        );
        assert_eq!(report.verdict, CheckVerdict::Ready);
    }

    /// Missing default control files are their defaults and no finding; with
    /// no store yet the index is built.
    #[test]
    fn missing_defaults_follow_normal_semantics() {
        let installation = Installation::new("defaults");
        installation.vault("notes", 1, None, None);
        let report = installation.check();
        let notes = only(&report);
        assert!(notes.findings.is_empty(), "{notes:?}");
        assert_eq!(notes.semantic, EngineSetting::Absent);
        assert_eq!(notes.work, [PlannedWork::BuildIndex]);
        assert_eq!(notes.compatibility, Compatibility::LosslessWork);
        assert_eq!(report.machine.tokens, TokenFileState::Absent);
        assert_eq!(report.verdict, CheckVerdict::Ready);
    }

    /// Derived state that cannot be read leaves the risk unknown, which
    /// blocks rather than reading as no store.
    #[test]
    fn unreadable_metadata_blocks() {
        let installation = Installation::new("unreadable");
        installation.vault("notes", 1, None, None);
        std::fs::create_dir_all(installation.derived("notes").join(STORE_FILE)).unwrap();
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        let finding = &notes.findings[0];
        assert_eq!(finding.subject, "store");
        assert_eq!(finding.level, CheckLevel::Refusal);
        assert_eq!(
            finding.path.as_deref(),
            Some(
                installation
                    .derived("notes")
                    .join(STORE_FILE)
                    .to_str()
                    .unwrap()
            )
        );
        assert!(
            finding.message.starts_with(
                "the derived state could not be read, so what an open would do is unknown: "
            ),
            "{finding:?}"
        );
        assert_eq!(report.verdict, CheckVerdict::Blocked);
    }

    /// The registered schema source is the one read: an external source that
    /// names nothing blocks, naming that path, and once it stands it is the
    /// schema the report names.
    #[test]
    fn the_registered_schema_source_is_the_one_judged() {
        let installation = Installation::new("schema-source");
        installation.vault("notes", 1, Some("version: 1\n"), None);
        let external = installation.scratch.join("schemas").join("notes.yaml");
        installation.register("notes", Some(external.clone()));
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        assert_eq!(notes.findings[0].subject, "schema");
        assert_eq!(
            notes.findings[0].path.as_deref(),
            Some(external.to_str().unwrap())
        );
        assert_eq!(notes.schema_path, external.to_str().unwrap());

        std::fs::create_dir_all(external.parent().unwrap()).unwrap();
        std::fs::write(&external, "version: 1\n").unwrap();
        let report = installation.check();
        let notes = only(&report);
        assert!(notes.findings.is_empty(), "{notes:?}");
        assert_eq!(
            notes.schema_source.as_ref().map(|source| source.as_path()),
            Some(external.as_path())
        );
    }

    /// Authored state this build cannot read blocks with the path and a
    /// remedy: a config that does not parse, and a schema stating a later
    /// version.
    #[test]
    fn incompatible_authored_state_blocks() {
        let installation = Installation::new("incompatible-config");
        installation.vault("notes", 1, None, Some("engine = 3\n"));
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        assert_eq!(notes.findings[0].subject, "config");
        assert_eq!(
            notes.findings[0].message,
            "the vault config is invalid: `engine` is integer, and it must be a table"
        );
        assert_eq!(notes.semantic, EngineSetting::Unread);

        let installation = Installation::new("future-schema");
        installation.vault("notes", 1, Some("version: 2\n"), None);
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(notes.compatibility, Compatibility::Blocked);
        assert_eq!(notes.findings[0].subject, "schema");
        assert!(
            notes.findings[0]
                .message
                .starts_with("this build cannot act on the vault schema: "),
            "{:?}",
            notes.findings[0]
        );
        assert!(notes.findings[0].remedy.is_some());
    }

    /// Optional settings keep their severity: a refused engine section warns
    /// and blocks nothing, and keys this build reads past are reported as
    /// ignored.
    #[test]
    fn optional_settings_warn_and_ignored_settings_are_named() {
        let installation = Installation::new("optional");
        installation.vault(
            "notes",
            1,
            None,
            Some("layout = \"wide\"\n[engine.semantic]\nenabled = \"yes\"\n[engine.other]\n"),
        );
        let report = installation.check();
        let notes = only(&report);
        assert_eq!(
            notes.compatibility,
            Compatibility::LosslessWork,
            "{notes:?}"
        );
        let said: Vec<(CheckLevel, &str)> = notes
            .findings
            .iter()
            .map(|finding| (finding.level, finding.message.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                (
                    CheckLevel::Ignored,
                    "`layout` is a key this build does not read"
                ),
                (
                    CheckLevel::Ignored,
                    "`engine.other` names no engine this build runs"
                ),
                (
                    CheckLevel::Warning,
                    "the engine section is refused: `enabled` holds a string, and this engine \
                     reads it as a boolean; the vault serves with semantic search off"
                ),
            ]
        );
    }

    /// A key of a vault's registry entry this build does not read is named on
    /// that vault alone, never with its value, and blocks nothing.
    #[test]
    fn an_unread_registry_key_is_ignored_and_named_on_its_own_vault() {
        let installation = Installation::new("registry-keys");
        installation.vault("a", 1, None, None);
        installation.vault("b", 1, None, None);
        let registry = installation.dirs.config_dir().join("registry.toml");
        let written = std::fs::read_to_string(&registry).unwrap();
        assert!(written.contains("[vaults.b]"), "{written}");
        let named = |report: &CompatibilityReport| {
            report
                .registrations
                .iter()
                .map(|check| (check.name.as_str().to_owned(), check.findings.clone()))
                .collect::<Vec<_>>()
        };
        let before = installation.check();
        assert_eq!(named(&before), [("a".into(), vec![]), ("b".into(), vec![])]);

        let entry = "[vaults.b]\nschema_sorce = \"/elsewhere.yaml\"\nfuture_field = 1\n";
        std::fs::write(&registry, written.replace("[vaults.b]\n", entry)).unwrap();
        let report = installation.check();
        let ignored = |key: &str| {
            CheckFinding::new(
                CheckLevel::Ignored,
                "registry",
                format!("`{key}` is a key this build does not read"),
            )
            .at(registry.to_string_lossy().into_owned())
            .remedy("a later build may read it; remove it if it is not meant for one")
        };
        assert_eq!(
            named(&report),
            [
                ("a".into(), vec![]),
                (
                    "b".into(),
                    vec![ignored("future_field"), ignored("schema_sorce")]
                ),
            ]
        );
        assert_eq!(report.verdict, before.verdict);
        assert_eq!(report.machine, before.machine);
    }

    /// Only an absent root is offline; a root that stands and is not a
    /// directory blocks.
    #[test]
    fn only_an_absent_root_is_offline() {
        let installation = Installation::new("offline");
        installation.vault("notes", 1, None, None);
        std::fs::remove_dir_all(installation.root("notes")).unwrap();
        let report = installation.check();
        assert_eq!(only(&report).compatibility, Compatibility::Offline);
        assert_eq!(only(&report).findings[0].level, CheckLevel::Warning);
        assert_eq!(report.verdict, CheckVerdict::DecisionNeeded);
        assert_eq!(report.cost.databases_inspected, 0);

        std::fs::write(installation.root("notes"), "a file, not a root").unwrap();
        let report = installation.check();
        assert_eq!(only(&report).compatibility, Compatibility::Blocked);
        assert_eq!(only(&report).findings[0].subject, "root");
    }

    /// A registry file a later build wrote is refused, not read as empty: the
    /// whole check blocks and names the file.
    #[test]
    fn a_later_registry_format_blocks_the_machine() {
        let installation = Installation::new("future-registry");
        installation.vault("notes", 1, None, None);
        let registry = installation.dirs.config_dir().join("registry.toml");
        std::fs::write(&registry, "version = 2\n").unwrap();
        let report = installation.check();
        assert_eq!(report.machine.registry, RegistryFileState::Refused);
        assert!(report.registrations.is_empty());
        let finding = &report.machine.findings[0];
        assert_eq!(finding.subject, "registry");
        assert_eq!(
            finding.message,
            format!(
                "{} is at schema version 2 and this build reads 1",
                registry.display()
            )
        );
        assert_eq!(report.verdict, CheckVerdict::Blocked);
    }

    /// The transition ledger is judged read-only: absent and readable ledgers
    /// leave the verdict alone, and one this build refuses blocks, naming the
    /// file, with its bytes untouched.
    #[test]
    fn the_transition_ledger_is_classified_and_refusals_block() {
        use std::os::unix::fs::PermissionsExt;

        let installation = Installation::new("ledger");
        installation.vault("notes", 1, None, None);
        let ledger = installation.dirs.config_dir().join("transitions.toml");
        let report = installation.check();
        assert_eq!(report.machine.ledger, LedgerFileState::Read { records: 0 });
        assert_ne!(report.verdict, CheckVerdict::Blocked);
        assert!(!ledger.exists(), "the check created the ledger");

        let write = |text: &str, mode: u32| {
            std::fs::write(&ledger, text).unwrap();
            std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        write("version = 1\n[vaults.notes]\nroot = \"/n\"\n", 0o600);
        let report = installation.check();
        assert_eq!(report.machine.ledger, LedgerFileState::Read { records: 1 });
        assert!(report.machine.findings.is_empty(), "{report:?}");

        for (text, mode) in [
            ("version = 2\n", 0o600),
            ("version = 1\n", 0o644),
            ("\u{0} not toml [[[", 0o600),
        ] {
            write(text, mode);
            let report = installation.check();
            assert_eq!(report.machine.ledger, LedgerFileState::Refused, "{text:?}");
            assert_eq!(report.verdict, CheckVerdict::Blocked, "{text:?}");
            let finding = report
                .machine
                .findings
                .iter()
                .find(|finding| finding.subject == "transition ledger")
                .expect("a ledger finding");
            assert_eq!(finding.level, CheckLevel::Refusal);
            assert!(
                finding.message.contains(ledger.to_str().unwrap()),
                "{finding:?}"
            );
            assert!(finding.remedy.is_some());
            assert_eq!(report.registrations.len(), 1, "registrations still judged");
        }
    }

    /// The installer's receipts are classified read-only beside the ledger: a
    /// readable file counts its copies, and one a later build wrote blocks
    /// the switch with its path and remedy, its bytes untouched. The
    /// registration reports the build the ledger records as its last.
    #[test]
    fn receipts_are_classified_and_a_later_format_blocks() {
        let installation = Installation::new("receipts");
        installation.vault("notes", 1, None, None);
        let file = installation.dirs.config_dir().join("installations.toml");
        let report = installation.check();
        assert_eq!(
            report.machine.installations,
            InstallationsFileState::Read { copies: 0 }
        );
        assert_eq!(report.registrations[0].activated, None);
        assert!(!file.exists(), "the check created the receipts file");

        std::fs::write(
            installation.dirs.config_dir().join("transitions.toml"),
            "version = 1\n[vaults.notes]\nroot = \"/n\"\nactivated = \"0.52.0+aaaaaaaa\"\n",
        )
        .unwrap();
        std::fs::set_permissions(
            installation.dirs.config_dir().join("transitions.toml"),
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        let text = format!(
            "version = 1\n[copies.\"/bin/norn\"]\nowner = 1\ntarget = \"t\"\nclass = \"stable\"\n\
             release = \"0.52.0\"\nbuild = \"0.52.0+aaaaaaaa\"\nsha256 = \"{}\"\n",
            "a".repeat(64)
        );
        std::fs::write(&file, &text).unwrap();
        let report = installation.check();
        assert_eq!(
            report.machine.installations,
            InstallationsFileState::Read { copies: 1 }
        );
        assert_eq!(
            report.registrations[0].activated.as_deref(),
            Some("0.52.0+aaaaaaaa")
        );

        std::fs::write(&file, "version = 2\n").unwrap();
        let report = installation.check();
        assert_eq!(
            report.machine.installations,
            InstallationsFileState::Refused
        );
        assert_eq!(report.verdict, CheckVerdict::Blocked);
        let finding = report
            .machine
            .findings
            .iter()
            .find(|finding| finding.subject == "installations")
            .expect("a receipts finding");
        assert_eq!(finding.path.as_deref(), file.to_str());
        assert!(finding.remedy.is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "version = 2\n");
    }

    /// One history made for `name` and no longer open, and its ID.
    fn history(installation: &Installation, name: &str) -> HistoryId {
        let registration = read_registration(installation, name);
        crate::audit::AuditHistories::new(installation.dirs.clone())
            .record(&registration, |history, _| Ok(history.id().clone()))
            .unwrap()
    }

    fn read_registration(installation: &Installation, name: &str) -> Registration {
        norn_config::registry::read(&installation.dirs)
            .unwrap()
            .get(&VaultName::new(name).unwrap())
            .unwrap()
            .clone()
    }

    fn history_file(installation: &Installation, history: &HistoryId) -> PathBuf {
        installation
            .dirs
            .history_dir(history)
            .join("history.sqlite3")
    }

    /// One vault with a finished store and a history.
    fn with_history(label: &str) -> (Installation, HistoryId) {
        let installation = Installation::new(label);
        installation.vault("notes", 1, None, None);
        installation.store("notes", crate::DERIVATION_VERSION);
        let id = history(&installation, "notes");
        (installation, id)
    }

    /// **A history of this build's own format is ready and says nothing**,
    /// live or archived, and is read as one database.
    #[test]
    fn a_sound_history_is_ready_live_or_archived() {
        let (installation, _) = with_history("audit-sound");
        installation.vault("gone", 1, None, None);
        let archived = history(&installation, "gone");
        norn_config::registry::mutate(&installation.dirs, |registry| {
            registry.remove(&VaultName::new("gone").unwrap());
            Ok(())
        })
        .unwrap();
        assert!(installation.dirs.history_dir(&archived).is_dir());
        let report = installation.check();
        assert_eq!(report.verdict, CheckVerdict::Ready);
        assert_eq!(only(&report).compatibility, Compatibility::Compatible);
        assert!(only(&report).findings.is_empty() && report.machine.findings.is_empty());
        // The store, the live history and the archived one.
        assert_eq!(report.cost.databases_inspected, 3);
    }

    /// **A live history this build cannot use blocks, and the first use does
    /// not**: the judgment an attach runs says nothing of it, so the vault
    /// opens and answers reads. The same history blocks nothing once no
    /// registration names it.
    #[test]
    fn an_unusable_history_blocks_live_and_warns_archived() {
        use std::os::unix::fs::PermissionsExt;
        type Arrange = fn(&Path);
        let arrangements: [(&str, &str, Arrange); 3] = [
            ("damaged", "damaged", |file| {
                std::fs::write(file, vec![b'x'; 8192]).unwrap();
            }),
            ("lost", "no database", |file| {
                std::fs::remove_file(file).unwrap()
            }),
            ("open to others", "0700", |file| {
                let directory = file.parent().unwrap();
                std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }),
        ];
        for (label, says, arrange) in arrangements {
            let (installation, id) = with_history("audit-unusable");
            arrange(&history_file(&installation, &id));
            let directory = installation.dirs.history_dir(&id);

            let report = installation.check();
            assert_eq!(report.verdict.exit_status(), 9, "{label}");
            let notes = only(&report);
            assert_eq!(notes.compatibility, Compatibility::Blocked, "{label}");
            assert!(notes.work.is_empty(), "{label}: {notes:?}");
            let [finding] = &notes.findings[..] else {
                panic!("{label}: {notes:?}");
            };
            assert_eq!(
                (
                    finding.level,
                    finding.subject.as_str(),
                    finding.path.as_deref()
                ),
                (CheckLevel::Refusal, "audit history", directory.to_str()),
                "{label}"
            );
            assert!(finding.message.contains(says), "{label}: {finding:?}");
            assert!(finding.remedy.is_some());
            let (first_use, _) = judge_registration(
                &installation.dirs,
                &read_registration(&installation, "notes"),
                &mut CheckCost::default(),
            );
            assert_eq!(
                first_use.compatibility,
                Compatibility::Compatible,
                "{label}"
            );

            // Registering the name again leaves the history to no one.
            installation.register("notes", None);
            let report = installation.check();
            assert_eq!(report.verdict, CheckVerdict::Ready, "{label}");
            assert!(only(&report).findings.is_empty(), "{label}");
            let [finding] = &report.machine.findings[..] else {
                panic!("{label}: {:?}", report.machine);
            };
            assert_eq!(
                (
                    finding.level,
                    finding.subject.as_str(),
                    finding.path.as_deref()
                ),
                (CheckLevel::Warning, "audit archive", directory.to_str()),
                "{label}"
            );
        }
    }

    /// **An archive found damaged is warned of until its files are sound
    /// again**, which is what the warning asks for. Damage that only a whole
    /// reading finds goes on being told.
    #[test]
    fn a_backup_put_back_ends_the_warning_of_a_damaged_archive() {
        let (installation, id) = with_history("audit-archive-backup");
        let file = history_file(&installation, &id);
        let sound = std::fs::read(&file).unwrap();
        installation.register("notes", None);
        norn_store::audit::History::remember_refusal(
            &file,
            norn_store::audit::LastingCause::Damaged,
            "met",
        )
        .unwrap();
        let mut torn = sound.clone();
        let last = torn.len() - 4096;
        torn[last..].fill(0xa5);
        for (bytes, warned) in [(&torn, true), (&sound, false)] {
            std::fs::write(&file, bytes).unwrap();
            let found = installation.check().machine.findings;
            assert_eq!(!found.is_empty(), warned, "{found:?}");
        }
    }

    /// **An archive whose directory is gone is reported**, as the archive list
    /// does, and blocks nothing. One that is being purged is not.
    #[test]
    fn a_lost_archive_is_reported() {
        let (installation, id) = with_history("audit-archive-lost");
        installation.register("notes", None);
        std::fs::remove_dir_all(installation.dirs.history_dir(&id)).unwrap();
        let report = installation.check();
        assert_eq!(report.verdict, CheckVerdict::Ready);
        let [finding] = &report.machine.findings[..] else {
            panic!("{:?}", report.machine);
        };
        assert_eq!(finding.level, CheckLevel::Warning);
        let directory = installation.dirs.history_dir(&id);
        assert_eq!(finding.path.as_deref(), directory.to_str());
        norn_store::audit::History::mark_purged(&history_file(&installation, &id)).unwrap();
        assert!(installation.check().machine.findings.is_empty());
    }

    /// A later build's history blocks as newer, with the remedy a newer
    /// history has: starting another is not one.
    #[cfg(feature = "induced-failure")]
    #[test]
    fn a_newer_history_blocks_as_newer() {
        let (installation, id) = with_history("audit-newer");
        let registration = read_registration(&installation, "notes");
        crate::audit::AuditHistories::new(installation.dirs.clone())
            .record(&registration, |history, _| {
                norn_store::induced_failure::execute_in_audit_history(
                    history,
                    "UPDATE meta SET value = 99 WHERE key = 'store_schema_version'",
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
        let report = installation.check();
        assert_eq!(report.verdict, CheckVerdict::Blocked);
        let finding = &only(&report).findings[0];
        assert!(finding.message.contains("format 99"), "{finding:?}");
        assert!(
            finding
                .remedy
                .as_deref()
                .unwrap()
                .contains("the Norn build that wrote"),
            "{finding:?}"
        );
        assert_eq!(
            finding.path.as_deref(),
            installation.dirs.history_dir(&id).to_str()
        );
    }

    /// **An older format is ready and is reported, live and archived**, since
    /// the build being replaced could use neither after the migration. The
    /// finding names every use that migrates it, and the check does not. An
    /// archive found damaged before and sound since is told of in the same way.
    #[test]
    fn an_older_history_is_reported_and_blocks_nothing() {
        for remembered in [false, true] {
            let installation = Installation::new("audit-older");
            installation.vault("notes", 1, None, None);
            installation.store("notes", crate::DERIVATION_VERSION);
            let of_format_1 = || {
                let id = norn_store::audit::mint_history_id().unwrap();
                let registration = read_registration(&installation, "notes");
                norn_store::induced_failure::write_an_audit_history_of_format_1(
                    &history_file(&installation, &id),
                    &id,
                    (&registration.name, &registration.root),
                    None,
                    &[1],
                )
                .unwrap();
                id
            };
            let (live, archived) = (of_format_1(), of_format_1());
            norn_config::registry::mutate(&installation.dirs, |registry| {
                let name = VaultName::new("notes").unwrap();
                let mut settings = registry.audit(&name).unwrap();
                settings.history = Some(live.clone());
                registry.set_audit(&name, settings);
                Ok(())
            })
            .unwrap();
            if remembered {
                norn_store::audit::History::remember_refusal(
                    &history_file(&installation, &archived),
                    norn_store::audit::LastingCause::Damaged,
                    "met",
                )
                .unwrap();
            }
            let stood = [&live, &archived]
                .map(|id| std::fs::read(history_file(&installation, id)).unwrap());
            let report = installation.check();
            assert_eq!(report.verdict, CheckVerdict::Ready);
            assert_eq!(only(&report).compatibility, Compatibility::Compatible);
            let ([of_live], [of_archive]) =
                (&only(&report).findings[..], &report.machine.findings[..])
            else {
                panic!("{report:?}");
            };
            for (finding, id, subject, uses) in [
                (
                    of_live,
                    &live,
                    "audit history",
                    &[
                        "first use",
                        "a read of its records included",
                        "Only this check, the vault's status and `norn doctor` without a recovery",
                    ][..],
                ),
                (
                    of_archive,
                    &archived,
                    "audit archive",
                    &["query", "export", "deletion"],
                ),
            ] {
                assert_eq!(finding.level, CheckLevel::Warning);
                assert_eq!(finding.subject, subject);
                assert!(finding.message.contains("format 1"), "{finding:?}");
                for used in uses {
                    assert!(finding.message.contains(used), "{used}: {finding:?}");
                }
                assert!(finding.remedy.as_deref().unwrap().contains("back up"));
                let directory = installation.dirs.history_dir(id);
                assert_eq!(finding.path.as_deref(), directory.to_str());
            }
            let now = [&live, &archived]
                .map(|id| std::fs::read(history_file(&installation, id)).unwrap());
            assert!(now == stood, "the check changed a history");
        }
    }

    /// A registry this build refuses names no history, so no history on disk
    /// is called an archive.
    #[test]
    fn a_refused_registry_leaves_the_histories_unjudged() {
        let (installation, id) = with_history("audit-refused-registry");
        std::fs::write(history_file(&installation, &id), "damaged").unwrap();
        std::fs::write(
            installation.dirs.config_dir().join("registry.toml"),
            "not a registry",
        )
        .unwrap();
        let report = installation.check();
        assert_eq!(report.verdict, CheckVerdict::Blocked);
        assert_eq!(report.cost.databases_inspected, 0);
        assert!(
            report
                .machine
                .findings
                .iter()
                .all(|finding| finding.subject == "registry"),
            "{:?}",
            report.machine
        );
    }

    /// **Two registrations that name one history block, both of them**, with
    /// the other named in each finding. A third vault is unaffected, and the
    /// first use of the two is too.
    #[test]
    fn a_shared_history_blocks_both_registrations() {
        let (installation, id) = with_history("audit-shared");
        for name in ["copy", "work"] {
            installation.vault(name, 1, None, None);
            installation.store(name, crate::DERIVATION_VERSION);
        }
        history(&installation, "work");
        norn_config::registry::mutate(&installation.dirs, |registry| {
            let copy = VaultName::new("copy").unwrap();
            let mut settings = registry.audit(&copy).unwrap();
            settings.history = Some(id);
            registry.set_audit(&copy, settings);
            Ok(())
        })
        .unwrap();
        let report = installation.check();
        assert_eq!(report.verdict, CheckVerdict::Blocked);
        let [copy, notes, work] = &report.registrations[..] else {
            panic!("{report:?}");
        };
        for (check, other) in [(copy, "`notes`"), (notes, "`copy`")] {
            assert_eq!(check.compatibility, Compatibility::Blocked);
            let [finding] = &check.findings[..] else {
                panic!("{check:?}");
            };
            assert_eq!(finding.subject, "audit history");
            assert!(finding.message.contains(other), "{finding:?}");
            let (first_use, _) = judge_registration(
                &installation.dirs,
                &read_registration(&installation, check.name.as_str()),
                &mut CheckCost::default(),
            );
            assert_eq!(first_use.compatibility, Compatibility::Compatible);
        }
        assert_eq!(work.compatibility, Compatibility::Compatible, "{work:?}");
        assert!(report.machine.findings.is_empty(), "{:?}", report.machine);
    }
}
