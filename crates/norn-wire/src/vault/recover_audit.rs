//! `norn doctor --recover-audit`: make a vault's audit history usable again,
//! or, with a separate approval, start a new one (`docs/audit.md`).
//!
//! **A recovery checks before it clears anything.** It reads the whole
//! history, saves the outcomes the host still knows, settles the records a
//! stopped host left, and saves a mark, which proves that a record can be
//! saved. Only then are writes accepted again. A recovery that stops before
//! the mark leaves the vault's writes refused as they were.
//!
//! **A new history needs the approval that names what stops.** It is offered
//! for a history that is damaged or lost, and for no other cause. Asked for
//! without an approval it changes nothing and answers a [`ReplacedHistory`]
//! and the token that approves exactly that. No `--force` and no `--yes`
//! approves it. The earlier history's files are never moved, copied, changed
//! or deleted.
//!
//! **Neither writes to a file of the vault**, needs the vault attached, or
//! interrupts its reads.
//!
//! The refusals are `host/unknown-vault` and `host/registration-changed` for
//! the name, `host/entry-held` while a write to the vault does not finish, and
//! `vault/audit-recovery-refused` for everything the history or the approval
//! decides.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::RegistrationTarget;
use crate::audit::{AuditFault, AuditTrouble, HistoryId, RecordId};
use crate::name::VaultName;

/// What a `vault_recover_audit` request carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct VaultRecoverAuditParams {
    /// The registration whose history is recovered.
    pub name: RegistrationTarget,
    /// What to do with the history.
    pub recovery: AuditRecovery,
}

/// What to do with a history that refuses.
///
/// On the wire it is an object tagged `mode`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditRecovery {
    /// Make the history the registration names usable again.
    #[non_exhaustive]
    Recover {},
    /// Stop that history and start a new one.
    #[non_exhaustive]
    StartNew {
        /// The token an earlier answer gave for exactly this. Without it
        /// nothing changes, and the answer gives one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approve: Option<String>,
    },
}

impl VaultRecoverAuditParams {
    /// A request to recover the history of `name`.
    pub const fn recover(name: RegistrationTarget) -> Self {
        VaultRecoverAuditParams {
            name,
            recovery: AuditRecovery::Recover {},
        }
    }

    /// A request to start a new history for `name`, approved by `approve`.
    pub const fn start_new(name: RegistrationTarget, approve: Option<String>) -> Self {
        VaultRecoverAuditParams {
            name,
            recovery: AuditRecovery::StartNew { approve },
        }
    }

    /// Whether a lost answer leaves a change in doubt. One that asks for a new
    /// history without an approval starts nothing and can be asked again.
    /// Damage or a loss that it finds refuses the vault's writes from then on,
    /// as any look that finds it does.
    pub const fn changes(&self) -> bool {
        !matches!(self.recovery, AuditRecovery::StartNew { approve: None })
    }
}

/// What a recovery answers with.
///
/// On the wire it is an object tagged `outcome`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum VaultRecoverAuditReport {
    /// The history was found whole and took the recovery's mark.
    #[non_exhaustive]
    Recovered {
        /// The vault.
        name: VaultName,
        /// Its history, which goes on.
        history: HistoryId,
        /// Whether a change can be recorded now. The mark the recovery saved
        /// shows that it can.
        writable: bool,
        /// Why the vault's writes were refused until now. Absent where
        /// nothing was known to be wrong.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<AuditFault>,
        /// Outcomes the host still knew and saved now.
        saved: u64,
        /// Records a stopped host left pending, settled now as unknown.
        settled: u64,
        /// Whether the history's log was gone, cut short or damaged, so
        /// entries saved before this recovery may be missing.
        log_missing: bool,
        /// Changes whose outcome the host still knew and whose records this
        /// history does not hold, as one put back from a backup may not. They
        /// are named in the recovery's mark.
        missing_records: Vec<RecordId>,
    },
    /// The vault has a new history. The earlier one stays where it is.
    #[non_exhaustive]
    StartedNew {
        /// The vault.
        name: VaultName,
        /// The new history.
        history: HistoryId,
        /// Whether a change can be recorded now. `false` means that the
        /// registry file's change could not be confirmed on the disk, which
        /// each write to the vault tries again before it uses the history.
        writable: bool,
        /// The history that stopped, and where its files stay.
        replaced: ReplacedHistory,
    },
}

impl VaultRecoverAuditReport {
    /// The history `history` of `name` is usable, having done `work`.
    pub fn recovered(name: VaultName, history: HistoryId, work: RecoveryWork) -> Self {
        VaultRecoverAuditReport::Recovered {
            name,
            history,
            writable: true,
            cause: work.cause,
            saved: work.saved,
            settled: work.settled,
            log_missing: work.log_missing,
            missing_records: work.missing_records,
        }
    }

    /// The vault `name` has the new history `history` in place of `replaced`.
    pub const fn started_new(
        name: VaultName,
        history: HistoryId,
        writable: bool,
        replaced: ReplacedHistory,
    ) -> Self {
        VaultRecoverAuditReport::StartedNew {
            name,
            history,
            writable,
            replaced,
        }
    }
}

/// What one recovery found and did, as its report says it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecoveryWork {
    pub cause: Option<AuditFault>,
    pub saved: u64,
    pub settled: u64,
    pub log_missing: bool,
    pub missing_records: Vec<RecordId>,
}

/// A history that a new one replaces: why, and what stays behind.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ReplacedHistory {
    /// The history that stops.
    pub history: HistoryId,
    /// Why it cannot be used: `damaged` or `lost`.
    pub cause: AuditFault,
    /// What the host found, in words, for a person reading a message or a
    /// log. Clients never match on it.
    pub detail: String,
    /// The directory its files stay in.
    pub directory: String,
    /// The files found there. Empty where the directory is gone.
    pub files: Vec<PreservedFile>,
    /// Changes whose outcome the host knows and this history could not take.
    /// The new history's first entry names each with its outcome.
    pub unsaved_outcomes: Vec<RecordId>,
}

impl ReplacedHistory {
    /// The history `history`, unusable for `cause` as `detail` says, whose
    /// `files` stay in `directory`.
    pub fn new(
        history: HistoryId,
        (cause, detail): (AuditFault, String),
        (directory, files): (String, Vec<PreservedFile>),
        unsaved_outcomes: Vec<RecordId>,
    ) -> Self {
        ReplacedHistory {
            history,
            cause,
            detail,
            directory,
            files,
            unsaved_outcomes,
        }
    }
}

/// One file of a replaced history.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct PreservedFile {
    /// Its name in the history's directory.
    pub name: String,
    /// Its size.
    pub bytes: u64,
}

impl PreservedFile {
    /// The file `name` of `bytes` bytes.
    pub fn new(name: impl Into<String>, bytes: u64) -> Self {
        PreservedFile {
            name: name.into(),
            bytes,
        }
    }
}

/// Why a recovery, or a new history, was refused. Damage or a loss it found
/// refuses the vault's writes from then on. Otherwise they are accepted or
/// refused as they were.
///
/// On the wire a reason is an object tagged `kind`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditRecoveryRefusal {
    /// The history cannot be used as it stands, or a new one that was approved
    /// could not be made. A new history is offered for `damaged` and `lost`
    /// alone.
    #[non_exhaustive]
    Unusable {
        /// Why, and what makes it usable.
        trouble: AuditTrouble,
        /// The history that cannot be used. Absent where the registry file
        /// could not say which it is, and where the trouble is a new one's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history: Option<HistoryId>,
        /// The directory its files stay in, where the history is given.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
    },
    /// A new history was asked for and not approved. Nothing changed.
    #[non_exhaustive]
    NewHistoryUnapproved {
        /// What would stop, and where its files stay.
        replaced: ReplacedHistory,
        /// The token that approves exactly this.
        approval: String,
    },
    /// The approval given does not match what stands: the vault, its
    /// registration, the history, the cause or the content of its files is
    /// not what it was given for. Nothing changed.
    #[non_exhaustive]
    ApprovalStale {
        /// What would stop now.
        replaced: ReplacedHistory,
        /// The token that approves exactly this.
        approval: String,
    },
    /// A new history was asked for and the history can be used, so a recovery
    /// is enough. Nothing changed.
    #[non_exhaustive]
    RecoveryIsEnough {
        /// The history that can be used.
        history: HistoryId,
    },
    /// The vault has no history yet, so there is none to recover or replace.
    /// Its first change makes one.
    #[non_exhaustive]
    NoHistory {},
}

impl AuditRecoveryRefusal {
    /// The history cannot be used, for `trouble`. `history` is which it is and
    /// the directory its files are in, where that is known.
    pub fn unusable(trouble: AuditTrouble, history: Option<(HistoryId, String)>) -> Self {
        let (history, directory) = history.unzip();
        AuditRecoveryRefusal::Unusable {
            trouble,
            history,
            directory,
        }
    }

    /// Replacing `replaced` needs `approval`, and none was given.
    pub fn new_history_unapproved(replaced: ReplacedHistory, approval: impl Into<String>) -> Self {
        AuditRecoveryRefusal::NewHistoryUnapproved {
            replaced,
            approval: approval.into(),
        }
    }

    /// Replacing `replaced` needs `approval`, and another was given.
    pub fn approval_stale(replaced: ReplacedHistory, approval: impl Into<String>) -> Self {
        AuditRecoveryRefusal::ApprovalStale {
            replaced,
            approval: approval.into(),
        }
    }

    /// The history `history` can be used.
    pub const fn recovery_is_enough(history: HistoryId) -> Self {
        AuditRecoveryRefusal::RecoveryIsEnough { history }
    }

    /// The vault has no history.
    pub const fn no_history() -> Self {
        AuditRecoveryRefusal::NoHistory {}
    }
}
