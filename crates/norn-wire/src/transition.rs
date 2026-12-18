//! What a version change means to one registration: the direction of the
//! change, the ledger record `vault status` reports, and why an attach
//! withheld a registration across the change.
//!
//! **The direction is read from the package versions alone.** A build
//! identity is `<version>+<commit>[-dirty]` or `<version>+unknown`; two builds
//! of one version are the same version whatever their commits, so a rebuild of
//! a release is never an upgrade or a downgrade of it.

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::compatibility::{CheckFinding, Compatibility, PlannedWork, RegistrationCheck};
use crate::plan::root::RootIdentity;
use crate::{PollBackend, SchemaSource, VaultName, VaultRoot};

/// Whether a transition moves to a newer build, an older one, or neither.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionDirection {
    /// The current build's version is greater than the previous build's.
    Upgrade,
    /// The current build's version is less than the previous build's.
    Downgrade,
    /// Both builds carry one version; their commits may differ.
    SameVersion,
    /// Either identity does not carry a version that can be ordered.
    Unknown,
}

impl TransitionDirection {
    /// Compare the package versions of two build identities
    /// (`<version>+<commit>[-dirty]`, or `<version>+unknown`) as semantic
    /// versions: the part before the first `+` is the version,
    /// `MAJOR.MINOR.PATCH` with an optional `-pre` (semver 2.0 precedence: a
    /// pre-release is lower than its release; dot-separated identifiers,
    /// numeric ones compare numerically and rank below alphanumeric ones).
    /// Equal versions (commits may differ) are `SameVersion`; either
    /// unparsable is `Unknown`.
    pub fn between(previous: &str, current: &str) -> Self {
        let (Some(previous), Some(current)) = (Version::parse(previous), Version::parse(current))
        else {
            return TransitionDirection::Unknown;
        };
        match current.cmp(&previous) {
            Ordering::Greater => TransitionDirection::Upgrade,
            Ordering::Less => TransitionDirection::Downgrade,
            Ordering::Equal => TransitionDirection::SameVersion,
        }
    }

    /// The direction as the wire spells it.
    pub const fn as_str(self) -> &'static str {
        match self {
            TransitionDirection::Upgrade => "upgrade",
            TransitionDirection::Downgrade => "downgrade",
            TransitionDirection::SameVersion => "same_version",
            TransitionDirection::Unknown => "unknown",
        }
    }
}

/// One identifier of a pre-release: numeric ones rank below alphanumeric ones.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum PreIdentifier {
    Numeric(u64),
    Alphanumeric(String),
}

/// A parsed package version, ordered by semver 2.0 precedence.
#[derive(Debug, Eq, PartialEq)]
struct Version {
    core: (u64, u64, u64),
    pre: Vec<PreIdentifier>,
}

impl Version {
    /// The version a build identity carries, or `None` where it carries none
    /// this reads.
    fn parse(identity: &str) -> Option<Version> {
        let version = identity
            .split_once('+')
            .map_or(identity, |(version, _)| version);
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (version, None),
        };
        let mut parts = core.split('.');
        let core = (
            numeric(parts.next()?)?,
            numeric(parts.next()?)?,
            numeric(parts.next()?)?,
        );
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => pre
                .split('.')
                .map(|identifier| {
                    if identifier.is_empty()
                        || !identifier
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    {
                        return None;
                    }
                    Some(match numeric(identifier) {
                        Some(number) => PreIdentifier::Numeric(number),
                        None => PreIdentifier::Alphanumeric(identifier.to_owned()),
                    })
                })
                .collect::<Option<Vec<_>>>()?,
        };
        Some(Version { core, pre })
    }
}

/// An unsigned decimal number made only of digits.
fn numeric(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            // A release outranks any pre-release of the same core.
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// What one registration's transition ledger record says, as `vault status`
/// reports it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct VaultTransition {
    /// The build identity that last opened this registration safely, and
    /// `null` where no build has.
    pub activated: Option<String>,
    /// The prepared transition awaiting its safe activation, and `null`
    /// where none is.
    pub pending: Option<PendingTransition>,
}

impl VaultTransition {
    /// A record whose last safe activation was `activated` and whose prepared
    /// transition is `pending`.
    pub fn new(activated: Option<String>, pending: Option<PendingTransition>) -> Self {
        VaultTransition { activated, pending }
    }
}

/// A transition prepared for a registration and not yet consumed by a safe
/// activation.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct PendingTransition {
    /// The build identity the transition leaves, where one was known.
    pub previous: Option<String>,
    /// The build identity the transition was prepared for.
    pub target: String,
    /// The direction from `previous` to `target`.
    pub direction: TransitionDirection,
    /// Whether the root was unavailable when the transition was prepared.
    pub offline: bool,
    /// Whether regeneration consent stands for this registration.
    pub consent_stands: bool,
}

impl PendingTransition {
    /// A transition from `previous` to `target`.
    pub fn new(
        previous: Option<String>,
        target: impl Into<String>,
        direction: TransitionDirection,
        offline: bool,
        consent_stands: bool,
    ) -> Self {
        PendingTransition {
            previous,
            target: target.into(),
            direction,
            offline,
            consent_stands,
        }
    }
}

/// Why an attach withheld a registration across a version change.
///
/// On the wire a reason is an object tagged `kind`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TransitionWithheld {
    /// The build would discard embeddings and no matching consent stands.
    #[non_exhaustive]
    RegenerationUnapproved {
        /// What would be discarded, in words.
        discard: String,
        /// The check's findings for the registration.
        findings: Vec<CheckFinding>,
    },
    /// The build cannot establish that opening the registration is safe.
    #[non_exhaustive]
    Blocked {
        /// The check's findings: the cause, the path and the remedy.
        findings: Vec<CheckFinding>,
    },
}

impl TransitionWithheld {
    /// Regeneration of `discard` is not approved.
    pub fn regeneration_unapproved(
        discard: impl Into<String>,
        findings: Vec<CheckFinding>,
    ) -> Self {
        TransitionWithheld::RegenerationUnapproved {
            discard: discard.into(),
            findings,
        }
    }

    /// The registration is blocked, for `findings`.
    pub fn blocked(findings: Vec<CheckFinding>) -> Self {
        TransitionWithheld::Blocked { findings }
    }
}

/// What `transition_prepare` asks of the host that owns the channel: one
/// pending record per registration, for the build `target`, as the reviewed
/// `serve --check` report described each.
///
/// The host judges no format here: it confirms that each registration still
/// stands as described, and writes what the approvals grant.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TransitionRequest {
    /// The build identity the transition is prepared for.
    pub target: String,
    /// Every registration the report described, in its order.
    pub registrations: Vec<TransitionRegistration>,
}

impl TransitionRequest {
    /// A request to prepare `registrations` for the build `target`.
    pub fn new(target: impl Into<String>, registrations: Vec<TransitionRegistration>) -> Self {
        TransitionRequest {
            target: target.into(),
            registrations,
        }
    }
}

/// One registration of a [`TransitionRequest`]: its fields as the registry
/// spells them, the root identity the check met, the class the check
/// reported and the approvals given for it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TransitionRegistration {
    pub name: VaultName,
    pub root: VaultRoot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_source: Option<SchemaSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_backend: Option<PollBackend>,
    /// The root's identity when the check ran, and `null` where the root
    /// was unavailable.
    pub root_identity: Option<RootIdentity>,
    /// The class the target's check reported.
    pub class: Compatibility,
    /// What the check said would be discarded, where it said anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discard: Option<String>,
    /// Whether an unavailable root may be marked dirty on a downgrade or an
    /// unknown transition.
    #[serde(default)]
    pub allow_offline: bool,
    /// Whether the discard the report named is approved for this
    /// registration.
    #[serde(default)]
    pub regeneration_approved: bool,
}

impl TransitionRegistration {
    /// The registration `check` describes, met at `root_identity`, with no
    /// approval given.
    pub fn of(check: &RegistrationCheck, root_identity: Option<RootIdentity>) -> Self {
        TransitionRegistration {
            name: check.name.clone(),
            root: check.root.clone(),
            schema_source: check.schema_source.clone(),
            poll_backend: check.poll_backend,
            root_identity,
            class: check.compatibility,
            discard: check.discard().map(str::to_owned),
            allow_offline: false,
            regeneration_approved: false,
        }
    }

    /// This registration, with an unavailable root approved for marking.
    #[must_use]
    pub fn allowing_offline(mut self, allow: bool) -> Self {
        self.allow_offline = allow;
        self
    }

    /// This registration, with the discard its report named approved.
    #[must_use]
    pub fn approving_regeneration(mut self, approve: bool) -> Self {
        self.regeneration_approved = approve;
        self
    }
}

impl RegistrationCheck {
    /// What opening this registration would discard, in the words consent
    /// is given and matched in: the reason the check gave for discarding
    /// its embeddings, and a fixed sentence where a class of
    /// `embeddings_discarded` named none. `None` for every other class.
    pub fn discard(&self) -> Option<&str> {
        discard_of(self.compatibility, &self.work)
    }
}

/// The discard a check of class `class` with planned `work` names: the one
/// derivation both the first-use guard and preparation read consent's
/// discard from, so the two always spell it alike.
pub fn discard_of(class: Compatibility, work: &[PlannedWork]) -> Option<&str> {
    if class != Compatibility::EmbeddingsDiscarded {
        return None;
    }
    Some(
        work.iter()
            .find_map(|work| match work {
                PlannedWork::DiscardEmbeddings { reason } => Some(reason.as_str()),
                PlannedWork::BuildIndex
                | PlannedWork::RebuildIndex { .. }
                | PlannedWork::ComputeEmbeddings => None,
            })
            .unwrap_or("the semantic sidecar would be rebuilt from zero"),
    )
}

/// What `transition_prepare` answers with: each record it wrote.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct TransitionReceipt {
    /// The build the records were prepared for.
    pub target: String,
    /// One entry per record written, in the request's order.
    pub records: Vec<PreparedRecord>,
}

impl TransitionReceipt {
    /// The receipt of `records`, prepared for `target`.
    pub fn new(target: impl Into<String>, records: Vec<PreparedRecord>) -> Self {
        TransitionReceipt {
            target: target.into(),
            records,
        }
    }
}

/// One pending record preparation wrote.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct PreparedRecord {
    pub name: VaultName,
    /// The build the transition leaves, and `null` where none is known.
    pub previous: Option<String>,
    /// The build the transition is prepared for.
    pub target: String,
    pub direction: TransitionDirection,
    /// Whether the root was unavailable, so the record marks it dirty.
    pub offline: bool,
    /// Whether regeneration consent was recorded.
    pub consent: bool,
}

impl PreparedRecord {
    /// The record prepared for `name`, from `previous` to `target`.
    pub fn new(
        name: VaultName,
        previous: Option<String>,
        target: impl Into<String>,
        direction: TransitionDirection,
        offline: bool,
        consent: bool,
    ) -> Self {
        PreparedRecord {
            name,
            previous,
            target: target.into(),
            direction,
            offline,
            consent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compatibility::CheckLevel;

    fn between(previous: &str, current: &str) -> TransitionDirection {
        TransitionDirection::between(previous, current)
    }

    #[test]
    fn a_greater_version_is_an_upgrade_and_a_lesser_one_a_downgrade() {
        assert_eq!(
            between("0.1.0+abc", "0.2.0+def"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("0.9.9+abc", "0.10.0+def"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("1.0.0+abc", "0.99.9+def"),
            TransitionDirection::Downgrade
        );
        assert_eq!(
            between("0.1.1+unknown", "0.1.0+abc"),
            TransitionDirection::Downgrade
        );
    }

    #[test]
    fn one_version_is_the_same_version_whatever_the_commits() {
        assert_eq!(
            between("0.1.0+abc", "0.1.0+def"),
            TransitionDirection::SameVersion
        );
        assert_eq!(
            between("0.1.0+abc", "0.1.0+abc"),
            TransitionDirection::SameVersion
        );
        assert_eq!(
            between("0.1.0+unknown", "0.1.0+abc"),
            TransitionDirection::SameVersion
        );
    }

    #[test]
    fn the_dirty_suffix_is_part_of_the_commit_not_the_version() {
        assert_eq!(
            between("0.1.0+abc-dirty", "0.1.0+abc"),
            TransitionDirection::SameVersion
        );
        assert_eq!(
            between("0.1.0+abc-dirty", "0.2.0+abc-dirty"),
            TransitionDirection::Upgrade
        );
    }

    #[test]
    fn a_pre_release_ranks_by_semver_precedence() {
        assert_eq!(
            between("1.0.0-rc.1+a", "1.0.0+a"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("1.0.0+a", "1.0.0-rc.1+a"),
            TransitionDirection::Downgrade
        );
        assert_eq!(
            between("1.0.0-alpha+a", "1.0.0-beta+a"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("1.0.0-rc.2+a", "1.0.0-rc.10+a"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("1.0.0-1+a", "1.0.0-alpha+a"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("1.0.0-rc+a", "1.0.0-rc.1+a"),
            TransitionDirection::Upgrade
        );
        assert_eq!(
            between("1.0.0-rc.1+a", "1.0.0-rc.1+b"),
            TransitionDirection::SameVersion
        );
        assert_eq!(
            between("0.9.0+a", "1.0.0-rc.1+a"),
            TransitionDirection::Upgrade
        );
    }

    #[test]
    fn an_unparsable_version_is_unknown() {
        for bad in [
            "",
            "unknown",
            "+abc",
            "1.0+abc",
            "1.0.0.0+abc",
            "1.x.0+abc",
            "1.0.0-+abc",
            "1.0.0-a..b+c",
        ] {
            assert_eq!(
                between(bad, "1.0.0+a"),
                TransitionDirection::Unknown,
                "{bad:?}"
            );
            assert_eq!(
                between("1.0.0+a", bad),
                TransitionDirection::Unknown,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_version_alone_without_a_commit_still_parses() {
        assert_eq!(between("0.1.0", "0.1.1"), TransitionDirection::Upgrade);
    }

    #[test]
    fn a_direction_spells_as_the_wire_does() {
        for direction in [
            TransitionDirection::Upgrade,
            TransitionDirection::Downgrade,
            TransitionDirection::SameVersion,
            TransitionDirection::Unknown,
        ] {
            assert_eq!(
                serde_json::to_value(direction).expect("a direction as JSON"),
                serde_json::json!(direction.as_str())
            );
        }
    }

    #[test]
    fn a_vault_transition_round_trips() {
        let transition = VaultTransition::new(
            Some("0.1.0+abc".into()),
            Some(PendingTransition::new(
                Some("0.1.0+abc".into()),
                "0.2.0+def",
                TransitionDirection::Upgrade,
                true,
                false,
            )),
        );
        let json = serde_json::to_string(&transition).expect("a transition as JSON");
        assert_eq!(
            serde_json::from_str::<VaultTransition>(&json).expect("a transition back"),
            transition
        );
    }

    fn check(class: Compatibility, work: Vec<PlannedWork>) -> RegistrationCheck {
        RegistrationCheck {
            name: VaultName::new("notes").unwrap(),
            root: VaultRoot::new("/vaults/notes").unwrap(),
            schema_source: None,
            schema_path: "/vaults/notes/.norn/schema.yaml".into(),
            poll_backend: Some(PollBackend::Poll),
            semantic: crate::compatibility::EngineSetting::Enabled,
            compatibility: class,
            findings: Vec::new(),
            work,
            activated: None,
        }
    }

    /// Consent's discard is the check's own reason, a fixed sentence where
    /// an `embeddings_discarded` class named none, and nothing for any
    /// other class.
    #[test]
    fn the_discard_is_named_only_for_a_discarding_class() {
        let reason = PlannedWork::DiscardEmbeddings {
            reason: "model other/9".into(),
        };
        assert_eq!(
            check(Compatibility::EmbeddingsDiscarded, vec![reason.clone()]).discard(),
            Some("model other/9")
        );
        assert_eq!(
            check(Compatibility::EmbeddingsDiscarded, Vec::new()).discard(),
            Some("the semantic sidecar would be rebuilt from zero")
        );
        assert_eq!(
            check(Compatibility::LosslessWork, vec![reason]).discard(),
            None
        );
    }

    /// A request carries each registration as its check described it, with
    /// the approvals given, and round-trips; so does a receipt.
    #[test]
    fn a_request_and_a_receipt_round_trip() {
        let described = check(
            Compatibility::EmbeddingsDiscarded,
            vec![PlannedWork::DiscardEmbeddings { reason: "r".into() }],
        );
        let registration =
            TransitionRegistration::of(&described, Some(RootIdentity::from_device_and_inode(1, 2)))
                .approving_regeneration(true);
        assert_eq!(registration.poll_backend, Some(PollBackend::Poll));
        assert_eq!(registration.discard.as_deref(), Some("r"));
        assert!(registration.regeneration_approved);
        assert!(!registration.allow_offline);
        let request = TransitionRequest::new("0.2.0+b", vec![registration]);
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            serde_json::from_str::<TransitionRequest>(&json).unwrap(),
            request
        );
        let receipt = TransitionReceipt::new(
            "0.2.0+b",
            vec![PreparedRecord::new(
                VaultName::new("notes").unwrap(),
                None,
                "0.2.0+b",
                TransitionDirection::Unknown,
                true,
                false,
            )],
        );
        let json = serde_json::to_value(&receipt).unwrap();
        assert_eq!(json["records"][0]["previous"], serde_json::Value::Null);
        assert_eq!(json["records"][0]["direction"], "unknown");
        assert_eq!(
            serde_json::from_value::<TransitionReceipt>(json).unwrap(),
            receipt
        );
    }

    #[test]
    fn a_withheld_reason_round_trips_under_its_kind() {
        let finding = CheckFinding::new(CheckLevel::Refusal, "config", "unreadable");
        for (withheld, kind) in [
            (
                TransitionWithheld::regeneration_unapproved("the sidecar", vec![finding.clone()]),
                "regeneration_unapproved",
            ),
            (TransitionWithheld::blocked(vec![finding]), "blocked"),
        ] {
            let json = serde_json::to_value(&withheld).expect("a reason as JSON");
            assert_eq!(json["kind"], kind);
            assert_eq!(
                serde_json::from_value::<TransitionWithheld>(json).expect("a reason back"),
                withheld
            );
        }
    }
}
