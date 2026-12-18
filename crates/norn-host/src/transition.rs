//! The first-use guard: the host's side of the transition ledger
//! (`docs/architecture.md`, "Version transitions and first use").
//!
//! **No registration is opened lossily by a build that has not judged it.** An
//! attach reads the registration's ledger record under the vault's maintainer
//! lock, before it opens the main store, and decides here whether this build
//! may be meeting the registration's state for the first time. Where it may,
//! the installation check's own per-registration judgment
//! ([`crate::compatibility::judge_registration`]) runs over this one
//! registration with this build's readers, and its class decides the attach:
//! proceed, park under `vault/transition-withheld`, or fail as an unavailable
//! root fails. Once the main store has opened, one ledger mutation records the
//! activation.
//!
//! What a record means is decided here and nowhere else: when the guard runs,
//! whether consent still matches, what an activation leaves of a pending
//! record, what preparation writes, and what `vault status` reports of a
//! record. `norn-config` owns only the file's shape and its locked
//! read-modify-write.
//!
//! **Preparation** ([`prepare`]) is the one function both a serving host's
//! `transition_prepare` and the stopped-host step of `norn serve --prepare`
//! run: it revalidates each registration a reviewed report described, and
//! writes every `pending` record in one ledger mutation. It judges no
//! format, so a host of an older build that knows the verb prepares for a
//! newer one without reading its formats.

use std::path::{Path, PathBuf};

use norn_config::transitions::{self, Consent, Ledger, Pending, Record};
use norn_config::{ConfigDirs, ConfigError};
use norn_wire::{
    CheckCost, CheckFinding, Compatibility, ErrorDetail, ErrorEnvelope, PendingTransition,
    PlannedWork, PreparedRecord, RootIdentity, TransitionDirection, TransitionReceipt,
    TransitionRegistration, TransitionRequest, TransitionWithheld, VaultName, VaultTransition,
};

use crate::Registration;
use crate::production::STORE_FILE;
use crate::semantic::SIDECAR_FILE;

/// The ledger's file name in the channel's config directory, as `norn-config`
/// names it; the host spells it only to name the file in a refusal.
const LEDGER_FILE: &str = "transitions.toml";

/// The subject a refused ledger is reported under, by the installation check
/// and by `doctor` alike.
pub(crate) const LEDGER_SUBJECT: &str = "transition ledger";

/// What parks an entry across a version change: a ledger this build refuses,
/// or the guard withholding this registration.
///
/// Withdrawn as the registry's parks are, by a demand asking for the
/// acquisition that classifies the registration again: that acquisition's
/// attach runs the guard again over what stands then. A read withdraws
/// neither. A registration edit and an unregistration are admitted over it,
/// because they are among its remedies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransitionPark {
    /// The ledger reads as nothing this build accepts.
    LedgerRefused {
        /// The ledger file.
        path: String,
        /// Why this build refuses it, naming the file.
        detail: String,
        /// What the operator does about it.
        remedy: String,
    },
    /// The guard judged this registration and withheld it, saying why in
    /// `message`.
    Withheld {
        name: VaultName,
        withheld: TransitionWithheld,
        message: String,
    },
}

impl TransitionPark {
    /// This park in the wire vocabulary.
    pub(crate) fn answer(self) -> ErrorEnvelope {
        match self {
            TransitionPark::LedgerRefused {
                path,
                detail,
                remedy,
            } => ErrorEnvelope::new(
                format!(
                    "this build refuses the transition ledger, so it opens no vault: {detail}; \
                     {remedy}"
                ),
                ErrorDetail::transition_ledger_refused(path, remedy),
            ),
            TransitionPark::Withheld {
                name,
                withheld,
                message,
            } => ErrorEnvelope::new(message, ErrorDetail::transition_withheld(name, withheld)),
        }
    }
}

/// The ledger as this host reads it: its records, or the park every
/// registration takes when this build refuses it.
pub(crate) fn read_ledger(dirs: &ConfigDirs) -> Result<Ledger, TransitionPark> {
    #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
    transitions::read(dirs).map_err(|error| refused(dirs, &error))
}

pub(crate) fn ledger_path(dirs: &ConfigDirs) -> PathBuf {
    dirs.config_dir().join(LEDGER_FILE)
}

/// The park a ledger refusal raises, with the remedy the installation check
/// names for it.
fn refused(dirs: &ConfigDirs, error: &ConfigError) -> TransitionPark {
    let finding = crate::compatibility::machine_refusal(LEDGER_SUBJECT, error);
    TransitionPark::LedgerRefused {
        path: ledger_path(dirs).to_string_lossy().into_owned(),
        detail: finding.message,
        remedy: finding.remedy.unwrap_or_default(),
    }
}

/// Whether a record was written for this registration: the three
/// registration fields equal, as the registry spells them.
fn matches(record: &Record, registration: &Registration) -> bool {
    record.root == registration.root
        && record.schema_source == registration.schema_source
        && record.poll_backend == registration.poll_backend
}

/// The ledger's spelling of a root identity.
pub(crate) fn identity_text(identity: norn_fs::Identity) -> String {
    format!("{}:{}", identity.dev, identity.ino)
}

/// Whether the guard runs for an attach of `registration` by `build`: this
/// build may be meeting the registration's state for the first time.
///
/// - another build activated it;
/// - no build has, and the derived directory already holds a store or a
///   sidecar, which a build before the ledger wrote; or
/// - a pending record names this build as its target.
///
/// `holds_derived_state` is asked only where the answer turns on it.
fn guard_runs(
    build: &str,
    record: Option<&Record>,
    holds_derived_state: impl FnOnce() -> bool,
) -> bool {
    if record
        .and_then(|record| record.pending.as_ref())
        .is_some_and(|pending| pending.target == build)
    {
        return true;
    }
    match record.and_then(|record| record.activated.as_deref()) {
        Some(activated) => activated != build,
        None => holds_derived_state(),
    }
}

/// Whether the derived directory holds a store or a sidecar: a file at
/// either's name. Anything else there — a directory, a link — is no database
/// a build wrote, and the open refuses it as it always has.
#[allow(clippy::disallowed_methods)] // Observes only the derived directory, never vault inputs.
fn holds_derived_state(derived: &Path) -> bool {
    [STORE_FILE, SIDECAR_FILE].into_iter().any(|file| {
        std::fs::symlink_metadata(derived.join(file)).is_ok_and(|metadata| metadata.is_file())
    })
}

/// Whether `record` carries regeneration consent that still matches, for
/// `build` over `registration` at a root whose identity is `root_identity`
/// now, for `discard` where one is named: a pending record whose target is
/// this build, a record written for this registration, an equal root
/// identity, and the same discard.
fn consent_stands(
    build: &str,
    record: &Record,
    registration: &Registration,
    root_identity: Option<&str>,
    discard: Option<&str>,
) -> bool {
    let Some(pending) = &record.pending else {
        return false;
    };
    let Some(consent) = &pending.consent else {
        return false;
    };
    pending.target == build
        && consent.target == build
        && matches(record, registration)
        && root_identity.is_some_and(|now| now == consent.root_identity)
        && discard.is_none_or(|discard| discard == consent.discard)
}

/// What the guard decided for an attach that may go on.
#[derive(Debug)]
pub(crate) struct FirstUse {
    /// The record as the guard read it, which the activation is computed
    /// from.
    record: Option<Record>,
    /// The `version_transition` notice the attachment carries, where another
    /// build activated the registration.
    pub(crate) notice: Option<VersionTransition>,
    /// Whether the guard judged the root unavailable, so the attach fails as
    /// it fails over any unavailable root.
    pub(crate) offline: bool,
}

/// A transition the attachment carries: the build that last activated the
/// registration, this build, how they relate and what the attach owed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionTransition {
    pub previous: String,
    pub current: String,
    pub direction: TransitionDirection,
    pub work: Vec<PlannedWork>,
}

/// Decide an attach of `registration` by `build`, under the vault's
/// maintainer lock and before the main store opens.
///
/// `Ok` lets the attach go on: an ordinary attach, one the guard let
/// proceed, or one over an unavailable root, which the attach then fails as
/// it fails over any. `Err` is the park the attach ends in. What the guard's
/// judgment read is added to `cost`.
pub(crate) fn guard(
    dirs: &ConfigDirs,
    build: &str,
    registration: &Registration,
    cost: &mut CheckCost,
) -> Result<FirstUse, TransitionPark> {
    let ledger = read_ledger(dirs)?;
    let record = ledger.get(&registration.name).cloned();
    let derived = dirs.derived_dir(&registration.name);
    if !guard_runs(build, record.as_ref(), || holds_derived_state(&derived)) {
        return Ok(FirstUse {
            record,
            notice: None,
            offline: false,
        });
    }
    let (check, root_identity) = crate::compatibility::judge_registration(dirs, registration, cost);
    let previous = record
        .as_ref()
        .and_then(|record| record.activated.as_deref())
        .filter(|activated| *activated != build);
    let notice = previous.map(|previous| VersionTransition {
        previous: previous.to_string(),
        current: build.to_string(),
        direction: TransitionDirection::between(previous, build),
        work: check.work.clone(),
    });
    match check.compatibility {
        Compatibility::Compatible | Compatibility::LosslessWork => Ok(FirstUse {
            record,
            notice,
            offline: false,
        }),
        Compatibility::Offline => Ok(FirstUse {
            record,
            notice,
            offline: true,
        }),
        Compatibility::EmbeddingsDiscarded => {
            // The one spelling of the discard, which preparation records
            // consent under too.
            let discard = check.discard().unwrap_or_default().to_owned();
            let discard = discard.as_str();
            let identity = root_identity.map(identity_text);
            let consented = record.as_ref().is_some_and(|record| {
                consent_stands(
                    build,
                    record,
                    registration,
                    identity.as_deref(),
                    Some(discard),
                )
            });
            if consented {
                Ok(FirstUse {
                    record,
                    notice,
                    offline: false,
                })
            } else {
                let name = &registration.name;
                Err(TransitionPark::Withheld {
                    name: name.clone(),
                    message: format!(
                        "this build did not open `{name}`: opening it would discard its \
                         embeddings ({discard}), and no consent for that stands; migrate the \
                         vault with an agent's help, or run `norn vault rebuild --vault {name}` \
                         approving the regeneration"
                    ),
                    withheld: TransitionWithheld::regeneration_unapproved(discard, check.findings),
                })
            }
        }
        Compatibility::Blocked => {
            let name = &registration.name;
            let causes = check
                .findings
                .iter()
                .filter(|finding| finding.level == norn_wire::CheckLevel::Refusal)
                .map(|finding| finding.message.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            Err(TransitionPark::Withheld {
                name: name.clone(),
                message: format!(
                    "this build did not open `{name}`: {causes}; a rebuild cannot repair what \
                     this build cannot read, so repair the file or migrate the vault, then ask \
                     again"
                ),
                withheld: TransitionWithheld::blocked(check.findings),
            })
        }
    }
}

/// The record an activation by `build` leaves of `record`: `activated` set to
/// this build, the registration fields and root identity refreshed, and
/// `pending` removed where its target is this build, or where neither its
/// target nor its previous build is — a safe check by a third build
/// supersedes it. A build equal to `pending.previous` never removes or
/// rewrites it.
fn activated(
    build: &str,
    registration: &Registration,
    record: Option<&Record>,
    root_identity: &str,
) -> Record {
    let mut next = record
        .cloned()
        .unwrap_or_else(|| Record::new(registration.root.clone()));
    next.root = registration.root.clone();
    next.schema_source = registration.schema_source.clone();
    next.poll_backend = registration.poll_backend;
    next.root_identity = Some(root_identity.to_string());
    next.activated = Some(build.to_string());
    if next
        .pending
        .as_ref()
        .is_some_and(|pending| removable(build, pending))
    {
        next.pending = None;
    }
    next
}

fn removable(build: &str, pending: &Pending) -> bool {
    pending.target == build || pending.previous.as_deref() != Some(build)
}

/// Record that `build` opened `registration`'s main store safely, where the
/// record the guard read does not already say so.
///
/// A restart of the same build over an unchanged registration writes
/// nothing, and takes no lock. Otherwise one ledger mutation computes the
/// activation from the record as it stands under the ledger's lock, so a
/// record prepared meanwhile is judged as it is written.
///
/// **A mutation that does not land degrades to the obligation standing.**
/// The record is what says when the guard runs, so a ledger that refuses the
/// write — one a later build replaced meanwhile, or a config directory gone
/// read-only — leaves the guard to run again at the next attach, which is the
/// safe side; the attach that opened the store serves on.
pub(crate) fn record_activation(
    dirs: &ConfigDirs,
    build: &str,
    registration: &Registration,
    first_use: &FirstUse,
    root_identity: norn_fs::Identity,
) {
    let identity = identity_text(root_identity);
    let next = activated(build, registration, first_use.record.as_ref(), &identity);
    if first_use.record.as_ref() == Some(&next) {
        return;
    }
    #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
    let _ = transitions::mutate(dirs, |ledger| {
        let next = activated(
            build,
            registration,
            ledger.get(&registration.name),
            &identity,
        );
        ledger.insert(registration.name.clone(), next);
        Ok(())
    });
}

/// Remove an unregistered vault's record: its own ledger mutation, after the
/// registry change it follows. An unregistration that keeps the derived
/// state (`keep_state`) keeps the record's activated build and root identity,
/// since that state is still the activated build's, and drops only its
/// pending record. A ledger that refuses the write leaves the record standing:
/// a later registration under the name with other fields does not match it,
/// so its consent is void there, and one with the same fields meets the
/// record as it was left.
pub(crate) fn forget(dirs: &ConfigDirs, name: &VaultName, keep_state: bool) {
    #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
    let _ = transitions::mutate(dirs, |ledger| {
        match ledger.get_mut(name) {
            Some(record) if keep_state => record.pending = None,
            _ => {
                ledger.remove(name);
            }
        }
        Ok(())
    });
}

/// Refresh an edited registration's record to its new fields and void its
/// consent: its own ledger mutation, after the registry change it follows. A
/// ledger that refuses the write leaves a record that no longer matches the
/// registration, which voids its consent as surely.
pub(crate) fn amended(dirs: &ConfigDirs, registration: &Registration) {
    #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
    let _ = transitions::mutate(dirs, |ledger| {
        if let Some(record) = ledger.get_mut(&registration.name) {
            record.root = registration.root.clone();
            record.schema_source = registration.schema_source.clone();
            record.poll_backend = registration.poll_backend;
            if let Some(pending) = &mut record.pending {
                pending.consent = None;
            }
        }
        Ok(())
    });
}

/// The wire's spelling of a root identity.
fn root_identity(identity: norn_fs::Identity) -> RootIdentity {
    RootIdentity::from_device_and_inode(identity.dev, identity.ino)
}

/// A registration of the request, confirmed against the one standing under
/// its name, with the identity its root answers with now.
struct Confirmed<'a> {
    asked: &'a TransitionRegistration,
    registration: &'a Registration,
    identity: Option<norn_fs::Identity>,
}

/// Confirm that `asked` still describes a registration among `standing`: a
/// name no longer registered is `host/unknown-vault`, one registered with
/// other fields `host/registration-changed`, and a root whose identity is
/// not the one the request carries `vault/root-changed`. A root unavailable
/// now carries no identity to differ, and is prepared as offline.
fn confirmed<'a>(
    standing: &'a [Registration],
    asked: &'a TransitionRegistration,
) -> Result<Confirmed<'a>, ErrorEnvelope> {
    let name = &asked.name;
    let registration = standing
        .iter()
        .find(|registration| registration.name == *name)
        .ok_or_else(|| crate::refusal::unknown_vault(name))?;
    if registration.root != asked.root
        || registration.schema_source != asked.schema_source
        || registration.poll_backend != asked.poll_backend
    {
        return Err(crate::refusal::registration_changed(name));
    }
    let identity = norn_fs::readable_directory(registration.root.as_path()).ok();
    if let (Some(expected), Some(found)) = (&asked.root_identity, identity.map(root_identity))
        && *expected != found
    {
        return Err(ErrorEnvelope::new(
            format!(
                "the root of `{name}` is another directory than the one the check judged; \
                 run the check again and review its report"
            ),
            ErrorDetail::root_changed(expected.clone(), found),
        ));
    }
    Ok(Confirmed {
        asked,
        registration,
        identity,
    })
}

/// The record preparation leaves of `record` for `confirmed`, prepared for
/// `target`, and the receipt line naming it. `previous` is the build of the
/// host `answering`, the build installed, which its own attach must not take
/// for a third build's; where no host answers, as in the stopped-host step,
/// it is the record's `activated`, and otherwise unknown.
fn prepared(
    target: &str,
    answering: Option<&str>,
    confirmed: &Confirmed<'_>,
    record: Option<&Record>,
) -> (Record, PreparedRecord) {
    let Confirmed {
        asked,
        registration,
        identity,
    } = confirmed;
    let previous = answering
        .map(str::to_owned)
        .or_else(|| record.and_then(|record| record.activated.clone()));
    let direction = previous
        .as_deref()
        .map_or(TransitionDirection::Unknown, |previous| {
            TransitionDirection::between(previous, target)
        });
    let identity = identity.map(identity_text);
    let consent = match (&asked.discard, &identity) {
        (Some(discard), Some(identity)) if asked.regeneration_approved => Some(Consent {
            target: target.to_owned(),
            root_identity: identity.clone(),
            discard: discard.clone(),
        }),
        _ => None,
    };
    let mut next = record
        .cloned()
        .unwrap_or_else(|| Record::new(registration.root.clone()));
    // A record written for something else is refreshed to the registration,
    // so the consent written beside it is not void on arrival.
    if record.is_none_or(|record| !matches(record, registration)) {
        next.root = registration.root.clone();
        next.schema_source = registration.schema_source.clone();
        next.poll_backend = registration.poll_backend;
        next.root_identity = identity.clone();
    }
    let offline = identity.is_none();
    let receipt = PreparedRecord::new(
        registration.name.clone(),
        previous.clone(),
        target,
        direction,
        offline,
        consent.is_some(),
    );
    next.pending = Some(Pending {
        previous,
        target: target.to_owned(),
        direction,
        class: asked.class,
        offline,
        consent,
    });
    (next, receipt)
}

/// Whether marking an unavailable root dirty for a transition in
/// `direction` needs `--allow-offline`: a downgrade or an unknown one does,
/// and an upgrade marks it without approval.
fn offline_needs_approval(direction: TransitionDirection) -> bool {
    matches!(
        direction,
        TransitionDirection::Downgrade | TransitionDirection::Unknown
    )
}

/// **Preparation**: write the `pending` record `request` asks for, for each
/// registration it describes, against the registrations `standing` now.
///
/// Called under the registration lock by a serving host, whose build is
/// `answering`, and under `serve.lock` by the stopped-host step, which
/// passes `None`. Each registration is revalidated first ([`confirmed`]),
/// and nothing is written for any when one refuses. The records are then
/// computed from the ledger as it stands under its lock, `activated` kept,
/// and an unavailable root on a downgrade or unknown transition without
/// approval refuses every write as `host/transition-unapproved`, naming
/// each such vault. Otherwise every record lands in one ledger mutation; a
/// run that changes nothing, as an identical re-run does, writes nothing.
pub(crate) fn prepare(
    dirs: &ConfigDirs,
    standing: &[Registration],
    answering: Option<&str>,
    request: &TransitionRequest,
) -> Result<TransitionReceipt, ErrorEnvelope> {
    let confirmed = request
        .registrations
        .iter()
        .map(|asked| confirmed(standing, asked))
        .collect::<Result<Vec<_>, _>>()?;
    let target = request.target.as_str();
    if confirmed.is_empty() {
        // Nothing to record, so no ledger is made for it.
        return Ok(TransitionReceipt::new(target, Vec::new()));
    }
    // Decided once over the ledger as read, so a refusal writes nothing, not
    // even the empty ledger a mutation of an absent file would leave; and
    // again under the ledger's lock, where the records are computed from
    // what stands.
    let decide = |ledger: &Ledger| {
        let mut unapproved = Vec::new();
        let mut planned = Vec::new();
        for confirmed in &confirmed {
            let name = &confirmed.asked.name;
            let (next, receipt) = prepared(target, answering, confirmed, ledger.get(name));
            if receipt.offline
                && offline_needs_approval(receipt.direction)
                && !confirmed.asked.allow_offline
            {
                unapproved.push(name.clone());
            }
            planned.push((name.clone(), next, receipt));
        }
        if unapproved.is_empty() {
            Ok(planned)
        } else {
            Err(unapproved)
        }
    };
    let read = read_ledger(dirs).map_err(TransitionPark::answer)?;
    decide(&read).map_err(unapproved)?;
    #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
    let outcome = transitions::mutate(dirs, |ledger| {
        let planned = match decide(ledger) {
            Ok(planned) => planned,
            Err(vaults) => return Ok(Err(vaults)),
        };
        let mut records = Vec::with_capacity(planned.len());
        for (name, next, receipt) in planned {
            match ledger.get_mut(&name) {
                // In place, so keys this build does not model stay.
                Some(record) => *record = next,
                None => {
                    ledger.insert(name, next);
                }
            }
            records.push(receipt);
        }
        Ok(Ok(records))
    })
    .map_err(|error| refused(dirs, &error).answer())?;
    outcome
        .map(|records| TransitionReceipt::new(target, records))
        .map_err(unapproved)
}

/// The refusal of a preparation that would mark the unavailable roots of
/// `vaults` dirty without `--allow-offline`.
fn unapproved(vaults: Vec<VaultName>) -> ErrorEnvelope {
    let names = vaults
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    ErrorEnvelope::new(
        format!(
            "the root of {names} is unavailable, and preparing a downgrade or a transition from \
             an unknown build would mark it dirty; approve that with --allow-offline, or make \
             the root available and check again"
        ),
        ErrorDetail::transition_unapproved(vaults),
    )
}

/// The stopped-host step of `norn serve --prepare`: the host's preparation over the
/// registry file, run under `serve.lock`, which the caller holds, so no
/// host serves the channel and none can change the registry meanwhile. No
/// host answers, so `previous` is the record's `activated`, and unknown where
/// the record has none.
///
/// A registry this build cannot read is refused `host/registry-unwritable`,
/// naming the file; nothing is written.
pub fn prepare_stopped(
    dirs: &ConfigDirs,
    request: &TransitionRequest,
) -> Result<TransitionReceipt, ErrorEnvelope> {
    let standing: Vec<Registration> = crate::RegistryRead::load(dirs)
        .map_err(|error| {
            ErrorEnvelope::new(
                format!("the registry cannot be read, so nothing was prepared: {error}"),
                ErrorDetail::registry_unwritable(error.to_string()),
            )
        })?
        .into_entries()
        .collect();
    prepare(dirs, &standing, None, request)
}

/// The ledger as `vault status` and `doctor` report it, read once for a
/// reading of every entry.
#[derive(Debug, Default)]
pub struct LedgerReading {
    read: Option<Result<Ledger, TransitionPark>>,
}

impl LedgerReading {
    /// The ledger under `dirs`.
    pub(crate) fn of(dirs: &ConfigDirs) -> Self {
        LedgerReading {
            read: Some(read_ledger(dirs)),
        }
    }

    /// What the ledger records of `registration`: the activated build, and a
    /// pending record's builds, direction, offline marker and whether its
    /// consent stands for the build it was prepared for. `None` where it
    /// records nothing, or does not read.
    pub(crate) fn transition_of(&self, registration: &Registration) -> Option<VaultTransition> {
        let Some(Ok(ledger)) = &self.read else {
            return None;
        };
        let record = ledger.get(&registration.name)?;
        let pending = record.pending.as_ref().map(|pending| {
            let identity = norn_fs::readable_directory(registration.root.as_path())
                .ok()
                .map(identity_text);
            PendingTransition::new(
                pending.previous.clone(),
                pending.target.clone(),
                pending.direction,
                pending.offline,
                consent_stands(
                    &pending.target,
                    record,
                    registration,
                    identity.as_deref(),
                    None,
                ),
            )
        });
        Some(VaultTransition::new(record.activated.clone(), pending))
    }

    /// The machine finding a refused ledger is, for `doctor`.
    pub(crate) fn finding(&self) -> Option<CheckFinding> {
        match &self.read {
            Some(Err(TransitionPark::LedgerRefused {
                path,
                detail,
                remedy,
            })) => Some(
                CheckFinding::new(
                    norn_wire::CheckLevel::Refusal,
                    LEDGER_SUBJECT,
                    detail.clone(),
                )
                .at(path.clone())
                .remedy(remedy.clone()),
            ),
            Some(Err(TransitionPark::Withheld { .. }) | Ok(_)) | None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use norn_config::transitions::{Consent, Direction};
    use norn_wire::VaultRoot;

    use super::*;

    const THIS: &str = "0.2.0+bbbbbbbb";
    const OLD: &str = "0.1.0+aaaaaaaa";
    const NEWER: &str = "0.3.0+cccccccc";

    fn registration() -> Registration {
        Registration::new(
            VaultName::new("notes").unwrap(),
            VaultRoot::new("/vaults/notes").unwrap(),
        )
    }

    fn record(activated: Option<&str>, pending: Option<Pending>) -> Record {
        let mut record = Record::new(registration().root);
        record.activated = activated.map(str::to_string);
        record.root_identity = Some("1:2".into());
        record.pending = pending;
        record
    }

    fn pending(previous: Option<&str>, target: &str, consent: Option<Consent>) -> Pending {
        Pending {
            previous: previous.map(str::to_string),
            target: target.to_string(),
            direction: Direction::Upgrade,
            class: Compatibility::EmbeddingsDiscarded,
            offline: false,
            consent,
        }
    }

    fn consent(target: &str, identity: &str, discard: &str) -> Consent {
        Consent {
            target: target.to_string(),
            root_identity: identity.to_string(),
            discard: discard.to_string(),
        }
    }

    /// The guard runs only where this build may be meeting the state for the
    /// first time, and the derived directory is asked about only where no
    /// build activated the registration.
    #[test]
    fn the_guard_runs_on_the_three_contract_conditions_only() {
        let asked = std::cell::Cell::new(0);
        let derived = |holds: bool| {
            let asked = &asked;
            move || {
                asked.set(asked.get() + 1);
                holds
            }
        };
        assert!(!guard_runs(
            THIS,
            Some(&record(Some(THIS), None)),
            derived(true)
        ));
        assert_eq!(
            asked.get(),
            0,
            "an activated record asks nothing of the directory"
        );
        assert!(guard_runs(
            THIS,
            Some(&record(Some(OLD), None)),
            derived(false)
        ));
        assert!(!guard_runs(THIS, None, derived(false)));
        assert!(guard_runs(THIS, None, derived(true)));
        assert!(guard_runs(THIS, Some(&record(None, None)), derived(true)));
        assert!(guard_runs(
            THIS,
            Some(&record(Some(THIS), Some(pending(Some(THIS), THIS, None)))),
            derived(false)
        ));
        // Pending for another build changes nothing for this one.
        assert!(!guard_runs(
            THIS,
            Some(&record(Some(THIS), Some(pending(Some(THIS), NEWER, None)))),
            derived(false)
        ));
    }

    /// Consent matches only for this build as target, a record written for
    /// this registration, an equal root identity and the same discard.
    #[test]
    fn consent_matches_only_as_the_contract_states() {
        let given = |target: &str, identity: &str, discard: &str| {
            record(
                Some(OLD),
                Some(pending(
                    Some(OLD),
                    THIS,
                    Some(consent(target, identity, discard)),
                )),
            )
        };
        let stands = |record: &Record, registration: &Registration| {
            consent_stands(THIS, record, registration, Some("1:2"), Some("model x"))
        };
        assert!(stands(&given(THIS, "1:2", "model x"), &registration()));
        assert!(!stands(&given(NEWER, "1:2", "model x"), &registration()));
        assert!(!stands(&given(THIS, "1:3", "model x"), &registration()));
        assert!(!stands(&given(THIS, "1:2", "model y"), &registration()));
        let mut edited = registration();
        edited.poll_backend = Some(norn_config::registry::PollBackend::Poll);
        assert!(!stands(&given(THIS, "1:2", "model x"), &edited));
        // A pending record targeting another build grants this one nothing.
        let other = record(
            Some(OLD),
            Some(pending(
                Some(OLD),
                NEWER,
                Some(consent(THIS, "1:2", "model x")),
            )),
        );
        assert!(!stands(&other, &registration()));
        assert!(!consent_stands(
            THIS,
            &given(THIS, "1:2", "model x"),
            &registration(),
            None,
            Some("model x")
        ));
    }

    /// An activation removes a pending record targeting this build, and one
    /// neither naming this build as target nor as previous; a build equal to
    /// `previous` keeps it as it was.
    #[test]
    fn an_activation_removes_pending_only_where_this_build_may() {
        let at = |pending| {
            activated(
                THIS,
                &registration(),
                Some(&record(Some(OLD), pending)),
                "1:2",
            )
        };
        assert_eq!(at(Some(pending(Some(OLD), THIS, None))).pending, None);
        assert_eq!(at(Some(pending(Some(OLD), NEWER, None))).pending, None);
        let kept = pending(Some(THIS), NEWER, Some(consent(NEWER, "1:2", "d")));
        assert_eq!(at(Some(kept.clone())).pending, Some(kept));
        let fresh = activated(THIS, &registration(), None, "7:8");
        assert_eq!(fresh.activated.as_deref(), Some(THIS));
        assert_eq!(fresh.root_identity.as_deref(), Some("7:8"));
        assert_eq!(fresh.root, registration().root);
    }

    #[test]
    fn a_reading_of_no_ledger_reports_nothing() {
        let reading = LedgerReading::default();
        assert_eq!(reading.transition_of(&registration()), None);
        assert_eq!(reading.finding(), None);
    }
}
