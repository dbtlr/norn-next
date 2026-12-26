//! The `vault status` handler: where one entry stands, or what every entry
//! adds up to.
//!
//! **A status is a lifecycle observation, not a read.** It takes each entry's
//! [`Observation`] under one hold of that entry's gate — the demand the entry
//! publishes, its retained facts, the store reading its last leg recorded and
//! its engine's report, all one instant — and then reads what lies outside
//! the host: the two authored control files of an entry serving active
//! fingerprints, judged against the fingerprints taken in that instant, and,
//! where the entry's last attachment staged shadows in the vault-local
//! fallback, norn's own self-ignore there, the vault's `.gitignore`, and
//! whether one stands along the fallback home. It holds no reader, records no demand lease,
//! schedules nothing, attaches nothing, reads nothing of the derived store,
//! and carries no answer reading. So it answers for an unattached entry as
//! readily as for a ready one, and an entry about to be detached for idleness
//! is left exactly as it stood.
//!
//! **An untrusted entry is reported as a state.** A lease or a read refuses
//! an untrusted entry; a status renders the same instant's untrusted state as
//! the state it is, carrying its reason.
//!
//! **It reports the published demand whole.** An entry on a park reports the
//! park in its own code, in band, rather than being refused: the park is what
//! an operator asks a status about. An absent name, a changed registration
//! in a conditional request and an entry held for a registry change refuse.
//!
//! The roll-up is computed from the same per-entry statuses, and `doctor`'s
//! registry half reads the same list, so the three never describe an entry
//! two ways.

use std::path::Path;

use norn_store::StoreReading;
use norn_wire::{
    Advisory, EngineSection, EngineStatus, ErrorEnvelope, RollUp, StatusParams, StatusReport,
    VaultStatus,
};

use crate::lifecycle::{Demand, EntryOps, Held, Host, Observation};
use crate::refusal::control_file_failure;
use crate::reload::AuthoredDrift;
use crate::semantic::{DeliveredEngine, engine_status};
use crate::transition::LedgerReading;

/// Something an attachment met in its environment that a status reports as
/// an [`Advisory`], as the entry keeps it past that attachment's release.
///
/// **The shadow fallback is kept as its placement alone.** Whether the vault
/// ignores it is a fact about norn's own self-ignore in the fallback root and
/// the vault's `.gitignore` as they are now, so it is read when `vault status`
/// or `doctor` reports the advisory: a self-ignore deleted or altered after the
/// attach warns at the next status, and a vault whose `.gitignore` is corrected
/// reports the fallback as ignored there, with no attach in between.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AttachmentAdvisory {
    /// The attachment stages its shadows in the vault-local fallback home at
    /// `home`, vault-relative.
    TmpFallbackInUse { home: String },
    /// The attachment's walk of the whole vault passed over the symbolic link
    /// at `path`, vault-relative.
    SymlinkSkipped { path: String },
    /// The vault declares no schema: nothing stands at its default schema
    /// path `path`, vault-relative, so it is served under the empty
    /// declaration.
    SchemaAbsent { path: String },
    /// The attach proceeded across a version change: another build last
    /// activated the registration.
    VersionTransition(crate::transition::VersionTransition),
}

/// The advisories `met` are reported as, for the vault whose operational root
/// is `root`: the one rendering `vault status` and `doctor` report an entry's
/// advisories through.
///
/// A fallback in use is reported with whether the vault ignores the home it
/// names, read here from the vault at `root` by [`norn_fs::fallback_ignored`]'s
/// rule: norn's own self-ignore in the fallback root, which answers ignored
/// while it stands unaltered, and otherwise the root `.gitignore` and whether a
/// `.gitignore` stands in any directory along that home. A root `.gitignore`
/// that cannot be
/// read is reported as not ignoring the fallback: the question went
/// unanswered, and the answer that warns is the safe one. The match carries no
/// wildcard, so an advisory kept without a rendering here does not compile.
pub(crate) fn reported_advisories(met: &[AttachmentAdvisory], root: &Path) -> Vec<Advisory> {
    met.iter()
        .map(|advisory| match advisory {
            AttachmentAdvisory::TmpFallbackInUse { home } => Advisory::tmp_fallback_in_use(
                home.clone(),
                norn_fs::fallback_ignored(root, Path::new(home)).unwrap_or(false),
            ),
            AttachmentAdvisory::SymlinkSkipped { path } => Advisory::symlink_skipped(path.clone()),
            AttachmentAdvisory::SchemaAbsent { path } => Advisory::schema_absent(path.clone()),
            AttachmentAdvisory::VersionTransition(transition) => Advisory::version_transition(
                transition.previous.clone(),
                transition.current.clone(),
                transition.direction,
                transition.work.clone(),
            ),
        })
        .collect()
}

/// What a status reports of one vault's engine: the section delivered for it
/// and what its slot is doing, beside the store reading its entry recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct EngineReport {
    pub(crate) section: EngineSection,
    pub(crate) status: EngineStatus,
}

impl EngineReport {
    /// The engine `delivered` left, judged against `store`.
    ///
    /// Taken under the hold of the entry's gate its observation is taken
    /// under, from the delivery the entry committed in the hold that
    /// published its fingerprints, so the engine, the fingerprints and the
    /// demand the entry publishes are one instant. It reads the slot's report
    /// cell and takes no slot lock, so it never waits behind a drain.
    ///
    /// **No delivery reads as an undelivered section.** A host that composes
    /// no engine delivers no section, and an entry that is not attached has
    /// had its delivery given back with its coverage; either way the host
    /// holds nothing of what the vault's config states, which is what the
    /// undelivered reading says, and the slot beside it is off.
    pub(crate) fn of(delivered: Option<&DeliveredEngine>, store: Option<&StoreReading>) -> Self {
        match delivered.map(DeliveredEngine::reading) {
            None => EngineReport {
                section: EngineSection::undelivered(),
                status: EngineStatus::off(),
            },
            Some((section, status)) => EngineReport {
                section,
                status: engine_status(status, store),
            },
        }
    }
}

impl<O: EntryOps> Host<O> {
    /// Answer a `vault status`: the standing of the vault the request names,
    /// or, naming none, the roll-up over every entry this host serves.
    ///
    /// A named vault is refused `host/unknown-vault` where the host serves no
    /// entry under the name, and `host/entry-held` while a registration change
    /// — an unregistration or a `vault set` — holds the entry.
    /// A stale selection is refused as `host/registration-changed`.
    /// Everything else about an entry — a park, an untrusted state, a
    /// read seam that refuses, a reload that failed — is reported in the
    /// status rather than refused. The roll-up refuses nothing.
    pub fn vault_status(&self, params: &StatusParams) -> Result<StatusReport, ErrorEnvelope> {
        let Some(address) = &params.vault else {
            return Ok(StatusReport::roll_up(RollUp::of(&self.statuses())));
        };
        let ledger = self.ops().transition_ledger();
        let (settings, trouble) = self
            .ops()
            .audit_standing()
            .of_vault(address.registered_name());
        self.selected_observation(address).map(|observation| {
            let mut status = self.status_of(observation, &ledger);
            if let Some(settings) = settings {
                status = status.with_audit(settings);
            }
            if let Some(trouble) = trouble {
                status = status.with_audit_trouble(trouble);
            }
            StatusReport::vault(status)
        })
    }

    /// The status of every entry this host serves, ascending by name: the
    /// list a roll-up is computed from.
    ///
    /// An entry a registration change holds is still served until the change
    /// commits, as `vault list` shows it, so it is counted here too: as
    /// published under the refusal every request against it meets,
    /// `host/entry-held`, which is how the roll-up counts it among the parked
    /// and names it as wanting attention under that code. An entry the set
    /// let go of while this ran is left out, and one an edit replaced while
    /// this ran is counted held in place of the entry replacing it.
    pub(crate) fn statuses(&self) -> Vec<VaultStatus> {
        self.statuses_over(&self.ops().transition_ledger())
    }

    /// [`Host::statuses`], each carrying what `ledger` records of it.
    pub(crate) fn statuses_over(&self, ledger: &LedgerReading) -> Vec<VaultStatus> {
        let audit = self.ops().audit_standing();
        self.observe_all()
            .into_iter()
            .map(|observed| {
                let status = match observed {
                    Ok(observation) => self.status_of(observation, ledger),
                    Err(held) => Self::unserved_status(held, ledger),
                };
                match audit.of_vault(&status.registration.name) {
                    (_, Some(trouble)) => status.with_audit_trouble(trouble),
                    (_, None) => status,
                }
            })
            .collect()
    }

    /// The status `observation` reports: what the entry publishes, rendered
    /// through [`Demand::published`], beside its retained facts, its engine,
    /// the drift of its authored control files and its advisories.
    ///
    /// Everything but the last two is the observation's one instant. The
    /// drift reads the control files now, outside the gate, and judges them
    /// against the fingerprints taken in that instant; the advisories read
    /// the fallback's self-ignore and the `.gitignore` now. All of them are
    /// files in the vault, which the host does not hold, and the comparison
    /// is to the observed instant. The transition is what `ledger` records of
    /// the registration, read before the observation.
    fn status_of(&self, observation: Observation, ledger: &LedgerReading) -> VaultStatus {
        let Observation {
            registration,
            published,
            inspection,
            control_root,
            engine,
        } = observation;
        let root = control_root
            .as_deref()
            .unwrap_or_else(|| registration.root.as_path());
        let drift = AuthoredDrift::of(
            &registration,
            inspection.active_fingerprints,
            control_root.as_deref(),
        );
        let advisories = reported_advisories(&inspection.advisories, root);
        let transition = ledger.transition_of(&registration);
        let published = published.published(&registration.name);
        let mut status = VaultStatus::new(
            registration,
            published,
            drift.into(),
            engine.status,
            engine.section,
        )
        .with_advisories(advisories);
        if let Some(rolling) = inspection.rolling_heal {
            status = status.with_rolling_heal(rolling);
        }
        if let Some(fingerprints) = inspection.active_fingerprints {
            status = status.with_fingerprints(fingerprints.into());
        }
        if let Some(error) = &inspection.last_reload_error {
            status = status.with_last_reload_failure(control_file_failure(error));
        }
        if let Some(unavailable) = &inspection.reader_unavailable {
            status = status.with_reads_refusing(unavailable.detail());
        }
        if let Some(transition) = transition {
            status = status.with_transition(transition);
        }
        status
    }

    /// The status of an entry out of service that is still listed: published
    /// under the refusal every request against it meets, with no delivered
    /// engine section and no engine — an entry out of service holds no
    /// coverage, so no delivery stands for it ([`Held`]) — and with nothing
    /// else of it read: its gate answered that it is out of service, and that
    /// is all a status asks of it.
    fn unserved_status(held: Held, ledger: &LedgerReading) -> VaultStatus {
        let Held {
            registration,
            unserved,
        } = held;
        let engine = EngineReport::of(None, None);
        let transition = ledger.transition_of(&registration);
        let published = Demand::from(unserved).published(&registration.name);
        let status = VaultStatus::new(
            registration,
            published,
            AuthoredDrift::Inactive.into(),
            engine.status,
            engine.section,
        );
        match transition {
            Some(transition) => status.with_transition(transition),
            None => status,
        }
    }
}
