//! An approval: the short value that stands for the exact plan behind one
//! review, and how much an answer to a write holds.
//!
//! **The text is the value.** An approval crosses as one opaque string,
//! `a<version>_<base64url>`, which is safe in JSON, a shell and a URL and never
//! starts with a dash. A caller sends back the string it was given, so the
//! string is what is held and compared.
//!
//! **A string of another version is still an approval.** A build that reads
//! one it does not write cannot say what it stands for, so it holds the text
//! and answers no digest, and the approval matches no plan. A string with no
//! such shape is no approval, and is refused where the request is read.
//!
//! **This version holds** 16 random bytes, so that no two previews give the
//! same approval, the 32 bytes of a SHA-256 digest, and, where the plan needed
//! the host's clock, the local reading it took, to the millisecond and with its
//! offset, in 9 bytes. The wire hashes nothing: what the digest covers is the
//! host's to say.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::base64url;

/// The version of the approvals this build writes.
const VERSION: &str = "1";
const RANDOM_BYTES: usize = 16;
const DIGEST_BYTES: usize = 32;
const TIME_BYTES: usize = 9;

/// The milliseconds of the years 0 to 9999, which are 3,652,425 days.
const MILLISECONDS_COVERED: u64 = 3_652_425 * 24 * 60 * 60 * 1_000;
/// The minutes a stated offset stays under.
const MINUTES_IN_A_DAY: u16 = 24 * 60;

/// How much an answer to a write holds, a refusal included.
///
/// On the wire a form is the flat string itself: `"full"`, `"short"`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerForm {
    /// The whole resolved plan, with its forecast or what became of it.
    #[default]
    Full,
    /// A preview answers with a review, and a write that lands with what it
    /// wrote. A review leaves out the note text the request sent. An operation that
    /// did not resolve is given back whole.
    Short,
}

/// Stands for one preview's exact plan and warnings. Send it back with the
/// same request to write that plan and nothing else.
///
/// On the wire an approval is one opaque string of at most 80 characters.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Approval(String);

impl Approval {
    /// The most characters an approval has.
    pub const MAX_LENGTH: usize = 80;

    /// The approval of the plan `digest` was taken over, made unlike every
    /// other by `random`, whose plan read `time` from the host's clock.
    pub fn of(
        random: [u8; RANDOM_BYTES],
        digest: [u8; DIGEST_BYTES],
        time: Option<ApprovedTime>,
    ) -> Self {
        let mut bytes = Vec::with_capacity(RANDOM_BYTES + DIGEST_BYTES + TIME_BYTES);
        bytes.extend_from_slice(&random);
        bytes.extend_from_slice(&digest);
        if let Some(time) = time {
            bytes.extend_from_slice(&time.to_bytes());
        }
        Approval(format!("a{VERSION}_{}", base64url::encode(&bytes)))
    }

    /// The approval `text` spells, or the reason it spells none.
    pub fn new(text: impl AsRef<str>) -> Result<Self, IllegalApproval> {
        let text = text.as_ref();
        let approval = Approval(text.to_string());
        let (version, payload) = approval.split().ok_or(IllegalApproval)?;
        let numbered = version.bytes().all(|byte| byte.is_ascii_digit())
            && !version.is_empty()
            && !version.starts_with('0');
        let spelled = !payload.is_empty()
            && payload
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        let ours_reads = version != VERSION || read(payload).is_some();
        (text.len() <= Self::MAX_LENGTH && numbered && spelled && ours_reads)
            .then_some(approval)
            .ok_or(IllegalApproval)
    }

    /// The approval as the string it is.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The digest this approval stands for its plan by, or `None` for one of
    /// a version this build does not write, which matches no plan.
    pub fn digest(&self) -> Option<[u8; DIGEST_BYTES]> {
        self.ours().map(|(digest, _)| digest)
    }

    /// What the preview read from the host's clock, where its plan needed it.
    pub fn time(&self) -> Option<ApprovedTime> {
        self.ours().and_then(|(_, time)| time)
    }

    fn ours(&self) -> Option<Held> {
        let (version, payload) = self.split()?;
        (version == VERSION).then(|| read(payload)).flatten()
    }

    fn split(&self) -> Option<(&str, &str)> {
        self.0.strip_prefix('a')?.split_once('_')
    }
}

type Held = ([u8; DIGEST_BYTES], Option<ApprovedTime>);

/// What the payload of an approval of this version holds.
fn read(payload: &str) -> Option<Held> {
    let bytes = base64url::decode(payload).ok()?;
    let (_, rest) = bytes.split_at_checked(RANDOM_BYTES)?;
    let (digest, time) = rest.split_at_checked(DIGEST_BYTES)?;
    let time = match time {
        [] => None,
        time => Some(ApprovedTime::from_bytes(time.try_into().ok()?)?),
    };
    Some((digest.try_into().ok()?, time))
}

impl fmt::Display for Approval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Approval {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Approval::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl JsonSchema for Approval {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Approval")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::Approval")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "The approval a preview answered, unchanged.",
            "pattern": "^a[1-9][0-9]*_[A-Za-z0-9_-]+$",
            "maxLength": Self::MAX_LENGTH,
        })
    }
}

/// A string that is not an approval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IllegalApproval;

impl fmt::Display for IllegalApproval {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .write_str("this is not an approval: send the `approval` a preview answered, unchanged")
    }
}

impl std::error::Error for IllegalApproval {}

/// A local time to the millisecond, and the offset it was read at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApprovedTime {
    local_milliseconds: u64,
    offset_minutes: i16,
}

impl ApprovedTime {
    /// The local time `local_milliseconds` after the start of the year 0, at
    /// `offset_minutes` from UTC; `None` past the year 9999, or at an offset of
    /// a day or more.
    pub const fn new(local_milliseconds: u64, offset_minutes: i16) -> Option<Self> {
        if local_milliseconds < MILLISECONDS_COVERED
            && offset_minutes.unsigned_abs() < MINUTES_IN_A_DAY
        {
            Some(ApprovedTime {
                local_milliseconds,
                offset_minutes,
            })
        } else {
            None
        }
    }

    /// Milliseconds since the start of the year 0, as the local clock counts
    /// them.
    pub const fn local_milliseconds(self) -> u64 {
        self.local_milliseconds
    }

    /// Minutes east of UTC.
    pub const fn offset_minutes(self) -> i16 {
        self.offset_minutes
    }

    fn to_bytes(self) -> [u8; TIME_BYTES] {
        let mut bytes = [0; TIME_BYTES];
        // Seven bytes hold every millisecond covered.
        bytes[..7].copy_from_slice(&self.local_milliseconds.to_be_bytes()[1..]);
        bytes[7..].copy_from_slice(&self.offset_minutes.to_be_bytes());
        bytes
    }

    fn from_bytes(bytes: [u8; TIME_BYTES]) -> Option<Self> {
        let mut milliseconds = [0; 8];
        milliseconds[1..].copy_from_slice(&bytes[..7]);
        ApprovedTime::new(
            u64::from_be_bytes(milliseconds),
            i16::from_be_bytes([bytes[7], bytes[8]]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_time() -> ApprovedTime {
        ApprovedTime::new(63_934_567_890_123, -330).expect("a time in the years covered")
    }

    /// **An approval gives back its digest and its time exactly**, to the
    /// millisecond and with the offset, and fits its bound in characters a URL
    /// and a shell take as they are.
    #[test]
    fn an_approval_reads_back_whole_within_its_bound() {
        let last = ApprovedTime::new(MILLISECONDS_COVERED - 1, 1_439).expect("the last covered");
        for time in [None, Some(a_time()), Some(last)] {
            let approval = Approval::of([0xff; 16], [0xfb; 32], time);
            assert!(approval.as_str().len() <= Approval::MAX_LENGTH);
            assert!(
                approval
                    .as_str()
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            );
            let read = Approval::new(approval.as_str()).expect("its own text reads");
            assert_eq!(read, approval);
            assert_eq!(read.digest(), Some([0xfb; 32]));
            assert_eq!(read.time(), time);
        }
    }

    /// **The random number alone sets two approvals of one plan apart.**
    #[test]
    fn two_previews_of_one_plan_give_two_approvals_of_one_digest() {
        let [first, second] = [[1; 16], [2; 16]].map(|random| Approval::of(random, [7; 32], None));
        assert_ne!(first, second);
        assert_eq!(first.digest(), second.digest());
    }

    /// **Another version's approval is held and stands for no plan here**, and
    /// a string of no such shape is no approval.
    #[test]
    fn another_version_matches_nothing_and_other_text_is_refused() {
        let foreign = Approval::new("a2_AAAA").expect("another version's approval");
        assert_eq!(foreign.as_str(), "a2_AAAA");
        assert_eq!((foreign.digest(), foreign.time()), (None, None));

        let whole = Approval::of([1; 16], [2; 32], Some(a_time()));
        let cut = &whole.as_str()[..whole.as_str().len() - 1];
        let past_the_years = {
            let mut bytes = vec![0; RANDOM_BYTES + DIGEST_BYTES];
            bytes.extend_from_slice(&[0xff; 7]);
            bytes.extend_from_slice(&[0, 0]);
            format!("a1_{}", base64url::encode(&bytes))
        };
        let long = format!("a2_{}", "A".repeat(Approval::MAX_LENGTH));
        for text in [
            "",
            "yes",
            "a",
            "a1",
            "a1_",
            "a0_AAAA",
            "a01_AAAA",
            "a_AAAA",
            "a2_AA=",
            "a2_A A",
            "1_AAAA",
            "a1_AAAA",
            cut,
            &past_the_years,
            &long,
        ] {
            assert_eq!(Approval::new(text), Err(IllegalApproval), "{text:?}");
        }
    }

    #[test]
    fn a_time_past_the_years_covered_or_a_day_from_utc_is_none() {
        assert_eq!(ApprovedTime::new(MILLISECONDS_COVERED, 0), None);
        assert_eq!(ApprovedTime::new(0, 1_440), None);
        assert_eq!(ApprovedTime::new(0, -1_440), None);
    }
}
