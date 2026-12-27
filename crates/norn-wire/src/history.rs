//! `norn audit` and `norn audit export`: the records and marks of one audit
//! history (`docs/audit.md`, "Reading the history").
//!
//! **One selection, read two ways.** A list pages it newest first and an
//! export writes it oldest first. Both take an [`AuditSelection`] and both
//! show an [`AuditEntry`] the same way, so a line of an export is the entry a
//! list shows, with every target and the whole text.
//!
//! **A word is shown as it is stored.** A command, an outcome, a kind of mark
//! or a reason this build does not know came from a later build. It is a
//! plain string here, so it is passed on and never refused. What a request
//! filters by is closed: [`AuditOutcome`].
//!
//! **A list never carries text.** [`AuditRecord::holds_text`] says that the
//! history holds some. The text itself stands in [`AuditTarget::before`] and
//! [`AuditTarget::after`], which only an answer that names one record and an
//! export fill.
//!
//! **Every time is one instant.** What an answer says is a [`UtcTime`], which
//! an [`AuditMoment`] reads back. A moment written without an offset is the
//! host's local time, and only the host can say which instant that is.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use crate::address::{VaultAddress, VaultRoot};
use crate::approval::Approval;
use crate::audit::{AuditDetail, AuditFault, AuditMaxAge, HistoryId, RecordId};
use crate::calendar::{CalendarDay, WrittenDate};
use crate::cursor::Cursor;
use crate::document::DocumentPath;
use crate::name::VaultName;
use crate::{ContentHash, RootIdentity, ValueMap};

// ---- what a request selects --------------------------------------------

/// An outcome a request filters by.
///
/// On the wire an outcome is the flat string itself: `"complete"`,
/// `"pending"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditOutcome {
    /// Every target was written or already stood as planned, and at least one
    /// was written.
    Complete,
    /// Every target already stood as planned.
    Unchanged,
    /// A check refused the plan, and no target was written.
    Refused,
    /// Norn stopped before it wrote any target.
    Failed,
    /// Norn stopped part-way and knows which targets it wrote.
    Interrupted,
    /// Norn cannot say what it wrote.
    Unknown,
    /// The change has no saved outcome yet.
    Pending,
}

impl AuditOutcome {
    /// Every outcome, in declaration order.
    pub const ALL: [AuditOutcome; 7] = [
        AuditOutcome::Complete,
        AuditOutcome::Unchanged,
        AuditOutcome::Refused,
        AuditOutcome::Failed,
        AuditOutcome::Interrupted,
        AuditOutcome::Unknown,
        AuditOutcome::Pending,
    ];

    /// The outcome as the string it is on the wire and in a history.
    pub const fn as_str(self) -> &'static str {
        match self {
            AuditOutcome::Complete => "complete",
            AuditOutcome::Unchanged => "unchanged",
            AuditOutcome::Refused => "refused",
            AuditOutcome::Failed => "failed",
            AuditOutcome::Interrupted => "interrupted",
            AuditOutcome::Unknown => "unknown",
            AuditOutcome::Pending => "pending",
        }
    }

    /// The outcome `text` spells, if it spells one.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|outcome| outcome.as_str() == text)
    }
}

/// A day or a time a request bounds a history by, as it was written.
///
/// On the wire a moment is that string: `"2026-12-21"`,
/// `"2026-12-21T10:30"`, `"2026-12-21T10:30:05.250+01:00"`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct AuditMoment(String);

/// A text that is neither a day nor a time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IllegalMoment {
    given: String,
}

impl fmt::Display for IllegalMoment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} is neither a day nor a time: write a real day as 2026-12-21, or a time as \
             2026-12-21T10:30 with an optional offset such as Z or +01:00",
            self.given
        )
    }
}

impl std::error::Error for IllegalMoment {}

/// What an [`AuditMoment`] says.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MomentRead {
    /// A whole day, where the host runs.
    Day(CalendarDay),
    /// A time where the host runs: the day, and the milliseconds into it.
    Local(CalendarDay, u32),
    /// One instant, in milliseconds from the Unix epoch.
    Instant(i64),
}

impl AuditMoment {
    /// The moment `text` spells, or the reason it spells none.
    pub fn new(text: impl Into<String>) -> Result<Self, IllegalMoment> {
        let text = text.into();
        match read_moment(&text) {
            Some(_) => Ok(AuditMoment(text)),
            None => Err(IllegalMoment { given: text }),
        }
    }

    /// The moment as it was written.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// What the moment says.
    pub fn read(&self) -> MomentRead {
        read_moment(&self.0).expect("the constructor read this moment")
    }
}

fn read_moment(text: &str) -> Option<MomentRead> {
    let day = text.get(..10)?.parse::<CalendarDay>().ok()?;
    if text.len() == 10 {
        return Some(MomentRead::Day(day));
    }
    // It is held to the one grammar of a written date, which drops a
    // fraction of a second and trims spaces. Neither is so here.
    if text.ends_with(char::is_whitespace) {
        return None;
    }
    let written = WrittenDate::read(text)?;
    let milliseconds = text.split_once('.').map_or(0, |(_, fraction)| {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).take(3);
        digits
            .chain(std::iter::repeat(b'0'))
            .take(3)
            .fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0'))
    });
    let instant = written.seconds() * 1000 + milliseconds;
    Some(match written.offset_minutes() {
        Some(_) => MomentRead::Instant(instant),
        None => MomentRead::Local(day, u32::try_from(instant.rem_euclid(DAY_MS)).ok()?),
    })
}

impl<'de> Deserialize<'de> for AuditMoment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        AuditMoment::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl JsonSchema for AuditMoment {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("AuditMoment")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::AuditMoment")
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^[0-9]{4}-[0-9]{2}-[0-9]{2}([Tt ][0-9]{2}:[0-9]{2}.*)?$",
        })
    }
}

/// Which history a request reads, and which of its records and marks.
///
/// Different filters must all match. A gap mark and a recovery mark are
/// selected wherever the time range includes them, whatever the other filters
/// are.
#[derive(Clone, Debug, Default, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditSelection {
    /// The registered vault whose history is read. Give this or `history`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vault: Option<VaultAddress>,
    /// The archive to read in place of a registered vault.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryId>,
    /// The earliest start of a record, or time of a mark. A day begins at its
    /// first moment. Without an offset it is in the host's time zone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<AuditMoment>,
    /// The latest, on the same terms. A day includes all of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<AuditMoment>,
    /// A target's path, its path before a move, the own path of a schema
    /// outside the vault, or a folder above any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// One record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<RecordId>,
    /// Any of these outcomes. Empty for all.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub outcomes: Vec<AuditOutcome>,
}

/// [`AuditSelection`] as it arrives, before it is known to name one history.
#[derive(Deserialize)]
struct SelectionFields {
    #[serde(default)]
    vault: Option<VaultAddress>,
    #[serde(default)]
    history: Option<HistoryId>,
    #[serde(default)]
    since: Option<AuditMoment>,
    #[serde(default)]
    until: Option<AuditMoment>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    record: Option<RecordId>,
    #[serde(default)]
    outcomes: Vec<AuditOutcome>,
}

impl<'de> Deserialize<'de> for AuditSelection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let given = SelectionFields::deserialize(deserializer)?;
        if given.vault.is_some() == given.history.is_some() {
            return Err(D::Error::custom("give exactly one of `vault` or `history`"));
        }
        if given.path.as_deref() == Some("") {
            return Err(D::Error::custom("`path` names no file and no folder"));
        }
        Ok(AuditSelection {
            vault: given.vault,
            history: given.history,
            since: given.since,
            until: given.until,
            path: given.path,
            record: given.record,
            outcomes: given.outcomes,
        })
    }
}

impl AuditSelection {
    /// Everything in the history of the registered vault `vault`.
    pub fn of_vault(vault: VaultAddress) -> Self {
        AuditSelection {
            vault: Some(vault),
            ..AuditSelection::default()
        }
    }

    /// Everything in the archive `history`.
    pub fn of_archive(history: HistoryId) -> Self {
        AuditSelection {
            history: Some(history),
            ..AuditSelection::default()
        }
    }
}

/// What an `audit` request carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditParams {
    #[serde(flatten)]
    pub selection: AuditSelection,
    /// How many records and marks a page holds, from 1 to 1024. 100 where
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// The `next` of the page before this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Cursor>,
}

impl AuditParams {
    /// A request for the first page of `selection`.
    pub const fn new(selection: AuditSelection) -> Self {
        AuditParams {
            selection,
            limit: None,
            after: None,
        }
    }

    /// The request bounded at `limit` records and marks.
    #[must_use]
    pub const fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The request for what follows `after`.
    #[must_use]
    pub fn with_after(mut self, after: Cursor) -> Self {
        self.after = Some(after);
        self
    }
}

// ---- what an answer shows ----------------------------------------------

/// What an `audit` request answers with: one page, newest first, in the
/// history's own order.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditReport {
    /// The history read. `null` for a vault that has none yet, because Norn
    /// has recorded no change to it.
    pub history: Option<HistoryId>,
    /// The records and marks.
    pub entries: Vec<AuditEntry>,
    /// What the next page is asked for after. Absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Cursor>,
}

impl AuditReport {
    /// The page `entries` of `history`, followed by what comes after `next`.
    pub const fn new(
        history: Option<HistoryId>,
        entries: Vec<AuditEntry>,
        next: Option<Cursor>,
    ) -> Self {
        AuditReport {
            history,
            entries,
            next,
        }
    }
}

/// One entry of an audit history.
///
/// On the wire it is an object tagged `type`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditEntry {
    /// One request to change the vault.
    Record(Box<AuditRecord>),
    /// Something that happened to the history and is no change.
    Mark(AuditMark),
}

impl AuditEntry {
    /// The entry's place in the history's order.
    pub fn position(&self) -> u64 {
        match self {
            AuditEntry::Record(record) => record.position,
            AuditEntry::Mark(mark) => mark.position,
        }
    }
}

/// Something that happened to a history and is no change to its vault.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditMark {
    /// Its place in the history's order. It is never used again.
    pub position: u64,
    /// When it was saved.
    pub at: UtcTime,
    /// What it is, as stored: `gap`, `root`, `settings`, `recovery`, or a
    /// word of a later build.
    pub mark: String,
    /// What it says, as stored.
    pub facts: ValueMap,
}

impl AuditMark {
    /// The mark `mark` at `position`, saved at `at`, which says `facts`.
    pub fn new(position: u64, at: UtcTime, mark: impl Into<String>, facts: ValueMap) -> Self {
        AuditMark {
            position,
            at,
            mark: mark.into(),
            facts,
        }
    }
}

/// The record of one request to change a vault.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditRecord {
    /// Which record.
    pub id: RecordId,
    /// Its place in the history's order. It is never used again.
    pub position: u64,
    /// When the change started, by the host's clock.
    pub started: UtcTime,
    /// When it ended. Absent while it is `pending`, and where the host stopped
    /// before it saved the outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<UtcTime>,
    /// The command that asked for it, as stored.
    pub command: String,
    /// Whether it was forced.
    pub forced: bool,
    /// The approval the request carried. The time that an approval can hold is
    /// left out, so this can be the beginning of the one that was sent. Absent
    /// where the request carried none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    /// What it came to, as stored.
    pub outcome: String,
    /// Why it did not complete, as stored: a `kind`, and where it was met.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<ValueMap>,
    /// When Norn looked at the targets of a change whose outcome a stopped
    /// host had not saved. What it saw is each target's `observed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled: Option<UtcTime>,
    /// The identity of the directory the vault's root was.
    pub root: RootIdentity,
    /// The Norn build that made the change.
    pub build: String,
    /// How much the record stores.
    pub detail: AuditDetail,
    /// How many findings a repair skipped, by reason.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped: BTreeMap<String, u64>,
    /// The folders it made. A list shows at most 20, a named record all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders_made: Vec<String>,
    /// The emptied folders it removed, shown as `folders_made` is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders_removed: Vec<String>,
    /// Whether the history holds the text of a target. A list never carries
    /// it: name the record to read it.
    pub holds_text: bool,
    /// How many targets the change has. More than `targets` holds means that
    /// the rest are left out here. An export holds them all.
    pub target_count: u64,
    /// The targets, in the order of the plan.
    // Last, so an export can write them one at a time.
    pub targets: Vec<AuditTarget>,
}

impl AuditRecord {
    /// The record `id` at `position` of a change that `command` asked for at
    /// `started` and that came to `outcome`. The caller fills in what else is
    /// known.
    pub fn new(
        id: RecordId,
        (position, started): (u64, UtcTime),
        command: impl Into<String>,
        outcome: impl Into<String>,
        (root, build, detail): (RootIdentity, String, AuditDetail),
    ) -> Self {
        AuditRecord {
            id,
            position,
            started,
            ended: None,
            command: command.into(),
            forced: false,
            approval: None,
            outcome: outcome.into(),
            cause: None,
            settled: None,
            root,
            build,
            detail,
            skipped: BTreeMap::new(),
            folders_made: Vec::new(),
            folders_removed: Vec::new(),
            holds_text: false,
            target_count: 0,
            targets: Vec::new(),
        }
    }
}

/// One file of a change.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditTarget {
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
    /// The names of the changed fields.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// The hash of the whole file before. Absent where none stood.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_hash: Option<ContentHash>,
    /// The hash of the whole file as planned. Absent where none was to stand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_hash: Option<ContentHash>,
    /// What it came to, as stored: `wrote`, `already`, `not_written` or
    /// `unknown`. Absent while the record is `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// What it held when the record was settled, as stored: `planned`,
    /// `earlier`, `other`, `absent` or `unreadable`. It does not say who wrote
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
    /// The file's text before. Absent where the record holds none, and always
    /// in a list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<AuditText>,
    /// The file's text as planned, on the same terms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<AuditText>,
}

impl AuditTarget {
    /// The target `path`, changed by `change`. The caller fills in what else
    /// is known.
    pub fn new(path: DocumentPath, change: impl Into<String>) -> Self {
        AuditTarget {
            path,
            outside_path: None,
            earlier_path: None,
            change: change.into(),
            fields: Vec::new(),
            before_hash: None,
            after_hash: None,
            result: None,
            observed: None,
            before: None,
            after: None,
        }
    }
}

/// The stored text of one file, or its beginning.
///
/// On the wire it is a plain object: `{"text":"# Plan\n","byte_length":7}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditText {
    /// The text, as `encoding` says.
    pub text: String,
    /// How many bytes the whole file had. More than `text` holds means that
    /// the rest is left out here. An export holds it all.
    pub byte_length: u64,
    /// How `text` is written, where the file is not UTF-8. Absent where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<AuditTextEncoding>,
}

/// How a text that is not UTF-8 is written.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditTextEncoding {
    /// The bytes, in padded base64.
    Base64,
}

impl AuditText {
    /// The first bytes `head` of a file of `byte_length` bytes. A character
    /// the head cuts in two is left out.
    pub fn head(head: &[u8], byte_length: u64) -> Self {
        let cut = (head.len() as u64) < byte_length;
        let (text, encoding) = match std::str::from_utf8(head) {
            Ok(text) => (text.to_owned(), None),
            Err(error) if cut && error.error_len().is_none() => {
                let whole = &head[..error.valid_up_to()];
                (String::from_utf8_lossy(whole).into_owned(), None)
            }
            Err(_) => (base64(head), Some(AuditTextEncoding::Base64)),
        };
        AuditText {
            text,
            byte_length,
            encoding,
        }
    }

    /// Whether the file had bytes this text does not hold.
    pub fn is_truncated(&self) -> bool {
        let held = match self.encoding {
            None => self.text.len(),
            Some(AuditTextEncoding::Base64) => {
                self.text.len() / 4 * 3 - self.text.bytes().rev().take_while(|b| *b == b'=').count()
            }
        };
        (held as u64) < self.byte_length
    }
}

/// `bytes` in padded base64 (RFC 4648, section 4).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = (0..3).fold(0_usize, |bits, at| {
            bits << 8 | usize::from(group.get(at).copied().unwrap_or(0))
        });
        for at in 0..4 {
            text.push(if at <= group.len() {
                char::from(ALPHABET[bits >> (18 - 6 * at) & 63])
            } else {
                '='
            });
        }
    }
    text
}

const DAY_MS: i64 = 86_400_000;

/// One instant, in milliseconds from the Unix epoch.
///
/// On the wire it is a UTC date and time, `"2026-12-21T10:30:05.250Z"`, which
/// a request can bound a history by. A year past 9999 or before 0 has a sign
/// and more digits.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct UtcTime(i64);

impl UtcTime {
    /// The instant `milliseconds` from the Unix epoch.
    pub const fn from_unix_ms(milliseconds: i64) -> Self {
        UtcTime(milliseconds)
    }

    /// The milliseconds from the Unix epoch.
    pub const fn unix_ms(self) -> i64 {
        self.0
    }

    fn parse(text: &str) -> Option<Self> {
        let (date, clock) = text.strip_suffix('Z')?.split_once('T')?;
        let (sign, date) = match date.as_bytes().first()? {
            b'-' => (-1, &date[1..]),
            b'+' => (1, &date[1..]),
            _ => (1, date),
        };
        let mut parts = date.split('-').map(|part| part.parse::<i64>().ok());
        let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
        let clock = WrittenDate::read(&format!("1970-01-01T{clock}Z"))
            .filter(|_| parts.next().is_none())?;
        let thousandths: i64 = text.split_once('.')?.1.strip_suffix('Z')?.parse().ok()?;
        let days = crate::calendar::days_from_civil(sign * year, month, day);
        // Wider than the answer: the first day it can name starts before it.
        let milliseconds = i128::from(days) * i128::from(DAY_MS)
            + i128::from(clock.seconds() * 1000 + thousandths);
        let read = UtcTime(i64::try_from(milliseconds).ok()?);
        (read.to_string() == text).then_some(read)
    }
}

impl fmt::Display for UtcTime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (days, rest) = (self.0.div_euclid(DAY_MS), self.0.rem_euclid(DAY_MS));
        let (year, month, day) = crate::calendar::civil_from_days(days);
        match year {
            0..=9999 => write!(formatter, "{year:04}")?,
            _ => write!(formatter, "{year:+07}")?,
        }
        write!(
            formatter,
            "-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
            rest / 3_600_000,
            rest / 60_000 % 60,
            rest / 1000 % 60,
            rest % 1000
        )
    }
}

impl Serialize for UtcTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for UtcTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        UtcTime::parse(&text).ok_or_else(|| D::Error::custom(format!("{text:?} is no UTC time")))
    }
}

impl JsonSchema for UtcTime {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("UtcTime")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::UtcTime")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "One instant as a UTC date and time with milliseconds.",
        })
    }
}

// ---- export ------------------------------------------------------------

/// What an `audit_export` request carries: a selection to begin with, or the
/// place an earlier answer ended at.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditExportParams {
    /// Begin an export of what this selects now.
    Begin(AuditSelection),
    /// Go on from this place.
    Resume(Box<AuditExportPlace>),
}

/// One part of an export.
///
/// The text of every part, one after another, is the whole export: JSON
/// Lines, which a part can end in the middle of.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditExportReport {
    /// The text of this part.
    pub text: String,
    /// How many records and marks are written whole so far.
    pub entries: u64,
    /// Where the next part begins. Absent once the export is complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Box<AuditExportPlace>>,
}

impl AuditExportReport {
    /// The part `text`, which ends with `entries` written and goes on at
    /// `next`.
    pub fn new(text: String, entries: u64, next: Option<AuditExportPlace>) -> Self {
        AuditExportReport {
            text,
            entries,
            next: next.map(Box::new),
        }
    }
}

/// Where an export stands, and the selection it fixed when it began.
///
/// The host keeps nothing of an export between two parts, so a client that
/// stops leaves nothing behind. A client passes this back unchanged.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct AuditExportPlace {
    /// The history read, whoever names it by now.
    pub history: HistoryId,
    /// The bounds of the time range, in milliseconds from the Unix epoch.
    pub range: (i64, i64),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<RecordId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<AuditOutcome>,
    /// The start a finished record needs to be within the age limit, as the
    /// limit stood when the export began. `null` where there was none.
    pub kept_since: Option<i64>,
    /// The place in the history's order of the last entry the export selected,
    /// and 0 where it selected none.
    pub last: i64,
    /// What tells that entry from another that takes its place, as one can
    /// once a backup of the history is put back.
    pub last_entry: Option<String>,
    /// The records that were pending then and are selected. Each is written
    /// as it stands when the export reaches it.
    pub awaited: Vec<i64>,
    /// The records that were pending then and are not selected, whatever they
    /// came to since.
    pub passed_over: Vec<i64>,
    /// How many records and marks the export selected.
    pub selected: u64,
    /// How many of them are written whole.
    pub written: u64,
    /// The place in the order of the last one written.
    pub after: i64,
    /// Where the line being written stands, or `null` between two lines.
    pub within: Option<AuditExportLine>,
}

/// Where the line of one record stands.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct AuditExportLine {
    /// The record's place in the history's order.
    pub position: i64,
    /// What told the record from any other, and from itself in another state,
    /// when the line began.
    pub entry: String,
    /// The target to go on with, by its place in the plan.
    pub target: u64,
}

/// The first line of an export: which history it is of, and what was
/// selected.
///
/// On the wire it is an object tagged `type`: `{"type":"export",…}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename = "export")]
#[non_exhaustive]
pub struct AuditExportHeader {
    /// The version of this line format.
    pub version: u32,
    /// The history. `null` for a vault that has none yet.
    pub history: Option<HistoryId>,
    /// The vault's name, or the last name the archive's vault had.
    pub vault: VaultName,
    /// The vault's root, on the same terms.
    pub root: VaultRoot,
    /// Whether no registration named the history.
    pub archived: bool,
    /// When the export began.
    pub exported: UtcTime,
    /// How many days the history keeps a record. `null` keeps them forever.
    pub max_age_days: Option<AuditMaxAge>,
    /// What was selected.
    pub selection: AuditExported,
}

/// What an export selected, with every filter that was given.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct AuditExported {
    /// The first instant of the time range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<UtcTime>,
    /// The last instant of the time range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<UtcTime>,
    /// The path or folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<RecordId>,
    /// The outcomes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<AuditOutcome>,
}

impl AuditExportHeader {
    /// The version of the lines this build writes.
    pub const VERSION: u32 = 1;

    /// The header of an export of `history`, the history of the vault `vault`
    /// at `root`, begun at `exported`.
    pub fn new(
        history: Option<HistoryId>,
        (vault, root): (VaultName, VaultRoot),
        archived: bool,
        exported: UtcTime,
        max_age_days: Option<AuditMaxAge>,
        selection: AuditExported,
    ) -> Self {
        AuditExportHeader {
            version: Self::VERSION,
            history,
            vault,
            root,
            archived,
            exported,
            max_age_days,
            selection,
        }
    }
}

/// The last line of an export. One without it is incomplete.
///
/// On the wire it is an object tagged `type`: `{"type":"end","entries":3}`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "type", rename = "end")]
#[non_exhaustive]
pub struct AuditExportEnd {
    /// How many records and marks the export holds.
    pub entries: u64,
}

impl AuditExportEnd {
    /// The end of an export of `entries` records and marks.
    pub const fn new(entries: u64) -> Self {
        AuditExportEnd { entries }
    }
}

// ---- refusals ----------------------------------------------------------

/// Why a history was not read.
///
/// On the wire a reason is an object tagged `kind`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AuditReadRefusal {
    /// No archive has this ID. One that was purged is among these.
    #[non_exhaustive]
    Unknown {
        /// The ID, echoed back.
        history: HistoryId,
    },
    /// Registered vaults use this history, so it is read by a vault's name.
    #[non_exhaustive]
    Live {
        /// The ID, echoed back.
        history: HistoryId,
        /// The vaults.
        vaults: Vec<VaultName>,
    },
    /// The history refused.
    #[non_exhaustive]
    Unreadable {
        /// The vault whose history it is. Absent for an archive.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault: Option<VaultName>,
        /// The history. Absent where which one the vault has is not known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        history: Option<HistoryId>,
        /// Why.
        cause: AuditFault,
        /// What the host met, in words, for a person reading a message or a
        /// log. Clients never match on it.
        detail: String,
    },
    /// A record that an export had selected was gone before the export wrote
    /// it: the age limit deleted it, or a backup without it was put back.
    #[non_exhaustive]
    Expired {
        /// The history.
        history: HistoryId,
    },
}

impl AuditReadRefusal {
    /// No archive has the ID `history`.
    pub const fn unknown(history: HistoryId) -> Self {
        AuditReadRefusal::Unknown { history }
    }

    /// The registrations `vaults` name `history`.
    pub const fn live(history: HistoryId, vaults: Vec<VaultName>) -> Self {
        AuditReadRefusal::Live { history, vaults }
    }

    /// The history refused for `cause`, described by `detail`.
    pub fn unreadable(
        vault: Option<VaultName>,
        history: Option<HistoryId>,
        cause: AuditFault,
        detail: impl Into<String>,
    ) -> Self {
        AuditReadRefusal::Unreadable {
            vault,
            history,
            cause,
            detail: detail.into(),
        }
    }

    /// A selected record of `history` is gone.
    pub const fn expired(history: HistoryId) -> Self {
        AuditReadRefusal::Expired { history }
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
