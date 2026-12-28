//! The one structured error envelope: a reason code, a message, and the typed
//! detail the code carries.
//!
//! **The detail is held behind one indirection.** The box is invisible on the
//! wire and is what keeps [`ErrorEnvelope`] narrow: every fallible call in the
//! workspace returns `Result<_, ErrorEnvelope>`, so the widest detail any code
//! carries would otherwise be the width of every `Result` there is. One box
//! here prices a refusal's payload where the refusal is rather than at every
//! call that could produce one.
//!
//! **There is deliberately no `retryable` flag.** Whether an operation is
//! worth trying again follows from the code and the detail, and a boolean
//! beside them is a second answer to that question that can disagree with the
//! first.
//!
//! **There is deliberately no forecast field.** Riding a forecast on every
//! refusal would make every refusal carry a shape only some refusals have.
//!
//! Both absences follow one placement rule: **a payload that belongs to one
//! refusal belongs to that code's [`ErrorDetail`] variant, never to a field on
//! the envelope.** An envelope field is carried by every refusal, so a field
//! only one code fills is a field every other code leaves empty, and readers
//! learn to check the code before believing it.
//!
//! **The registry codes are raised by the host's registry handlers.**
//! `host/registry-unwritable` answers a registration change whose read or
//! write of the registry file refused, raised by the register, unregister and
//! set handlers.
//! `vault/ambiguous-root`, which answers a `vault resolve` ask over a
//! directory whose most specific containing root more than one registration
//! reaches, is raised by the resolve handler. `vault/root-unavailable`
//! answers the same ask over a directory a registered root the host cannot
//! read is, or contains by spelling. All three are spelled here because
//! the vocabulary a refusal is spelled in is not a surface's to choose: a
//! handler renders one of these rather than minting a string of its own.
//!
//! **The codes a store's read refusals are spelled in are minted ahead too.**
//! `host/read-failed`, `vault/unreadable-bound`, `request/out-of-bound`,
//! `request/part-not-taken` and `request/cursor-not-taken` each answer one or
//! more of the refusals a read builder returns in place of a page. The host's
//! read handlers raise them when they render such a refusal onto the wire, and
//! that rendering lands above this layer, so the call graph reaches none of
//! them from this crate today.
//!
//! **`request/unsatisfied` is raised by the host's repair handler.** A read
//! answers a selection part the builder could not apply in-band and matches
//! nothing; a repair goes no further than that nothing, so its handler refuses
//! the request with the code, naming every such part, in both modes and before
//! it plans anything. A `where` write instead ends as an unresolved
//! operation.
//!
//! **The codes an apply ends in are minted ahead of its handler.** An apply
//! that neither previews nor applies ends in one of eight codes of its own,
//! beside the admission codes a read carries, which an apply refused at
//! admission ends in as a read would. Each of the eight details carries what a
//! caller needs to act: the fresh resolved plan a refusal answers with, the
//! plan an interrupted or unknown apply is finished by sending again, or the
//! fault in the plan's own shape. A refused approval carries what planning the
//! request again gave, which a caller reviews and approves anew, and what the
//! audit history knows of an earlier call with the same approval. A root-identity refusal carries no plan: the
//! plan was made against another root, so no plan resolved here would apply
//! it. `vault/plan-interrupted` is a failure that partly landed, never a
//! refusal: it names what landed. The host's apply handler raises them, above
//! this layer, so the call graph reaches none of them from this crate today.
//!
//! **The `serve/` codes are the server's own answers.** A request the server
//! could not read, a bearer it did not accept, a hello it refused, a body over
//! its bound, and the fail-closed state of an unreadable token file are each
//! answered by the serving layer before any host verb runs. Each detail
//! carries nothing: most of them reach a caller nobody has authenticated, so
//! anything a detail held would be told to whoever asked. The serving layer's
//! hello and bearer middleware raise them; `serve/bad-request`'s late-body arm
//! waits on the body-arrival bound, a later task of the serving phase.
//!
//! The pairing between a code and its detail is structural rather than a rule
//! constructors keep: [`ErrorEnvelope::new`] takes the code from the detail,
//! and the read path refuses an envelope whose code is not the code its detail
//! carries. `ReasonCode` is matched without a wildcard in this module's tests,
//! so a code minted without its detail does not compile.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::address::VaultRoot;
use crate::apply::ApplyReport;
use crate::approval::Approval;
use crate::archive::AuditPurgeRefusal;
use crate::attempt::EarlierAttempt;
use crate::audit::{AuditFault, ChangeRecord, HistoryId};
use crate::cursor::{CursorOrderChanged, PagedRows};
use crate::document::DocumentPath;
use crate::finding_row::{CandidateHead, Hint};
use crate::history::AuditReadRefusal;
use crate::name::VaultName;
use crate::plan::document::ResolvedPlan;
use crate::plan::forecast::Forecast;
use crate::plan::outcome::{
    InterruptionCause, PlanFault, RefusedCheck, SchemaViolation, UnresolvedOperation,
};
use crate::plan::root::RootIdentity;
use crate::product::Unsatisfied;
use crate::read::cat::SourceRefusal;
use crate::read::validate::RuleSet;
use crate::reading::Rung;
use crate::reload::{ControlFile, ReloadFailure};
use crate::review::{Review, ReviewSources};
use crate::target::ResolutionTarget;
use crate::token::TokenLabel;
use crate::transition::TransitionWithheld;
use crate::trust::{NotReady, UntrustedReason};
use crate::vault::migrate::MigrationRefusal;
use crate::vault::rebuild::RebuildRefusal;
use crate::vault::recover_audit::AuditRecoveryRefusal;

/// What planning an approved request again gave, where that is not the plan
/// its approval stands for.
///
/// On the wire it is an object tagged `gave`: `{"gave":"nothing_to_change"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "gave", rename_all = "snake_case")]
#[non_exhaustive]
#[allow(clippy::large_enum_variant)] // A refusal holds the one value there is behind its own box.
pub enum FreshPlanning {
    /// Another plan, in short, with an approval of its own.
    #[non_exhaustive]
    Review {
        /// Every change and every warning of the fresh plan.
        review: Review,
    },
    /// Another plan, in full, with an approval of its own.
    #[non_exhaustive]
    Plan {
        /// The fresh plan.
        plan: ResolvedPlan,
        /// What it would do beyond the transitions it names.
        forecast: Forecast,
        /// Send this back with the same request to apply exactly this plan.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<Approval>,
    },
    /// A refusal: the request no longer plans.
    #[non_exhaustive]
    Refusal {
        /// The refusal a preview of the request answers now.
        refusal: ErrorEnvelope,
    },
    /// Nothing is left for this request to change. It says no more than that:
    /// for `init`, a schema already stands or the registration names one
    /// elsewhere, and it can be another than the one previewed.
    NothingToChange {},
}

impl FreshPlanning {
    /// What the preview `report` gave.
    pub fn previewed(report: ApplyReport) -> Self {
        match report {
            ApplyReport::Previewed {
                plan,
                forecast,
                approval,
            } => FreshPlanning::Plan {
                plan,
                forecast,
                approval,
            },
            ApplyReport::Reviewed { review } => FreshPlanning::Review { review },
            ApplyReport::Applied { .. }
            | ApplyReport::Written { .. }
            | ApplyReport::AlreadyApplied { .. } => {
                unreachable!("a planning that gave another plan wrote nothing")
            }
        }
    }

    /// The `refusal` the planning ended in.
    pub const fn refused(refusal: ErrorEnvelope) -> Self {
        FreshPlanning::Refusal { refusal }
    }

    /// Nothing is left to change.
    pub const fn nothing_to_change() -> Self {
        FreshPlanning::NothingToChange {}
    }
}

/// Who holds a contended maintainer lock, as far as its diagnostic says.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum MaintainerIdentity {
    /// The lock diagnostic identified its holder.
    #[non_exhaustive]
    Named {
        /// The process id reported by the holder.
        pid: u32,
        /// The Norn version reported by the holder.
        version: String,
        /// Whole seconds since the Unix epoch when the holder took the lock.
        started_unix_seconds: u64,
    },
    /// The lock is held, but its diagnostic could not identify the holder.
    Unknown {},
}

impl MaintainerIdentity {
    /// An identified maintainer.
    pub fn named(pid: u32, version: impl Into<String>, started_unix_seconds: u64) -> Self {
        Self::Named {
            pid,
            version: version.into(),
            started_unix_seconds,
        }
    }

    /// A maintainer whose diagnostic identity is unavailable.
    pub const fn unknown() -> Self {
        Self::Unknown {}
    }
}

/// Which shape rule a request's own count, membership part or summary
/// violated, as `request/out-of-bound` names it.
///
/// Five counts are bounded: how many rows a page holds, how many values one
/// membership part names, how many groups one count summary shows over all its
/// keys, and how many `targets` and how many `sections` one `get` names. The
/// same code carries two empty shapes: a membership part naming no value and a
/// summary naming no key. A count bound carries what the request named and the
/// most it may be; a membership bound carries the key its part is on.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequestBound {
    /// A page limit outside 1 to the most rows a page holds: a limit of 0 is
    /// refused as a limit over the maximum is.
    #[non_exhaustive]
    PageRows {
        /// The limit the request named.
        given: usize,
        /// The most rows a page holds.
        ceiling: usize,
    },
    /// A membership part naming more values than one part holds.
    #[non_exhaustive]
    MembershipValues {
        /// The key the part is on.
        key: String,
        /// How many values the part named.
        given: usize,
        /// The most values one part names.
        ceiling: usize,
    },
    /// A membership part naming no value at all. The wire refuses such a
    /// part when a request is read, so only a request built in-process
    /// reaches a store with one and is refused under this bound.
    #[non_exhaustive]
    EmptyMembership {
        /// The key the empty part is on.
        key: String,
    },
    /// A count summary asking for no group of each key, or for more groups in
    /// all than one summary holds.
    #[non_exhaustive]
    SummaryGroups {
        /// How many distinct keys the summary names.
        keys: usize,
        /// How many groups of each key it asks for.
        limit: usize,
        /// The most groups one summary holds, over all its keys.
        ceiling: usize,
    },
    /// A count summary naming no key to break the matches down by.
    #[non_exhaustive]
    EmptySummary {},
    /// A `get` whose `targets` list names none, or more than one request
    /// holds.
    #[non_exhaustive]
    Targets {
        /// How many targets the request named.
        given: usize,
        /// The most targets one request names.
        ceiling: usize,
    },
    /// A `get` naming more sections than one request holds.
    #[non_exhaustive]
    Sections {
        /// How many sections the request named.
        given: usize,
        /// The most sections one request names.
        ceiling: usize,
    },
}

impl RequestBound {
    /// A page limit of `given` rows, outside 1 to `ceiling`.
    pub const fn page_rows(given: usize, ceiling: usize) -> Self {
        RequestBound::PageRows { given, ceiling }
    }

    /// A membership part on `key` naming `given` values, over `ceiling`.
    pub fn membership_values(key: impl Into<String>, given: usize, ceiling: usize) -> Self {
        RequestBound::MembershipValues {
            key: key.into(),
            given,
            ceiling,
        }
    }

    /// A membership part on `key` naming no value at all.
    pub fn empty_membership(key: impl Into<String>) -> Self {
        RequestBound::EmptyMembership { key: key.into() }
    }

    /// A count summary of `keys` keys showing `limit` groups of each, which is
    /// none or more than `ceiling` in all.
    pub const fn summary_groups(keys: usize, limit: usize, ceiling: usize) -> Self {
        RequestBound::SummaryGroups {
            keys,
            limit,
            ceiling,
        }
    }

    /// A count summary naming no key.
    pub const fn empty_summary() -> Self {
        RequestBound::EmptySummary {}
    }

    /// A `targets` list of `given` targets, outside 1 to `ceiling`.
    pub const fn targets(given: usize, ceiling: usize) -> Self {
        RequestBound::Targets { given, ceiling }
    }

    /// A `sections` list of `given` names, over `ceiling`.
    pub const fn sections(given: usize, ceiling: usize) -> Self {
        RequestBound::Sections { given, ceiling }
    }
}

/// A part of a request, as `request/part-not-taken` names the one an answer
/// does not take.
///
/// On the wire it is an object tagged `kind`: `{"kind":"cursor"}`. A part of
/// a kind this build knows but whose value it does not — a predicate, a sort
/// key or an anchor minted after it — is `{"kind":"unknown","name":"a sort
/// key"}`, where the name is words for a person and clients never match on
/// it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequestPart {
    /// The anchor a target names: a heading or a block.
    Anchor,
    /// A column the request projects.
    Column,
    /// The cursor the request continues from.
    Cursor,
    /// The page limit the request names.
    Limit,
    /// The nested collection the request pages.
    Collection,
    /// A section the request names in `sections`.
    Section,
    /// A part this build does not know.
    #[non_exhaustive]
    Unknown {
        /// The part in words, for a person reading a message or a log.
        /// Clients never match on it.
        name: String,
    },
}

impl RequestPart {
    /// A part this build does not know, named `name` in words.
    pub fn unknown(name: impl Into<String>) -> Self {
        RequestPart::Unknown { name: name.into() }
    }
}

/// The shape of answer a request asks for, as `request/part-not-taken` names
/// the one that does not take a part.
///
/// On the wire it is the flat string itself: `"collection_page"`,
/// `"summary"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AnswerShape {
    /// One page of one nested collection of a document.
    CollectionPage,
    /// One document's record.
    Record,
    /// The section a heading anchor names.
    Section,
    /// The block a block anchor names.
    Block,
    /// A `validate` or `count` summary: one answer, unpaged.
    Summary,
    /// One whole document's source, as `cat` returns it.
    Source,
    /// One result for each of the `targets` a `get` lists.
    Targets,
}

/// Why the store answered a read with no rows, as `host/read-failed` carries
/// it.
///
/// Retention refusals distinguish a restart after expiry from retryable
/// capacity or coordination and an operator quota that must change. A read the store finds
/// its derived data damaged for is not one of these: it answers
/// `host/entry-untrusted` with the untrusted reason whose `kind` is
/// `store_damaged_rebuilding`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReadFailure {
    /// A retained count expired or its store was replaced. Start a new count.
    CountCursorExpired {},
    /// Retained storage cannot admit this continuation. Retry after expiry.
    CountResultCapacity { retry_after_millis: Option<u64> },
    /// An operator disk quota is too small; restarting cannot help.
    CountResultTooLarge { max_bytes: u64 },
    /// Result coordination is occupied. Retry the same continuation.
    CountResultBusy {},
    /// Disposable count storage failed; source-store trust is unaffected.
    CountResult {},
    /// The store refused a statement the read ran: its file, its driver or
    /// its environment refused, and the detail is the store's own account.
    /// A fault of the environment may pass, so the same read may later be
    /// answered.
    Statement {},
    /// A document the request must read could not be read: the machine refused
    /// its bytes. The entry is still serving, and no trust was withdrawn; the
    /// same request is answered once the document reads again.
    UnreadableDocument {},
    /// The declaration the read was compiled under was read from a schema
    /// other than the one the store's snapshot pins. Each fingerprint is
    /// `null` for no schema. It is a host defect, not advice to try the read
    /// again as it stands.
    #[non_exhaustive]
    DeclarationNotPinned {
        /// The fingerprint of the schema the declaration was read from.
        declared_under: Option<String>,
        /// The fingerprint of the schema the snapshot pins.
        pinned: Option<String>,
    },
}

impl ReadFailure {
    pub const fn count_cursor_expired() -> Self {
        Self::CountCursorExpired {}
    }
    pub const fn count_result_capacity(retry_after_millis: Option<u64>) -> Self {
        Self::CountResultCapacity { retry_after_millis }
    }
    pub const fn count_result_too_large(max_bytes: u64) -> Self {
        Self::CountResultTooLarge { max_bytes }
    }
    pub const fn count_result_busy() -> Self {
        Self::CountResultBusy {}
    }
    pub const fn count_result() -> Self {
        Self::CountResult {}
    }

    /// A statement the store refused.
    pub const fn statement() -> Self {
        ReadFailure::Statement {}
    }

    /// A document the machine refused to read.
    pub const fn unreadable_document() -> Self {
        ReadFailure::UnreadableDocument {}
    }

    /// A declaration read under `declared_under` against a snapshot pinning
    /// `pinned`.
    pub const fn declaration_not_pinned(
        declared_under: Option<String>,
        pinned: Option<String>,
    ) -> Self {
        ReadFailure::DeclarationNotPinned {
            declared_under,
            pinned,
        }
    }
}

// A new code needs an arm in this crate's test helper `a_detail`, whose match
// has no wildcard, so the crate's tests stop compiling without one; and a
// representative detail in `norn-serve`'s `http/tests/wire.rs`, the only test
// that walks `ReasonCode::ALL` to the code's status on the wire. (A plain
// comment: the doc comment below is published as the JSON Schema description.)
/// The code a refusal is filed under.
///
/// A code is a flat namespaced string — `namespace/what-happened` — and the
/// list holds every code the system can emit today.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub enum ReasonCode {
    /// `host/duplicate-root` — more than one registered name resolves to this
    /// vault's root, so none of them is served until the registry names one.
    /// The detail is every name that resolves to it.
    #[serde(rename = "host/duplicate-root")]
    HostDuplicateRoot,
    /// `host/shared-schema` — a registration's schema file, whether named by
    /// `schema_source` or the in-vault default, is the file another
    /// registration already uses, so a schema write for one vault would
    /// rewrite another's. The detail is every name that uses the file.
    #[serde(rename = "host/shared-schema")]
    HostSharedSchema,
    /// `host/entry-untrusted` — the vault entry's derived state cannot be
    /// trusted, so the request is refused rather than answered. The detail is
    /// the reason the state is untrusted.
    #[serde(rename = "host/entry-untrusted")]
    HostEntryUntrusted,
    /// `host/maintainer-contended` — another process currently maintains this
    /// vault's derived state.
    #[serde(rename = "host/maintainer-contended")]
    HostMaintainerContended,
    /// `host/unknown-vault` — this host serves no vault under the requested
    /// name: a registry read answers from the serving set. The detail is the
    /// name that was asked for.
    #[serde(rename = "host/unknown-vault")]
    HostUnknownVault,
    /// `host/registration-changed` — the name now serves a different
    /// registration from the one selected. The request did not run.
    #[serde(rename = "host/registration-changed")]
    HostRegistrationChanged,
    /// `host/already-served` — the host serves, or the registry file records,
    /// a registration under this name, so nothing was registered over it. The
    /// detail is the name and, unless the request repeats that registration's
    /// root, the name the host suggests instead.
    #[serde(rename = "host/already-served")]
    HostAlreadyServed,
    /// `host/entry-held` — the entry is holding something, or something is
    /// holding it: a request to take it out of service was refused, or a
    /// registration change under way (an unregistration or an edit) holds it
    /// and it is not served until that change commits or is refused. The
    /// detail is the name.
    #[serde(rename = "host/entry-held")]
    HostEntryHeld,
    /// `host/entry-not-ready` — the entry holds nothing the request can be
    /// answered from yet, or a read waited out its bound on a change the
    /// entry was still indexing. The detail is where the entry stands.
    #[serde(rename = "host/entry-not-ready")]
    HostEntryNotReady,
    /// `host/reader-unavailable` — the entry is serving and its read seam is
    /// not. The detail is the account the act that failed produced.
    #[serde(rename = "host/reader-unavailable")]
    HostReaderUnavailable,
    /// `host/registry-unwritable` — the registry file could not be read by
    /// this build or could not be written, so the registration change was not
    /// made and the registration that stood before it still stands. The
    /// detail is the act that refused and what refused it.
    #[serde(rename = "host/registry-unwritable")]
    HostRegistryUnwritable,
    /// `host/read-failed` — the store answered a read with no rows: its file,
    /// its driver or its environment refused a statement the read ran, or the
    /// declaration the read was compiled under is not the schema its snapshot
    /// pins, which is a host defect. Neither is anything the request can
    /// change. A read the store finds its derived data damaged for answers
    /// `host/entry-untrusted` instead, with the untrusted reason whose `kind`
    /// is `store_damaged_rebuilding`. The
    /// detail is which failure, and the store's own account.
    #[serde(rename = "host/read-failed")]
    HostReadFailed,
    /// `host/apply-not-run` — a lifecycle cause answered the apply before it
    /// published anything: a park, trust withheld or lost, damaged derived
    /// state, an attach that failed, or the host's teardown. No document was
    /// written. The detail is
    /// the cause, as the refusal it publishes, and the resolved plan where
    /// planning had finished.
    #[serde(rename = "host/apply-not-run")]
    HostApplyNotRun,
    /// `host/apply-outcome-unknown` — the apply was dropped without an answer
    /// after its publication began, so some of its targets may have landed.
    /// Sending the plan again finishes them. The detail is the resolved plan.
    #[serde(rename = "host/apply-outcome-unknown")]
    HostApplyOutcomeUnknown,
    /// `vault/ambiguous-root` — the most specific registered root containing
    /// the directory that was asked about is reached by more than one
    /// registration, so the ask names no one vault. A directory that several
    /// nested roots contain is not refused while one registration alone
    /// reaches the innermost of them. It answers a resolution of a directory
    /// and never a request against an entry: what a host refuses about entries
    /// it serves under names that resolve to one root is `host/duplicate-root`.
    /// The detail is every registered name that reaches that one root.
    #[serde(rename = "vault/ambiguous-root")]
    VaultAmbiguousRoot,
    /// `vault/root-unavailable` — a registered root the host cannot stat
    /// (missing, removed, or beneath a directory it may not search) is
    /// the root the directory that was asked about is, or lies under, by
    /// spelling. The host cannot say what the directory contains, so it is
    /// never answered as unregistered, and no name is suggested for it. It
    /// answers a resolution of a directory, like `vault/ambiguous-root`. The
    /// detail is the registration's name and its recorded root.
    #[serde(rename = "vault/root-unavailable")]
    VaultRootUnavailable,
    /// `vault/ambiguous-target` — the target the request named resolves to
    /// more than one document, so there is no one document to answer about.
    /// The detail is the target, the bounded head of what it resolves to, and
    /// what to ask to see the whole class.
    #[serde(rename = "vault/ambiguous-target")]
    VaultAmbiguousTarget,
    /// `vault/unknown-target` — the target the request named resolves to no
    /// document in this vault. The detail is the target.
    #[serde(rename = "vault/unknown-target")]
    VaultUnknownTarget,
    /// `vault/unknown-rule` — the schema rule the request named is not one
    /// the vault's pinned schema declares, so there are no findings citing it
    /// to answer with: an empty answer would say the rule holds everywhere.
    /// The detail is the rule.
    #[serde(rename = "vault/unknown-rule")]
    VaultUnknownRule,
    /// `vault/unknown-field` — a frontmatter field the request selects
    /// findings by is not one the vault knows: the pinned schema does not
    /// name it and no document carries it, so no finding is about it, and an
    /// empty answer would say the field is clean. The detail is the field and
    /// the known fields near it.
    #[serde(rename = "vault/unknown-field")]
    VaultUnknownField,
    /// `vault/reload-busy` — the vault is serving or settling a change, and
    /// other work holds it. At the ask that is explicit work — another
    /// reload, an apply, or a scheduled detach — and the control files were
    /// not read. A reload that lost its claim to newer work before a leg read
    /// its candidate says the same; one that lost it after its leg may have
    /// read them says only that it could not report its completion. A reload
    /// never meets this for the vault's own routine work, a
    /// watcher poll, a maintenance leg or a reconcile turn: it waits for that
    /// work instead. The detail carries nothing: the ask is repeated rather
    /// than resolved.
    #[serde(rename = "vault/reload-busy")]
    VaultReloadBusy,
    /// `vault/reload-failed` — the reload ran and did not leave the vault
    /// serving what its control files state. The detail is what it met; a
    /// failure met while the reload folded in the change the vault held says
    /// so in its message, since the candidate was then not read.
    #[serde(rename = "vault/reload-failed")]
    VaultReloadFailed,
    /// `vault/cursor-order-changed` — the cursor names no position in the
    /// order the request reads: it was minted under one order and continued
    /// under another — another schema's order, another key, or another
    /// direction, or for a hit's cursor a ranking by another ladder. The
    /// detail is the two orders.
    #[serde(rename = "vault/cursor-order-changed")]
    VaultCursorOrderChanged,
    /// `vault/unreadable-bound` — a value a comparing part names — an
    /// equality, an inequality, a membership, a before/after bound or a
    /// partial match — does not read as its key's declared type: on a key with
    /// a typed order it names no place in that order, and on a key declared
    /// `link` an equality, inequality or membership value names no link (a
    /// before/after bound on a `link` key is compared as raw text and never
    /// refused), and a partial match's text holds a square bracket or a
    /// vertical bar, which is refused rather than read as part of a link. The
    /// detail is the key and the value.
    #[serde(rename = "vault/unreadable-bound")]
    VaultUnreadableBound,
    /// `vault/plan-refused` — a check refused the apply before any target was
    /// published, so no target was written: a target drifted, a condition does
    /// not hold, a result would violate the vault schema, or a create's name
    /// is taken. The detail is the plan resolved afresh against what the vault
    /// holds now, its forecast, each check that refused, and each operation
    /// the fresh plan leaves for the caller.
    #[serde(rename = "vault/plan-refused")]
    VaultPlanRefused,
    /// `vault/approval-refused` — planning the request again did not give the
    /// plan its approval stands for, so nothing was written. The detail is
    /// what the fresh planning gave, and what is known of an earlier call with
    /// the same approval.
    #[serde(rename = "vault/approval-refused")]
    VaultApprovalRefused,
    /// `vault/root-changed` — the resolved plan was made against a root whose
    /// identity is not the vault's now, so nothing was written. The detail is
    /// the two identities.
    #[serde(rename = "vault/root-changed")]
    VaultRootChanged,
    /// `vault/plan-interrupted` — publication stopped after at least one of
    /// the plan's targets landed: a failure that partly landed, not a
    /// refusal. Sending the resolved plan again finishes it. The detail is
    /// the plan, the targets that landed, and what stopped it.
    #[serde(rename = "vault/plan-interrupted")]
    VaultPlanInterrupted,
    /// `vault/write-failed` — the filesystem refused the apply before any of
    /// its targets landed, so no document was written. The detail is the
    /// resolved plan and the failure.
    #[serde(rename = "vault/write-failed")]
    VaultWriteFailed,
    /// `vault/migration-refused` — a control file of the vault cannot be
    /// migrated as it stands: its version cannot be read, it is ahead of
    /// this build or at a version no step migrates from, its rewrite would
    /// lose a comment, or another writer changed it while the migration ran.
    /// Nothing was planned or written. The detail is the file and why.
    #[serde(rename = "vault/migration-refused")]
    VaultMigrationRefused,
    /// `request/out-of-bound` — a count the request names on its own shape is
    /// outside the range that count's bound holds it to — a page limit
    /// outside 1 to the maximum, too many values in one membership part, a
    /// summary's keys times its limit outside 1 to the most groups it shows, a
    /// `get`'s `targets` outside 1 to the most one request lists, or more
    /// `sections` than one request names — or a
    /// membership part names no value, or a summary no key, at all. It answers
    /// a store's refusal of each. The detail is which bound, the count the
    /// request named and the most it may be where the bound is a range, and
    /// the key a membership part is on.
    #[serde(rename = "request/out-of-bound")]
    RequestOutOfBound,
    /// `request/part-not-taken` — the request carries a part the answer it
    /// asks for does not take: an anchor or a column on a collection page, a
    /// column on a section or a block, a cursor or a limit on anything but a
    /// collection page, a collection beside a list of `targets`, `sections`
    /// beside a collection or a target naming a section or a block, a cursor on
    /// a summary, which is not paged, or a part this build does not know, which
    /// no answer takes. The detail is the part, and the answer that does not
    /// take it.
    #[serde(rename = "request/part-not-taken")]
    RequestPartNotTaken,
    /// `request/cursor-not-taken` — the cursor names no position among the
    /// rows the request pages: it names a position among another kind of
    /// row, or among another collection of a document, or among the same
    /// kind of row by a shape the request does not read — a tally's cursor
    /// minted grouping by other keys than the request's, or by the same keys
    /// in another order, or with a member naming no place in its key's order, a document finding's or an ordinal's cursor minted at another
    /// document than the one a get pages, a path order's document cursor carrying a sort
    /// value, a hit's, a facet's, a finding's, a document finding's or an
    /// ordinal's cursor carrying a schema fingerprint, which no page of those rows mints, or a position
    /// past what the store counts. It also answers a find, a search, a count, a
    /// validate, a repair or a describe continuing a cursor another query
    /// minted, and a
    /// request filtering by `today` whose cursor recorded no day, so continues
    /// another request. The detail is the rows the cursor names a
    /// position among and the rows the request pages.
    #[serde(rename = "request/cursor-not-taken")]
    RequestCursorNotTaken,
    /// `request/unreadable-target` — a link target the request selects findings
    /// by names no link: it is blank, or it holds part of a link's syntax
    /// without being one whole wikilink that names a note or a place in one,
    /// as `[[note` and `[[]]` do. The detail is the text.
    #[serde(rename = "request/unreadable-target")]
    RequestUnreadableTarget,
    /// `request/plan-invalid` — the plan's own shape is wrong: an identifier
    /// carried twice, a requirement naming no operation, operations requiring
    /// each other in a cycle, operations drawing content from each other in a
    /// cycle, or a resolved plan whose transitions are not what its
    /// operations do. Nothing was written. The detail is the fault and the
    /// operations or files involved. The caller's fix is to the plan: preview
    /// its operations again, never to wait for the vault.
    #[serde(rename = "request/plan-invalid")]
    RequestPlanInvalid,
    /// `request/unsatisfied` — the request's selection holds parts the
    /// builder could not apply as asked: a key the vault's field universe does
    /// not hold, a path part that is a bare directory or a glob that does not
    /// parse, and the like. A read answers such a part in-band and matches
    /// nothing. `repair` refuses with this code, in both modes, before it
    /// plans anything, so nothing was written. The detail is every such part,
    /// as the read would report it.
    #[serde(rename = "request/unsatisfied")]
    RequestUnsatisfied,
    /// `engine/not-enabled` — the vault has not enabled the rung the request
    /// asked for. The detail is the rung, and what to do about it.
    #[serde(rename = "engine/not-enabled")]
    EngineNotEnabled,
    /// `engine/unavailable` — the rung is enabled and no engine stands for it
    /// here and now. The detail is the rung and why.
    #[serde(rename = "engine/unavailable")]
    EngineUnavailable,
    /// `engine/failed` — the engine stands for the rung and this answer
    /// failed. The detail is the rung and the failure.
    #[serde(rename = "engine/failed")]
    EngineFailed,
    /// `serve/bad-request` — the server could not read the request as its
    /// route's shape: a body that is not JSON of that shape, or one that did
    /// not arrive in time. Nothing was dispatched. The detail carries
    /// nothing.
    #[serde(rename = "serve/bad-request")]
    ServeBadRequest,
    /// `serve/unauthorized` — the request carried no bearer, or one that
    /// matches no stored token, so nothing ran. The detail carries nothing: a
    /// caller holding no credential learns nothing about the stored ones.
    #[serde(rename = "serve/unauthorized")]
    ServeUnauthorized,
    /// `serve/hello-refused` — the hello named a label the host's token set
    /// does not hold, or a nonce that is not 64 lowercase hexadecimal digits,
    /// so the host answered with no MAC. The detail carries nothing.
    #[serde(rename = "serve/hello-refused")]
    ServeHelloRefused,
    /// `serve/request-too-large` — the request's body is over its route's
    /// bound, so it was refused before it was read whole and nothing ran. The
    /// detail carries nothing.
    #[serde(rename = "serve/request-too-large")]
    ServeRequestTooLarge,
    /// `serve/token-file-unreadable` — the token file changed and no longer
    /// reads, so the host refuses every request until it reads again: keeping
    /// the set it read before would keep a revoked token working. Nothing
    /// ran. The detail carries nothing — the host's log names the file and the
    /// fix — and a hello answered with it carries no MAC, so a dialer reads it
    /// as what an unverified listener said, not as a fact about the file.
    #[serde(rename = "serve/token-file-unreadable")]
    ServeTokenFileUnreadable,
    /// `serve/unknown-verb` — the request's path names no verb this host
    /// serves: no verb at all, or one whose phase has not landed on the wire
    /// route. Nothing ran. The detail carries nothing.
    #[serde(rename = "serve/unknown-verb")]
    ServeUnknownVerb,
    /// `serve/busy` — the host could not take the request up before its
    /// deadline: the wire route's in-flight bound was full, or the request
    /// waited out its deadline for a pool thread or its vault's mutation turn.
    /// Nothing ran, so the same request may be sent again. The detail carries
    /// nothing.
    #[serde(rename = "serve/busy")]
    ServeBusy,
    /// `serve/draining` — the host has begun to stop, and refused the request
    /// before running it: it arrived after the drain began, or it was waiting
    /// to run when the drain began. Nothing ran, so the same request may be
    /// sent to the next host. The detail carries nothing.
    #[serde(rename = "serve/draining")]
    ServeDraining,
    /// `serve/outcome-unknown` — the request was running when the host could
    /// no longer answer it, so whether it took effect is not known: read the
    /// state back, or send the same request again, which re-checks the state
    /// it changes. The detail carries nothing.
    #[serde(rename = "serve/outcome-unknown")]
    ServeOutcomeUnknown,
    /// `serve/drain-refused` — the host was asked to drain and was started
    /// explicitly, and an explicit host is never displaced, so it keeps
    /// serving. The detail carries nothing.
    #[serde(rename = "serve/drain-refused")]
    ServeDrainRefused,
    /// `token/label-taken` — `token add` named a label the token file already
    /// holds, so no token was minted. The detail is the label.
    #[serde(rename = "token/label-taken")]
    TokenLabelTaken,
    /// `token/unknown-label` — `token revoke` named a label the token file
    /// does not hold, so nothing was revoked. The detail is the label.
    #[serde(rename = "token/unknown-label")]
    TokenUnknownLabel,
    /// `token/last-token` — `token revoke` named the only token the file
    /// holds, and removing it would refuse every client, this one included,
    /// until the host restarts and mints another. Nothing was revoked. The
    /// detail is the label.
    #[serde(rename = "token/last-token")]
    TokenLastToken,
    /// `token/file-unwritable` — the token file could not be read or
    /// replaced, so the token change was not made. The detail is the act that
    /// refused and what refused it, and never a secret.
    #[serde(rename = "token/file-unwritable")]
    TokenFileUnwritable,
    /// `host/transition-ledger-refused` — the host's transition ledger is a
    /// file this build refuses to read: a version it does not know, a key it
    /// does not read, a mode open to others, or bytes that do not parse. Every
    /// registration is parked under it and none is opened until the file is
    /// repaired. The detail is the ledger's path and the remedy.
    #[serde(rename = "host/transition-ledger-refused")]
    HostTransitionLedgerRefused,
    /// `vault/transition-withheld` — an attach across a version change
    /// withheld the registration: the build would discard embeddings without
    /// approval, or cannot establish that opening it is safe. Nothing was
    /// opened. The detail is the registration and why it was withheld.
    #[serde(rename = "vault/transition-withheld")]
    VaultTransitionWithheld,
    /// `host/transition-unapproved` — a preparation named registrations whose
    /// transition needs an approval the request did not carry: a discard of
    /// embeddings without regeneration approval, or an unavailable root on a
    /// downgrade without approval for offline roots. Nothing was prepared.
    /// The detail is the names of those registrations.
    #[serde(rename = "host/transition-unapproved")]
    HostTransitionUnapproved,
    /// `serve/report-stale` — the check's report the preparation was handed
    /// does not describe what stands: its target build is not this build, or a
    /// registration's identity, class or planned work differs from the check
    /// run again. Nothing was prepared. The detail says what moved.
    #[serde(rename = "serve/report-stale")]
    ServeReportStale,
    /// `serve/host-unprepared` — the host that owns the channel does not know
    /// the preparation verb, so it cannot be prepared while it runs. Nothing
    /// was written; stop that host and run the step again. The detail is the
    /// running build.
    #[serde(rename = "serve/host-unprepared")]
    ServeHostUnprepared,
    /// `vault/rebuild-refused` — a rebuild's judgment of the vault refused
    /// it: authored state this build cannot read, embeddings it would discard
    /// without approval, an approval that no longer matches what stands, or a
    /// regeneration whose resources are not available locally. Nothing was
    /// discarded and nothing started. The detail is the vault and why.
    #[serde(rename = "vault/rebuild-refused")]
    VaultRebuildRefused,
    /// `vault/source-refused` — the target names a place in the vault whose
    /// file `cat` cannot return whole as text. No part of it is returned. The
    /// detail is the document's path and why.
    #[serde(rename = "vault/source-refused")]
    VaultSourceRefused,
    /// `host/audit-unavailable` — the vault's audit history could not save
    /// what has to be saved before the change, so the change was not made. The
    /// detail is the vault and why.
    #[serde(rename = "host/audit-unavailable")]
    HostAuditUnavailable,
    /// `vault/audit-recovery-refused` — the vault's audit history could not be
    /// made usable, or a new one was not started: the history still refuses,
    /// a new one was not approved or is not needed, or there is none. The
    /// detail is the vault and why.
    #[serde(rename = "vault/audit-recovery-refused")]
    VaultAuditRecoveryRefused,
    /// `host/audit-purge-refused` — an archived audit history was not deleted:
    /// no archive has the ID, a registered vault uses the history, the purge
    /// was not approved, or the files refused. The detail is the ID and why.
    #[serde(rename = "host/audit-purge-refused")]
    HostAuditPurgeRefused,
    /// `host/audit-read-refused` — an audit history was not read: no archive
    /// has the ID, a registered vault uses the history, the history refused,
    /// or a record that an export had selected is gone. The detail is why.
    #[serde(rename = "host/audit-read-refused")]
    HostAuditReadRefused,
}

impl ReasonCode {
    /// Every code the vocabulary holds, in declaration order.
    ///
    /// A surface that must answer each code — the fault classes, a status
    /// table, an exit-code table — walks this list in its tests, so a code
    /// minted without a row there fails a test rather than falling through a
    /// wildcard. The error suite holds it equal to the enum itself.
    pub const ALL: [ReasonCode; 64] = [
        ReasonCode::HostDuplicateRoot,
        ReasonCode::HostSharedSchema,
        ReasonCode::HostEntryUntrusted,
        ReasonCode::HostMaintainerContended,
        ReasonCode::HostUnknownVault,
        ReasonCode::HostRegistrationChanged,
        ReasonCode::HostAlreadyServed,
        ReasonCode::HostEntryHeld,
        ReasonCode::HostEntryNotReady,
        ReasonCode::HostReaderUnavailable,
        ReasonCode::HostRegistryUnwritable,
        ReasonCode::HostReadFailed,
        ReasonCode::HostApplyNotRun,
        ReasonCode::HostApplyOutcomeUnknown,
        ReasonCode::VaultAmbiguousRoot,
        ReasonCode::VaultRootUnavailable,
        ReasonCode::VaultAmbiguousTarget,
        ReasonCode::VaultUnknownTarget,
        ReasonCode::VaultUnknownRule,
        ReasonCode::VaultUnknownField,
        ReasonCode::VaultReloadBusy,
        ReasonCode::VaultReloadFailed,
        ReasonCode::VaultCursorOrderChanged,
        ReasonCode::VaultUnreadableBound,
        ReasonCode::VaultPlanRefused,
        ReasonCode::VaultApprovalRefused,
        ReasonCode::VaultRootChanged,
        ReasonCode::VaultPlanInterrupted,
        ReasonCode::VaultWriteFailed,
        ReasonCode::VaultMigrationRefused,
        ReasonCode::RequestOutOfBound,
        ReasonCode::RequestPartNotTaken,
        ReasonCode::RequestCursorNotTaken,
        ReasonCode::RequestUnreadableTarget,
        ReasonCode::RequestPlanInvalid,
        ReasonCode::RequestUnsatisfied,
        ReasonCode::EngineNotEnabled,
        ReasonCode::EngineUnavailable,
        ReasonCode::EngineFailed,
        ReasonCode::ServeBadRequest,
        ReasonCode::ServeUnauthorized,
        ReasonCode::ServeHelloRefused,
        ReasonCode::ServeRequestTooLarge,
        ReasonCode::ServeTokenFileUnreadable,
        ReasonCode::ServeUnknownVerb,
        ReasonCode::ServeBusy,
        ReasonCode::ServeDraining,
        ReasonCode::ServeOutcomeUnknown,
        ReasonCode::ServeDrainRefused,
        ReasonCode::TokenLabelTaken,
        ReasonCode::TokenUnknownLabel,
        ReasonCode::TokenLastToken,
        ReasonCode::TokenFileUnwritable,
        ReasonCode::HostTransitionLedgerRefused,
        ReasonCode::VaultTransitionWithheld,
        ReasonCode::HostTransitionUnapproved,
        ReasonCode::ServeReportStale,
        ReasonCode::ServeHostUnprepared,
        ReasonCode::VaultRebuildRefused,
        ReasonCode::VaultSourceRefused,
        ReasonCode::HostAuditUnavailable,
        ReasonCode::VaultAuditRecoveryRefused,
        ReasonCode::HostAuditPurgeRefused,
        ReasonCode::HostAuditReadRefused,
    ];
}

/// A list of vault names naming fewer than two of them.
///
/// A collision is more than one name reaching one thing, so a list holding one
/// name or none names no collision at all and is refused rather than carried.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TooFewNames;

impl fmt::Display for TooFewNames {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "a collision is between at least two distinct vault names; one name or none is no collision",
        )
    }
}

impl std::error::Error for TooFewNames {}

/// The vault names one collision is between: at least two, ascending, each
/// named once.
///
/// On the wire it is the array of names itself.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct NameSet(Vec<VaultName>);

impl NameSet {
    /// The collision `names` are between, or the reason those names are no
    /// collision.
    ///
    /// This is the one place the floor of two is judged. The shapes that carry
    /// a set take it already judged and refuse nothing themselves, so a
    /// collision that cannot be spelled is refused where the names are
    /// collected rather than at each shape that renders them.
    ///
    /// The names come out ascending and each named once, so the ascending
    /// order the carrying fields promise holds for every producer rather than
    /// for the ones that sorted first, and what is measured against the floor
    /// of two is what remains once a name handed in twice is one name.
    pub fn new(names: impl IntoIterator<Item = VaultName>) -> Result<Self, TooFewNames> {
        let mut names: Vec<VaultName> = names.into_iter().collect();
        names.sort();
        names.dedup();
        if names.len() < 2 {
            return Err(TooFewNames);
        }
        Ok(NameSet(names))
    }

    /// The names, ascending and each named once.
    pub fn names(&self) -> &[VaultName] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for NameSet {
    /// A set arrives as the array of names it is and is read back through the
    /// same grammar the constructor holds: an array naming fewer than two
    /// distinct names is no collision, so it refuses the read rather than
    /// landing as a refusal or a problem that names one vault or none.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let names = Vec::<VaultName>::deserialize(deserializer)?;
        NameSet::new(names).map_err(D::Error::custom)
    }
}

impl JsonSchema for NameSet {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("NameSet")
    }

    fn schema_id() -> Cow<'static, str> {
        Cow::Borrowed("norn_wire::NameSet")
    }

    /// The array a derive would describe, with the floor and the distinctness
    /// the reader keeps advertised as `minItems` and `uniqueItems`. A derive
    /// says an array of any length holding any names, so a surface validating
    /// against it would pass a list this crate refuses to read.
    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let name = generator.subschema_for::<VaultName>();
        json_schema!({
            "type": "array",
            "description": "The vault names one collision is between: at least two, ascending, each named once.",
            "items": name,
            "minItems": 2,
            "uniqueItems": true,
        })
    }
}

/// The typed payload one reason code carries.
///
/// One detail shape per code, and the detail's `code` tag *is* the code:
/// `{"code":"host/entry-untrusted","reason":{"kind":"watcher_overflow"}}`.
///
/// A detail composes the types the rest of the vocabulary already uses — an
/// untrusted entry's detail is the same reason its trust state carries.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "code")]
#[non_exhaustive]
pub enum ErrorDetail {
    /// The detail of `host/duplicate-root`: every registered name that
    /// resolves to the one vault root.
    #[serde(rename = "host/duplicate-root")]
    #[non_exhaustive]
    DuplicateRoot {
        /// The colliding names, at least two, each echoed back as the typed
        /// name: the registry holds them as names parsed through the grammar,
        /// and the refusal hands the same parsed values back rather than
        /// strings a reader would have to parse again. They arrive ascending
        /// and each named once.
        aliases: NameSet,
    },
    /// The detail of `host/shared-schema`: every registered name whose schema
    /// file is the one file.
    #[serde(rename = "host/shared-schema")]
    #[non_exhaustive]
    SharedSchema {
        /// The names sharing the file, at least two, ascending and each named
        /// once: the same typed set a duplicate root carries.
        aliases: NameSet,
    },
    /// The detail of `host/entry-untrusted`: why the entry's derived state
    /// cannot be trusted.
    #[serde(rename = "host/entry-untrusted")]
    #[non_exhaustive]
    EntryUntrusted {
        /// Why the entry's derived state cannot be trusted.
        reason: UntrustedReason,
    },
    /// The detail of `host/maintainer-contended`: who holds maintainership, as
    /// far as the lock diagnostic can say.
    #[serde(rename = "host/maintainer-contended")]
    #[non_exhaustive]
    MaintainerContended {
        /// The incumbent maintainer's diagnostic identity.
        incumbent: MaintainerIdentity,
    },
    /// The detail of `host/unknown-vault`: the name the request asked for.
    #[serde(rename = "host/unknown-vault")]
    #[non_exhaustive]
    UnknownVault {
        /// The vault name the request asked for, echoed back as the typed
        /// name: the request named it through the grammar, and the refusal
        /// hands the same parsed value back rather than a string a reader
        /// would have to parse again.
        name: VaultName,
    },
    /// The name whose registration changed since selection.
    #[serde(rename = "host/registration-changed")]
    #[non_exhaustive]
    RegistrationChanged {
        /// The registered name.
        name: VaultName,
    },
    /// The detail of `host/already-served`: the name already in service,
    /// and, unless the request's root is already reached under a recorded
    /// name, which would refuse any other name as a duplicate, the one the
    /// host suggests registering under instead.
    #[serde(rename = "host/already-served")]
    #[non_exhaustive]
    AlreadyServed {
        /// The name an entry already stands under.
        name: VaultName,
        /// The name the host suggests instead: free in the serving set when
        /// the refusal was made, and never the refused name itself. It
        /// follows the rule a `vault resolve` of an unregistered directory
        /// suggests by, so a suggestion another registration took first is
        /// refused carrying the next one. Absent when the request names the
        /// root the name already serves or the registry file records under
        /// it, judged by filesystem identity and not by spelling: that is a
        /// repeat of the registration, which needs no second name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suggested_name: Option<VaultName>,
    },
    /// The detail of `host/entry-held`: the name whose entry is held.
    #[serde(rename = "host/entry-held")]
    #[non_exhaustive]
    EntryHeld {
        /// The name the held entry stands under.
        name: VaultName,
    },
    /// The detail of `host/entry-not-ready`: where the entry stands.
    #[serde(rename = "host/entry-not-ready")]
    #[non_exhaustive]
    EntryNotReady {
        /// What the entry is doing instead of serving, with the counters a
        /// poll would have read.
        state: NotReady,
    },
    /// The detail of `host/reader-unavailable`: why the read seam is down.
    #[serde(rename = "host/reader-unavailable")]
    #[non_exhaustive]
    ReaderUnavailable {
        /// The refusal in words, for a person reading a message or a log.
        /// Clients never match on it.
        detail: String,
    },
    /// The detail of `host/registry-unwritable`: why the registry file could
    /// not be read or written.
    #[serde(rename = "host/registry-unwritable")]
    #[non_exhaustive]
    RegistryUnwritable {
        /// The act that refused and what refused it, in words, for a person
        /// reading a message or a log. Clients never match on it.
        detail: String,
    },
    /// The detail of `host/read-failed`: which failure, and the store's own
    /// account of it.
    #[serde(rename = "host/read-failed")]
    #[non_exhaustive]
    ReadFailed {
        /// Which failure the store met, with the two fingerprints where the
        /// declaration was not the pinned schema's.
        failure: ReadFailure,
        /// The store's own account of what refused, in words, for a person
        /// reading a message or a log. Clients never match on it.
        detail: String,
    },
    /// The detail of `host/apply-not-run`: the lifecycle cause, and the
    /// resolved plan where planning had finished. The cause is a lifecycle
    /// refusal under its own code: a park, trust withheld or lost, damaged
    /// derived state, an attach that failed, or the host's teardown or the
    /// entry's destruction.
    #[serde(rename = "host/apply-not-run")]
    #[non_exhaustive]
    ApplyNotRun {
        /// The refusal the cause publishes, under its own code.
        cause: ErrorEnvelope,
        /// The resolved plan, and `null` where the apply stopped before
        /// planning finished.
        plan: Option<ResolvedPlan>,
    },
    /// The detail of `host/apply-outcome-unknown`: the resolved plan. Some of
    /// its targets may have landed; sending it again finishes them.
    #[serde(rename = "host/apply-outcome-unknown")]
    #[non_exhaustive]
    ApplyOutcomeUnknown {
        /// The resolved plan.
        plan: ResolvedPlan,
    },
    /// The detail of `vault/ambiguous-root`: every registered name that
    /// reaches the most specific registered root containing the directory that
    /// was asked about. No entry is involved; the ask is a resolution of a
    /// directory.
    #[serde(rename = "vault/ambiguous-root")]
    #[non_exhaustive]
    AmbiguousRoot {
        /// The candidate names, at least two, each echoed back as the typed
        /// name. They arrive ascending and each named once.
        candidates: NameSet,
    },
    /// The detail of `vault/root-unavailable`: the registration whose root the
    /// host cannot stat, and the root as recorded. No entry is involved; the
    /// ask is a resolution of a directory.
    #[serde(rename = "vault/root-unavailable")]
    #[non_exhaustive]
    RootUnavailable {
        /// The registration's name, echoed back as the typed name.
        name: VaultName,
        /// The root the registration records, which is the one that cannot be
        /// read.
        root: VaultRoot,
    },
    /// The detail of `vault/ambiguous-target`: the target, the head of the
    /// documents it resolves to, and the request that enumerates the rest. It
    /// is the same bounded head and the same hint a finding over the class
    /// carries, so a refusal and a finding say one thing.
    #[serde(rename = "vault/ambiguous-target")]
    #[non_exhaustive]
    AmbiguousTarget {
        /// The target the request named.
        target: ResolutionTarget,
        /// The documents it resolves to, in the resolution ladder's order,
        /// and how many there were.
        head: CandidateHead,
        /// What to ask to see the whole class.
        hint: Hint,
    },
    /// The detail of `vault/unknown-target`: the target the request named.
    #[serde(rename = "vault/unknown-target")]
    #[non_exhaustive]
    UnknownTarget {
        /// The target the request named, echoed back as the typed target: the
        /// request named it through the grammar, and the refusal hands the
        /// same parsed value back.
        target: ResolutionTarget,
    },
    /// The detail of `vault/unknown-rule`: the rule the request named.
    #[serde(rename = "vault/unknown-rule")]
    #[non_exhaustive]
    UnknownRule {
        /// The rule's name, as the request wrote it.
        rule: String,
    },
    /// The detail of `vault/unknown-field`: the field the request named, and
    /// the known fields it may have meant.
    #[serde(rename = "vault/unknown-field")]
    #[non_exhaustive]
    UnknownField {
        /// The field, as the request wrote it.
        field: String,
        /// Fields the vault knows that are near it, nearest first.
        did_you_mean: Vec<String>,
    },
    /// The detail of `vault/reload-busy`, which carries nothing.
    #[serde(rename = "vault/reload-busy")]
    ReloadBusy {},
    /// The detail of `vault/reload-failed`: what the reload met.
    #[serde(rename = "vault/reload-failed")]
    #[non_exhaustive]
    ReloadFailed {
        /// Why the reload did not leave the vault serving what its control
        /// files state.
        failure: ReloadFailure,
    },
    /// The detail of `vault/cursor-order-changed`: the order the cursor was
    /// minted under, and the order that stands.
    #[serde(rename = "vault/cursor-order-changed")]
    #[non_exhaustive]
    CursorOrderChanged {
        /// The order the cursor named and the order that stands, as the
        /// continuation's own account of the change.
        order: CursorOrderChanged,
    },
    /// The detail of `vault/unreadable-bound`: the key and the value.
    #[serde(rename = "vault/unreadable-bound")]
    #[non_exhaustive]
    UnreadableBound {
        /// The key whose declared type the value was read against.
        key: String,
        /// The value that does not read as that key's declared type.
        value: String,
    },
    /// The detail of `vault/plan-refused`: the plan resolved afresh, its
    /// forecast, each check that refused, and each operation the fresh plan
    /// leaves out. Applying the fresh plan is the caller's decision.
    #[serde(rename = "vault/plan-refused")]
    #[non_exhaustive]
    PlanRefused {
        /// The plan resolved afresh against what the vault holds now. It
        /// leaves out every operation whose targets all landed and every
        /// operation it lists as unresolved. Absent from a short answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<ResolvedPlan>,
        /// What the fresh plan would do beyond the transitions it names:
        /// every target that drifted, and the folders it makes and removes.
        /// Absent from a short answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        forecast: Option<Box<Forecast>>,
        /// The short answer's review of the fresh plan, in place of `plan` and
        /// `forecast`. It has no approval: change the request, or preview
        /// again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review: Option<Box<Review>>,
        /// Each check that refused.
        checks: Vec<RefusedCheck>,
        /// Every rule set the schema violations among `checks` cite, each
        /// once, in the order of its identity; empty where none cites one.
        /// The forecast's own `rule_sets` resolve its violations under the
        /// same identities.
        rule_sets: Vec<RuleSet>,
        /// Each operation the fresh plan leaves out for the caller to dispose
        /// of, and why.
        unresolved: Vec<UnresolvedOperation>,
        /// Targets of the refused plan already at their after-states,
        /// whichever writer completed them. This attempt published nothing.
        #[serde(default)]
        landed: Vec<DocumentPath>,
    },
    /// The detail of `vault/approval-refused`: what planning the request again
    /// gave, and what is known of an earlier call with the same approval.
    #[serde(rename = "vault/approval-refused")]
    #[non_exhaustive]
    ApprovalRefused {
        /// What the fresh planning gave.
        fresh: Box<FreshPlanning>,
        /// What is known of an earlier call that sent the same approval. Absent
        /// where Norn found none that wrote a file among the records it may
        /// use. It uses none past the age limit, of another vault root or of an
        /// earlier history, so such a call can still have written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        earlier: Option<Box<EarlierAttempt>>,
    },
    /// The detail of `vault/root-changed`: the identity the plan was resolved
    /// against, and the vault's.
    #[serde(rename = "vault/root-changed")]
    #[non_exhaustive]
    RootChanged {
        /// The root identity the plan carries.
        expected: RootIdentity,
        /// The vault's root identity now.
        found: RootIdentity,
    },
    /// The detail of `vault/plan-interrupted`: the plan, the targets that
    /// landed, what stopped publication, and what its force let through in
    /// what landed. Sending the plan again finishes it.
    #[serde(rename = "vault/plan-interrupted")]
    #[non_exhaustive]
    PlanInterrupted {
        /// The resolved plan.
        plan: ResolvedPlan,
        /// Every target that landed.
        landed: Vec<DocumentPath>,
        /// What stopped publication.
        cause: InterruptionCause,
        /// Every schema violation a landed target introduces that the plan's
        /// force let through. Empty for a plan that is not forced, and for a
        /// forced plan whose landed results introduce no violation.
        forced: Vec<SchemaViolation>,
        /// Every rule set the violations in `forced` cite, each once, in the
        /// order of its identity; empty where none cites one.
        rule_sets: Vec<RuleSet>,
    },
    /// The detail of `vault/write-failed`: the plan, confirmed targets, and
    /// the failure that stopped this attempt before it published a target.
    #[serde(rename = "vault/write-failed")]
    #[non_exhaustive]
    WriteFailed {
        /// The resolved plan.
        plan: ResolvedPlan,
        /// The failure in words, for a person reading a message or a log.
        /// Clients never match on it.
        detail: String,
        /// Targets already confirmed at their after-states; this attempt
        /// published nothing before the filesystem failed.
        #[serde(default)]
        landed: Vec<DocumentPath>,
    },
    /// The detail of `vault/migration-refused`: the control file, and why it
    /// was not migrated.
    #[serde(rename = "vault/migration-refused")]
    #[non_exhaustive]
    MigrationRefused {
        /// The control file, by its role.
        file: ControlFile,
        /// Why it was not migrated.
        reason: MigrationRefusal,
    },
    /// The detail of `request/out-of-bound`: which bound, the count the
    /// request named and the most it may be where the bound is a range, and
    /// the key a membership part is on.
    #[serde(rename = "request/out-of-bound")]
    #[non_exhaustive]
    OutOfBound {
        /// The bound the request's own shape violated.
        bound: RequestBound,
    },
    /// The detail of `request/part-not-taken`: the part, and the answer that
    /// does not take it.
    #[serde(rename = "request/part-not-taken")]
    #[non_exhaustive]
    PartNotTaken {
        /// The part the request carries.
        part: RequestPart,
        /// The answer the request asks for, and `null` where the part is one
        /// this build does not know, which no answer takes.
        answer: Option<AnswerShape>,
    },
    /// The detail of `request/cursor-not-taken`: the rows the cursor names a
    /// position among, and the rows the request pages.
    #[serde(rename = "request/cursor-not-taken")]
    #[non_exhaustive]
    CursorNotTaken {
        /// The rows the cursor names a position among.
        cursor: PagedRows,
        /// The rows the request pages.
        paged: PagedRows,
    },
    /// The detail of `request/unreadable-target`: the text that names no link.
    #[serde(rename = "request/unreadable-target")]
    #[non_exhaustive]
    UnreadableTarget {
        /// The text, as the request wrote it.
        target: String,
    },
    /// The detail of `request/plan-invalid`: what is wrong with the plan's
    /// shape, and the operations or files involved.
    #[serde(rename = "request/plan-invalid")]
    #[non_exhaustive]
    PlanInvalid {
        /// The fault.
        fault: PlanFault,
    },
    /// The detail of `request/unsatisfied`: every part of the request's
    /// selection the builder could not apply as asked, in the order the
    /// request names them.
    #[serde(rename = "request/unsatisfied")]
    #[non_exhaustive]
    Unsatisfied {
        /// The parts, each as a read reports it in-band.
        parts: Vec<Unsatisfied>,
    },
    /// The detail of `engine/not-enabled`: which rung, and what enables it.
    #[serde(rename = "engine/not-enabled")]
    #[non_exhaustive]
    EngineNotEnabled {
        /// The rung the request asked for.
        rung: Rung,
        /// What to do about it, in words, for a person reading a message.
        detail: String,
    },
    /// The detail of `engine/unavailable`: which rung, and why no engine
    /// stands for it.
    #[serde(rename = "engine/unavailable")]
    #[non_exhaustive]
    EngineUnavailable {
        /// The rung the request asked for.
        rung: Rung,
        /// Why no engine stands for it, in words, for a person reading a
        /// message or a log.
        detail: String,
    },
    /// The detail of `engine/failed`: which rung, and how the answer failed.
    #[serde(rename = "engine/failed")]
    #[non_exhaustive]
    EngineFailed {
        /// The rung the request asked for.
        rung: Rung,
        /// The failure in words, for a person reading a message or a log.
        detail: String,
    },
    /// The detail of `serve/bad-request`, which carries nothing.
    #[serde(rename = "serve/bad-request")]
    BadRequest {},
    /// The detail of `serve/unauthorized`, which carries nothing.
    #[serde(rename = "serve/unauthorized")]
    Unauthorized {},
    /// The detail of `serve/hello-refused`, which carries nothing.
    #[serde(rename = "serve/hello-refused")]
    HelloRefused {},
    /// The detail of `serve/request-too-large`, which carries nothing.
    #[serde(rename = "serve/request-too-large")]
    RequestTooLarge {},
    /// The detail of `serve/token-file-unreadable`, which carries nothing.
    #[serde(rename = "serve/token-file-unreadable")]
    TokenFileUnreadable {},
    /// The detail of `serve/unknown-verb`, which carries nothing.
    #[serde(rename = "serve/unknown-verb")]
    UnknownVerb {},
    /// The detail of `serve/busy`, which carries nothing.
    #[serde(rename = "serve/busy")]
    Busy {},
    /// The detail of `serve/draining`, which carries nothing.
    #[serde(rename = "serve/draining")]
    Draining {},
    /// The detail of `serve/outcome-unknown`, which carries nothing.
    #[serde(rename = "serve/outcome-unknown")]
    OutcomeUnknown {},
    /// The detail of `serve/drain-refused`, which carries nothing.
    #[serde(rename = "serve/drain-refused")]
    DrainRefused {},
    /// The detail of `token/label-taken`: the label already in use.
    #[serde(rename = "token/label-taken")]
    #[non_exhaustive]
    TokenLabelTaken {
        /// The label `token add` named.
        label: TokenLabel,
    },
    /// The detail of `token/unknown-label`: the label no token is stored
    /// under.
    #[serde(rename = "token/unknown-label")]
    #[non_exhaustive]
    TokenUnknownLabel {
        /// The label `token revoke` named.
        label: TokenLabel,
    },
    /// The detail of `token/last-token`: the label of the only token stored.
    #[serde(rename = "token/last-token")]
    #[non_exhaustive]
    TokenLastToken {
        /// The label `token revoke` named.
        label: TokenLabel,
    },
    /// The detail of `token/file-unwritable`: why the token file could not
    /// be read or written.
    #[serde(rename = "token/file-unwritable")]
    #[non_exhaustive]
    TokenFileUnwritable {
        /// The act that refused and what refused it, in words, for a person
        /// reading a message or a log. It names a label, a key or a path,
        /// never a secret. Clients never match on it.
        detail: String,
    },
    /// The detail of `host/transition-ledger-refused`: the ledger file this
    /// build refuses, and what to do about it.
    #[serde(rename = "host/transition-ledger-refused")]
    #[non_exhaustive]
    TransitionLedgerRefused {
        /// The ledger file's path.
        path: String,
        /// What the operator does to make the file readable, in words.
        remedy: String,
    },
    /// The detail of `host/audit-unavailable`: the vault, and why its audit
    /// history could not save what the change needs saved first.
    #[serde(rename = "host/audit-unavailable")]
    #[non_exhaustive]
    AuditUnavailable {
        /// The registration, echoed back as the typed name.
        name: VaultName,
        /// Why the history could not save it.
        cause: AuditFault,
        /// What the host met, in words, for a person reading a message or a
        /// log. Clients never match on it.
        detail: String,
    },
    /// The detail of `vault/audit-recovery-refused`: the vault, and why its
    /// audit history was not recovered or replaced.
    #[serde(rename = "vault/audit-recovery-refused")]
    #[non_exhaustive]
    AuditRecoveryRefused {
        /// The registration, echoed back as the typed name.
        name: VaultName,
        /// Why the recovery was refused.
        refused: AuditRecoveryRefusal,
    },
    /// The detail of `host/audit-purge-refused`: the history asked for, and
    /// why it was not deleted.
    #[serde(rename = "host/audit-purge-refused")]
    #[non_exhaustive]
    AuditPurgeRefused {
        /// The history, echoed back.
        history: HistoryId,
        /// Why the purge was refused.
        refused: AuditPurgeRefusal,
    },
    /// The detail of `host/audit-read-refused`: why the history was not read.
    #[serde(rename = "host/audit-read-refused")]
    #[non_exhaustive]
    AuditReadRefused {
        /// Why the read was refused.
        refused: AuditReadRefusal,
    },
    /// The detail of `vault/transition-withheld`: the registration and why
    /// the attach withheld it.
    #[serde(rename = "vault/transition-withheld")]
    #[non_exhaustive]
    TransitionWithheld {
        /// The registration, echoed back as the typed name.
        name: VaultName,
        /// Why it was withheld.
        withheld: TransitionWithheld,
    },
    /// The detail of `host/transition-unapproved`: the registrations whose
    /// transition needs an approval the request did not carry.
    #[serde(rename = "host/transition-unapproved")]
    #[non_exhaustive]
    TransitionUnapproved {
        /// The registrations, each as the registry names it.
        vaults: Vec<VaultName>,
    },
    /// The detail of `serve/report-stale`: how the report no longer describes
    /// what stands.
    #[serde(rename = "serve/report-stale")]
    #[non_exhaustive]
    ReportStale {
        /// What moved, in words, for a person reading a message or a log.
        /// Clients never match on it.
        reason: String,
    },
    /// The detail of `serve/host-unprepared`: the running host's build.
    #[serde(rename = "serve/host-unprepared")]
    #[non_exhaustive]
    HostUnprepared {
        /// The build identity of the host that does not know the verb.
        build: String,
    },
    /// The detail of `vault/rebuild-refused`: the vault and why its rebuild
    /// was refused.
    #[serde(rename = "vault/rebuild-refused")]
    #[non_exhaustive]
    RebuildRefused {
        /// The vault, echoed back as the typed name.
        name: VaultName,
        /// Why the rebuild was refused.
        refused: RebuildRefusal,
    },
    /// The detail of `vault/source-refused`: the document and why its source
    /// was not returned.
    #[serde(rename = "vault/source-refused")]
    #[non_exhaustive]
    SourceRefused {
        /// The document's path in the vault.
        path: DocumentPath,
        /// Why its source was not returned.
        reason: SourceRefusal,
    },
}

impl ErrorDetail {
    /// The detail of `host/duplicate-root`, for the colliding `aliases`.
    ///
    /// The floor is the set's: a caller that holds one has names a collision
    /// can be spelled with, so there is nothing left for this to refuse.
    pub fn duplicate_root(aliases: NameSet) -> Self {
        ErrorDetail::DuplicateRoot { aliases }
    }

    /// The detail of `host/shared-schema`, for the `aliases` sharing one
    /// schema file. The floor is the set's.
    pub fn shared_schema(aliases: NameSet) -> Self {
        ErrorDetail::SharedSchema { aliases }
    }

    /// The detail of `host/entry-untrusted`, for `reason`.
    pub const fn entry_untrusted(reason: UntrustedReason) -> Self {
        ErrorDetail::EntryUntrusted { reason }
    }

    /// The detail of `host/maintainer-contended`, for `incumbent`.
    pub const fn maintainer_contended(incumbent: MaintainerIdentity) -> Self {
        Self::MaintainerContended { incumbent }
    }

    /// The detail of `host/unknown-vault`, for the requested `name`.
    pub const fn unknown_vault(name: VaultName) -> Self {
        ErrorDetail::UnknownVault { name }
    }

    /// The registration selected for `name` no longer stands.
    pub const fn registration_changed(name: VaultName) -> Self {
        ErrorDetail::RegistrationChanged { name }
    }

    /// The detail of `host/already-served`, for the `name` already in
    /// service and the `suggested_name` the host offers instead, none for an
    /// exact repeat of the registration.
    pub const fn already_served(name: VaultName, suggested_name: Option<VaultName>) -> Self {
        ErrorDetail::AlreadyServed {
            name,
            suggested_name,
        }
    }

    /// The detail of `host/entry-held`, for the held entry's `name`.
    pub const fn entry_held(name: VaultName) -> Self {
        ErrorDetail::EntryHeld { name }
    }

    /// The detail of `host/entry-not-ready`, for where the entry stands.
    pub const fn entry_not_ready(state: NotReady) -> Self {
        ErrorDetail::EntryNotReady { state }
    }

    /// The detail of `host/reader-unavailable`, described by `detail`.
    pub fn reader_unavailable(detail: impl Into<String>) -> Self {
        ErrorDetail::ReaderUnavailable {
            detail: detail.into(),
        }
    }

    /// The detail of `host/registry-unwritable`, described by `detail`.
    pub fn registry_unwritable(detail: impl Into<String>) -> Self {
        ErrorDetail::RegistryUnwritable {
            detail: detail.into(),
        }
    }

    /// The detail of `host/read-failed`, for `failure`, described by
    /// `detail`.
    pub fn read_failed(failure: ReadFailure, detail: impl Into<String>) -> Self {
        ErrorDetail::ReadFailed {
            failure,
            detail: detail.into(),
        }
    }

    /// The detail of `host/apply-not-run`, for the lifecycle `cause` and the
    /// resolved `plan` where planning had finished.
    pub fn apply_not_run(cause: ErrorEnvelope, plan: Option<ResolvedPlan>) -> Self {
        ErrorDetail::ApplyNotRun { cause, plan }
    }

    /// The detail of `host/apply-outcome-unknown`, for the resolved `plan`.
    pub const fn apply_outcome_unknown(plan: ResolvedPlan) -> Self {
        ErrorDetail::ApplyOutcomeUnknown { plan }
    }

    /// The detail of `vault/ambiguous-root`, for the `candidates` the
    /// directory resolves under.
    ///
    /// The floor is the set's: a caller that holds one has names an ambiguity
    /// can be spelled with, so there is nothing left for this to refuse.
    pub fn ambiguous_root(candidates: NameSet) -> Self {
        ErrorDetail::AmbiguousRoot { candidates }
    }

    /// The detail of `vault/root-unavailable`, for the registration `name`
    /// whose recorded `root` the host cannot stat.
    pub const fn root_unavailable(name: VaultName, root: VaultRoot) -> Self {
        ErrorDetail::RootUnavailable { name, root }
    }

    /// The detail of `vault/ambiguous-target`, for the `target` that resolves
    /// to the documents `head` heads.
    ///
    /// The head is the type a finding row carries, so the refusal and the
    /// finding carry one head bounded one way.
    pub const fn ambiguous_target(
        target: ResolutionTarget,
        head: CandidateHead,
        hint: Hint,
    ) -> Self {
        ErrorDetail::AmbiguousTarget { target, head, hint }
    }

    /// The detail of `vault/unknown-target`, for the `target` that resolves to
    /// no document.
    pub const fn unknown_target(target: ResolutionTarget) -> Self {
        ErrorDetail::UnknownTarget { target }
    }

    /// The detail of `vault/unknown-rule`, for the `rule` the pinned schema
    /// does not declare.
    pub fn unknown_rule(rule: impl Into<String>) -> Self {
        ErrorDetail::UnknownRule { rule: rule.into() }
    }

    /// The detail of `vault/unknown-field`, for the `field` the vault does not
    /// know and the known fields near it.
    pub fn unknown_field(field: impl Into<String>, did_you_mean: Vec<String>) -> Self {
        ErrorDetail::UnknownField {
            field: field.into(),
            did_you_mean,
        }
    }

    /// The detail of `vault/reload-busy`.
    pub const fn reload_busy() -> Self {
        ErrorDetail::ReloadBusy {}
    }

    /// The detail of `vault/reload-failed`, for what the reload met.
    pub const fn reload_failed(failure: ReloadFailure) -> Self {
        ErrorDetail::ReloadFailed { failure }
    }

    /// The detail of `vault/cursor-order-changed`, for the `order` that
    /// changed.
    pub const fn cursor_order_changed(order: CursorOrderChanged) -> Self {
        ErrorDetail::CursorOrderChanged { order }
    }

    /// The detail of `vault/unreadable-bound`, for the `key` whose declared
    /// type `value` does not read as.
    pub fn unreadable_bound(key: impl Into<String>, value: impl Into<String>) -> Self {
        ErrorDetail::UnreadableBound {
            key: key.into(),
            value: value.into(),
        }
    }

    /// The detail of `vault/plan-refused`, for the fresh `plan` and its
    /// `forecast`, the `checks` that refused and the `rule_sets` their schema
    /// violations cite, the `unresolved` operations, and the original plan's
    /// targets already `landed`.
    pub fn plan_refused(
        plan: ResolvedPlan,
        forecast: Forecast,
        checks: Vec<RefusedCheck>,
        rule_sets: Vec<RuleSet>,
        unresolved: Vec<UnresolvedOperation>,
        landed: Vec<DocumentPath>,
    ) -> Self {
        ErrorDetail::PlanRefused {
            plan: Some(plan),
            forecast: Some(Box::new(forecast)),
            review: None,
            checks,
            rule_sets,
            unresolved,
            landed,
        }
    }

    /// The short answer in place of this one: a refused plan's review, for a
    /// `vault/plan-refused` that carries the plan. Every other detail answers
    /// as it is.
    #[must_use]
    pub fn shortened(self, sources: &ReviewSources<'_>) -> Self {
        match self {
            ErrorDetail::PlanRefused {
                plan: Some(plan),
                forecast: Some(forecast),
                review: None,
                checks,
                rule_sets,
                unresolved,
                landed,
            } => ErrorDetail::PlanRefused {
                review: Some(Box::new(Review::of(&plan, &forecast, sources))),
                plan: None,
                forecast: None,
                checks,
                rule_sets,
                unresolved,
                landed,
            },
            detail => detail,
        }
    }

    /// The detail of `vault/approval-refused`, for what the `fresh` planning
    /// gave and what is known of an `earlier` call with the same approval.
    pub fn approval_refused(fresh: FreshPlanning, earlier: Option<EarlierAttempt>) -> Self {
        ErrorDetail::ApprovalRefused {
            fresh: Box::new(fresh),
            earlier: earlier.map(Box::new),
        }
    }

    /// The detail of `vault/root-changed`, for the `expected` identity the
    /// plan carries and the identity `found`.
    pub const fn root_changed(expected: RootIdentity, found: RootIdentity) -> Self {
        ErrorDetail::RootChanged { expected, found }
    }

    /// The detail of `vault/plan-interrupted`, for the `plan`, the targets
    /// `landed`, the `cause` that stopped it, and the violations its force let
    /// through in what landed, `forced`, which cite `rule_sets`.
    pub const fn plan_interrupted(
        plan: ResolvedPlan,
        landed: Vec<DocumentPath>,
        cause: InterruptionCause,
        forced: Vec<SchemaViolation>,
        rule_sets: Vec<RuleSet>,
    ) -> Self {
        ErrorDetail::PlanInterrupted {
            plan,
            landed,
            cause,
            forced,
            rule_sets,
        }
    }

    /// The detail of `vault/write-failed`, for the `plan`, described by
    /// `detail`, and targets already `landed`.
    pub fn write_failed(
        plan: ResolvedPlan,
        detail: impl Into<String>,
        landed: Vec<DocumentPath>,
    ) -> Self {
        ErrorDetail::WriteFailed {
            plan,
            detail: detail.into(),
            landed,
        }
    }

    /// The detail of `request/out-of-bound`, for the `bound` the request's
    /// own shape violated.
    pub const fn out_of_bound(bound: RequestBound) -> Self {
        ErrorDetail::OutOfBound { bound }
    }

    /// The detail of `request/part-not-taken`, for the `part` the `answer`
    /// does not take, and no answer for a part this build does not know.
    pub const fn part_not_taken(part: RequestPart, answer: Option<AnswerShape>) -> Self {
        ErrorDetail::PartNotTaken { part, answer }
    }

    /// The detail of `request/cursor-not-taken`, for a `cursor` naming a
    /// position among rows the request, paging `paged`, does not read it in.
    pub const fn cursor_not_taken(cursor: PagedRows, paged: PagedRows) -> Self {
        ErrorDetail::CursorNotTaken { cursor, paged }
    }

    /// The detail of `request/unreadable-target`, for the `target` that names
    /// no link.
    pub fn unreadable_target(target: impl Into<String>) -> Self {
        ErrorDetail::UnreadableTarget {
            target: target.into(),
        }
    }

    /// The detail of `vault/migration-refused`, for the control `file` and
    /// the `reason` it was not migrated.
    pub const fn migration_refused(file: ControlFile, reason: MigrationRefusal) -> Self {
        ErrorDetail::MigrationRefused { file, reason }
    }

    /// The detail of `request/plan-invalid`, for the `fault`.
    pub const fn plan_invalid(fault: PlanFault) -> Self {
        ErrorDetail::PlanInvalid { fault }
    }

    /// The detail of `request/unsatisfied`, for the `parts` of the selection
    /// the builder could not apply as asked.
    pub const fn unsatisfied(parts: Vec<Unsatisfied>) -> Self {
        ErrorDetail::Unsatisfied { parts }
    }

    /// The detail of `engine/not-enabled`, for `rung`, described by `detail`.
    pub fn engine_not_enabled(rung: Rung, detail: impl Into<String>) -> Self {
        ErrorDetail::EngineNotEnabled {
            rung,
            detail: detail.into(),
        }
    }

    /// The detail of `engine/unavailable`, for `rung`, described by `detail`.
    pub fn engine_unavailable(rung: Rung, detail: impl Into<String>) -> Self {
        ErrorDetail::EngineUnavailable {
            rung,
            detail: detail.into(),
        }
    }

    /// The detail of `engine/failed`, for `rung`, described by `detail`.
    pub fn engine_failed(rung: Rung, detail: impl Into<String>) -> Self {
        ErrorDetail::EngineFailed {
            rung,
            detail: detail.into(),
        }
    }

    /// The detail of `serve/bad-request`.
    pub const fn bad_request() -> Self {
        ErrorDetail::BadRequest {}
    }

    /// The detail of `serve/unauthorized`.
    pub const fn unauthorized() -> Self {
        ErrorDetail::Unauthorized {}
    }

    /// The detail of `serve/hello-refused`.
    pub const fn hello_refused() -> Self {
        ErrorDetail::HelloRefused {}
    }

    /// The detail of `serve/request-too-large`.
    pub const fn request_too_large() -> Self {
        ErrorDetail::RequestTooLarge {}
    }

    /// The detail of `serve/token-file-unreadable`.
    pub const fn token_file_unreadable() -> Self {
        ErrorDetail::TokenFileUnreadable {}
    }

    /// The detail of `serve/unknown-verb`.
    pub const fn unknown_verb() -> Self {
        ErrorDetail::UnknownVerb {}
    }

    /// The detail of `serve/busy`.
    pub const fn busy() -> Self {
        ErrorDetail::Busy {}
    }

    /// The detail of `serve/draining`.
    pub const fn draining() -> Self {
        ErrorDetail::Draining {}
    }

    /// The detail of `serve/outcome-unknown`.
    pub const fn outcome_unknown() -> Self {
        ErrorDetail::OutcomeUnknown {}
    }

    /// The detail of `serve/drain-refused`.
    pub const fn drain_refused() -> Self {
        ErrorDetail::DrainRefused {}
    }

    /// The detail of `token/label-taken`, for the `label` already in use.
    pub const fn token_label_taken(label: TokenLabel) -> Self {
        ErrorDetail::TokenLabelTaken { label }
    }

    /// The detail of `token/unknown-label`, for the `label` no token is
    /// stored under.
    pub const fn token_unknown_label(label: TokenLabel) -> Self {
        ErrorDetail::TokenUnknownLabel { label }
    }

    /// The detail of `token/last-token`, for the `label` of the only token.
    pub const fn token_last_token(label: TokenLabel) -> Self {
        ErrorDetail::TokenLastToken { label }
    }

    /// The detail of `token/file-unwritable`, described by `detail`.
    pub fn token_file_unwritable(detail: impl Into<String>) -> Self {
        ErrorDetail::TokenFileUnwritable {
            detail: detail.into(),
        }
    }

    /// The detail of `host/transition-ledger-refused`, for the ledger at
    /// `path` and the `remedy` that makes it readable.
    pub fn transition_ledger_refused(path: impl Into<String>, remedy: impl Into<String>) -> Self {
        ErrorDetail::TransitionLedgerRefused {
            path: path.into(),
            remedy: remedy.into(),
        }
    }

    /// The detail of `host/audit-unavailable`, for the vault `name` whose
    /// history refused for `cause`, described by `detail`.
    pub fn audit_unavailable(
        name: VaultName,
        cause: AuditFault,
        detail: impl Into<String>,
    ) -> Self {
        ErrorDetail::AuditUnavailable {
            name,
            cause,
            detail: detail.into(),
        }
    }

    /// The detail of `vault/audit-recovery-refused`, for the vault `name`
    /// whose recovery was refused for `refused`.
    pub const fn audit_recovery_refused(name: VaultName, refused: AuditRecoveryRefusal) -> Self {
        ErrorDetail::AuditRecoveryRefused { name, refused }
    }

    /// The detail of `host/audit-purge-refused`, for the history `history`
    /// that was not deleted for `refused`.
    pub const fn audit_purge_refused(history: HistoryId, refused: AuditPurgeRefusal) -> Self {
        ErrorDetail::AuditPurgeRefused { history, refused }
    }

    /// The detail of `host/audit-read-refused`, for a history that was not
    /// read for `refused`.
    pub const fn audit_read_refused(refused: AuditReadRefusal) -> Self {
        ErrorDetail::AuditReadRefused { refused }
    }

    /// The detail of `vault/transition-withheld`, for the registration `name`
    /// withheld for `withheld`.
    pub const fn transition_withheld(name: VaultName, withheld: TransitionWithheld) -> Self {
        ErrorDetail::TransitionWithheld { name, withheld }
    }

    /// The detail of `host/transition-unapproved`, for the registrations
    /// `vaults` whose transition needs an approval.
    pub const fn transition_unapproved(vaults: Vec<VaultName>) -> Self {
        ErrorDetail::TransitionUnapproved { vaults }
    }

    /// The detail of `serve/report-stale`, for what moved, in `reason`.
    pub fn report_stale(reason: impl Into<String>) -> Self {
        ErrorDetail::ReportStale {
            reason: reason.into(),
        }
    }

    /// The detail of `vault/rebuild-refused`, for the vault `name` whose
    /// rebuild was refused for `refused`.
    pub const fn rebuild_refused(name: VaultName, refused: RebuildRefusal) -> Self {
        ErrorDetail::RebuildRefused { name, refused }
    }

    /// The detail of `vault/source-refused`, for the document at `path` and
    /// the `reason` its source was not returned.
    pub const fn source_refused(path: DocumentPath, reason: SourceRefusal) -> Self {
        ErrorDetail::SourceRefused { path, reason }
    }

    /// The detail of `serve/host-unprepared`, for the running `build`.
    pub fn host_unprepared(build: impl Into<String>) -> Self {
        ErrorDetail::HostUnprepared {
            build: build.into(),
        }
    }

    /// The code this detail is the payload of.
    pub const fn code(&self) -> ReasonCode {
        match self {
            ErrorDetail::DuplicateRoot { .. } => ReasonCode::HostDuplicateRoot,
            ErrorDetail::SharedSchema { .. } => ReasonCode::HostSharedSchema,
            ErrorDetail::EntryUntrusted { .. } => ReasonCode::HostEntryUntrusted,
            ErrorDetail::MaintainerContended { .. } => ReasonCode::HostMaintainerContended,
            ErrorDetail::UnknownVault { .. } => ReasonCode::HostUnknownVault,
            ErrorDetail::RegistrationChanged { .. } => ReasonCode::HostRegistrationChanged,
            ErrorDetail::AlreadyServed { .. } => ReasonCode::HostAlreadyServed,
            ErrorDetail::EntryHeld { .. } => ReasonCode::HostEntryHeld,
            ErrorDetail::EntryNotReady { .. } => ReasonCode::HostEntryNotReady,
            ErrorDetail::ReaderUnavailable { .. } => ReasonCode::HostReaderUnavailable,
            ErrorDetail::RegistryUnwritable { .. } => ReasonCode::HostRegistryUnwritable,
            ErrorDetail::ReadFailed { .. } => ReasonCode::HostReadFailed,
            ErrorDetail::ApplyNotRun { .. } => ReasonCode::HostApplyNotRun,
            ErrorDetail::ApplyOutcomeUnknown { .. } => ReasonCode::HostApplyOutcomeUnknown,
            ErrorDetail::AmbiguousRoot { .. } => ReasonCode::VaultAmbiguousRoot,
            ErrorDetail::RootUnavailable { .. } => ReasonCode::VaultRootUnavailable,
            ErrorDetail::AmbiguousTarget { .. } => ReasonCode::VaultAmbiguousTarget,
            ErrorDetail::UnknownTarget { .. } => ReasonCode::VaultUnknownTarget,
            ErrorDetail::UnknownRule { .. } => ReasonCode::VaultUnknownRule,
            ErrorDetail::UnknownField { .. } => ReasonCode::VaultUnknownField,
            ErrorDetail::ReloadBusy { .. } => ReasonCode::VaultReloadBusy,
            ErrorDetail::ReloadFailed { .. } => ReasonCode::VaultReloadFailed,
            ErrorDetail::CursorOrderChanged { .. } => ReasonCode::VaultCursorOrderChanged,
            ErrorDetail::UnreadableBound { .. } => ReasonCode::VaultUnreadableBound,
            ErrorDetail::PlanRefused { .. } => ReasonCode::VaultPlanRefused,
            ErrorDetail::ApprovalRefused { .. } => ReasonCode::VaultApprovalRefused,
            ErrorDetail::RootChanged { .. } => ReasonCode::VaultRootChanged,
            ErrorDetail::PlanInterrupted { .. } => ReasonCode::VaultPlanInterrupted,
            ErrorDetail::WriteFailed { .. } => ReasonCode::VaultWriteFailed,
            ErrorDetail::MigrationRefused { .. } => ReasonCode::VaultMigrationRefused,
            ErrorDetail::OutOfBound { .. } => ReasonCode::RequestOutOfBound,
            ErrorDetail::PartNotTaken { .. } => ReasonCode::RequestPartNotTaken,
            ErrorDetail::CursorNotTaken { .. } => ReasonCode::RequestCursorNotTaken,
            ErrorDetail::UnreadableTarget { .. } => ReasonCode::RequestUnreadableTarget,
            ErrorDetail::PlanInvalid { .. } => ReasonCode::RequestPlanInvalid,
            ErrorDetail::Unsatisfied { .. } => ReasonCode::RequestUnsatisfied,
            ErrorDetail::EngineNotEnabled { .. } => ReasonCode::EngineNotEnabled,
            ErrorDetail::EngineUnavailable { .. } => ReasonCode::EngineUnavailable,
            ErrorDetail::EngineFailed { .. } => ReasonCode::EngineFailed,
            ErrorDetail::BadRequest { .. } => ReasonCode::ServeBadRequest,
            ErrorDetail::Unauthorized { .. } => ReasonCode::ServeUnauthorized,
            ErrorDetail::HelloRefused { .. } => ReasonCode::ServeHelloRefused,
            ErrorDetail::RequestTooLarge { .. } => ReasonCode::ServeRequestTooLarge,
            ErrorDetail::TokenFileUnreadable { .. } => ReasonCode::ServeTokenFileUnreadable,
            ErrorDetail::UnknownVerb { .. } => ReasonCode::ServeUnknownVerb,
            ErrorDetail::Busy { .. } => ReasonCode::ServeBusy,
            ErrorDetail::Draining { .. } => ReasonCode::ServeDraining,
            ErrorDetail::OutcomeUnknown { .. } => ReasonCode::ServeOutcomeUnknown,
            ErrorDetail::DrainRefused { .. } => ReasonCode::ServeDrainRefused,
            ErrorDetail::TokenLabelTaken { .. } => ReasonCode::TokenLabelTaken,
            ErrorDetail::TokenUnknownLabel { .. } => ReasonCode::TokenUnknownLabel,
            ErrorDetail::TokenLastToken { .. } => ReasonCode::TokenLastToken,
            ErrorDetail::TokenFileUnwritable { .. } => ReasonCode::TokenFileUnwritable,
            ErrorDetail::TransitionLedgerRefused { .. } => ReasonCode::HostTransitionLedgerRefused,
            ErrorDetail::AuditUnavailable { .. } => ReasonCode::HostAuditUnavailable,
            ErrorDetail::AuditRecoveryRefused { .. } => ReasonCode::VaultAuditRecoveryRefused,
            ErrorDetail::AuditPurgeRefused { .. } => ReasonCode::HostAuditPurgeRefused,
            ErrorDetail::AuditReadRefused { .. } => ReasonCode::HostAuditReadRefused,
            ErrorDetail::TransitionWithheld { .. } => ReasonCode::VaultTransitionWithheld,
            ErrorDetail::TransitionUnapproved { .. } => ReasonCode::HostTransitionUnapproved,
            ErrorDetail::ReportStale { .. } => ReasonCode::ServeReportStale,
            ErrorDetail::HostUnprepared { .. } => ReasonCode::ServeHostUnprepared,
            ErrorDetail::RebuildRefused { .. } => ReasonCode::VaultRebuildRefused,
            ErrorDetail::SourceRefused { .. } => ReasonCode::VaultSourceRefused,
        }
    }
}

/// A refusal, in the one shape every refusal takes.
///
/// The `code` a program switches on, the `message` a person reads, and the
/// `detail` the code pairs with. The code and the detail name the same
/// refusal: an envelope whose `code` is not the code its `detail` carries does
/// not parse. An answer to a write also carries the `record` the vault's audit
/// history holds of it, whatever its code.
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ErrorEnvelope {
    code: ReasonCode,
    message: String,
    detail: Box<ErrorDetail>,
    /// What the vault's audit history holds of the change this answers.
    /// Absent where the request reached no record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    record: Option<Box<ChangeRecord>>,
}

impl ErrorEnvelope {
    /// An envelope carrying `detail`, under the code that detail belongs to.
    ///
    /// The code is taken from the detail rather than passed in, so the two
    /// name the same refusal.
    pub fn new(message: impl Into<String>, detail: ErrorDetail) -> Self {
        ErrorEnvelope {
            code: detail.code(),
            message: message.into(),
            detail: Box::new(detail),
            record: None,
        }
    }

    /// The envelope naming `record` as what the audit history holds of the
    /// change it answers.
    #[must_use]
    pub fn with_record(mut self, record: ChangeRecord) -> Self {
        self.record = Some(Box::new(record));
        self
    }

    /// What the audit history holds of the change this answers.
    pub fn record(&self) -> Option<&ChangeRecord> {
        self.record.as_deref()
    }

    /// The envelope with its detail shortened, as a caller asking for a short
    /// answer is refused ([`ErrorDetail::shortened`]).
    #[must_use]
    pub fn shortened(mut self, sources: &ReviewSources<'_>) -> Self {
        self.detail = Box::new(self.detail.shortened(sources));
        self
    }

    /// What was refused.
    pub const fn code(&self) -> &ReasonCode {
        &self.code
    }

    /// The refusal in words, for a person.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The code's typed payload.
    pub const fn detail(&self) -> &ErrorDetail {
        &self.detail
    }
}

/// The envelope as it arrives, before the code and the detail are checked
/// against each other. The field names and order are the envelope's, so the
/// bytes a reader accepts are the bytes a writer produces.
#[derive(Deserialize)]
struct EnvelopeFields {
    code: ReasonCode,
    message: String,
    detail: Box<ErrorDetail>,
    #[serde(default)]
    record: Option<Box<ChangeRecord>>,
}

impl<'de> Deserialize<'de> for ErrorEnvelope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = EnvelopeFields::deserialize(deserializer)?;
        let carried = fields.detail.code();
        if fields.code != carried {
            return Err(D::Error::custom(format!(
                "the envelope's code {:?} is not the code its detail carries, {carried:?}",
                fields.code
            )));
        }
        Ok(ErrorEnvelope {
            code: fields.code,
            message: fields.message,
            detail: fields.detail,
            record: fields.record,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use crate::finding_row::Candidate;
    use crate::plan::operation::{Operation, OperationKind};

    /// The two names the two collision refusals are read against, judged
    /// through the floor the set keeps.
    fn two_names() -> NameSet {
        NameSet::new(
            ["notes", "vault"].map(|text| VaultName::new(text).expect("a legal vault name")),
        )
        .expect("two distinct names")
    }

    /// The target the two target refusals are read against, parsed through the
    /// grammar the type keeps.
    fn a_target() -> ResolutionTarget {
        ResolutionTarget::new("glossary").expect("a legal resolution target")
    }

    pub(crate) fn a_name() -> VaultName {
        VaultName::new("notes").expect("a legal vault name")
    }

    fn a_label() -> TokenLabel {
        TokenLabel::new("laptop").expect("a legal token label")
    }

    fn a_path() -> DocumentPath {
        DocumentPath::new("notes/a.md").expect("a legal document path")
    }

    /// The plan the apply outcomes are read against: one removal, resolved.
    pub(crate) fn a_plan() -> ResolvedPlan {
        ResolvedPlan::new(
            crate::address::VaultAddress::name(a_name()),
            RootIdentity::from_device_and_inode(1, 2),
            vec![Operation::new(OperationKind::delete_document(a_path()))],
            Vec::new(),
            Vec::new(),
        )
    }

    /// Every code the vocabulary holds, read back out of the schema the derive
    /// produces: the list is the enum's own, not one maintained beside it.
    pub(crate) fn every_code() -> Vec<(String, ReasonCode)> {
        let schema = serde_json::to_value(schemars::schema_for!(ReasonCode))
            .expect("a reason-code schema as JSON");
        let branches = schema["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("the code schema describes no enum: {schema}"))
            .clone();
        assert!(!branches.is_empty(), "the code list is empty");
        branches
            .iter()
            .map(|branch| {
                let string = branch["const"]
                    .as_str()
                    .unwrap_or_else(|| panic!("a code branch is not a pinned string: {branch}"))
                    .to_owned();
                let code = serde_json::from_str(&format!("\"{string}\""))
                    .unwrap_or_else(|error| panic!("reading the code {string} back: {error}"));
                (string, code)
            })
            .collect()
    }

    /// The string a code is on the wire. The match carries no wildcard, so a
    /// code minted without a row here does not compile.
    fn wire_string(code: &ReasonCode) -> &'static str {
        match code {
            ReasonCode::HostDuplicateRoot => "host/duplicate-root",
            ReasonCode::HostSharedSchema => "host/shared-schema",
            ReasonCode::HostEntryUntrusted => "host/entry-untrusted",
            ReasonCode::HostMaintainerContended => "host/maintainer-contended",
            ReasonCode::HostUnknownVault => "host/unknown-vault",
            ReasonCode::HostRegistrationChanged => "host/registration-changed",
            ReasonCode::HostAlreadyServed => "host/already-served",
            ReasonCode::HostEntryHeld => "host/entry-held",
            ReasonCode::HostEntryNotReady => "host/entry-not-ready",
            ReasonCode::HostReaderUnavailable => "host/reader-unavailable",
            ReasonCode::HostRegistryUnwritable => "host/registry-unwritable",
            ReasonCode::HostReadFailed => "host/read-failed",
            ReasonCode::HostApplyNotRun => "host/apply-not-run",
            ReasonCode::HostApplyOutcomeUnknown => "host/apply-outcome-unknown",
            ReasonCode::VaultAmbiguousRoot => "vault/ambiguous-root",
            ReasonCode::VaultRootUnavailable => "vault/root-unavailable",
            ReasonCode::VaultAmbiguousTarget => "vault/ambiguous-target",
            ReasonCode::VaultUnknownTarget => "vault/unknown-target",
            ReasonCode::VaultUnknownRule => "vault/unknown-rule",
            ReasonCode::VaultUnknownField => "vault/unknown-field",
            ReasonCode::VaultReloadBusy => "vault/reload-busy",
            ReasonCode::VaultReloadFailed => "vault/reload-failed",
            ReasonCode::VaultCursorOrderChanged => "vault/cursor-order-changed",
            ReasonCode::VaultUnreadableBound => "vault/unreadable-bound",
            ReasonCode::VaultPlanRefused => "vault/plan-refused",
            ReasonCode::VaultApprovalRefused => "vault/approval-refused",
            ReasonCode::VaultRootChanged => "vault/root-changed",
            ReasonCode::VaultPlanInterrupted => "vault/plan-interrupted",
            ReasonCode::VaultWriteFailed => "vault/write-failed",
            ReasonCode::VaultMigrationRefused => "vault/migration-refused",
            ReasonCode::RequestOutOfBound => "request/out-of-bound",
            ReasonCode::RequestPartNotTaken => "request/part-not-taken",
            ReasonCode::RequestCursorNotTaken => "request/cursor-not-taken",
            ReasonCode::RequestUnreadableTarget => "request/unreadable-target",
            ReasonCode::RequestPlanInvalid => "request/plan-invalid",
            ReasonCode::RequestUnsatisfied => "request/unsatisfied",
            ReasonCode::EngineNotEnabled => "engine/not-enabled",
            ReasonCode::EngineUnavailable => "engine/unavailable",
            ReasonCode::EngineFailed => "engine/failed",
            ReasonCode::ServeBadRequest => "serve/bad-request",
            ReasonCode::ServeUnauthorized => "serve/unauthorized",
            ReasonCode::ServeHelloRefused => "serve/hello-refused",
            ReasonCode::ServeRequestTooLarge => "serve/request-too-large",
            ReasonCode::ServeTokenFileUnreadable => "serve/token-file-unreadable",
            ReasonCode::ServeUnknownVerb => "serve/unknown-verb",
            ReasonCode::ServeBusy => "serve/busy",
            ReasonCode::ServeDraining => "serve/draining",
            ReasonCode::ServeOutcomeUnknown => "serve/outcome-unknown",
            ReasonCode::ServeDrainRefused => "serve/drain-refused",
            ReasonCode::TokenLabelTaken => "token/label-taken",
            ReasonCode::TokenUnknownLabel => "token/unknown-label",
            ReasonCode::TokenLastToken => "token/last-token",
            ReasonCode::TokenFileUnwritable => "token/file-unwritable",
            ReasonCode::HostTransitionLedgerRefused => "host/transition-ledger-refused",
            ReasonCode::HostAuditUnavailable => "host/audit-unavailable",
            ReasonCode::VaultAuditRecoveryRefused => "vault/audit-recovery-refused",
            ReasonCode::HostAuditPurgeRefused => "host/audit-purge-refused",
            ReasonCode::HostAuditReadRefused => "host/audit-read-refused",
            ReasonCode::VaultTransitionWithheld => "vault/transition-withheld",
            ReasonCode::HostTransitionUnapproved => "host/transition-unapproved",
            ReasonCode::ServeReportStale => "serve/report-stale",
            ReasonCode::ServeHostUnprepared => "serve/host-unprepared",
            ReasonCode::VaultRebuildRefused => "vault/rebuild-refused",
            ReasonCode::VaultSourceRefused => "vault/source-refused",
        }
    }

    /// A detail the code pairs with, carrying one payload that code can hold.
    /// The match carries no wildcard, so a code minted without a detail does
    /// not compile.
    pub(crate) fn a_detail(code: &ReasonCode) -> ErrorDetail {
        match code {
            ReasonCode::HostDuplicateRoot => ErrorDetail::duplicate_root(two_names()),
            ReasonCode::HostSharedSchema => ErrorDetail::shared_schema(two_names()),
            ReasonCode::HostEntryUntrusted => {
                ErrorDetail::entry_untrusted(UntrustedReason::WatcherOverflow)
            }
            ReasonCode::HostMaintainerContended => ErrorDetail::maintainer_contended(
                MaintainerIdentity::named(41, "0.1.0", 1_700_000_000),
            ),
            ReasonCode::HostUnknownVault => {
                ErrorDetail::unknown_vault(VaultName::new("notes").expect("a legal vault name"))
            }
            ReasonCode::HostRegistrationChanged => ErrorDetail::registration_changed(
                VaultName::new("notes").expect("a legal vault name"),
            ),
            ReasonCode::HostAlreadyServed => ErrorDetail::already_served(
                VaultName::new("notes").expect("a legal vault name"),
                Some(VaultName::new("notes-2").expect("a legal vault name")),
            ),
            ReasonCode::HostEntryHeld => {
                ErrorDetail::entry_held(VaultName::new("notes").expect("a legal vault name"))
            }
            ReasonCode::HostEntryNotReady => ErrorDetail::entry_not_ready(NotReady::unattached()),
            ReasonCode::HostReaderUnavailable => {
                ErrorDetail::reader_unavailable("this coverage mints no read handle")
            }
            ReasonCode::HostRegistryUnwritable => {
                ErrorDetail::registry_unwritable("the registry file is read-only")
            }
            ReasonCode::HostReadFailed => {
                ErrorDetail::read_failed(ReadFailure::statement(), "the statement refused")
            }
            ReasonCode::HostApplyNotRun => ErrorDetail::apply_not_run(
                ErrorEnvelope::new("the entry is parked", ErrorDetail::entry_held(a_name())),
                Some(a_plan()),
            ),
            ReasonCode::HostApplyOutcomeUnknown => ErrorDetail::apply_outcome_unknown(a_plan()),
            ReasonCode::VaultAmbiguousRoot => ErrorDetail::ambiguous_root(two_names()),
            ReasonCode::VaultRootUnavailable => ErrorDetail::root_unavailable(
                a_name(),
                VaultRoot::new("/vaults/notes").expect("a legal root"),
            ),
            ReasonCode::VaultAmbiguousTarget => ErrorDetail::ambiguous_target(
                a_target(),
                CandidateHead::new(
                    [Candidate::new(
                        DocumentPath::new("notes/glossary.md").expect("a legal document path"),
                        "notes/glossary",
                    )],
                    2,
                )
                .expect("a head no larger than its total"),
                Hint::resolves(a_target()),
            ),
            ReasonCode::VaultUnknownTarget => ErrorDetail::unknown_target(a_target()),
            ReasonCode::VaultUnknownRule => ErrorDetail::unknown_rule("tasks"),
            ReasonCode::VaultUnknownField => {
                ErrorDetail::unknown_field("stauts", vec!["status".to_string()])
            }
            ReasonCode::VaultReloadBusy => ErrorDetail::reload_busy(),
            ReasonCode::VaultReloadFailed => {
                ErrorDetail::reload_failed(ReloadFailure::unsupported())
            }
            ReasonCode::VaultCursorOrderChanged => ErrorDetail::cursor_order_changed(
                CursorOrderChanged::new("fp-1", Some("fp-2".to_string())),
            ),
            ReasonCode::VaultUnreadableBound => ErrorDetail::unreadable_bound("due", "not-a-date"),
            ReasonCode::VaultPlanRefused => ErrorDetail::plan_refused(
                a_plan(),
                Forecast::new(Vec::new(), Vec::new(), Vec::new()),
                vec![RefusedCheck::name_taken(a_path())],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
            ReasonCode::VaultApprovalRefused => {
                ErrorDetail::approval_refused(FreshPlanning::nothing_to_change(), None)
            }
            ReasonCode::VaultRootChanged => ErrorDetail::root_changed(
                RootIdentity::from_device_and_inode(1, 2),
                RootIdentity::from_device_and_inode(1, 3),
            ),
            ReasonCode::VaultPlanInterrupted => ErrorDetail::plan_interrupted(
                a_plan(),
                vec![a_path()],
                InterruptionCause::io_failure("the disk is full"),
                Vec::new(),
                Vec::new(),
            ),
            ReasonCode::VaultWriteFailed => {
                ErrorDetail::write_failed(a_plan(), "the disk is full", Vec::new())
            }
            ReasonCode::VaultMigrationRefused => ErrorDetail::migration_refused(
                ControlFile::Schema,
                MigrationRefusal::version_ahead(2, 1),
            ),
            ReasonCode::RequestOutOfBound => {
                ErrorDetail::out_of_bound(RequestBound::page_rows(5_000, 1_024))
            }
            ReasonCode::RequestPartNotTaken => {
                ErrorDetail::part_not_taken(RequestPart::Cursor, Some(AnswerShape::Summary))
            }
            ReasonCode::RequestUnreadableTarget => ErrorDetail::unreadable_target("[[gone"),
            ReasonCode::RequestCursorNotTaken => {
                ErrorDetail::cursor_not_taken(PagedRows::Tally, PagedRows::Document)
            }
            ReasonCode::RequestPlanInvalid => {
                ErrorDetail::plan_invalid(PlanFault::content_cycle(vec![0, 1]))
            }
            ReasonCode::RequestUnsatisfied => {
                ErrorDetail::unsatisfied(vec![Unsatisfied::unknown_predicate_key(
                    "stauts",
                    vec!["status".to_string()],
                )])
            }
            ReasonCode::EngineNotEnabled => ErrorDetail::engine_not_enabled(
                Rung::Vector,
                "enable the engine section in .norn/config.toml and run vault reload",
            ),
            ReasonCode::EngineUnavailable => {
                ErrorDetail::engine_unavailable(Rung::Vector, "the engine slot is empty")
            }
            ReasonCode::EngineFailed => {
                ErrorDetail::engine_failed(Rung::Vector, "the answer failed")
            }
            ReasonCode::ServeBadRequest => ErrorDetail::bad_request(),
            ReasonCode::ServeUnauthorized => ErrorDetail::unauthorized(),
            ReasonCode::ServeHelloRefused => ErrorDetail::hello_refused(),
            ReasonCode::ServeRequestTooLarge => ErrorDetail::request_too_large(),
            ReasonCode::ServeTokenFileUnreadable => ErrorDetail::token_file_unreadable(),
            ReasonCode::ServeUnknownVerb => ErrorDetail::unknown_verb(),
            ReasonCode::ServeBusy => ErrorDetail::busy(),
            ReasonCode::ServeDraining => ErrorDetail::draining(),
            ReasonCode::ServeOutcomeUnknown => ErrorDetail::outcome_unknown(),
            ReasonCode::ServeDrainRefused => ErrorDetail::drain_refused(),
            ReasonCode::TokenLabelTaken => ErrorDetail::token_label_taken(a_label()),
            ReasonCode::TokenUnknownLabel => ErrorDetail::token_unknown_label(a_label()),
            ReasonCode::TokenLastToken => ErrorDetail::token_last_token(a_label()),
            ReasonCode::TokenFileUnwritable => {
                ErrorDetail::token_file_unwritable("the config directory is read-only")
            }
            ReasonCode::HostAuditUnavailable => ErrorDetail::audit_unavailable(
                a_name(),
                AuditFault::NoSpace,
                "saving the mark failed: database or disk is full",
            ),
            ReasonCode::VaultAuditRecoveryRefused => {
                ErrorDetail::audit_recovery_refused(a_name(), AuditRecoveryRefusal::no_history())
            }
            ReasonCode::HostAuditPurgeRefused => ErrorDetail::audit_purge_refused(
                HistoryId::from_bytes([1; 16]),
                AuditPurgeRefusal::unknown(),
            ),
            ReasonCode::HostAuditReadRefused => ErrorDetail::audit_read_refused(
                AuditReadRefusal::unknown(HistoryId::from_bytes([1; 16])),
            ),
            ReasonCode::HostTransitionLedgerRefused => ErrorDetail::transition_ledger_refused(
                "/config/transitions.toml",
                "remove the file or restore a readable one, then ask again",
            ),
            ReasonCode::VaultTransitionWithheld => ErrorDetail::transition_withheld(
                a_name(),
                TransitionWithheld::regeneration_unapproved(
                    "the semantic sidecar's embeddings",
                    Vec::new(),
                ),
            ),
            ReasonCode::HostTransitionUnapproved => {
                ErrorDetail::transition_unapproved(vec![a_name()])
            }
            ReasonCode::ServeReportStale => {
                ErrorDetail::report_stale("the report was made for another build")
            }
            ReasonCode::ServeHostUnprepared => ErrorDetail::host_unprepared("0.1.0+abc"),
            ReasonCode::VaultSourceRefused => ErrorDetail::source_refused(
                DocumentPath::new("notes/a.md").expect("a legal path"),
                SourceRefusal::missing(),
            ),
            ReasonCode::VaultRebuildRefused => ErrorDetail::rebuild_refused(
                a_name(),
                RebuildRefusal::regeneration_unavailable("the embedding model is not installed"),
            ),
        }
    }

    /// `ReasonCode::ALL` matches every code in declaration order, every code
    /// is one lowercase kebab-case `namespace/name`, serializes to that exact
    /// string, and pairs with an `ErrorDetail` that names it back.
    #[test]
    fn reason_code_registry_spelling_and_detail_pairing() {
        let codes: Vec<ReasonCode> = every_code().into_iter().map(|(_, code)| code).collect();
        assert_eq!(ReasonCode::ALL.to_vec(), codes);

        for (string, code) in every_code() {
            assert_eq!(wire_string(&code), string);
            assert_eq!(
                serde_json::to_string(&code).expect("serializing a code"),
                format!("\"{string}\"")
            );

            let (namespace, name) = string
                .split_once('/')
                .unwrap_or_else(|| panic!("`{string}` carries no namespace"));
            assert!(
                !name.contains('/'),
                "`{string}` carries more than one separator"
            );
            for segment in [namespace, name] {
                assert!(!segment.is_empty(), "`{string}` has an empty segment");
                assert!(
                    segment
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                    "`{string}` is not lowercase kebab-case"
                );
                assert!(
                    !segment.starts_with('-') && !segment.ends_with('-'),
                    "`{string}` has a segment bounded by a hyphen"
                );
            }

            let detail = a_detail(&code);
            assert_eq!(detail.code(), code, "the detail of {string} names another");
            let json = serde_json::to_value(&detail).expect("a detail as JSON");
            assert_eq!(json["code"].as_str(), Some(string.as_str()));
        }
    }

    /// A refusal the server answers before any verb runs carries nothing but
    /// its code: the first three can be answered to a caller holding no
    /// credential, and the token file's is answered without a MAC, so a detail
    /// is a channel to a peer nobody has verified. Each serializes as the bare
    /// tag.
    #[test]
    fn a_serve_detail_carries_nothing_but_its_code() {
        for detail in [
            ErrorDetail::bad_request(),
            ErrorDetail::unauthorized(),
            ErrorDetail::hello_refused(),
            ErrorDetail::request_too_large(),
            ErrorDetail::token_file_unreadable(),
            ErrorDetail::unknown_verb(),
            ErrorDetail::busy(),
            ErrorDetail::draining(),
            ErrorDetail::outcome_unknown(),
            ErrorDetail::drain_refused(),
        ] {
            let json = serde_json::to_value(&detail).expect("a detail as JSON");
            let object = json.as_object().expect("a detail is an object");
            assert_eq!(object.len(), 1, "{json}");
            assert!(
                object["code"]
                    .as_str()
                    .is_some_and(|code| code.starts_with("serve/")),
                "{json}"
            );
        }
    }

    /// The pairing is the read path's, not the constructor's: every code is
    /// tried against every detail, and only the pairs that name one refusal
    /// parse.
    #[test]
    fn an_envelope_parses_only_when_its_code_is_the_code_its_detail_carries() {
        for (string, _) in every_code() {
            for (_, code) in every_code() {
                let detail = serde_json::to_string(&a_detail(&code)).expect("a detail as JSON");
                let json =
                    format!(r#"{{"code":"{string}","message":"refused","detail":{detail}}}"#);
                let read = serde_json::from_str::<ErrorEnvelope>(&json);
                assert_eq!(
                    read.is_ok(),
                    string == wire_string(&code),
                    "reading {json} answered {read:?}"
                );
            }
        }
    }
}
