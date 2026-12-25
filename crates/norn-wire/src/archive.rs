//! `norn audit archives` and `norn audit purge`: the audit histories no
//! registration names, and the one way to delete one (`docs/audit.md`).
//!
//! **An archive is named by its history ID alone.** The vault's name and root
//! an archive shows are what they last were. Another vault can have that name
//! now, with a history of its own.
//!
//! **A purge needs the approval that names what it deletes.** Asked for
//! without one it deletes nothing and answers an [`ArchiveToPurge`] and the
//! token that approves exactly that archive. No `--force` and no `--yes`
//! approves it. A purge that was approved and stopped part-way needs no new
//! approval: asking again finishes it.
//!
//! The refusal is `host/audit-purge-refused` for everything the archive or the
//! approval decides, and `host/registry-unwritable` where the registry file
//! cannot say which histories are archives.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::VaultRoot;
use crate::audit::{AuditFault, AuditMaxAge, HistoryId, RecordId};
use crate::name::VaultName;

/// What an `audit_archives` request carries.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditArchivesParams {
    /// How many archives a page holds, from 1 to 1024. 100 where absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// The `next` of the page before this one. Absent for the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<HistoryId>,
}

impl AuditArchivesParams {
    /// A request for the first page.
    pub const fn new() -> Self {
        AuditArchivesParams {
            limit: None,
            after: None,
        }
    }

    /// The request bounded at `limit` archives.
    #[must_use]
    pub const fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The request for what follows `after`.
    #[must_use]
    pub fn with_after(mut self, after: HistoryId) -> Self {
        self.after = Some(after);
        self
    }
}

/// What `audit_archives` answers with: one page, ascending by history ID.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditArchivesReport {
    /// The archives. One being purged is not among them.
    pub archives: Vec<AuditArchive>,
    /// What the next page is asked for after. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<HistoryId>,
}

impl AuditArchivesReport {
    /// The page `archives`, followed by what comes after `next`.
    pub const fn new(archives: Vec<AuditArchive>, next: Option<HistoryId>) -> Self {
        AuditArchivesReport { archives, next }
    }
}

/// One audit history no registration names.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditArchive {
    /// The archive's ID, which is how it is addressed.
    pub history: HistoryId,
    /// What it says of itself, or why it cannot be read.
    pub contents: ArchiveContents,
}

/// What an archive says of itself.
///
/// On the wire it is an object tagged `state`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ArchiveContents {
    /// It can be read.
    #[non_exhaustive]
    Readable {
        /// The vault's last name. Another vault can have it now.
        vault: VaultName,
        /// The vault's last root.
        root: VaultRoot,
        /// How many change records it holds. A record past the age limit is
        /// not counted, whether or not it is deleted yet. `0` is an archive
        /// with no record, as an unused history is.
        records: u64,
        /// When the oldest of those records started, in milliseconds since
        /// the Unix epoch. Absent where there is none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oldest_unix_ms: Option<i64>,
        /// When the newest of them started, on the same terms.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        newest_unix_ms: Option<i64>,
        /// How many days it keeps a record. `null` keeps them until the
        /// archive is purged. It cannot be changed.
        max_age_days: Option<AuditMaxAge>,
    },
    /// It cannot be read.
    #[non_exhaustive]
    Unreadable {
        /// Why.
        cause: AuditFault,
        /// What the host met, in words, for a person reading a message or a
        /// log. Clients never match on it.
        detail: String,
    },
}

/// The records an archive holds: their number, and when the oldest and the
/// newest started.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ArchivedRecords {
    pub count: u64,
    pub started_unix_ms: Option<(i64, i64)>,
}

impl AuditArchive {
    /// The archive `history` of the vault last named `vault` at `root`.
    pub fn readable(
        history: HistoryId,
        (vault, root): (VaultName, VaultRoot),
        records: ArchivedRecords,
        max_age_days: Option<AuditMaxAge>,
    ) -> Self {
        let (oldest_unix_ms, newest_unix_ms) = records.started_unix_ms.unzip();
        AuditArchive {
            history,
            contents: ArchiveContents::Readable {
                vault,
                root,
                records: records.count,
                oldest_unix_ms,
                newest_unix_ms,
                max_age_days,
            },
        }
    }

    /// The archive `history`, which cannot be read for `cause`.
    pub fn unreadable(history: HistoryId, cause: AuditFault, detail: impl Into<String>) -> Self {
        AuditArchive {
            history,
            contents: ArchiveContents::Unreadable {
                cause,
                detail: detail.into(),
            },
        }
    }
}

/// What an `audit_purge` request carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditPurgeParams {
    /// The archive to delete.
    pub history: HistoryId,
    /// The token an earlier answer gave for exactly this archive. Without it
    /// nothing is deleted, and the answer gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approve: Option<String>,
}

impl AuditPurgeParams {
    /// A request to delete the archive `history`, approved by `approve`.
    pub const fn new(history: HistoryId, approve: Option<String>) -> Self {
        AuditPurgeParams { history, approve }
    }
}

/// An archive a purge deletes, and every file that goes with it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ArchiveToPurge {
    /// The archive.
    pub archive: AuditArchive,
    /// The directory its database is in, which goes too.
    pub directory: String,
    /// Every file in that directory, and those beside it that belong to it.
    pub files: Vec<ArchiveFile>,
}

impl ArchiveToPurge {
    /// The `archive` whose `files` are in and beside `directory`.
    pub fn new(
        archive: AuditArchive,
        directory: impl Into<String>,
        files: Vec<ArchiveFile>,
    ) -> Self {
        ArchiveToPurge {
            archive,
            directory: directory.into(),
            files,
        }
    }
}

/// One file of an archive.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ArchiveFile {
    /// Its name.
    pub name: String,
    /// Its size.
    pub bytes: u64,
}

impl ArchiveFile {
    /// The file `name` of `bytes` bytes.
    pub fn new(name: impl Into<String>, bytes: u64) -> Self {
        ArchiveFile {
            name: name.into(),
            bytes,
        }
    }
}

/// What a purge answers with.
///
/// On the wire it is an object tagged `outcome`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditPurgeReport {
    /// The archive is deleted.
    #[non_exhaustive]
    Purged {
        /// What was deleted.
        deleted: ArchiveToPurge,
    },
    /// An earlier purge of the archive had stopped part-way. What it left is
    /// deleted now.
    #[non_exhaustive]
    Finished {
        /// The archive.
        history: HistoryId,
    },
}

impl AuditPurgeReport {
    /// `deleted` is gone.
    pub const fn purged(deleted: ArchiveToPurge) -> Self {
        AuditPurgeReport::Purged { deleted }
    }

    /// What an earlier purge of `history` left is gone.
    pub const fn finished(history: HistoryId) -> Self {
        AuditPurgeReport::Finished { history }
    }
}

/// Why a purge was refused.
///
/// On the wire a reason is an object tagged `kind`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditPurgeRefusal {
    /// No archive has this ID. One that was purged is among these.
    #[non_exhaustive]
    Unknown {},
    /// Registered vaults use this history, so it is no archive.
    #[non_exhaustive]
    Live {
        /// The vaults.
        vaults: Vec<VaultName>,
    },
    /// The purge was not approved. Nothing was deleted.
    #[non_exhaustive]
    Unapproved {
        /// What it would delete.
        would_delete: ArchiveToPurge,
        /// The token that approves exactly this.
        approval: String,
    },
    /// The approval given is another archive's, or the archive is not what it
    /// was given for. Nothing was deleted.
    #[non_exhaustive]
    ApprovalStale {
        /// What it would delete now.
        would_delete: ArchiveToPurge,
        /// The token that approves exactly this.
        approval: String,
    },
    /// The archive's files refused.
    #[non_exhaustive]
    Failed {
        /// Why.
        cause: AuditFault,
        /// What the host met, in words, for a person reading a message or a
        /// log. Clients never match on it.
        detail: String,
        /// Whether the purge has begun. `true` hides the archive for good,
        /// and asking again, or starting a host, deletes the rest. `false`
        /// means that nothing was deleted.
        begun: bool,
    },
}

impl AuditPurgeRefusal {
    /// No archive has the ID asked for.
    pub const fn unknown() -> Self {
        AuditPurgeRefusal::Unknown {}
    }

    /// The registrations `vaults` name the history.
    pub const fn live(vaults: Vec<VaultName>) -> Self {
        AuditPurgeRefusal::Live { vaults }
    }

    /// Deleting `would_delete` needs `approval`, and none was given.
    pub fn unapproved(would_delete: ArchiveToPurge, approval: impl Into<String>) -> Self {
        AuditPurgeRefusal::Unapproved {
            would_delete,
            approval: approval.into(),
        }
    }

    /// Deleting `would_delete` needs `approval`, and another was given.
    pub fn approval_stale(would_delete: ArchiveToPurge, approval: impl Into<String>) -> Self {
        AuditPurgeRefusal::ApprovalStale {
            would_delete,
            approval: approval.into(),
        }
    }

    /// The files refused for `cause`, before or after the purge had `begun`.
    pub fn failed(cause: AuditFault, detail: impl Into<String>, begun: bool) -> Self {
        AuditPurgeRefusal::Failed {
            cause,
            detail: detail.into(),
            begun,
        }
    }
}

/// The audit history an unregistration left as an archive.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ArchivedHistory {
    /// The archive's ID, which is how it is found again. The vault's name
    /// does not reach it.
    pub history: HistoryId,
    /// How many days it keeps a record from now on. `null` keeps them until
    /// the archive is purged, which is also so where the limit could not be
    /// saved.
    pub max_age_days: Option<AuditMaxAge>,
    /// Why the history was archived as it stands, with nothing saved in it
    /// first. Absent where everything was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsaved: Option<UnsavedArchive>,
    /// Changes whose outcome the host knew and the archive does not hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsaved_outcomes: Vec<RecordId>,
}

/// Why an archive holds nothing of its unregistration: neither the age limit
/// that was in force, nor the vault's last name and root, nor the outcomes
/// still open.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct UnsavedArchive {
    /// Why the history could not take them.
    pub cause: AuditFault,
    /// What the host met, in words, for a person reading a message or a log.
    /// Clients never match on it.
    pub detail: String,
}

impl ArchivedHistory {
    /// The archive `history`, which keeps records for `max_age_days`.
    pub const fn saved(history: HistoryId, max_age_days: Option<AuditMaxAge>) -> Self {
        ArchivedHistory {
            history,
            max_age_days,
            unsaved: None,
            unsaved_outcomes: Vec::new(),
        }
    }

    /// The archive `history`, which could take nothing for `cause`.
    pub fn as_it_stands(history: HistoryId, cause: AuditFault, detail: impl Into<String>) -> Self {
        ArchivedHistory {
            unsaved: Some(UnsavedArchive {
                cause,
                detail: detail.into(),
            }),
            ..ArchivedHistory::saved(history, None)
        }
    }

    /// The archive without the outcomes of `records`.
    #[must_use]
    pub fn lacking(mut self, records: Vec<RecordId>) -> Self {
        self.unsaved_outcomes = records;
        self
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    fn id() -> HistoryId {
        HistoryId::from_bytes([1; 16])
    }

    fn vault() -> (VaultName, VaultRoot) {
        (
            VaultName::new("notes").unwrap(),
            VaultRoot::new("/srv/notes").unwrap(),
        )
    }

    fn to_purge() -> ArchiveToPurge {
        ArchiveToPurge::new(
            AuditArchive::unreadable(id(), AuditFault::Damaged, "torn"),
            "/data/audit/x",
            vec![ArchiveFile::new("history.sqlite3", 7)],
        )
    }

    /// The refusals a caller ends by approving, or by unregistering first.
    pub(crate) fn decided_by_the_caller() -> Vec<AuditPurgeRefusal> {
        vec![
            AuditPurgeRefusal::live(vec![vault().0]),
            AuditPurgeRefusal::unapproved(to_purge(), "token"),
            AuditPurgeRefusal::approval_stale(to_purge(), "token"),
        ]
    }

    /// An archive says how many records it holds also where that is none, and
    /// what it keeps them for also where that is forever.
    #[test]
    fn an_archive_crosses_as_it_was_said() {
        let records = ArchivedRecords {
            count: 2,
            started_unix_ms: Some((5, 9)),
        };
        let used = AuditArchive::readable(id(), vault(), records, AuditMaxAge::new(30).ok());
        let unused = AuditArchive::readable(id(), vault(), ArchivedRecords::default(), None);
        let torn = AuditArchive::unreadable(id(), AuditFault::Damaged, "torn");
        let history = "01".repeat(16);
        for (archive, contents) in [
            (
                used,
                json!({"state": "readable", "vault": "notes", "root": "/srv/notes", "records": 2,
                    "oldest_unix_ms": 5, "newest_unix_ms": 9, "max_age_days": 30}),
            ),
            (
                unused,
                json!({"state": "readable", "vault": "notes", "root": "/srv/notes", "records": 0,
                    "max_age_days": null}),
            ),
            (
                torn,
                json!({"state": "unreadable", "cause": "damaged", "detail": "torn"}),
            ),
        ] {
            let sent = json!({"history": history, "contents": contents});
            assert_eq!(serde_json::to_value(&archive).unwrap(), sent);
            let read: AuditArchive = serde_json::from_value(sent).unwrap();
            assert_eq!(read, archive);
        }
    }

    /// **Nothing but an ID names an archive**: a path, a vault's name and a
    /// shortened ID are no request at all.
    #[test]
    fn a_purge_names_one_whole_id() {
        let params = AuditPurgeParams::new(id(), None);
        let sent = serde_json::to_value(&params).unwrap();
        assert_eq!(sent, json!({"history": "01".repeat(16)}));
        let read =
            |history: &str| serde_json::from_value::<AuditPurgeParams>(json!({"history": history}));
        assert_eq!(read(&"01".repeat(16)).unwrap(), params);
        for refused in ["", "notes", "0101", "../01", "/data/audit/x", "."] {
            assert!(read(refused).is_err(), "{refused:?}");
        }
    }
}
