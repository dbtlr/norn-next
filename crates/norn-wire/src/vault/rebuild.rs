//! `vault rebuild`: build one vault's main index again from its source.
//!
//! **A rebuild replaces only reproducible state.** It discards the vault's
//! main index and builds it again from the vault's documents, even where the
//! index is healthy. It never writes a note or a control file, and it keeps
//! the semantic sidecar, whose embeddings the next drain reconciles by model
//! and input hash. Where this build would discard those embeddings — the
//! sidecar was written for a model or a format this build does not read — the
//! rebuild runs only with a **regeneration approval**: the token a dry run
//! reports, given back unchanged. Nothing else approves a regeneration: not an
//! ordinary invocation, not a format selection, and no `--yes` or `--force`.
//!
//! **The approval binds what was shown.** Its token is a digest of the vault's
//! registration, its root's identity, the build that answers, the sidecar and
//! the discard the dry run reported. The host judges the vault again when the
//! rebuild runs and refuses an approval that no longer matches, so a lossless
//! preview that became lossy, a moved root or another build cannot proceed on
//! the old request.
//!
//! **A rebuild needs no attach.** It is admitted over a vault a version change
//! withheld (`vault/transition-withheld`), and it is that park's recovery
//! command: the vault leaves the park and a fresh attach starts at once. In
//! the moment the job that withheld the vault is still ending, a rebuild that
//! would otherwise run is refused `host/entry-held`, and the same request
//! succeeds when sent again once that job has ended. A dry run is answered in
//! that moment, and a rebuild refused for a reason of its own is refused for
//! that reason.
//!
//! **A dry run changes nothing.** It judges the vault as a rebuild would,
//! reports the work, the impact on embeddings and the approval a regeneration
//! needs, and consumes no approval.
//!
//! **A started rebuild is not a finished one.** The report says the attach
//! began; `observe` names the verb that reports where the vault stands.
//!
//! The refusals are the codes a rebuild answers with: `host/unknown-vault`
//! and `host/registration-changed` for the address, `host/entry-held` for a
//! vault a request or work holds, the park's own code for a registry park —
//! `host/duplicate-root`, `host/maintainer-contended`,
//! `host/entry-untrusted` — `host/transition-ledger-refused` for a ledger
//! this build refuses, `vault/root-unavailable` for a root that is not there,
//! and `vault/rebuild-refused` for what the judgment refuses: authored state
//! this build cannot read, a regeneration not approved, an approval that no
//! longer matches, or a regeneration whose model is not installed.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::VaultAddress;
use crate::compatibility::{CheckFinding, PlannedWork, RegistrationCheck};
use crate::verb::Verb;

/// What a `vault rebuild` request carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct RebuildParams {
    /// The vault to rebuild.
    pub vault: VaultAddress,
    /// Whether to report what a rebuild would do without doing it. A dry run
    /// discards nothing, starts nothing and consumes no approval.
    pub dry_run: bool,
    /// The regeneration approval a dry run reported, given back to approve
    /// exactly that regeneration. Absent approves none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve_regeneration: Option<String>,
}

impl RebuildParams {
    /// A request to rebuild `vault`, approving no regeneration.
    pub const fn new(vault: VaultAddress) -> Self {
        RebuildParams {
            vault,
            dry_run: false,
            approve_regeneration: None,
        }
    }

    /// The request reporting without rebuilding.
    #[must_use]
    pub const fn dry_run(mut self) -> Self {
        self.dry_run = true;
        self
    }

    /// The request approving the regeneration `approval` names.
    #[must_use]
    pub fn approving(mut self, approval: impl Into<String>) -> Self {
        self.approve_regeneration = Some(approval.into());
        self
    }
}

/// Why a rebuild runs over this vault.
///
/// On the wire a reason is the flat string itself: `"requested"`,
/// `"version_transition"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RebuildReason {
    /// This build opened the vault before: the rebuild is asked for over
    /// state it already serves.
    Requested,
    /// This build has not opened the vault yet: another build activated it,
    /// or an earlier build left its derived state, so the rebuild is the first
    /// use after a version change.
    VersionTransition,
}

/// What a rebuild does to the vault's embeddings.
///
/// On the wire an impact is the flat string itself.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum VectorImpact {
    /// The semantic engine does not run for this vault.
    None,
    /// The sidecar is kept; embeddings of unchanged documents are reused.
    Kept,
    /// No embeddings stand yet; they are computed.
    Computed,
    /// The sidecar is rebuilt from zero and every embedding computed again.
    /// Semantic coverage is lost until the regeneration finishes.
    Regenerated,
}

/// A regeneration of embeddings a rebuild needs approved: what would be
/// discarded, and the approval that consents to exactly that.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Regeneration {
    /// The build that would regenerate them: the one answering.
    pub target: String,
    /// The sidecar file whose embeddings would be discarded.
    pub sidecar: String,
    /// What would be discarded and why, naming the model and the change.
    pub discard: String,
    /// The approval to give back as `approve_regeneration`.
    pub approval: String,
}

impl Regeneration {
    /// The regeneration `target` would run over `sidecar` for `discard`,
    /// approved by `approval`.
    pub fn new(
        target: impl Into<String>,
        sidecar: impl Into<String>,
        discard: impl Into<String>,
        approval: impl Into<String>,
    ) -> Self {
        Regeneration {
            target: target.into(),
            sidecar: sidecar.into(),
            discard: discard.into(),
            approval: approval.into(),
        }
    }
}

/// What `vault rebuild` answers with.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct RebuildReport {
    /// The vault's judgment, made as the installation check and the first-use
    /// guard make it: the registration, its class, findings and first-use
    /// work.
    pub check: RegistrationCheck,
    /// Why the rebuild runs.
    pub reason: RebuildReason,
    /// The work the rebuild does, or with a dry run would do.
    pub work: Vec<PlannedWork>,
    /// What becomes of the embeddings.
    pub vectors: VectorImpact,
    /// The regeneration this rebuild needs approved, where it needs one. On
    /// a rebuild that started, the regeneration it was approved for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regeneration: Option<Regeneration>,
    /// Whether the rebuild started. A dry run reports `false`. A started
    /// rebuild has discarded the index and begun the attach that builds it;
    /// it does not say the vault is ready.
    pub started: bool,
    /// The verb that reports where the vault stands while the rebuild runs
    /// and once it ends.
    pub observe: Verb,
}

impl RebuildReport {
    /// The report of a rebuild that judged `check` and planned `work`, with
    /// `vectors` and the `regeneration` it needs, not yet started.
    pub fn new(
        check: RegistrationCheck,
        reason: RebuildReason,
        work: Vec<PlannedWork>,
        vectors: VectorImpact,
        regeneration: Option<Regeneration>,
    ) -> Self {
        RebuildReport {
            check,
            reason,
            work,
            vectors,
            regeneration,
            started: false,
            observe: Verb::VaultStatus,
        }
    }

    /// The report of the same rebuild, started.
    #[must_use]
    pub fn started(mut self) -> Self {
        self.started = true;
        self
    }
}

/// Why a rebuild's judgment refused it. Nothing was discarded and nothing
/// started.
///
/// On the wire a reason is an object tagged `kind`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RebuildRefusal {
    /// This build cannot establish that serving the vault is safe: authored
    /// state it cannot read, or derived state it cannot judge. A rebuild
    /// cannot repair either; the findings name the file and the remedy.
    #[non_exhaustive]
    Blocked {
        /// The judgment's findings: the cause, the path and the remedy.
        findings: Vec<CheckFinding>,
    },
    /// The rebuild would discard embeddings, and no approval was given.
    #[non_exhaustive]
    RegenerationUnapproved {
        /// What would be discarded, and the approval that consents to it.
        regeneration: Regeneration,
    },
    /// The approval given no longer matches what stands: the vault, its root,
    /// the build or the discard changed since it was reported, or no
    /// regeneration is owed any more. Run the dry run again and review it.
    #[non_exhaustive]
    ApprovalStale {
        /// The regeneration that stands now, where one is owed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        regeneration: Option<Regeneration>,
    },
    /// The regeneration cannot run here: a resource it needs, such as the
    /// embedding model, is not available locally. Nothing is downloaded.
    #[non_exhaustive]
    RegenerationUnavailable {
        /// What is missing, in words.
        detail: String,
    },
}

impl RebuildRefusal {
    /// Blocked, for `findings`.
    pub fn blocked(findings: Vec<CheckFinding>) -> Self {
        RebuildRefusal::Blocked { findings }
    }

    /// `regeneration` was not approved.
    pub fn regeneration_unapproved(regeneration: Regeneration) -> Self {
        RebuildRefusal::RegenerationUnapproved { regeneration }
    }

    /// The approval given is stale; `regeneration` stands now, where one does.
    pub fn approval_stale(regeneration: Option<Regeneration>) -> Self {
        RebuildRefusal::ApprovalStale { regeneration }
    }

    /// The regeneration cannot run, for `detail`.
    pub fn regeneration_unavailable(detail: impl Into<String>) -> Self {
        RebuildRefusal::RegenerationUnavailable {
            detail: detail.into(),
        }
    }
}
