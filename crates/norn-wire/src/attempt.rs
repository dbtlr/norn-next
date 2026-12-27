//! What the audit history says of an earlier call that sent the same approval
//! (`docs/approvals.md`, "After a lost reply").
//!
//! **A file is told by its paths, its kind of change and what became of it.**
//! That is every file of the attempt, however many there are, so a caller that
//! lost the first answer learns what it would have said. The hashes, the build
//! and the rest of the record are in the history, under the record's ID.
//!
//! **A word is shown as it is stored**, as [`AuditRecord`] shows it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ValueMap;
use crate::audit::{AuditFault, RecordId};
use crate::document::DocumentPath;
use crate::history::{AuditRecord, AuditTarget, UtcTime};

/// An earlier call with the same approval, as its audit record says.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct RecordedAttempt {
    /// The record of the earlier call.
    pub record: RecordId,
    /// What the call came to, as stored: `complete`, `unchanged`,
    /// `interrupted` or `unknown`.
    pub outcome: String,
    /// When it started, by the host's clock.
    pub started: UtcTime,
    /// When it ended. Absent where the host stopped before it saved the
    /// outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<UtcTime>,
    /// Why it did not complete, as stored: a `kind`, and where it was met.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<ValueMap>,
    /// When Norn looked at the files of a call whose outcome a stopped host had
    /// not saved. What it saw is each file's `observed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<UtcTime>,
    /// Every file of the call, in the order of its plan.
    pub files: Vec<AttemptedFile>,
    /// The folders it made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders_made: Vec<String>,
    /// The emptied folders it removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders_removed: Vec<String>,
}

/// One file of an earlier call.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AttemptedFile {
    /// The file's vault path. For a schema outside the vault it is
    /// `.norn/schema.yaml`, where no file need stand.
    pub path: DocumentPath,
    /// The file itself, where it is a schema outside the vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_path: Option<String>,
    /// Where the file stood before a move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_path: Option<DocumentPath>,
    /// What kind of change it is, as stored: `create`, `edit`, `move` or
    /// `delete`.
    pub change: String,
    /// What it came to, as stored: `wrote`, `already`, `not_written` or
    /// `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// What it held when Norn looked at it later, as stored: `planned`,
    /// `earlier`, `other`, `absent` or `unreadable`. It does not say who wrote
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
}

impl From<AuditRecord> for RecordedAttempt {
    fn from(record: AuditRecord) -> Self {
        RecordedAttempt {
            record: record.id,
            outcome: record.outcome,
            started: record.started,
            ended: record.ended,
            cause: record.cause,
            settled: record.settled,
            files: record.targets.into_iter().map(Into::into).collect(),
            folders_made: record.folders_made,
            folders_removed: record.folders_removed,
        }
    }
}

impl From<AuditTarget> for AttemptedFile {
    fn from(target: AuditTarget) -> Self {
        AttemptedFile {
            path: target.path,
            outside_path: target.outside_path,
            earlier_path: target.earlier_path,
            change: target.change,
            result: target.result,
            observed: target.observed,
        }
    }
}

/// What is known of an earlier call with the same approval, where that does
/// not answer the repeated one.
///
/// On the wire it is an object tagged `known`:
/// `{"known":"recorded","attempt":{…}}`, `{"known":"unchecked","detail":"…"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "known", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EarlierAttempt {
    /// It stopped part-way, or Norn cannot say what it wrote. Or it finished, and
    /// the approval was given for another request than this one: that does not
    /// say whether this one's change was made. Look at each of its files before
    /// anything is written again.
    #[non_exhaustive]
    Recorded {
        /// The earlier call.
        attempt: RecordedAttempt,
    },
    /// What it came to could not be checked, so it may have written its files.
    #[non_exhaustive]
    Unchecked {
        /// Its record, where one was found.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<RecordId>,
        /// The fault of the audit history. Absent where the history has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<AuditFault>,
        /// What the host met, in words, for a person reading a message or a
        /// log. Clients never match on it.
        detail: String,
    },
}

impl EarlierAttempt {
    /// The earlier call `attempt`, which did not finish.
    pub const fn recorded(attempt: RecordedAttempt) -> Self {
        EarlierAttempt::Recorded { attempt }
    }

    /// An earlier call that could not be checked, as `detail` says. `record`
    /// names its record where one was found, and `cause` is the fault of a
    /// history that has one.
    pub fn unchecked(
        record: Option<RecordId>,
        cause: Option<AuditFault>,
        detail: impl Into<String>,
    ) -> Self {
        EarlierAttempt::Unchecked {
            record,
            cause,
            detail: detail.into(),
        }
    }
}
