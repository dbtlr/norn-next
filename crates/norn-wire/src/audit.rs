//! The audit history's shared words: which history, how much it stores, how
//! long it keeps records, and why it could not take one (`docs/audit.md`).
//!
//! **An identifier here is a path component elsewhere.** A history's
//! directory is named by its [`HistoryId`], and the registry file holds that
//! ID as text a person can edit. The grammar is one fixed-width run of
//! lowercase hexadecimal digits, so no string it accepts is empty, climbs out
//! of a directory, or names two directories on a file system that ignores
//! case.
//!
//! **The settings are not part of a registration.** A client addresses a
//! vault by its [`Registration`], so a field there would
//! make a saved plan stale when a setting changed. They cross beside it, in
//! [`AuditSettings`].

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::address::RegistrationTarget;
use crate::status::Registration;
use crate::vault::set::{VaultChange, VaultReplace};

/// The strings both identifiers are spelled as.
const IDENTIFIER_PATTERN: &str = "^[0-9a-f]{32}$";

/// A string that spells no audit identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IllegalAuditId;

impl fmt::Display for IllegalAuditId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an audit identifier is 32 lowercase hexadecimal digits")
    }
}

impl std::error::Error for IllegalAuditId {}

macro_rules! audit_identifier {
    ($(#[$doc:meta])* $name:ident, $description:literal) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// The identifier `text` spells, or the reason it spells none.
            pub fn new(text: impl AsRef<str>) -> Result<Self, IllegalAuditId> {
                let text = text.as_ref();
                crate::hex::decode_array::<16>(text).ok_or(IllegalAuditId)?;
                Ok($name(text.to_owned()))
            }

            /// The identifier 16 random bytes spell.
            pub fn from_bytes(bytes: [u8; 16]) -> Self {
                $name(crate::hex::encode(&bytes))
            }

            /// The 16 bytes the identifier spells.
            pub fn to_bytes(&self) -> [u8; 16] {
                crate::hex::decode_array(&self.0).expect("the constructor read these digits")
            }

            /// The identifier as the string it is on the wire.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                $name::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                Cow::Borrowed(stringify!($name))
            }

            fn schema_id() -> Cow<'static, str> {
                Cow::Borrowed(concat!("norn_wire::", stringify!($name)))
            }

            fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
                json_schema!({
                    "type": "string",
                    "description": $description,
                    "pattern": IDENTIFIER_PATTERN,
                })
            }
        }
    };
}

audit_identifier!(
    /// Which audit history: a random identifier, which no registration name
    /// is part of.
    HistoryId,
    "Which audit history, as 32 lowercase hexadecimal digits. It is random and stays the same for the history's whole life, whatever its vault is named."
);

audit_identifier!(
    /// Which change record: a random identifier, apart from the record's
    /// place in its history's order.
    RecordId,
    "Which change record, as 32 lowercase hexadecimal digits. It is random and says nothing about the record's place in the history's order."
);

/// How much of a change its record stores.
///
/// On the wire a level is the flat string itself: `"metadata"`, `"full"`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditDetail {
    /// Paths, field names, hashes and results. No field value and no note
    /// text.
    #[default]
    Metadata,
    /// Also the whole text of each target before and after the change.
    Full,
}

impl AuditDetail {
    /// Every level, in declaration order.
    pub const ALL: [AuditDetail; 2] = [AuditDetail::Metadata, AuditDetail::Full];

    /// The level as the string it is on the wire, in the registry file and in
    /// a record.
    pub const fn as_str(self) -> &'static str {
        match self {
            AuditDetail::Metadata => "metadata",
            AuditDetail::Full => "full",
        }
    }

    /// The level `text` spells, if it spells one.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == text)
    }
}

impl fmt::Display for AuditDetail {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How many whole days a history keeps a record, from 1 to 36,500.
///
/// On the wire an age is the number of days itself.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct AuditMaxAge(u16);

/// A number of days outside the range an age limit takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IllegalAuditMaxAge;

impl fmt::Display for IllegalAuditMaxAge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an audit age limit is a whole number of days from 1 to 36500")
    }
}

impl std::error::Error for IllegalAuditMaxAge {}

impl AuditMaxAge {
    /// The longest limit, in days.
    pub const MAXIMUM_DAYS: u16 = 36_500;

    /// A limit of `days`, or the reason it is none.
    pub fn new(days: i64) -> Result<Self, IllegalAuditMaxAge> {
        u16::try_from(days)
            .ok()
            .filter(|days| (1..=Self::MAXIMUM_DAYS).contains(days))
            .map(AuditMaxAge)
            .ok_or(IllegalAuditMaxAge)
    }

    /// The limit in whole days.
    pub const fn days(self) -> u16 {
        self.0
    }
}

impl<'de> Deserialize<'de> for AuditMaxAge {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        AuditMaxAge::new(i64::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl JsonSchema for AuditMaxAge {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("AuditMaxAge")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::AuditMaxAge")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "integer",
            "description": "How many whole days a history keeps a record.",
            "minimum": 1,
            "maximum": Self::MAXIMUM_DAYS,
        })
    }
}

/// Why an audit history could not be read or could not save something.
///
/// On the wire a fault is the flat string itself: `"busy"`, `"no_space"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditFault {
    /// Something else holds the history.
    Busy,
    /// The disk or a quota is full.
    NoSpace,
    /// The history's directory or files have modes the host refuses, or it
    /// may not write there.
    NotPermitted,
    /// Reading or writing failed for another reason.
    Io,
    /// The history's own contents are wrong, or it is another history than
    /// the registration names.
    Damaged,
    /// The registration names a history that is not there.
    Lost,
    /// A later build wrote the history.
    NewerFormat,
}

impl AuditFault {
    /// Every fault, in declaration order.
    pub const ALL: [AuditFault; 7] = [
        AuditFault::Busy,
        AuditFault::NoSpace,
        AuditFault::NotPermitted,
        AuditFault::Io,
        AuditFault::Damaged,
        AuditFault::Lost,
        AuditFault::NewerFormat,
    ];

    /// The fault as the string it is on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            AuditFault::Busy => "busy",
            AuditFault::NoSpace => "no_space",
            AuditFault::NotPermitted => "not_permitted",
            AuditFault::Io => "io",
            AuditFault::Damaged => "damaged",
            AuditFault::Lost => "lost",
            AuditFault::NewerFormat => "newer_format",
        }
    }

    /// Whether the fault is the environment's, so correcting it makes the
    /// same history usable again. Such a fault holds a registration change
    /// back. The others do not, since waiting would not help.
    pub const fn can_pass(self) -> bool {
        match self {
            AuditFault::Busy | AuditFault::NoSpace | AuditFault::NotPermitted | AuditFault::Io => {
                true
            }
            AuditFault::Damaged | AuditFault::Lost | AuditFault::NewerFormat => false,
        }
    }
}

impl fmt::Display for AuditFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One vault's audit settings on this machine, as they now stand.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditSettings {
    /// How much each record stores.
    pub detail: AuditDetail,
    /// How many days records are kept. `null` keeps them forever.
    pub max_age_days: Option<AuditMaxAge>,
    /// The history the registration names. `null` until the first recorded
    /// change creates one.
    pub history: Option<HistoryId>,
}

impl AuditSettings {
    /// Records of `detail`, kept for `max_age_days`, in `history`.
    pub const fn new(
        detail: AuditDetail,
        max_age_days: Option<AuditMaxAge>,
        history: Option<HistoryId>,
    ) -> Self {
        AuditSettings {
            detail,
            max_age_days,
            history,
        }
    }
}

/// A mark the vault's audit history could not take, for a change that was
/// made all the same.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct UnsavedMark {
    /// Why the history could not take it.
    pub cause: AuditFault,
    /// What the host met, in words, for a person reading a message or a log.
    /// Clients never match on it.
    pub detail: String,
}

impl UnsavedMark {
    /// A mark not saved for `cause`, described by `detail`.
    pub fn new(cause: AuditFault, detail: impl Into<String>) -> Self {
        UnsavedMark {
            cause,
            detail: detail.into(),
        }
    }
}

/// What the audit history holds of one change, as its answer says.
///
/// | `id` | `unsaved` | Meaning |
/// |---|---|---|
/// | given | absent | The change is recorded, and the record is named. |
/// | given | given | The record stands without its outcome. |
/// | absent | given | A refusal or a failure that no record holds. |
///
/// Beside `host/apply-outcome-unknown` the change may still be running, so the
/// record named may not have its outcome yet.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ChangeRecord {
    /// The change's record. Absent where none could be saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<RecordId>,
    /// Why the change's outcome is not recorded. Absent where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsaved: Option<UnsavedOutcome>,
}

impl ChangeRecord {
    /// The change is recorded as `id`.
    pub const fn saved(id: RecordId) -> Self {
        ChangeRecord {
            id: Some(id),
            unsaved: None,
        }
    }

    /// The history could not take the change's outcome. `id` names the record
    /// that stands without one, where there is one.
    pub const fn unsaved(id: Option<RecordId>, why: UnsavedOutcome) -> Self {
        ChangeRecord {
            id,
            unsaved: Some(why),
        }
    }
}

/// Why an audit history could not take a change's outcome.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct UnsavedOutcome {
    /// Why the history could not take it.
    pub cause: AuditFault,
    /// What the host met, in words, for a person reading a message or a log.
    /// Clients never match on it.
    pub detail: String,
}

impl UnsavedOutcome {
    /// An outcome not saved for `cause`, described by `detail`.
    pub fn new(cause: AuditFault, detail: impl Into<String>) -> Self {
        UnsavedOutcome {
            cause,
            detail: detail.into(),
        }
    }
}

/// Why a vault's writes are refused, or were when it was last written to: its
/// audit history cannot take a record. Its reads are not affected.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditTrouble {
    /// Why the history cannot take a record.
    pub cause: AuditFault,
    /// What the host met, in words, for a person reading a message or a log.
    /// Clients never match on it.
    pub detail: String,
    /// What makes the history usable again, in words.
    pub remedy: String,
}

impl AuditTrouble {
    /// A history that refuses for `cause`, described by `detail` and
    /// corrected by `remedy`.
    pub fn new(cause: AuditFault, detail: impl Into<String>, remedy: impl Into<String>) -> Self {
        AuditTrouble {
            cause,
            detail: detail.into(),
            remedy: remedy.into(),
        }
    }
}

/// What a `vault set` request for audit settings carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct VaultSetAuditParams {
    /// The registration whose settings change.
    pub name: RegistrationTarget,
    /// What to do with the detail level. It affects later records only.
    pub detail: VaultReplace<AuditDetail>,
    /// What to do with the age limit. `clear` keeps records forever.
    pub max_age_days: VaultChange<AuditMaxAge>,
}

impl VaultSetAuditParams {
    /// A request that changes nothing about `name`.
    pub const fn selected(name: RegistrationTarget) -> Self {
        VaultSetAuditParams {
            name,
            detail: VaultReplace::keep(),
            max_age_days: VaultChange::keep(),
        }
    }

    /// The request doing `detail` to the detail level.
    #[must_use]
    pub fn with_detail(mut self, detail: VaultReplace<AuditDetail>) -> Self {
        self.detail = detail;
        self
    }

    /// The request doing `max_age_days` to the age limit.
    #[must_use]
    pub fn with_max_age_days(mut self, max_age_days: VaultChange<AuditMaxAge>) -> Self {
        self.max_age_days = max_age_days;
        self
    }
}

/// What a `vault set` request for audit settings answers with.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct VaultSetAuditReport {
    /// The registration, which the change leaves as it was.
    pub registration: Registration,
    /// The settings now in force.
    pub audit: AuditSettings,
    /// The mark of this change, where the history could not take it. Absent
    /// where it was saved, and where there was none to save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsaved_mark: Option<UnsavedMark>,
}

impl VaultSetAuditReport {
    /// `registration` under the settings `audit`, with the mark the history
    /// could not take, if there is one.
    pub const fn new(
        registration: Registration,
        audit: AuditSettings,
        unsaved_mark: Option<UnsavedMark>,
    ) -> Self {
        VaultSetAuditReport {
            registration,
            audit,
            unsaved_mark,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **No accepted identifier can leave the directory it names a child
    /// of**, and none has a second spelling.
    #[test]
    fn an_identifier_is_one_safe_path_component() {
        let digits = "00112233445566778899aabbccddeeff";
        let id = HistoryId::new(digits).unwrap();
        assert_eq!(id.as_str(), digits);
        assert_eq!(HistoryId::from_bytes(id.to_bytes()), id);
        for refused in [
            "",
            ".",
            "..",
            "../../../../../../../../etc/xx",
            "0011223344556677/899aabbccddeeff",
            "00112233445566778899AABBCCDDEEFF",
            "00112233445566778899aabbccddeef",
            "00112233445566778899aabbccddeeff0",
            "00112233445566778899aabbccddeef\0",
            " 0112233445566778899aabbccddeeff",
        ] {
            assert_eq!(HistoryId::new(refused), Err(IllegalAuditId), "{refused:?}");
            assert!(serde_json::from_value::<RecordId>(refused.into()).is_err());
        }
    }

    #[test]
    fn an_age_limit_is_a_whole_number_of_days_in_range() {
        for days in [1, 365, 36_500] {
            assert_eq!(i64::from(AuditMaxAge::new(days).unwrap().days()), days);
        }
        for refused in [i64::MIN, -1, 0, 36_501, 65_537, i64::MAX] {
            assert_eq!(AuditMaxAge::new(refused), Err(IllegalAuditMaxAge));
        }
        assert!(serde_json::from_str::<AuditMaxAge>("1.5").is_err());
        assert!(serde_json::from_str::<AuditMaxAge>("0").is_err());
    }

    /// The default is the private one, and each word is the wire's own.
    #[test]
    fn metadata_and_no_limit_are_the_defaults() {
        assert_eq!(
            serde_json::to_value(AuditSettings::default()).unwrap(),
            serde_json::json!({"detail": "metadata", "max_age_days": null, "history": null})
        );
        for level in AuditDetail::ALL {
            assert_eq!(serde_json::to_value(level).unwrap(), level.as_str());
            assert_eq!(AuditDetail::parse(level.as_str()), Some(level));
        }
        for fault in AuditFault::ALL {
            assert_eq!(serde_json::to_value(fault).unwrap(), fault.as_str());
        }
        assert_eq!(AuditDetail::parse("Full"), None);
    }
}
