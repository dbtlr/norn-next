//! The transition ledger: what each registration was last opened by, and what
//! has been prepared for its next build.
//!
//! **This module is host-only.** What is here is the ledger's *shape and
//! storage*: the record a registration carries, how it is written down, and the
//! locked read-modify-write that changes it. Deciding what a record means (when
//! the first-use guard runs, whether consent still matches) is the host's.
//!
//! The file is `transitions.toml` in the channel's config directory, written
//! at `0600` under its own lock, `.transitions.toml.lock`, through the same
//! protocol as the registry and the token file: one exclusive lock, an atomic
//! replacement, both fsyncs, a 1 MiB read cap, and no write at all when a
//! mutation leaves the bytes as they were. Reads refuse a link at the name and
//! a file or directory that reaches beyond its owner.
//!
//! # What a read refuses
//!
//! Each refusal names the file, and a read never repairs anything:
//!
//! - a mode open to the group or others ([`ConfigError::InsecurePermissions`]);
//! - a `version` above 1 ([`ConfigError::VersionAhead`]), or a missing or
//!   non-integer one ([`ConfigError::Corrupt`]);
//! - a key under a record's `pending` table, or its `consent`, that this build
//!   does not read ([`ConfigError::Corrupt`] naming the key): a later build's
//!   transition state, which this build would otherwise drop on its next write;
//! - bytes that do not parse ([`ConfigError::Corrupt`]).
//!
//! An absent file is the empty ledger, the normal state before any build has
//! activated a vault.
//!
//! # What a rewrite preserves
//!
//! A key this build does not model survives a rewrite at the top level, as
//! the registry's do. Inside a record it survives an edit made in place, as
//! preparation and `vault set` make, but not an activation, which writes the
//! record anew ([`Ledger::insert`]). Comments and key order do not survive.
//!
//! # The file
//!
//! ```toml
//! version = 1
//!
//! [vaults.notes]
//! root = "/home/person/notes"
//! root_identity = "64769:1048601"
//! activated = "0.9.0+abc123"
//!
//! [vaults.notes.pending]
//! previous = "0.9.0+abc123"
//! target = "0.10.0+def456"
//! direction = "upgrade"
//! class = "lossless_work"
//!
//! [vaults.notes.pending.consent]
//! target = "0.10.0+def456"
//! root_identity = "64769:1048601"
//! discard = "semantic embeddings for another model"
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use toml::{Table, Value};

use crate::document::{self, Document};
use crate::error::{ConfigError, corrupt};
use crate::file::{Held, Sensitivity, Stored};
use crate::registry::{PollBackend, SchemaSource, VaultRoot};
use crate::{ConfigDirs, VaultName};

pub use norn_wire::Compatibility;

/// The key of the table holding the records.
const VAULTS_KEY: &str = "vaults";

const ROOT_KEY: &str = "root";
const SCHEMA_SOURCE_KEY: &str = "schema_source";
const POLL_BACKEND_KEY: &str = "poll_backend";
const ROOT_IDENTITY_KEY: &str = "root_identity";
const ACTIVATED_KEY: &str = "activated";
const PENDING_KEY: &str = "pending";

const PREVIOUS_KEY: &str = "previous";
const TARGET_KEY: &str = "target";
const DIRECTION_KEY: &str = "direction";
const CLASS_KEY: &str = "class";
const OFFLINE_KEY: &str = "offline";
const CONSENT_KEY: &str = "consent";

const DISCARD_KEY: &str = "discard";

const PENDING_KEYS: [&str; 6] = [
    PREVIOUS_KEY,
    TARGET_KEY,
    DIRECTION_KEY,
    CLASS_KEY,
    OFFLINE_KEY,
    CONSENT_KEY,
];
const CONSENT_KEYS: [&str; 3] = [TARGET_KEY, ROOT_IDENTITY_KEY, DISCARD_KEY];

/// How a prepared build relates to the one that last opened the registration:
/// the wire's own vocabulary, spelled in the file as on the wire.
pub use norn_wire::TransitionDirection as Direction;

fn parse_direction(text: &str) -> Option<Direction> {
    [
        Direction::Upgrade,
        Direction::Downgrade,
        Direction::SameVersion,
        Direction::Unknown,
    ]
    .into_iter()
    .find(|direction| direction.as_str() == text)
}

/// The spelling of a check class in the file: the wire's own snake_case.
const fn class_str(class: Compatibility) -> &'static str {
    match class {
        Compatibility::Compatible => "compatible",
        Compatibility::LosslessWork => "lossless_work",
        Compatibility::EmbeddingsDiscarded => "embeddings_discarded",
        Compatibility::Offline => "offline",
        Compatibility::Blocked => "blocked",
    }
}

fn parse_class(text: &str) -> Option<Compatibility> {
    [
        Compatibility::Compatible,
        Compatibility::LosslessWork,
        Compatibility::EmbeddingsDiscarded,
        Compatibility::Offline,
        Compatibility::Blocked,
    ]
    .into_iter()
    .find(|class| class_str(*class) == text)
}

/// Regeneration consent for one registration: the build, the root and the
/// discard it was given for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Consent {
    /// The build the consent was given for.
    pub target: String,
    /// The root's identity when it was given.
    pub root_identity: String,
    /// What the check's report said would be discarded.
    pub discard: String,
}

/// A prepared transition: present from preparation until the safe activation
/// that consumes it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pending {
    /// The build that last opened the registration, where one is known.
    pub previous: Option<String>,
    /// The build the transition was prepared for.
    pub target: String,
    pub direction: Direction,
    /// The class the target's check reported.
    pub class: Compatibility,
    /// Whether the root was unavailable when the transition was prepared.
    pub offline: bool,
    pub consent: Option<Consent>,
}

/// One registration's record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// The registration the record was written for, field for field as the
    /// registry spells it.
    pub root: VaultRoot,
    pub schema_source: Option<SchemaSource>,
    pub poll_backend: Option<PollBackend>,
    /// The root's identity when the record was written; absent where the root
    /// was unavailable.
    pub root_identity: Option<String>,
    /// The build identity that last opened this registration safely.
    pub activated: Option<String>,
    pub pending: Option<Pending>,
}

impl Record {
    /// A record for a registration at `root`, holding nothing else.
    pub fn new(root: VaultRoot) -> Self {
        Record {
            root,
            schema_source: None,
            poll_backend: None,
            root_identity: None,
            activated: None,
            pending: None,
        }
    }
}

/// The ledger, as read.
///
/// Holds the document it was read from as well as the records projected out of
/// it, so a key a newer build wrote beside the ones this build models survives
/// a rewrite by this one.
#[derive(Clone, Debug)]
pub struct Ledger {
    document: Document,
    /// The sub-table each record was read from; a rewrite edits these.
    raw: BTreeMap<VaultName, Table>,
    records: BTreeMap<VaultName, Record>,
}

impl Ledger {
    /// The record under `name`.
    pub fn get(&self, name: &VaultName) -> Option<&Record> {
        self.records.get(name)
    }

    /// The record under `name`, to change in place. Keys this build does not
    /// model stay with it.
    pub fn get_mut(&mut self, name: &VaultName) -> Option<&mut Record> {
        self.records.get_mut(name)
    }

    /// Every record, in name order.
    pub fn records(&self) -> impl Iterator<Item = (&VaultName, &Record)> {
        self.records.iter()
    }

    /// Put `record` under `name`, replacing what was there, unmodelled keys
    /// included: a replacement is a new record, not a continuation.
    pub fn insert(&mut self, name: VaultName, record: Record) -> Option<Record> {
        self.raw.remove(&name);
        self.records.insert(name, record)
    }

    /// Remove the record under `name`, with the keys this build does not
    /// model.
    pub fn remove(&mut self, name: &VaultName) -> Option<Record> {
        self.raw.remove(name);
        self.records.remove(name)
    }

    /// Whether `a` and `b` hold the same content, the keys this build does
    /// not model included: what a mutation compares to see that it changed
    /// nothing.
    fn same(a: &Self, b: &Self) -> bool {
        a.records == b.records && a.raw == b.raw
    }

    fn load(
        path: &Path,
        bytes: Option<&[u8]>,
        sensitivity: Sensitivity,
    ) -> Result<Self, ConfigError> {
        let document = Document::read(path, bytes, sensitivity)?;
        let section = document.section(path, VAULTS_KEY)?;
        let mut raw = BTreeMap::new();
        let mut records = BTreeMap::new();
        for (key, value) in &section {
            let context = format!("vault `{key}`");
            let table = document::entry_table(path, &context, value)?;
            let name = VaultName::new(key)?;
            let record = read_record(path, &context, &table)?;
            raw.insert(name.clone(), table);
            records.insert(name, record);
        }
        Ok(Ledger {
            document,
            raw,
            records,
        })
    }

    /// The file's text for this ledger. The sub-tables rendered become the
    /// ones each record is held with, so a ledger kept after its own write is
    /// the ledger a read of that write would answer.
    fn render(&mut self, path: &Path) -> Result<String, ConfigError> {
        let mut section = Table::new();
        for (name, record) in &self.records {
            let table = self.raw.entry(name.clone()).or_default();
            write_record(table, record);
            section.insert(name.as_str().to_string(), Value::Table(table.clone()));
        }
        self.document.set_section(VAULTS_KEY, section);
        self.document.render(path)
    }
}

fn read_record(path: &Path, context: &str, table: &Table) -> Result<Record, ConfigError> {
    let root = VaultRoot::new(document::required_string(path, context, table, ROOT_KEY)?)?;
    let schema_source = document::optional_string(path, context, table, SCHEMA_SOURCE_KEY)?
        .map(SchemaSource::new)
        .transpose()?;
    let poll_backend = document::optional_string(path, context, table, POLL_BACKEND_KEY)?
        .map(|text| {
            PollBackend::try_from(text.as_str()).map_err(|_| {
                corrupt(
                    path,
                    format!("{context}: `{POLL_BACKEND_KEY}` names no backend: `{text}`"),
                )
            })
        })
        .transpose()?;
    let pending = match table.get(PENDING_KEY) {
        None => None,
        Some(Value::Table(pending)) => Some(read_pending(
            path,
            &format!("{context}: `{PENDING_KEY}`"),
            pending,
        )?),
        Some(other) => {
            return Err(corrupt(
                path,
                format!(
                    "{context}: `{PENDING_KEY}` is {}, and it holds a table",
                    other.type_str()
                ),
            ));
        }
    };
    Ok(Record {
        root,
        schema_source,
        poll_backend,
        root_identity: document::optional_string(path, context, table, ROOT_IDENTITY_KEY)?,
        activated: document::optional_string(path, context, table, ACTIVATED_KEY)?,
        pending,
    })
}

/// Refuse the first key of `table` outside `known`: transition state a later
/// build wrote, which this one would drop on its next write.
fn refuse_unread_key(
    path: &Path,
    context: &str,
    table: &Table,
    known: &[&str],
) -> Result<(), ConfigError> {
    match table.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(corrupt(
            path,
            format!("{context} carries `{key}`, a key this build does not read"),
        )),
        None => Ok(()),
    }
}

fn read_pending(path: &Path, context: &str, table: &Table) -> Result<Pending, ConfigError> {
    refuse_unread_key(path, context, table, &PENDING_KEYS)?;
    let named = |key: &str, text: &str| {
        corrupt(
            path,
            format!("{context}: `{key}` names nothing this build knows: `{text}`"),
        )
    };
    let direction_text = document::required_string(path, context, table, DIRECTION_KEY)?;
    let direction =
        parse_direction(&direction_text).ok_or_else(|| named(DIRECTION_KEY, &direction_text))?;
    let class_text = document::required_string(path, context, table, CLASS_KEY)?;
    let class = parse_class(&class_text).ok_or_else(|| named(CLASS_KEY, &class_text))?;
    let offline = match table.get(OFFLINE_KEY) {
        None => false,
        Some(Value::Boolean(offline)) => *offline,
        Some(other) => {
            return Err(corrupt(
                path,
                format!(
                    "{context}: `{OFFLINE_KEY}` is {}, and it holds a boolean",
                    other.type_str()
                ),
            ));
        }
    };
    let consent = match table.get(CONSENT_KEY) {
        None => None,
        Some(Value::Table(consent)) => {
            let context = format!("{context}: `{CONSENT_KEY}`");
            refuse_unread_key(path, &context, consent, &CONSENT_KEYS)?;
            Some(Consent {
                target: document::required_string(path, &context, consent, TARGET_KEY)?,
                root_identity: document::required_string(
                    path,
                    &context,
                    consent,
                    ROOT_IDENTITY_KEY,
                )?,
                discard: document::required_string(path, &context, consent, DISCARD_KEY)?,
            })
        }
        Some(other) => {
            return Err(corrupt(
                path,
                format!(
                    "{context}: `{CONSENT_KEY}` is {}, and it holds a table",
                    other.type_str()
                ),
            ));
        }
    };
    Ok(Pending {
        previous: document::optional_string(path, context, table, PREVIOUS_KEY)?,
        target: document::required_string(path, context, table, TARGET_KEY)?,
        direction,
        class,
        offline,
        consent,
    })
}

fn string(text: &str) -> Value {
    Value::String(text.to_string())
}

fn write_record(table: &mut Table, record: &Record) {
    table.insert(ROOT_KEY.to_string(), string(record.root.as_str()));
    document::set_optional(
        table,
        SCHEMA_SOURCE_KEY,
        record.schema_source.as_ref().map(|s| string(s.as_str())),
    );
    document::set_optional(
        table,
        POLL_BACKEND_KEY,
        record.poll_backend.map(|backend| string(backend.as_str())),
    );
    document::set_optional(
        table,
        ROOT_IDENTITY_KEY,
        record.root_identity.as_deref().map(string),
    );
    document::set_optional(
        table,
        ACTIVATED_KEY,
        record.activated.as_deref().map(string),
    );
    document::set_optional(
        table,
        PENDING_KEY,
        record.pending.as_ref().map(|pending| {
            let mut out = Table::new();
            document::set_optional(
                &mut out,
                PREVIOUS_KEY,
                pending.previous.as_deref().map(string),
            );
            out.insert(TARGET_KEY.to_string(), string(&pending.target));
            out.insert(
                DIRECTION_KEY.to_string(),
                string(pending.direction.as_str()),
            );
            out.insert(CLASS_KEY.to_string(), string(class_str(pending.class)));
            if pending.offline {
                out.insert(OFFLINE_KEY.to_string(), Value::Boolean(true));
            }
            if let Some(consent) = &pending.consent {
                let mut given = Table::new();
                given.insert(TARGET_KEY.to_string(), string(&consent.target));
                given.insert(
                    ROOT_IDENTITY_KEY.to_string(),
                    string(&consent.root_identity),
                );
                given.insert(DISCARD_KEY.to_string(), string(&consent.discard));
                out.insert(CONSENT_KEY.to_string(), Value::Table(given));
            }
            Value::Table(out)
        }),
    );
}

/// The ledger file, as this crate reads and replaces it: owner-only, capped.
fn stored(dirs: &ConfigDirs) -> Stored<Ledger> {
    Stored::new(
        dirs.transitions_file(),
        Sensitivity::Private,
        Ledger::load,
        Ledger::render,
        Ledger::same,
    )
    .capped()
}

/// Read the ledger. Never writes, takes no lock, and refuses what the module
/// documentation lists. An absent file reads as the empty ledger.
pub fn read(dirs: &ConfigDirs) -> Result<Ledger, ConfigError> {
    stored(dirs).read()
}

/// The ledger as its one long-lived reader holds it between reads: the host
/// that owns the file while it runs.
///
/// Holds the last reading [`read_held`] or [`mutate_held`] took, with the
/// fingerprint of the file it came from: device, inode, size, and
/// modification and change times. A call that finds the same file at the
/// name answers from the reading and parses nothing; any other change to the
/// file — every write through the locked mutation, by any process, lands at
/// a new inode — is read again, and a refusal holds nothing.
///
/// **What it relies on.** While a host runs it is the ledger's only writer,
/// so the reading stays current through the host's own writes, and a read
/// per attach is one fingerprint rather than a parse of every record. A write
/// made in place by hand inside one tick of the filesystem's clock, leaving
/// the size as it was, can go unseen until the next change (the file
/// module's declared limit).
#[derive(Debug, Default)]
pub struct HeldLedger {
    held: Option<Held<Ledger>>,
}

/// Where a held read or mutation took the ledger from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reading {
    /// The held reading answered: the file is the one it was taken from, or
    /// nothing is at the name.
    Held,
    /// The file's bytes were read and parsed.
    Parsed,
}

impl Reading {
    fn of(parsed: bool) -> Self {
        if parsed {
            Reading::Parsed
        } else {
            Reading::Held
        }
    }
}

/// [`read`], answered from `held` while the ledger file is the one `held`
/// was taken from ([`HeldLedger`]), with where the ledger was taken from.
/// Refuses what [`read`] refuses. A refusal of the file's contents leaves
/// `held` empty; a refused directory keeps it, since the file is unchanged.
pub fn read_held<'held>(
    dirs: &ConfigDirs,
    held: &'held mut HeldLedger,
) -> Result<(&'held Ledger, Reading), ConfigError> {
    stored(dirs)
        .read_held(&mut held.held)
        .map(|(ledger, parsed)| (ledger, Reading::of(parsed)))
}

/// What one [`mutate_held`] cost the ledger file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mutation {
    /// Where the ledger the mutation started from was taken from.
    pub reading: Reading,
    /// Whether a replacement was written; a mutation that changes nothing
    /// writes none.
    pub written: bool,
}

/// [`mutate`], starting from `held` where the ledger file under the lock is
/// the one `held` was taken from, and leaving in `held` what the file holds
/// afterwards, with what that cost the file. The lock, the refusals, the
/// no-op rule and the atomic, durable replacement are [`mutate`]'s; only the
/// read of an unchanged file is skipped.
pub fn mutate_held<T>(
    dirs: &ConfigDirs,
    held: &mut HeldLedger,
    apply: impl FnOnce(&mut Ledger) -> Result<T, ConfigError>,
) -> Result<(T, Mutation), ConfigError> {
    stored(dirs)
        .mutate_held(&mut held.held, apply)
        .map(|(outcome, cost)| {
            (
                outcome,
                Mutation {
                    reading: Reading::of(cost.parsed),
                    written: cost.written,
                },
            )
        })
}

/// Read the ledger, hand it to `apply`, and write back what `apply` leaves,
/// under the ledger's own exclusive lock.
///
/// A refusal from `apply` leaves the file untouched, and so does a mutation
/// that changes nothing: identical bytes are not written back, so the inode
/// stays. **`apply` must not call [`mutate`] again**; a nested mutation is
/// refused with [`NestedMutation`](ConfigError::NestedMutation).
pub fn mutate<T>(
    dirs: &ConfigDirs,
    apply: impl FnOnce(&mut Ledger) -> Result<T, ConfigError>,
) -> Result<T, ConfigError> {
    stored(dirs).mutate(apply)
}
