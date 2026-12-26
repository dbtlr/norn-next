//! The installation check's report: what a binary's own readers make of the
//! installation it would inherit (`norn serve --check`).
//!
//! The values here are the whole of what the check answers, so the client
//! renders them and nothing else: a class per registration, findings that
//! name a path and a remedy, the work a registration would take, and the
//! counts that show the check's cost followed registrations and metadata
//! rather than documents. The verdict and its exit status are a function of
//! those values, taken here once so every surface reads the same one.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{PollBackend, SchemaSource, VaultName, VaultRoot};

/// What the target build would make of one registration, ordered from the
/// least to the most severe, so a registration's class is the greatest that
/// applies.
#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Compatibility {
    /// The vault opens as it stands.
    Compatible,
    /// The main index is built or rebuilt from the vault; embeddings are kept.
    LosslessWork,
    /// The semantic sidecar would be rebuilt from zero, so its embeddings are
    /// discarded and computed again.
    EmbeddingsDiscarded,
    /// Nothing stands at the root's path.
    Offline,
    /// The target cannot establish that serving this registration is safe.
    Blocked,
}

/// The check's verdict over the whole installation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    /// Every registration is compatible or needs only lossless work.
    Ready,
    /// Nothing blocks, and a decision is owed: embeddings would be discarded
    /// or a root is offline.
    DecisionNeeded,
    /// A machine finding or a registration blocks.
    Blocked,
}

impl CheckVerdict {
    /// The process exit status `norn serve --check` ends with.
    pub const fn exit_status(self) -> u8 {
        match self {
            CheckVerdict::Ready => 0,
            CheckVerdict::DecisionNeeded => 8,
            CheckVerdict::Blocked => 9,
        }
    }
}

/// How much a finding weighs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckLevel {
    /// Something an operator should know that does not stop the target.
    Warning,
    /// A setting the target reads past, which a later build may give meaning.
    Ignored,
    /// The target cannot proceed over this.
    Refusal,
}

/// One thing the check found, in words that name the file and the fix.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct CheckFinding {
    pub level: CheckLevel,
    /// What was checked: `settings`, `tokens`, `registry`, `root`, `schema`,
    /// `config`, `engine.semantic`, `store`, `sidecar`, `audit history` or
    /// `audit archive`.
    pub subject: String,
    /// The file or directory the finding is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
}

impl CheckFinding {
    pub fn new(level: CheckLevel, subject: &str, message: impl Into<String>) -> Self {
        CheckFinding {
            level,
            subject: subject.to_owned(),
            path: None,
            message: message.into(),
            remedy: None,
        }
    }

    pub fn at(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn remedy(mut self, remedy: impl Into<String>) -> Self {
        self.remedy = Some(remedy.into());
        self
    }
}

/// Work the target would do for a registration on first use.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "work", rename_all = "snake_case")]
pub enum PlannedWork {
    /// No index stands yet: build it from the vault.
    BuildIndex,
    /// The index stands and is rebuilt from the vault, for `reason`.
    RebuildIndex { reason: String },
    /// No embeddings stand yet for an enabled engine: compute them.
    ComputeEmbeddings,
    /// The sidecar is rebuilt from zero, for `reason`, and its embeddings
    /// computed again.
    DiscardEmbeddings { reason: String },
}

/// What a registration's `[engine.semantic]` section asks for.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EngineSetting {
    /// No section: the engine does not run.
    Absent,
    Enabled,
    Disabled,
    /// The engine refuses the section and stays off, as at attach.
    Refused {
        reason: String,
    },
    /// The settings were not reached, because the config did not read.
    Unread,
}

/// What the check made of one registration.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct RegistrationCheck {
    pub name: VaultName,
    pub root: VaultRoot,
    /// The configured schema source, or none for the vault's own default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_source: Option<SchemaSource>,
    /// The schema file the target reads, whichever source names it.
    pub schema_path: String,
    /// The watch backend the registration pins, or none for the native one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_backend: Option<PollBackend>,
    pub semantic: EngineSetting,
    pub compatibility: Compatibility,
    pub findings: Vec<CheckFinding>,
    pub work: Vec<PlannedWork>,
    /// The build that last opened this registration safely, as the
    /// transition ledger records it: the state's own identity, which an
    /// installer compares a requested version with. Additive: absent where no
    /// build has, in a report written before the field existed, and in the
    /// judgment a `vault rebuild` report carries, which does not read the
    /// ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activated: Option<String>,
}

/// What the token file holds, never the tokens themselves.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenFileState {
    /// Nothing stands there; the host mints the first token at its first start.
    Absent,
    /// The file reads and holds no token.
    Empty,
    /// The file reads and holds a token a dialer presents.
    Ready,
    /// The target refuses the file; a finding says why.
    Refused,
    /// The directories did not resolve, so the file was not read.
    Unread,
}

/// What the registry file holds.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RegistryFileState {
    /// The file reads, holding this many registrations; an absent file reads
    /// as none.
    Read { registrations: u64 },
    /// The target refuses the file; a finding says why.
    Refused,
    /// The directories did not resolve, so the file was not read.
    Unread,
}

/// What the transition ledger holds.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LedgerFileState {
    /// The file reads, holding this many registration records; an absent file
    /// reads as none.
    Read { records: u64 },
    /// The target refuses the file; a finding says why.
    Refused,
    /// The directories did not resolve, so the file was not read. Also what a
    /// report written before the ledger existed reads as.
    #[default]
    Unread,
}

/// What the installations file holds: the receipts of the managed copies of
/// the executable.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InstallationsFileState {
    /// The file reads, holding this many managed copies; an absent file reads
    /// as none.
    Read { copies: u64 },
    /// The target refuses the file; a finding says why.
    Refused,
    /// The directories did not resolve, so the file was not read. Also what a
    /// report written before the file existed reads as.
    #[default]
    Unread,
}

/// What the check made of the machine-level files.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct MachineCheck {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_directory: Option<String>,
    pub tokens: TokenFileState,
    pub registry: RegistryFileState,
    /// Additive: a report written before the ledger existed has none, and
    /// reads as [`LedgerFileState::Unread`].
    #[serde(default)]
    pub ledger: LedgerFileState,
    /// Additive: a report written before receipts existed has none, and
    /// reads as [`InstallationsFileState::Unread`].
    #[serde(default)]
    pub installations: InstallationsFileState,
    pub findings: Vec<CheckFinding>,
}

/// What the check read, as logical counts: registrations, roots, control
/// files and databases, never documents.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct CheckCost {
    pub registrations: u64,
    /// Roots stat-ed and listed once each.
    pub roots_listed: u64,
    /// Schema and config files read, wherever they stand.
    pub control_files_read: u64,
    /// Stores, sidecars and audit histories judged by their metadata.
    pub databases_inspected: u64,
}

/// The build the check ran as.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct TargetBuild {
    /// The build identity the hello carries.
    pub identity: String,
}

/// `norn serve --check`'s whole answer.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct CompatibilityReport {
    pub target: TargetBuild,
    pub verdict: CheckVerdict,
    pub machine: MachineCheck,
    /// Each registration, ascending by name.
    pub registrations: Vec<RegistrationCheck>,
    pub cost: CheckCost,
}

impl CompatibilityReport {
    /// The report over `machine` and `registrations`, its verdict taken from
    /// them: blocked by any machine refusal or blocked registration, a
    /// decision where a registration is offline or discards embeddings, and
    /// ready otherwise.
    pub fn new(
        identity: impl Into<String>,
        machine: MachineCheck,
        registrations: impl IntoIterator<Item = RegistrationCheck>,
        cost: CheckCost,
    ) -> Self {
        let mut registrations: Vec<RegistrationCheck> = registrations.into_iter().collect();
        registrations.sort_by(|left, right| left.name.cmp(&right.name));
        let worst = registrations
            .iter()
            .map(|registration| registration.compatibility)
            .max()
            .unwrap_or(Compatibility::Compatible);
        let machine_refused = machine
            .findings
            .iter()
            .any(|finding| finding.level == CheckLevel::Refusal);
        let verdict = match worst {
            _ if machine_refused => CheckVerdict::Blocked,
            Compatibility::Blocked => CheckVerdict::Blocked,
            Compatibility::Offline | Compatibility::EmbeddingsDiscarded => {
                CheckVerdict::DecisionNeeded
            }
            Compatibility::Compatible | Compatibility::LosslessWork => CheckVerdict::Ready,
        };
        CompatibilityReport {
            target: TargetBuild {
                identity: identity.into(),
            },
            verdict,
            machine,
            registrations,
            cost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(findings: Vec<CheckFinding>) -> MachineCheck {
        MachineCheck {
            config_directory: None,
            data_directory: None,
            tokens: TokenFileState::Absent,
            registry: RegistryFileState::Read { registrations: 0 },
            ledger: LedgerFileState::Read { records: 0 },
            installations: InstallationsFileState::Read { copies: 0 },
            findings,
        }
    }

    fn registration(name: &str, compatibility: Compatibility) -> RegistrationCheck {
        RegistrationCheck {
            name: VaultName::new(name).unwrap(),
            root: VaultRoot::new(format!("/vaults/{name}")).unwrap(),
            schema_source: None,
            schema_path: format!("/vaults/{name}/.norn/schema.yaml"),
            poll_backend: None,
            semantic: EngineSetting::Absent,
            compatibility,
            findings: Vec::new(),
            work: Vec::new(),
            activated: None,
        }
    }

    /// The verdict is the most severe registration class, raised to blocked
    /// by any machine refusal, and its exit status is the documented one.
    #[test]
    fn the_verdict_follows_the_most_severe_class_and_any_machine_refusal() {
        let verdict = |classes: &[Compatibility], findings: Vec<CheckFinding>| {
            CompatibilityReport::new(
                "0.0.0+test",
                machine(findings),
                classes
                    .iter()
                    .enumerate()
                    .map(|(index, class)| registration(&format!("v{index}"), *class)),
                CheckCost::default(),
            )
            .verdict
        };
        use Compatibility::*;
        assert_eq!(verdict(&[], vec![]), CheckVerdict::Ready);
        assert_eq!(
            verdict(&[Compatible, LosslessWork], vec![]),
            CheckVerdict::Ready
        );
        assert_eq!(
            verdict(&[Compatible, EmbeddingsDiscarded], vec![]),
            CheckVerdict::DecisionNeeded
        );
        assert_eq!(verdict(&[Offline], vec![]), CheckVerdict::DecisionNeeded);
        assert_eq!(verdict(&[Offline, Blocked], vec![]), CheckVerdict::Blocked);
        let refusal = CheckFinding::new(CheckLevel::Refusal, "registry", "unreadable");
        assert_eq!(verdict(&[Compatible], vec![refusal]), CheckVerdict::Blocked);
        let warning = CheckFinding::new(CheckLevel::Warning, "settings", "a warning");
        assert_eq!(verdict(&[Compatible], vec![warning]), CheckVerdict::Ready);
        assert_eq!(
            [
                CheckVerdict::Ready,
                CheckVerdict::DecisionNeeded,
                CheckVerdict::Blocked
            ]
            .map(CheckVerdict::exit_status),
            [0, 8, 9]
        );
    }

    /// Registrations come out ascending by name, and the classes serialize as
    /// the documented words.
    #[test]
    fn registrations_are_sorted_and_classes_spell_the_documented_words() {
        let report = CompatibilityReport::new(
            "0.0.0+test",
            machine(vec![]),
            [
                registration("work", Compatibility::LosslessWork),
                registration("notes", Compatibility::Compatible),
            ],
            CheckCost::default(),
        );
        let names: Vec<&str> = report
            .registrations
            .iter()
            .map(|registration| registration.name.as_str())
            .collect();
        assert_eq!(names, ["notes", "work"]);
        let words: Vec<String> = [
            Compatibility::Compatible,
            Compatibility::LosslessWork,
            Compatibility::EmbeddingsDiscarded,
            Compatibility::Offline,
            Compatibility::Blocked,
        ]
        .iter()
        .map(|class| {
            serde_json::to_value(class)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
        assert_eq!(
            words,
            [
                "compatible",
                "lossless_work",
                "embeddings_discarded",
                "offline",
                "blocked"
            ]
        );
    }

    /// A report written before the ledger existed has no `ledger` key, and
    /// reads it as unread.
    #[test]
    fn a_report_without_a_ledger_reads_it_as_unread() {
        let mut written = serde_json::to_value(machine(Vec::new())).unwrap();
        assert_eq!(
            written["ledger"],
            serde_json::json!({"state": "read", "records": 0})
        );
        written.as_object_mut().unwrap().remove("ledger");
        let read: MachineCheck = serde_json::from_value(written).unwrap();
        assert_eq!(read.ledger, LedgerFileState::Unread);
    }
}
