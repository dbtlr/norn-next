//! What a demand is, said in the wire vocabulary.
//!
//! [`Demand`] is host-local: it carries this crate's own
//! [`AliasConflict`] and the registry's own account of a
//! root it cannot read. What leaves the host is
//! neither — it is `norn-wire`'s [`TrustState`] or its [`ErrorEnvelope`] — so
//! the translation between the two lives here, on the host side of the seam.
//! It lives in the host rather than in a serving crate because the vocabulary
//! an answer is spelled in is not a surface's to choose: every surface above
//! the host renders the one answer this module produces, and a second surface
//! arriving adds no second mapping.
//!
//! [`Demand::answer`] is total by its match, which carries no wildcard: a
//! demand variant minted without an arm here does not compile, so a refusal
//! the host can make and the vocabulary cannot spell is a build failure rather
//! than a code invented at a call site.
//!
//! **A warming entry is answered rather than refused.** Warming is polled — a
//! caller reads how far the entry has come and asks again — so it is a state
//! that crosses, not an envelope. What becomes an envelope is a state that
//! polling does not walk out of: one standing until a re-heal, a client
//! demanding one, or an environment that stops refusing retires it. A read
//! answers from a warming entry no more than from an untrusted one, save where
//! it waits out a change and the entry has derived every fact the read met —
//! so what reads can do with a state is not the line; what retires the state
//! is.
//!
//! **A refusal a request earns renders here; the host being gone does not.**
//! [`ReloadRefusal::answer`] hands back an envelope for everything a reload
//! can be refused for and `Err(HostError)` for the one thing that is not a
//! refusal at all: the worker pool has stopped, so no reload outcome was
//! learned and there is nothing about the vault to report. The reply channel
//! can fail after the reload was dispatched as well as before it, so what the
//! host can say is that it learned nothing, never that nothing ran. A code
//! minted for it would describe the vault, and what stopped is the host.
//!
//! **A read cannot answer with a state, and that is the one place these
//! mappings differ.** [`Demand::answer`] hands a warming or unattached entry
//! back as a state, because a poll walks out of it. A read is not a poll: it
//! has nothing to read from either entry, so [`ReadRefusal::answer`] takes the
//! same states through [`TrustState::not_ready`] and files them under
//! `host/entry-not-ready` — as an entry that holds nothing to answer from yet,
//! or, for a read that waited out its settle bound over a change, as a vault
//! still indexing that change. A warming refusal is the one a route retries;
//! where an attach or recovery begun after the read arrived fails, the entry
//! then stands untrusted, and `norn-serve`'s retry answers that refusal, with
//! its cause, through
//! [`Host::refusal_of_work_begun_since`](crate::Host::refusal_of_work_begun_since)
//! rather than dispatching the read again.
//!
//! **Two demands reach `host/entry-untrusted`, and deliberately.** An entry
//! standing untrusted carries the reason its trust state carries. A root the
//! registry cannot read is the environment refusing the work, which is what
//! [`UntrustedReason::EnvironmentalRefusal`] already names, and the attach the
//! next demand schedules is what retires either one. The two are different
//! reads inside the host and one fact to a client: the derived state cannot be
//! trusted, because the environment refused.

use norn_semantic::EngineError;
use norn_store::{PageRefusal, ReadBound, StoreError};
use norn_wire::{
    AnswerShape, ControlFile, ControlFileFailure, ErrorDetail, ErrorEnvelope, MaintainerIdentity,
    PagedRows, Published, ReadFailure, ReloadFailure, RequestBound, RequestPart, TrustState,
    UntrustedReason, VaultName,
};

use crate::lifecycle::{Demand, HostError, JobFailure, ReadRefusal, StandingPark, Unserved};
use crate::registry::{AliasConflict, HeldBy, RegistrationRefusal, ResolveRefusal};
use crate::reload::{ReloadError, ReloadFile, ReloadRefusal, ReloadStage};

impl Demand {
    /// This demand in the wire vocabulary: the trust state it answers `name`
    /// with, or the refusal it is.
    ///
    /// `name` is the name that was asked for, and [`Demand::UnknownVault`] and
    /// [`Demand::EntryHeld`] are the demands that echo it: a demand for a
    /// vault the host does not serve, or for one a registration change holds,
    /// has no entry in service to read a name off, so the ask is all the
    /// refusal has to name. Every other demand answers out of what it carries
    /// and reads nothing from `name`. A caller holding the entry's lease answers
    /// through [`DemandLease::answer`](crate::DemandLease::answer), which is
    /// the entry point that supplies the name the lease itself holds; this one
    /// is the mapping that entry point renders, taking the name as a parameter
    /// because a demand carries none of its own.
    pub fn answer(self, name: &VaultName) -> Result<TrustState, ErrorEnvelope> {
        self.state_or_park(name).and_then(answer_state)
    }

    /// This demand as what the entry publishes, for the vault `name` it was
    /// read for: the trust state where it is one, and the refusal it is
    /// otherwise.
    ///
    /// **Every trust state is published as a state**, an untrusted one
    /// included. [`Demand::answer`] files an untrusted state as a refusal,
    /// because a caller polling it does not walk out of it; what an entry
    /// publishes is a different question, and the wire keeps a state and a
    /// park apart because an untrusted entry and a parked one are the two an
    /// operator acts on differently. Every other demand is a refusal, and is
    /// published as the envelope [`Demand::answer`] renders it as.
    ///
    /// `vault status`, the roll-up it computes, and `vault register`'s and
    /// `vault set`'s reports publish through this.
    pub(crate) fn published(self, name: &VaultName) -> Published {
        match self.state_or_park(name) {
            Ok(state) => Published::state(state),
            Err(refusal) => Published::parked(refusal),
        }
    }

    /// The trust state this demand is, or the refusal every other demand
    /// renders as: the one mapping [`Demand::answer`] and
    /// [`Demand::published`] both read, which differ only in what they make
    /// of an untrusted state. The match carries no wildcard, so a demand
    /// minted without a refusal here does not compile.
    fn state_or_park(self, name: &VaultName) -> Result<TrustState, ErrorEnvelope> {
        match self {
            Demand::State(state) => Ok(state),
            Demand::MaintainerContended(incumbent) => {
                Err(StandingPark::MaintainerContended(incumbent).answer())
            }
            Demand::DuplicateRoot(conflict) => Err(StandingPark::DuplicateRoot(conflict).answer()),
            Demand::IdentityRefused(refusal) => {
                Err(StandingPark::IdentityRefused(refusal).answer())
            }
            Demand::Transition(park) => Err(StandingPark::Transition(park).answer()),
            Demand::UnknownVault => Err(Unserved::UnknownVault.answer(name)),
            Demand::EntryHeld => Err(Unserved::EntryHeld.answer(name)),
        }
    }
}

impl Unserved {
    /// This refusal in the wire vocabulary, echoing the name that was asked
    /// for: there is no entry in service to read a name off.
    ///
    /// [`Demand::answer`] renders the demands of the same names through this,
    /// so a door that holds the refusal typed apart and a door that holds it
    /// as a demand answer one envelope.
    pub(crate) fn answer(self, name: &VaultName) -> ErrorEnvelope {
        match self {
            Unserved::UnknownVault => unknown_vault(name),
            Unserved::EntryHeld => ErrorEnvelope::new(
                format!(
                    "a registration change holds `{name}`, so it is not served until that \
                     change commits or is refused; ask again"
                ),
                ErrorDetail::entry_held(name.clone()),
            ),
        }
    }
}

impl StandingPark {
    /// This park in the wire vocabulary.
    ///
    /// [`Demand::answer`] and [`Demand::published`] render the demands of the
    /// same names through this, so an edit refused under a park, a demand
    /// answered by one and a status reporting one read one envelope.
    pub(crate) fn answer(self) -> ErrorEnvelope {
        match self {
            StandingPark::MaintainerContended(incumbent) => maintainer_contended(incumbent),
            StandingPark::DuplicateRoot(conflict) => ErrorEnvelope::new(
                "more than one registered name resolves to this vault's root, so none of them \
                 is served",
                ErrorDetail::duplicate_root(conflict.aliases().clone()),
            ),
            StandingPark::IdentityRefused(refusal) => root_refused(refusal),
            StandingPark::Transition(park) => park.answer(),
        }
    }
}

/// The envelope another process holding a vault's maintainer lock is refused
/// with, naming that process as far as its lock body does.
fn maintainer_contended(incumbent: MaintainerIdentity) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "another process maintains this vault's derived state",
        ErrorDetail::maintainer_contended(incumbent),
    )
}

/// The envelope a root the registry cannot read is refused with: the
/// registry's account of it, as the environment refusing the work.
fn root_refused(refusal: String) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "the registry cannot read this vault's root",
        ErrorDetail::entry_untrusted(UntrustedReason::environmental_refusal(refusal)),
    )
}

/// The envelope a name the host serves no entry under is refused with,
/// echoing the name that was asked for.
pub(crate) fn unknown_vault(name: &VaultName) -> ErrorEnvelope {
    ErrorEnvelope::new(
        format!("this host serves no vault under the name `{name}`"),
        ErrorDetail::unknown_vault(name.clone()),
    )
}

/// A directory selection went stale. Never suggest retrying the same
/// invocation blindly when it could change a different registration.
pub(crate) fn registration_changed(name: &VaultName) -> ErrorEnvelope {
    ErrorEnvelope::new(
        format!(
            "the registration for `{name}` changed after selection. \
             Check which vault contains the directory before trying again."
        ),
        ErrorDetail::registration_changed(name.clone()),
    )
}

impl RegistrationRefusal {
    /// This refusal in the wire vocabulary, for the vault `name` the change
    /// was asked for under.
    ///
    /// Every member is a fact about the host's serving of a registration, so
    /// every one is `host/…`. A name the set serves and a name the registry
    /// file already records both render as the name being taken, carrying the
    /// name suggested instead, and the three facts a registration
    /// change shares with a demand — another maintainer, a root the registry
    /// cannot read, a name nothing is served under — render as a demand
    /// renders them, as does a park an edit is refused under. The data
    /// directory refusing the retirement is the environment refusing the
    /// work, which is the reason `host/entry-untrusted` already names.
    pub(crate) fn answer(self, name: &VaultName) -> ErrorEnvelope {
        match self {
            RegistrationRefusal::AlreadyServed(suggested) => ErrorEnvelope::new(
                match &suggested {
                    Some(suggested) => format!(
                        "this host already serves a vault under the name `{name}`. Try \
                         `{suggested}`."
                    ),
                    None => format!(
                        "this host already serves a vault under the name `{name}`, and this \
                         directory is already registered, so no other name can take it."
                    ),
                },
                ErrorDetail::already_served(name.clone(), suggested),
            ),
            RegistrationRefusal::Held(held_by) => ErrorEnvelope::new(
                match held_by {
                    HeldBy::Request => format!(
                        "a request in flight holds `{name}`, so its registration stands; ask \
                         again once that request has finished"
                    ),
                    HeldBy::Work => format!(
                        "the host's own work on `{name}` is in flight, so its registration \
                         stands; ask again once that work has finished"
                    ),
                    HeldBy::Detach => format!(
                        "`{name}` did not finish detaching in time, so the change did not run \
                         and its registration stands; ask again"
                    ),
                },
                ErrorDetail::entry_held(name.clone()),
            ),
            RegistrationRefusal::Parked(park) => park.answer(),
            RegistrationRefusal::UnknownVault => unknown_vault(name),
            RegistrationRefusal::Changed => registration_changed(name),
            RegistrationRefusal::AlreadyRecorded(suggested) => ErrorEnvelope::new(
                match &suggested {
                    Some(suggested) => format!(
                        "the registry file already records a vault under the name `{name}`, and \
                         a registration is not written over it. Try `{suggested}`."
                    ),
                    None => format!(
                        "the registry file already records a vault under the name `{name}`, and \
                         this directory is already registered, so no other name can take it."
                    ),
                },
                ErrorDetail::already_served(name.clone(), suggested),
            ),
            RegistrationRefusal::DuplicateRoot(conflict) => duplicate_registration(name, &conflict),
            RegistrationRefusal::SharedSchema(conflict) => shared_schema(name, &conflict),
            RegistrationRefusal::RootRefused(refusal) => root_refused(refusal),
            RegistrationRefusal::MaintainerContended(incumbent) => maintainer_contended(incumbent),
            RegistrationRefusal::StateRefused(refusal) => ErrorEnvelope::new(
                format!(
                    "the derived state of `{name}` could not be retired, so its registration \
                     stands"
                ),
                ErrorDetail::entry_untrusted(UntrustedReason::environmental_refusal(refusal)),
            ),
            RegistrationRefusal::AuditUnavailable(refusal) => audit_unavailable(name, &refusal),
            RegistrationRefusal::RegistryUnwritable(refusal) => ErrorEnvelope::new(
                "the registry file could not be read or written, so the registration that \
                 stood before still stands",
                ErrorDetail::registry_unwritable(refusal.detail()),
            ),
        }
    }
}

/// The envelope a registration over a root other registrations already reach
/// is refused with, naming every one of them beside `name`.
fn duplicate_registration(name: &VaultName, conflict: &AliasConflict) -> ErrorEnvelope {
    let incumbents = conflict
        .aliases()
        .names()
        .iter()
        .filter(|alias| *alias != name)
        .map(|alias| format!("`{alias}`"))
        .collect::<Vec<_>>()
        .join(", ");
    ErrorEnvelope::new(
        format!("{incumbents} already reaches this root, so `{name}` is not registered over it"),
        ErrorDetail::duplicate_root(conflict.aliases().clone()),
    )
}

/// The envelope a registration over a schema file other registrations
/// already use is refused with, naming every one of them beside `name`.
fn shared_schema(name: &VaultName, conflict: &AliasConflict) -> ErrorEnvelope {
    let incumbents = conflict
        .aliases()
        .names()
        .iter()
        .filter(|alias| *alias != name)
        .map(|alias| format!("`{alias}`"))
        .collect::<Vec<_>>()
        .join(", ");
    ErrorEnvelope::new(
        format!(
            "{incumbents} already uses this schema file, so the change to `{name}` is refused: \
             a schema write for one vault would rewrite the other's"
        ),
        ErrorDetail::shared_schema(conflict.aliases().clone()),
    )
}

impl ResolveRefusal {
    /// This refusal in the wire vocabulary.
    ///
    /// A resolution is a question about a directory rather than about an
    /// entry, so its refusal is `vault/ambiguous-root` and never the
    /// `host/duplicate-root` an entry over the same conflict is refused with:
    /// the candidates are every name that reaches the root, and the ask names
    /// none of them to echo.
    pub(crate) fn answer(self) -> ErrorEnvelope {
        match self {
            ResolveRefusal::AmbiguousRoot(conflict) => {
                let candidates = conflict.aliases().clone();
                let named = candidates
                    .names()
                    .iter()
                    .map(|name| format!("`{name}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                ErrorEnvelope::new(
                    format!(
                        "the registrations {named} all contain this directory at one root, so it \
                         names no one vault"
                    ),
                    ErrorDetail::ambiguous_root(candidates),
                )
            }
            ResolveRefusal::RootUnavailable(registration) => ErrorEnvelope::new(
                format!(
                    "the registered root of `{}`, `{}`, cannot be read, so this directory is not \
                     answered as unregistered",
                    registration.name,
                    registration.root.as_path().display()
                ),
                ErrorDetail::root_unavailable(registration.name, registration.root),
            ),
        }
    }
}

impl ReloadRefusal {
    /// This refusal in the wire vocabulary, for the vault `name` the reload
    /// was asked for.
    ///
    /// Every reload outcome is a fact about the vault, so every one of them is
    /// `vault/…` — except where the host answers before a reload is a thing
    /// that happened at all: an entry that is not reloadable because of where
    /// it stands. That entry answers with its published demand rendered
    /// through [`Demand::answer`], the mapping `vault status` and a demand
    /// lease answer through: a name the host does not serve in
    /// `host/unknown-vault`, an entry a registration change holds in
    /// `host/entry-held`, a park in its own code (`host/duplicate-root`,
    /// `host/maintainer-contended`, or `host/entry-untrusted` for a root the
    /// registry cannot read), an entry whose derived state cannot be trusted
    /// in `host/entry-untrusted`, an entry not ready to re-read its control
    /// files yet in `host/entry-not-ready`, and an entry serving or settling a
    /// change that explicit work holds (another reload, an apply, or a
    /// scheduled detach) in `vault/reload-busy`, whichever label it publishes.
    ///
    /// `Err(HostError)` is the host being gone rather than the vault refusing.
    /// It carries no code and no detail: no reload outcome was learned, so
    /// there is nothing about the vault to report.
    ///
    /// [`Host::vault_reload`](crate::Host::vault_reload) renders every reload
    /// refusal through this, an activation's and a dry run's alike. The
    /// mapping lives here because the vocabulary an answer is spelled in is
    /// not a surface's to choose.
    pub fn answer(self, name: &VaultName) -> Result<ErrorEnvelope, HostError> {
        Ok(match self {
            ReloadRefusal::Unavailable(demand) => match demand.answer(name) {
                Err(envelope) => envelope,
                Ok(state) => unavailable(state, Stopped::BeforeTheCandidate),
            },
            ReloadRefusal::Busy => busy(Stopped::BeforeTheCandidate),
            ReloadRefusal::Unreported(demand) => match demand.answer(name) {
                Err(envelope) => envelope,
                Ok(state) => unavailable(state, Stopped::AfterItMayHaveRead),
            },
            ReloadRefusal::UnreportedBusy => busy(Stopped::AfterItMayHaveRead),
            ReloadRefusal::Core(error) => {
                reload_failed(ReloadFailure::control_file(control_file_failure(&error)))
            }
            ReloadRefusal::Runtime(failure) => reload_failed(runtime_failure(failure)),
            ReloadRefusal::Fold(failure) => ErrorEnvelope::new(
                "this vault's reload met a failure while it took in the change the vault held, \
                 so its control files were not read",
                ErrorDetail::reload_failed(runtime_failure(failure)),
            ),
            ReloadRefusal::Unsupported => reload_failed(ReloadFailure::unsupported()),
            ReloadRefusal::HostStopped => return Err(HostError::WorkerStopped),
        })
    }
}

/// What an entry that is not reloadable right now refuses with, where its
/// published demand is a state that [`Demand::answer`] answers rather than
/// refuses.
///
/// Two readings of that state, taken in the order that makes each of them
/// true: an unattached or warming state is filed as not ready, with a message
/// that reads true of every such state — a settling entry met after admission
/// among them, which is why it says "not ready" rather than "holds nothing" —
/// and what is left is an entry that is ready and busy. A reload waits behind a watcher poll, a maintenance leg or a
/// reconcile turn instead. The busy answer at the ask, where explicit work
/// holds the entry — another reload, an apply, or a scheduled detach — is a
/// refusal of its own, decided at admission for a `Ready` and a settling
/// entry alike and spelled alike for both, because a settling entry
/// publishes warming and the label here could not name it busy. A park and a
/// state that refuses never reach here: [`Demand::answer`] renders them in
/// their own codes.
///
/// **What the message says of the control files follows where the reload
/// stopped, never the label read here.** A reload refused at admission, and
/// one dropped before a leg read its candidate — moved past on its way to a
/// worker or while it waited behind routine work, or ended at its leg's start
/// or at its fold's retake of the gate — did not read the candidate, and its
/// messages say so: "this vault is not ready to re-read its control files
/// yet, so they were not read" and "this vault is already being worked over,
/// so its control files were not read". A reload whose claim was superseded,
/// or whose leg unwound, after it may have read the candidate — at a leg's
/// epilogue, since the leg reads and judges the candidate outside the gate
/// and looks at the claim only afterwards, and a schema-changing activation
/// derives the vault after it activated — answers in
/// the same codes with messages neutral about the files: "this vault's
/// reload could not report its completion, and the vault is not ready yet"
/// and "this vault's reload could not report its completion, and the vault
/// is being worked over". Each case has that one spelling.
/// On a late path the entry may stand `Ready` again by the time the epilogue
/// reports, which is the busy answer.
/// A release does not reach here as `Ready`:
/// `begin_release` sets `detach_in_flight` and sets the trust to
/// `Warming(WarmingPhase::ReleasingCoverage)` in the same statement pair under
/// one hold of the gate, so the epilogue that reads the flag reads that state
/// beside it. `a_release_window_opened_over_reload_closes_at_the_job_epilogue`
/// pins the value that arrives. On every path nothing about the candidate is
/// recorded by this answer, and a retry is what asks again.
fn unavailable(state: TrustState, stopped: Stopped) -> ErrorEnvelope {
    let Some(not_ready) = state.not_ready() else {
        return busy(stopped);
    };
    ErrorEnvelope::new(
        match stopped {
            Stopped::BeforeTheCandidate => {
                "this vault is not ready to re-read its control files yet, so they were not read"
            }
            Stopped::AfterItMayHaveRead => {
                "this vault's reload could not report its completion, and the vault is not ready \
                 yet"
            }
        },
        ErrorDetail::entry_not_ready(not_ready),
    )
}

/// The `vault/reload-busy` envelope, in the one spelling each place a reload
/// stopped has.
fn busy(stopped: Stopped) -> ErrorEnvelope {
    ErrorEnvelope::new(
        match stopped {
            Stopped::BeforeTheCandidate => {
                "this vault is already being worked over, so its control files were not read"
            }
            Stopped::AfterItMayHaveRead => {
                "this vault's reload could not report its completion, and the vault is being \
                 worked over"
            }
        },
        ErrorDetail::reload_busy(),
    )
}

/// Where a reload answered with where its entry stands had stopped, which is
/// what its message may say of the control files.
#[derive(Clone, Copy)]
enum Stopped {
    /// Before any leg read the candidate: the files were not read.
    BeforeTheCandidate,
    /// After a leg may have read the candidate: the message says nothing of
    /// the files.
    AfterItMayHaveRead,
}

/// The envelope a reload that ran and did not finish its work is filed under.
fn reload_failed(failure: ReloadFailure) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "re-reading this vault's control files did not leave it serving what they state",
        ErrorDetail::reload_failed(failure),
    )
}

/// A core reload error as the wire control-file failure it is: which file,
/// which boundary, and the reader's own account of it.
///
/// The reload refusals here are its first caller. `vault status` is its
/// second: it reports the same failure as an entry's last reload failure, and
/// as the reading of a control file its drift could not read.
pub(crate) fn control_file_failure(error: &ReloadError) -> ControlFileFailure {
    let file = match error.file() {
        ReloadFile::Schema => ControlFile::Schema,
        ReloadFile::Config => ControlFile::Config,
    };
    let stage = match error.stage() {
        ReloadStage::Read => norn_wire::ReloadStage::Read,
        ReloadStage::Parse => norn_wire::ReloadStage::Parse,
        ReloadStage::Apply => norn_wire::ReloadStage::Apply,
    };
    ControlFileFailure::new(file, stage, error.to_string())
}

/// A job failure as the wire failure it is. The match carries no wildcard, so
/// a failure a job can end in and the vocabulary cannot spell is a build
/// failure rather than prose invented here.
fn runtime_failure(failure: JobFailure) -> ReloadFailure {
    match failure {
        JobFailure::Environmental(detail) => ReloadFailure::environmental(detail),
        JobFailure::Reload(error) => ReloadFailure::control_file(control_file_failure(&error)),
        JobFailure::StoreDamaged(detail) => ReloadFailure::store_damaged(detail),
        JobFailure::WatcherTerminal(error) => ReloadFailure::watcher_terminal(error.to_string()),
        JobFailure::LostMaintainership => ReloadFailure::lost_maintainership(),
        JobFailure::MaintainerContended(incumbent) => {
            ReloadFailure::maintainer_contended(incumbent)
        }
        // Only an attach runs the first-use guard, so no reload ends in its
        // park; one that did would say why the vault is not served.
        JobFailure::Transition(park) => {
            ReloadFailure::environmental(park.answer().message().to_string())
        }
    }
}

impl ReadRefusal {
    /// This refusal in the wire vocabulary, for the vault `name` the read was
    /// asked for.
    ///
    /// A read has nothing to answer with but rows, so every read refusal is an
    /// envelope: [`TrustState::not_ready`] is what files a warming or
    /// unattached entry under `host/entry-not-ready`, and a demand that is
    /// already a refusal keeps its own.
    ///
    /// **A `Ready` demand renders too, and it is this mapping's own reading of
    /// a shape the host never produces.** `NotServing(Demand::State(Ready))`
    /// is constructible and `begin_read` never builds one, because an entry
    /// that is ready is serving. Read as a refusal it says exactly one thing:
    /// the entry published `Ready` and served every surface but this read,
    /// which is what `host/reader-unavailable` means and what no other code
    /// here means. So it renders under that code rather than being returned to
    /// a caller as a state, and a read that met it is refused rather than
    /// answered from an entry that gave it nothing.
    ///
    /// The read seam every read verb answers through is its caller, so a
    /// read verb refused before its builder ran is refused here and nowhere
    /// else.
    pub fn answer(self, name: &VaultName) -> ErrorEnvelope {
        match self {
            ReadRefusal::NotServing(demand) => refused_over(
                demand,
                name,
                "this vault holds nothing to answer the read from yet",
            ),
            ReadRefusal::Unsettled(demand) => {
                refused_over(demand, name, "this vault is still indexing a change")
            }
            ReadRefusal::StillIndexing(demand) => {
                refused_over(demand, name, "this vault is still being indexed")
            }
            ReadRefusal::ReaderUnavailable(reason) => reader_unavailable(reason.detail()),
        }
    }
}

/// A read refused over the demand its entry published, with `message` where
/// that demand is a state a poll walks out of.
///
/// The two shapes a read refuses over a demand differ in the message alone:
/// an entry that holds nothing to answer from yet, and an entry still
/// indexing a change a read waited on past its bound. Both file the state
/// under `host/entry-not-ready` with the counters a poll would read.
fn refused_over(demand: Demand, name: &VaultName, message: &str) -> ErrorEnvelope {
    match demand.answer(name) {
        Err(envelope) => envelope,
        Ok(state) => match state.not_ready() {
            Some(not_ready) => ErrorEnvelope::new(message, ErrorDetail::entry_not_ready(not_ready)),
            None => reader_unavailable(
                "the entry published `ready` and served every surface but this read",
            ),
        },
    }
}

/// A store read refusal as the read seam answers it.
#[derive(Debug)]
pub(crate) enum PageRefused {
    /// The refusal the read answers with.
    Answered(ErrorEnvelope),
    /// The store found its derived data damaged, told without the driver's
    /// words. The read seam publishes that damage on the entry, which then
    /// owes the rebuild that resolves it, and answers with what the entry
    /// publishes: `host/entry-untrusted` under the store-damaged-rebuilding
    /// reason, never `host/read-failed`.
    Damaged(String),
}

impl From<ErrorEnvelope> for PageRefused {
    fn from(refused: ErrorEnvelope) -> Self {
        PageRefused::Answered(refused)
    }
}

/// A store read refusal in the wire vocabulary.
///
/// Total by its match, which reads only the variants and carries no wildcard:
/// a refusal or store error minted in the store without an arm here, or
/// either enum turned `#[non_exhaustive]`, does not compile. Each arm carries
/// the variant's own facts into the detail its code spells, and the message is
/// the store's account in words, except a store error's, whose account is
/// told through [`store_refusal_told`] so it names no file.
///
/// A refusal a request earns is filed under a `request/` code, and one the
/// vault's own state earns under `vault/`. A store error
/// [`StoreError::damage`] reads as damage is [`PageRefused::Damaged`], which
/// the read seam answers from the entry. Every other statement the store refused is a failed read, and so is
/// [`PageRefusal::DeclarationNotPinned`], which is a host defect: a hold hands
/// a builder the content model its snapshot pins, so a read through a hold
/// never meets it.
pub(crate) fn page_refusal(refusal: PageRefusal) -> PageRefused {
    let message = refusal.to_string();
    let detail = match refusal {
        PageRefusal::CountCursorExpired => {
            ErrorDetail::read_failed(ReadFailure::count_cursor_expired(), message.clone())
        }
        PageRefusal::CountResultCapacity { retry_after_millis } => ErrorDetail::read_failed(
            ReadFailure::count_result_capacity(retry_after_millis),
            message.clone(),
        ),
        PageRefusal::CountResultTooLarge { max_bytes } => ErrorDetail::read_failed(
            ReadFailure::count_result_too_large(max_bytes),
            message.clone(),
        ),
        PageRefusal::CountResultBusy => {
            ErrorDetail::read_failed(ReadFailure::count_result_busy(), message.clone())
        }
        PageRefusal::CountResultFailed { .. } | PageRefusal::CountResultStorageFull => {
            ErrorDetail::read_failed(ReadFailure::count_result(), message.clone())
        }
        PageRefusal::UnreadableBound { key, value } => ErrorDetail::unreadable_bound(key, value),
        PageRefusal::DeclarationNotPinned {
            declared_under,
            pinned,
        } => ErrorDetail::read_failed(
            ReadFailure::declaration_not_pinned(declared_under, pinned),
            message.clone(),
        ),
        PageRefusal::OrderChanged(changed) => ErrorDetail::cursor_order_changed(changed),
        PageRefusal::CursorNotTaken { cursor, paged } => {
            ErrorDetail::cursor_not_taken(cursor, paged)
        }
        PageRefusal::CursorOtherGrouping { .. } => {
            ErrorDetail::cursor_not_taken(PagedRows::Tally, PagedRows::Tally)
        }
        PageRefusal::CursorOtherDocument { paged, .. } => {
            ErrorDetail::cursor_not_taken(paged, paged)
        }
        PageRefusal::SummaryNotPaged => {
            ErrorDetail::part_not_taken(RequestPart::Cursor, Some(AnswerShape::Summary))
        }
        PageRefusal::EmptySummary => ErrorDetail::out_of_bound(RequestBound::empty_summary()),
        PageRefusal::EmptyMembership { key } => {
            ErrorDetail::out_of_bound(RequestBound::empty_membership(key))
        }
        PageRefusal::OutOfBound { bound, given } => {
            let ceiling = bound.ceiling();
            ErrorDetail::out_of_bound(match bound {
                ReadBound::PageRows => RequestBound::page_rows(given, ceiling),
                ReadBound::MembershipValues { key } => {
                    RequestBound::membership_values(key, given, ceiling)
                }
                ReadBound::SummaryGroups { keys, limit } => {
                    RequestBound::summary_groups(keys, limit, ceiling)
                }
                ReadBound::Targets => RequestBound::targets(given, ceiling),
                ReadBound::Sections => RequestBound::sections(given, ceiling),
            })
        }
        PageRefusal::UnknownPart { part } => ErrorDetail::part_not_taken(part, None),
        PageRefusal::AmbiguousTarget(ambiguity) => {
            let ambiguity = *ambiguity;
            ErrorDetail::ambiguous_target(ambiguity.target, ambiguity.head, ambiguity.hint)
        }
        PageRefusal::UnknownTarget { target } => ErrorDetail::unknown_target(target),
        PageRefusal::UnknownRule { rule } => ErrorDetail::unknown_rule(rule),
        PageRefusal::UnknownField {
            field,
            did_you_mean,
        } => ErrorDetail::unknown_field(field, did_you_mean),
        PageRefusal::UnreadableTarget { target } => ErrorDetail::unreadable_target(target),
        PageRefusal::PartNotTaken { part, answer } => {
            ErrorDetail::part_not_taken(part, Some(answer))
        }
        // Damage is what the store's own verdict says it is, so a changeset
        // entry refused for damage is damage here as it is on a job leg.
        PageRefusal::Store(
            error @ (StoreError::Damaged { .. }
            | StoreError::Entry { .. }
            | StoreError::Path { .. }
            | StoreError::Sql { .. }
            | StoreError::Lifecycle { .. }
            | StoreError::Bound { .. }
            | StoreError::UnpinnedDeclaration { .. }
            | StoreError::KeySpace { .. }
            | StoreError::StoreJudged { .. }
            | StoreError::VacatedPlaceHoldsRow
            | StoreError::NotAContentFinding { .. }),
        ) => {
            let told = store_refusal_told(&error);
            return match error.damage() {
                Some(_) => PageRefused::Damaged(told),
                None => PageRefused::Answered(ErrorEnvelope::new(
                    "the store refused a statement this read ran",
                    ErrorDetail::read_failed(ReadFailure::statement(), told),
                )),
            };
        }
    };
    PageRefused::Answered(ErrorEnvelope::new(message, detail))
}

/// [`page_refusal`] for a page bound, which reads no store.
pub(crate) fn page_limit_refusal(refusal: PageRefusal) -> ErrorEnvelope {
    match page_refusal(refusal) {
        PageRefused::Answered(envelope) => envelope,
        PageRefused::Damaged(told) => unreachable!("a page bound reads no store: {told}"),
    }
}

/// A store refusal in words, naming no file.
///
/// A refusal told here reaches a caller holding no hold — a read's refusal
/// detail, the vault inspection. A caller reading the derived database's path
/// opens its own connection over the same database and answers from it under
/// no adjudication, which is the escape the reader type carries no route to.
///
/// **The account is built from the refusal's typed facts and never from the
/// driver's words.** The driver writes the database's path into its own
/// account of an open it could not make, and nothing bounds where else it
/// might, so a message is not redacted but left out: a redaction can only
/// strike the spellings it knows, and the driver may spell a path another way
/// or name a sidecar beside it. What is kept is what a caller can act on —
/// the act that failed, SQLite's own description of the result code it
/// failed with (a full disk, a read-only database), that the store found its
/// data damaged (never the store's words for what it found), and the store's
/// own bounds and fingerprints. The whole account stays on the `StoreError`,
/// where a log line that needs it reads it.
///
/// The match carries no wildcard, so a variant minted in the store takes its
/// stance on what it tells here.
pub(crate) fn store_refusal_told(error: &StoreError) -> String {
    match error {
        StoreError::Path { problem, .. } => {
            format!("a path handed to the store is not a document path: {problem}")
        }
        StoreError::Sql {
            operation,
            condition: Some(condition),
            ..
        } => format!("{operation} failed: {condition}"),
        StoreError::Sql {
            operation,
            condition: None,
            ..
        }
        | StoreError::Lifecycle { operation, .. } => format!("{operation} failed"),
        StoreError::Damaged { .. } => "the store is damaged".to_string(),
        StoreError::Bound { what, limit, given } => {
            format!("{what} holds at most {limit}, and {given} were given")
        }
        // Rendered from schema fingerprints, a path order and the store's own
        // static words, none of which is a path.
        StoreError::UnpinnedDeclaration { .. }
        | StoreError::KeySpace { .. }
        | StoreError::StoreJudged { .. }
        | StoreError::VacatedPlaceHoldsRow
        | StoreError::NotAContentFinding { .. } => error.to_string(),
        StoreError::Entry { index, problem, .. } => {
            format!("changeset entry {index}: {}", store_refusal_told(problem))
        }
    }
}

/// A semantic engine refusal in words, naming no file.
///
/// The engine's sidecar is a database beside the store, and its substrate
/// refusals carry the sidecar's path and the driver's words the way a store's
/// do, so they are told through [`store_refusal_told`] on the store's reading
/// of the same substrate refusal. The embedder's refusals name the vault
/// document an input came from and the model, which a caller already reads,
/// and a score the scan cannot rank names the vault document its row stands
/// for.
///
/// The match carries no wildcard, so a variant minted in the engine takes its
/// stance on what it tells here.
pub(crate) fn engine_refusal_told(error: &EngineError) -> String {
    match error {
        EngineError::Db(refused) => store_refusal_told(&StoreError::from(refused.clone())),
        EngineError::Store(refused) => {
            format!("the lane-1 store refused: {}", store_refusal_told(refused))
        }
        EngineError::Embed { .. }
        | EngineError::WrongWidth { .. }
        | EngineError::NonFiniteScore { .. } => error.to_string(),
        EngineError::SidecarDamaged { .. } => "the sidecar is damaged".to_string(),
    }
}

/// `host/audit-unavailable` for the vault `name`: its audit history could not
/// save what the change needs saved first, so the change was not made.
pub(crate) fn audit_unavailable(
    name: &VaultName,
    refusal: &norn_store::audit::DurableRefusal,
) -> ErrorEnvelope {
    let cause = crate::audit::fault(refusal);
    ErrorEnvelope::new(
        format!(
            "the audit history of `{name}` could not record this change, so nothing was changed: \
             {refusal}. To correct it, {}",
            audit_remedy(cause, Some(name))
        ),
        ErrorDetail::audit_unavailable(name.clone(), cause, refusal.to_string()),
    )
}

/// The command that recovers the audit history of the vault `name`.
pub(crate) fn recovery_command(name: &VaultName) -> String {
    format!("norn doctor --recover-audit --vault {name}")
}

/// What makes a history that refused for `cause` usable again, as a clause.
/// `recoverable` names the vault whose history a recovery can help, and is
/// `None` for a history no vault uses and for a vault that has none.
pub(crate) fn audit_remedy(
    cause: norn_wire::AuditFault,
    recoverable: Option<&VaultName>,
) -> String {
    use norn_wire::AuditFault;
    const BACKUP: &str = "put a backup of the history's directory back";
    let command = recoverable.map(recovery_command);
    let corrected = match cause {
        AuditFault::NewerFormat => return "use the Norn build that wrote the history".to_owned(),
        AuditFault::Damaged | AuditFault::Lost => {
            let mounted = match cause {
                AuditFault::Lost => {
                    "mount the volume that holds Norn's data directory if it is not mounted; \
                     otherwise "
                }
                _ => "",
            };
            return match command {
                None => format!("{mounted}{BACKUP}"),
                Some(command) => format!(
                    "{mounted}{BACKUP} if there is one, then run `{command}`. Without a backup, \
                     `{command} --start-new` shows what starting a new history would mean and \
                     changes nothing"
                ),
            };
        }
        AuditFault::Busy => "let whatever holds the history finish",
        AuditFault::NoSpace => "free space on the disk that holds Norn's data directory",
        AuditFault::NotPermitted => {
            "give the history's directory, and the `audit` directory that holds it, mode 0700, \
             and each file in the history's directory mode 0600, all owned by the user Norn runs \
             as"
        }
        // The cause named can be a file of the history, which holds records.
        // The vocabulary is `norn-wire`'s and grows there.
        _ => "correct the cause named here and delete none of the history's files",
    };
    match command {
        None => format!("{corrected}, then ask again"),
        // It can be the registry file that failed, which no recovery repairs.
        Some(command) if cause == AuditFault::Io => format!(
            "{corrected}, then ask again; where the cause is in the history, `{command}` shows \
             whether it takes a record"
        ),
        Some(command) => format!(
            "{corrected}, then ask again, or run `{command}` to see whether the history takes a \
             record"
        ),
    }
}

/// A refusal met in the host's own data directory in words, naming no file.
///
/// The maintainer lock and the data-root shadow home sit beside the derived
/// database, so a path any of them names is a path to the directory that
/// database is in. The account keeps the act that failed and what the
/// operating system said, and drops every path.
pub(crate) fn data_dir_refusal_told(error: &norn_fs::Refusal) -> String {
    fs_refusal_told_in("the data directory", error)
}

/// A refusal discarding a vault's shadow homes in words, naming no file, and
/// naming the place the home that refused sits: the data directory for the
/// data-root home, and the vault root for the fallback home beneath it.
pub(crate) fn shadow_discard_refusal_told(error: &norn_fs::DiscardRefusal) -> String {
    match error.placement {
        norn_fs::Placement::DataRoot => data_dir_refusal_told(&error.refusal),
        norn_fs::Placement::VaultFallback => {
            fs_refusal_told_in("the shadow home under the vault root", &error.refusal)
        }
    }
}

/// A filesystem refusal met in `place` in words: the act that failed and what
/// the operating system said, and no path.
///
/// The match carries no wildcard, so a variant minted in the filesystem crate
/// takes its stance on what it tells here.
fn fs_refusal_told_in(place: &str, error: &norn_fs::Refusal) -> String {
    match error {
        norn_fs::Refusal::Environment {
            operation, kind, ..
        } => format!("{operation} in {place} failed: {kind}"),
        norn_fs::Refusal::LockFileReplaced { attempts, .. } => {
            format!("the lock file was replaced on each of {attempts} attempts to lock it")
        }
        norn_fs::Refusal::Drifted { .. } | norn_fs::Refusal::Republished { .. } => {
            format!("a file in {place} changed under the host")
        }
        norn_fs::Refusal::DestinationExists { .. } => {
            format!("a file in {place} already exists")
        }
        norn_fs::Refusal::SymlinkDestination { .. } => {
            format!("a file in {place} is a symbolic link")
        }
        norn_fs::Refusal::LinkedAncestor { .. } => {
            format!("a folder in {place} is a symbolic link")
        }
        norn_fs::Refusal::RootReplaced { .. } => {
            format!("{place} was replaced under the host")
        }
        norn_fs::Refusal::NotRegularFile { .. } => {
            format!("a name in {place} is not a regular file")
        }
        norn_fs::Refusal::FolderIsFile { .. } => {
            format!("a folder in {place} is a file")
        }
        norn_fs::Refusal::InvalidRequest { reason, .. } => {
            format!("a change in {place} was asked wrongly: {reason}")
        }
        norn_fs::Refusal::FoldersLeft { refusal, .. } => fs_refusal_told_in(place, refusal),
        norn_fs::Refusal::NotCaseFolding { .. } => {
            format!("a folder in {place} does not fold case")
        }
        norn_fs::Refusal::ExclusiveCreateUnsupported { .. } => {
            format!("the filesystem holding {place} cannot create a file exclusively")
        }
    }
}

/// A refusal met reading or writing the registry file in words, naming no
/// file.
///
/// The registry file sits in the host's config directory, so a path any of
/// these names is a path into that directory. The account keeps the act that
/// failed and what refused it, and drops every path, as
/// [`data_dir_refusal_told`] does for the data directory. The file's own
/// rendering keeps the path for the log lines and the machine surface that
/// read it.
///
/// The match carries no wildcard, so a variant minted in the config crate
/// takes its stance on what it tells here.
pub(crate) fn config_refusal_told(error: &norn_config::ConfigError) -> String {
    use norn_config::ConfigError;
    match error {
        ConfigError::Io {
            operation, message, ..
        } => format!("{operation} in the config directory failed: {message}"),
        ConfigError::MutationUnconfirmed {
            operation, message, ..
        } => format!(
            "the registry file holds the change, and {operation} it afterwards failed: \
             {message}"
        ),
        ConfigError::Corrupt { reason, .. } => {
            format!("the registry file is not readable: {reason}")
        }
        ConfigError::VersionAhead {
            found, supported, ..
        } => format!(
            "the registry file is at schema version {found} and this build reads {supported}"
        ),
        ConfigError::DanglingSymlink { .. } => {
            "a symlink on the way to the registry file has no target".to_string()
        }
        ConfigError::SymlinkedFile { .. } => "the registry file is a symlink".to_string(),
        ConfigError::InsecurePermissions { mode, .. } => {
            format!(
                "a file in the config directory has mode {mode:04o}, which reaches beyond its owner"
            )
        }
        ConfigError::IllegalPath {
            subject, problem, ..
        } => format!("a {subject} is not one the registry file records: {problem}"),
        ConfigError::NestedMutation { .. } => {
            "the registry file is already being changed further up this thread's stack".to_string()
        }
        // None of these names a path: each is told as it renders.
        ConfigError::Environment { .. }
        | ConfigError::DuplicateLabel { .. }
        | ConfigError::UnknownLabel { .. }
        | ConfigError::LastToken { .. }
        | ConfigError::EmptySecret { .. }
        | ConfigError::ClockBeforeEpoch
        | ConfigError::IllegalName { .. }
        | ConfigError::IllegalLabel { .. } => error.to_string(),
    }
}

/// The envelope an entry that is serving with no read seam refuses with.
/// The refusal of a read whose entry is served and whose read seam is not:
/// `host/reader-unavailable`, carrying the seam's own account in words.
pub(crate) fn reader_unavailable(detail: impl Into<String>) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "this vault is served and its read seam is not, so the read is refused",
        ErrorDetail::reader_unavailable(detail),
    )
}

/// The state a demand answers with, or the refusal that state is.
///
/// [`TrustState`] grows in `norn-wire` and is `#[non_exhaustive]`, so which
/// states refuse is [`TrustState::refusal`]'s answer, given beside the states
/// themselves: a state a poll does not walk out of carries a reason there, and
/// this function is the envelope that reason is spelled in. Nothing here
/// matches on a state, so a variant minted in that crate cannot cross by
/// falling through a wildcard the host wrote.
fn answer_state(state: TrustState) -> Result<TrustState, ErrorEnvelope> {
    if let Some(reason) = state.refusal() {
        return Err(ErrorEnvelope::new(
            "this vault's derived state cannot be trusted, so the request is refused rather \
             than answered from it",
            ErrorDetail::entry_untrusted(reason.clone()),
        ));
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use norn_wire::{MaintainerIdentity, NameSet, WarmingPhase, WatcherLossCause};

    use crate::registry::AliasConflict;

    use super::*;

    fn name(text: &str) -> VaultName {
        VaultName::new(text).expect("a legal vault name")
    }

    /// Two colliding names, as the set a collision is spelled with.
    fn two_names(first: &str, second: &str) -> NameSet {
        NameSet::new([name(first), name(second)]).expect("two distinct colliding names")
    }

    /// The conflict two colliding registrations raise.
    fn a_conflict(first: &str, second: &str) -> AliasConflict {
        AliasConflict::new([name(first), name(second)]).expect("two distinct colliding names")
    }

    /// The name every sample below is answered under, and the name the one
    /// refusal that echoes a name carries.
    fn asked() -> VaultName {
        name("notes")
    }

    /// What a demand is, apart from what it carries.
    ///
    /// The samples below pin what a payload does to an answer; a shape is what
    /// says a variant is sampled at all.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Shape {
        State,
        MaintainerContended,
        DuplicateRoot,
        IdentityRefused,
        Transition,
        UnknownVault,
        EntryHeld,
    }

    impl Shape {
        /// The shape after this one, and nothing at the end of the walk. The
        /// match carries no wildcard, so a shape minted without a place in the
        /// walk does not compile.
        const fn after(self) -> Option<Shape> {
            match self {
                Shape::State => Some(Shape::MaintainerContended),
                Shape::MaintainerContended => Some(Shape::DuplicateRoot),
                Shape::DuplicateRoot => Some(Shape::IdentityRefused),
                Shape::IdentityRefused => Some(Shape::Transition),
                Shape::Transition => Some(Shape::UnknownVault),
                Shape::UnknownVault => Some(Shape::EntryHeld),
                Shape::EntryHeld => None,
            }
        }
    }

    /// Every shape there is, walked from the first. The list is the shapes'
    /// own account of themselves rather than one written beside them, so a
    /// shape that reaches the walk without reaching a sample fails the test
    /// below instead of passing it unexercised.
    fn every_shape() -> Vec<Shape> {
        let mut shapes = vec![Shape::State];
        while let Some(next) = shapes.last().expect("the walk starts at a shape").after() {
            assert!(
                !shapes.contains(&next),
                "{next:?} is reached twice, so the walk is a cycle rather than a census"
            );
            shapes.push(next);
        }
        shapes
    }

    /// The shape a sample is of. The match carries no wildcard, so a demand
    /// variant minted without a shape does not compile.
    fn shape(demand: &Demand) -> Shape {
        match demand {
            Demand::State(_) => Shape::State,
            Demand::MaintainerContended(_) => Shape::MaintainerContended,
            Demand::DuplicateRoot(_) => Shape::DuplicateRoot,
            Demand::IdentityRefused(_) => Shape::IdentityRefused,
            Demand::Transition(_) => Shape::Transition,
            Demand::UnknownVault => Shape::UnknownVault,
            Demand::EntryHeld => Shape::EntryHeld,
        }
    }

    /// Every demand the host answers with, paired with the detail it is
    /// refused under — or `None` where the demand is an answer rather than a
    /// refusal. The whole detail is pinned rather than the code alone, because
    /// what a client reads off a refusal is the payload: a code reached with
    /// another vault's incumbent, or another root's account of itself, is the
    /// wrong refusal filed under the right name.
    ///
    /// Every trust state a demand can carry is sampled, phases included,
    /// because which of them refuses is part of the assignment.
    fn every_demand() -> Vec<(Demand, Option<ErrorDetail>)> {
        let lost = || {
            UntrustedReason::watcher_lost(WatcherLossCause::Backend, "the watcher backend stopped")
        };
        let refused = || UntrustedReason::environmental_refusal("the vault root stopped reading");
        let incumbent = || MaintainerIdentity::named(41, "0.1.0", 1_700_000_000);
        vec![
            (Demand::State(TrustState::Ready), None),
            (Demand::State(TrustState::Unattached), None),
            (
                Demand::State(TrustState::warming(
                    WarmingPhase::InstallingCoverage,
                    0,
                    None,
                    0,
                    None,
                )),
                None,
            ),
            (
                Demand::State(TrustState::warming(
                    WarmingPhase::Healing,
                    0,
                    None,
                    3,
                    Some(9),
                )),
                None,
            ),
            (
                Demand::State(TrustState::warming(
                    WarmingPhase::ReleasingCoverage,
                    0,
                    None,
                    0,
                    None,
                )),
                None,
            ),
            (
                Demand::State(TrustState::untrusted(UntrustedReason::WatcherOverflow)),
                Some(ErrorDetail::entry_untrusted(
                    UntrustedReason::WatcherOverflow,
                )),
            ),
            (
                Demand::State(TrustState::untrusted(lost())),
                Some(ErrorDetail::entry_untrusted(lost())),
            ),
            (
                Demand::State(TrustState::untrusted(refused())),
                Some(ErrorDetail::entry_untrusted(refused())),
            ),
            (
                Demand::MaintainerContended(incumbent()),
                Some(ErrorDetail::maintainer_contended(incumbent())),
            ),
            (
                Demand::MaintainerContended(MaintainerIdentity::unknown()),
                Some(ErrorDetail::maintainer_contended(
                    MaintainerIdentity::unknown(),
                )),
            ),
            (
                Demand::DuplicateRoot(a_conflict("alpha", "beta")),
                Some(ErrorDetail::duplicate_root(two_names("alpha", "beta"))),
            ),
            (
                Demand::IdentityRefused("the root cannot be read".to_string()),
                Some(ErrorDetail::entry_untrusted(
                    UntrustedReason::environmental_refusal("the root cannot be read"),
                )),
            ),
            (
                Demand::Transition(crate::TransitionPark::LedgerRefused {
                    path: "/config/transitions.toml".to_string(),
                    detail: "the ledger is at schema version 2".to_string(),
                    remedy: "keep that build".to_string(),
                }),
                Some(ErrorDetail::transition_ledger_refused(
                    "/config/transitions.toml",
                    "keep that build",
                )),
            ),
            (
                Demand::Transition(crate::TransitionPark::Withheld {
                    name: name("alpha"),
                    withheld: norn_wire::TransitionWithheld::blocked(Vec::new()),
                    message: "this build did not open `alpha`".to_string(),
                }),
                Some(ErrorDetail::transition_withheld(
                    name("alpha"),
                    norn_wire::TransitionWithheld::blocked(Vec::new()),
                )),
            ),
            (
                Demand::UnknownVault,
                Some(ErrorDetail::unknown_vault(asked())),
            ),
            (Demand::EntryHeld, Some(ErrorDetail::entry_held(asked()))),
        ]
    }

    /// Every demand reaches its pinned detail and code, every shape is sampled,
    /// an unreadable root and an environmental refusal map to the same detail,
    /// and an unknown vault echoes the requested name.
    #[test]
    fn every_demand_reaches_its_detail_covers_all_shapes_and_unifies_refused_roots() {
        let demands = every_demand();
        for (demand, expected) in &demands {
            let answer = demand.clone().answer(&asked());
            match (answer, expected) {
                (Err(envelope), Some(detail)) => {
                    assert_eq!(
                        envelope.detail(),
                        detail,
                        "{demand:?} refuses with another detail"
                    );
                    assert_eq!(
                        envelope.code(),
                        &detail.code(),
                        "{demand:?} is filed under a code its detail does not name"
                    );
                    assert!(
                        !envelope.message().is_empty(),
                        "{demand:?} refuses without saying so in words"
                    );
                }
                (Ok(state), None) => {
                    assert_eq!(
                        Demand::State(state),
                        *demand,
                        "{demand:?} answered with another state"
                    );
                }
                (answer, expected) => panic!("{demand:?} answered {answer:?} against {expected:?}"),
            }
        }

        let sampled: Vec<Shape> = demands.iter().map(|(demand, _)| shape(demand)).collect();
        for expected in every_shape() {
            assert!(
                sampled.contains(&expected),
                "no demand of shape {expected:?} is sampled"
            );
        }

        let account = "the vault root stopped being readable";
        let refused = Demand::IdentityRefused(account.to_string())
            .answer(&asked())
            .expect_err("a root the registry cannot read refuses");
        let untrusted = Demand::State(TrustState::untrusted(
            UntrustedReason::environmental_refusal(account),
        ))
        .answer(&asked())
        .expect_err("an entry the environment refused refuses");
        assert_eq!(
            refused.detail(),
            untrusted.detail(),
            "the two reads reach details a client can tell apart"
        );

        let unknown = Demand::UnknownVault
            .answer(&name("ledger"))
            .expect_err("an unknown vault refuses");
        assert_eq!(
            unknown.detail(),
            &ErrorDetail::unknown_vault(name("ledger")),
            "the refusal echoes another name"
        );
    }
}

#[cfg(test)]
mod registration_tests {
    use norn_wire::{ErrorDetail, VaultName};

    use crate::registry::{HeldBy, RegistrationRefusal};

    fn name(text: &str) -> VaultName {
        VaultName::new(text).expect("a legal vault name")
    }

    /// A taken name, whether the set serves it or the file records it, is
    /// `host/already-served` carrying the suggestion; a held entry is
    /// `host/entry-held`. Each names the vault in words, and a taken name
    /// names the suggestion too.
    #[test]
    fn a_taken_name_refuses_carrying_its_suggestion_and_a_held_entry_refuses_as_held() {
        for (refusal, expected, mentions) in [
            (
                RegistrationRefusal::AlreadyServed(Some(name("notes-2"))),
                ErrorDetail::already_served(name("notes"), Some(name("notes-2"))),
                &["notes", "notes-2"][..],
            ),
            (
                RegistrationRefusal::AlreadyRecorded(Some(name("notes-2"))),
                ErrorDetail::already_served(name("notes"), Some(name("notes-2"))),
                &["notes", "notes-2"][..],
            ),
            (
                RegistrationRefusal::Held(HeldBy::Request),
                ErrorDetail::entry_held(name("notes")),
                &["notes"][..],
            ),
            (
                RegistrationRefusal::Held(HeldBy::Work),
                ErrorDetail::entry_held(name("notes")),
                &["notes"][..],
            ),
            (
                RegistrationRefusal::Held(HeldBy::Detach),
                ErrorDetail::entry_held(name("notes")),
                &["notes"][..],
            ),
        ] {
            let label = format!("{refusal:?}");
            let envelope = refusal.answer(&name("notes"));
            assert_eq!(envelope.detail(), &expected, "{label}");
            assert_eq!(envelope.code(), &expected.code(), "{label}");
            for mention in mentions {
                assert!(
                    envelope.message().contains(&format!("`{mention}`")),
                    "{label} refuses without naming `{mention}`: {}",
                    envelope.message()
                );
            }
        }
    }
}

#[cfg(test)]
mod resolve_tests {
    use norn_wire::{ErrorDetail, NameSet, ReasonCode, VaultName};

    use crate::registry::{AliasConflict, ResolveRefusal};

    fn names() -> [VaultName; 2] {
        [
            VaultName::new("alpha").expect("a legal vault name"),
            VaultName::new("beta").expect("a legal vault name"),
        ]
    }

    /// A resolution refused over a root two registrations reach is
    /// `vault/ambiguous-root`, carrying every name that reaches the root and
    /// naming them in words: the ask names no one vault, so no entry's
    /// refusal answers for it.
    #[test]
    fn an_ambiguous_resolution_is_refused_naming_every_candidate() {
        let conflict = AliasConflict::new(names()).expect("two distinct registrations");
        let envelope = ResolveRefusal::AmbiguousRoot(conflict).answer();
        assert_eq!(
            envelope.detail(),
            &ErrorDetail::ambiguous_root(NameSet::new(names()).expect("two distinct names"))
        );
        assert_eq!(envelope.code(), &ReasonCode::VaultAmbiguousRoot);
        for name in names() {
            assert!(
                envelope.message().contains(name.as_str()),
                "the refusal does not name `{name}` in words: {}",
                envelope.message()
            );
        }
    }
}

#[cfg(test)]
mod reload_tests {
    use norn_fs::WatchError;
    use norn_wire::{
        ControlFile, ControlFileFailure, ErrorDetail, MaintainerIdentity, NotReady, ReloadFailure,
        TrustState, UntrustedReason, VaultName, WarmingPhase,
    };

    use crate::lifecycle::{Demand, HostError, JobFailure};
    use crate::registry::AliasConflict;
    use crate::reload::{ReloadError, ReloadRefusal};

    fn name(text: &str) -> VaultName {
        VaultName::new(text).expect("a legal vault name")
    }

    /// Every shape a reload refusal takes, so a variant minted without a row
    /// in the walk below fails the census rather than passing unexercised.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Shape {
        Unsupported,
        Unavailable,
        Busy,
        Unreported,
        UnreportedBusy,
        Core,
        Runtime,
        Fold,
        HostStopped,
    }

    impl Shape {
        const fn after(self) -> Option<Shape> {
            match self {
                Shape::Unsupported => Some(Shape::Unavailable),
                Shape::Unavailable => Some(Shape::Busy),
                Shape::Busy => Some(Shape::Unreported),
                Shape::Unreported => Some(Shape::UnreportedBusy),
                Shape::UnreportedBusy => Some(Shape::Core),
                Shape::Core => Some(Shape::Runtime),
                Shape::Runtime => Some(Shape::Fold),
                Shape::Fold => Some(Shape::HostStopped),
                Shape::HostStopped => None,
            }
        }
    }

    fn every_shape() -> Vec<Shape> {
        let mut shapes = vec![Shape::Unsupported];
        while let Some(next) = shapes.last().expect("the walk starts at a shape").after() {
            assert!(!shapes.contains(&next), "{next:?} is reached twice");
            shapes.push(next);
        }
        shapes
    }

    /// The shape a sample is of. The match carries no wildcard, so a refusal
    /// or store error variant minted without a shape does not compile.
    fn shape(refusal: &ReloadRefusal) -> Shape {
        match refusal {
            ReloadRefusal::Unsupported => Shape::Unsupported,
            ReloadRefusal::Unavailable(_) => Shape::Unavailable,
            ReloadRefusal::Busy => Shape::Busy,
            ReloadRefusal::Unreported(_) => Shape::Unreported,
            ReloadRefusal::UnreportedBusy => Shape::UnreportedBusy,
            ReloadRefusal::Core(_) => Shape::Core,
            ReloadRefusal::Runtime(_) => Shape::Runtime,
            ReloadRefusal::Fold(_) => Shape::Fold,
            ReloadRefusal::HostStopped => Shape::HostStopped,
        }
    }

    /// Every reload refusal, paired with the detail it is filed under — or
    /// `None` where the refusal is the host being gone and carries no code.
    fn every_refusal() -> Vec<(ReloadRefusal, Option<ErrorDetail>)> {
        let unreadable = || ReloadError::SchemaParse("line 3 is not a mapping".to_string());
        vec![
            (
                ReloadRefusal::Unavailable(Demand::UnknownVault),
                Some(ErrorDetail::unknown_vault(name("notes"))),
            ),
            (
                ReloadRefusal::Unavailable(Demand::EntryHeld),
                Some(ErrorDetail::entry_held(name("notes"))),
            ),
            (
                ReloadRefusal::Unsupported,
                Some(ErrorDetail::reload_failed(ReloadFailure::unsupported())),
            ),
            (
                ReloadRefusal::Unavailable(Demand::State(TrustState::Ready)),
                Some(ErrorDetail::reload_busy()),
            ),
            (
                ReloadRefusal::Unavailable(Demand::State(TrustState::Unattached)),
                Some(ErrorDetail::entry_not_ready(NotReady::unattached())),
            ),
            (
                ReloadRefusal::Unavailable(Demand::State(TrustState::warming(
                    WarmingPhase::Healing,
                    0,
                    None,
                    3,
                    Some(9),
                ))),
                Some(ErrorDetail::entry_not_ready(NotReady::warming(
                    WarmingPhase::Healing,
                    0,
                    None,
                    3,
                    Some(9),
                ))),
            ),
            (
                ReloadRefusal::Unavailable(Demand::State(TrustState::untrusted(
                    UntrustedReason::WatcherOverflow,
                ))),
                Some(ErrorDetail::entry_untrusted(
                    UntrustedReason::WatcherOverflow,
                )),
            ),
            (
                ReloadRefusal::Unavailable(Demand::DuplicateRoot(
                    AliasConflict::new([name("notes"), name("journal")])
                        .expect("two distinct registrations"),
                )),
                Some(ErrorDetail::duplicate_root(
                    norn_wire::NameSet::new([name("notes"), name("journal")])
                        .expect("two distinct names"),
                )),
            ),
            (
                ReloadRefusal::Unavailable(Demand::MaintainerContended(
                    MaintainerIdentity::unknown(),
                )),
                Some(ErrorDetail::maintainer_contended(
                    MaintainerIdentity::unknown(),
                )),
            ),
            (
                ReloadRefusal::Unavailable(Demand::IdentityRefused(
                    "the root is a symlink cycle".to_string(),
                )),
                Some(ErrorDetail::entry_untrusted(
                    UntrustedReason::environmental_refusal("the root is a symlink cycle"),
                )),
            ),
            (
                ReloadRefusal::Core(unreadable()),
                Some(ErrorDetail::reload_failed(ReloadFailure::control_file(
                    ControlFileFailure::new(
                        ControlFile::Schema,
                        norn_wire::ReloadStage::Parse,
                        unreadable().to_string(),
                    ),
                ))),
            ),
            (
                ReloadRefusal::Runtime(JobFailure::Reload(unreadable())),
                Some(ErrorDetail::reload_failed(ReloadFailure::control_file(
                    ControlFileFailure::new(
                        ControlFile::Schema,
                        norn_wire::ReloadStage::Parse,
                        unreadable().to_string(),
                    ),
                ))),
            ),
            (
                ReloadRefusal::Runtime(JobFailure::Environmental("the disk is full".to_string())),
                Some(ErrorDetail::reload_failed(ReloadFailure::environmental(
                    "the disk is full",
                ))),
            ),
            (
                ReloadRefusal::Runtime(JobFailure::StoreDamaged(
                    "the image is malformed".to_string(),
                )),
                Some(ErrorDetail::reload_failed(ReloadFailure::store_damaged(
                    "the image is malformed",
                ))),
            ),
            (
                ReloadRefusal::Runtime(JobFailure::WatcherTerminal(WatchError::Backend(
                    "the backend stopped".to_string(),
                ))),
                Some(ErrorDetail::reload_failed(ReloadFailure::watcher_terminal(
                    WatchError::Backend("the backend stopped".to_string()).to_string(),
                ))),
            ),
            (
                ReloadRefusal::Runtime(JobFailure::LostMaintainership),
                Some(ErrorDetail::reload_failed(
                    ReloadFailure::lost_maintainership(),
                )),
            ),
            (
                ReloadRefusal::Runtime(JobFailure::MaintainerContended(
                    MaintainerIdentity::unknown(),
                )),
                Some(ErrorDetail::reload_failed(
                    ReloadFailure::maintainer_contended(MaintainerIdentity::unknown()),
                )),
            ),
            (ReloadRefusal::Busy, Some(ErrorDetail::reload_busy())),
            (
                ReloadRefusal::Unreported(Demand::State(TrustState::warming(
                    WarmingPhase::ReleasingCoverage,
                    0,
                    None,
                    0,
                    None,
                ))),
                Some(ErrorDetail::entry_not_ready(NotReady::warming(
                    WarmingPhase::ReleasingCoverage,
                    0,
                    None,
                    0,
                    None,
                ))),
            ),
            (
                ReloadRefusal::Unreported(Demand::State(TrustState::untrusted(
                    UntrustedReason::WatcherOverflow,
                ))),
                Some(ErrorDetail::entry_untrusted(
                    UntrustedReason::WatcherOverflow,
                )),
            ),
            (
                ReloadRefusal::UnreportedBusy,
                Some(ErrorDetail::reload_busy()),
            ),
            (
                ReloadRefusal::Fold(JobFailure::LostMaintainership),
                Some(ErrorDetail::reload_failed(
                    ReloadFailure::lost_maintainership(),
                )),
            ),
            (ReloadRefusal::HostStopped, None),
        ]
    }

    /// **What a reload answered with where its entry stands says of the
    /// control files follows where it stopped.** One that stopped before a
    /// leg read its candidate says they were not read; one that may have
    /// read them says only that it could not report its completion; a fold
    /// failure says the fold met it. Each case has one spelling, and a state
    /// that serves renders busy whichever variant carries it.
    #[test]
    fn a_reload_answer_says_of_the_control_files_what_its_stopping_place_makes_true() {
        let not_read_busy = "this vault is already being worked over, so its control files were not \
                             read";
        let not_read_not_ready =
            "this vault is not ready to re-read its control files yet, so they were not read";
        let late_busy = "this vault's reload could not report its completion, and the vault is being worked \
             over";
        let late_not_ready =
            "this vault's reload could not report its completion, and the vault is not ready yet";
        let building = || {
            Demand::State(TrustState::warming(
                WarmingPhase::InstallingCoverage,
                0,
                None,
                0,
                None,
            ))
        };
        for (refusal, message) in [
            (ReloadRefusal::Busy, not_read_busy),
            (
                ReloadRefusal::Unavailable(Demand::State(TrustState::Ready)),
                not_read_busy,
            ),
            (ReloadRefusal::Unavailable(building()), not_read_not_ready),
            (
                ReloadRefusal::Unavailable(Demand::State(TrustState::Unattached)),
                not_read_not_ready,
            ),
            (ReloadRefusal::UnreportedBusy, late_busy),
            (
                ReloadRefusal::Unreported(Demand::State(TrustState::Ready)),
                late_busy,
            ),
            (ReloadRefusal::Unreported(building()), late_not_ready),
            (
                ReloadRefusal::Fold(JobFailure::Environmental("refused".to_string())),
                "this vault's reload met a failure while it took in the change the vault held, so \
                 its control files were not read",
            ),
        ] {
            let envelope = refusal
                .clone()
                .answer(&name("notes"))
                .expect("a live host answers with a code");
            assert_eq!(envelope.message(), message, "{refusal:?}");
        }
    }

    /// Every reload refusal reaches its pinned detail (or `WorkerStopped` when
    /// the host is gone), every shape is sampled, and every core reload error
    /// carries its control file and stage.
    #[test]
    fn every_reload_refusal_covers_all_shapes_details_and_core_control_file_stages() {
        let refusals = every_refusal();
        for (refusal, expected) in &refusals {
            match (refusal.clone().answer(&name("notes")), expected) {
                (Ok(envelope), Some(detail)) => {
                    assert_eq!(
                        envelope.detail(),
                        detail,
                        "{refusal:?} refuses with another detail"
                    );
                    assert_eq!(envelope.code(), &detail.code());
                    assert!(
                        !envelope.message().is_empty(),
                        "{refusal:?} refuses without saying so"
                    );
                }
                (Err(HostError::WorkerStopped), None) => {}
                (answer, expected) => {
                    panic!("{refusal:?} answered {answer:?} against {expected:?}")
                }
            }
        }

        let sampled: Vec<Shape> = refusals.iter().map(|(r, _)| shape(r)).collect();
        for expected in every_shape() {
            assert!(
                sampled.contains(&expected),
                "no refusal of shape {expected:?} is sampled"
            );
        }

        for (error, file, stage) in [
            (
                ReloadError::SchemaParse("bad".to_string()),
                ControlFile::Schema,
                norn_wire::ReloadStage::Parse,
            ),
            (
                ReloadError::SchemaApply("bad".to_string()),
                ControlFile::Schema,
                norn_wire::ReloadStage::Apply,
            ),
            (
                ReloadError::ConfigParse(norn_config::vault::VaultConfigError::InvalidToml {
                    message: "bad".to_string(),
                }),
                ControlFile::Config,
                norn_wire::ReloadStage::Parse,
            ),
            (
                ReloadError::ConfigRead(norn_fs::Refusal::Environment {
                    operation: "reading the config",
                    path: std::path::PathBuf::from("/vault/.norn/config.toml"),
                    kind: std::io::ErrorKind::PermissionDenied,
                    raw_os_error: None,
                    message: "denied".to_string(),
                }),
                ControlFile::Config,
                norn_wire::ReloadStage::Read,
            ),
            (
                ReloadError::SchemaRead(norn_fs::Refusal::Environment {
                    operation: "reading the schema",
                    path: std::path::PathBuf::from("/vault/.norn/schema.yaml"),
                    kind: std::io::ErrorKind::NotFound,
                    raw_os_error: None,
                    message: "missing".to_string(),
                }),
                ControlFile::Schema,
                norn_wire::ReloadStage::Read,
            ),
        ] {
            let envelope = ReloadRefusal::Core(error.clone())
                .answer(&name("notes"))
                .expect("a core error carries a code");
            assert_eq!(
                envelope.detail(),
                &ErrorDetail::reload_failed(ReloadFailure::control_file(ControlFileFailure::new(
                    file,
                    stage,
                    error.to_string()
                )))
            );
        }
    }
}

#[cfg(test)]
mod read_tests {
    use norn_wire::{
        ErrorDetail, NotReady, ReasonCode, TrustState, UntrustedReason, VaultName, WarmingPhase,
    };

    use crate::lifecycle::{Demand, ReadRefusal, ReaderUnavailable};

    fn name(text: &str) -> VaultName {
        VaultName::new(text).expect("a legal vault name")
    }

    /// Reads over not-ready states map to `host/entry-not-ready`, unsettled
    /// reads distinguish their message as still indexing, and reads over
    /// refusing demands preserve the demand's own refusal.
    #[test]
    fn not_ready_unsettled_and_refusing_demands_render_expected_read_refusals() {
        for (state, expected) in [
            (TrustState::Unattached, NotReady::unattached()),
            (
                TrustState::warming(WarmingPhase::Healing, 0, None, 3, Some(9)),
                NotReady::warming(WarmingPhase::Healing, 0, None, 3, Some(9)),
            ),
            (
                TrustState::warming(WarmingPhase::ReleasingCoverage, 0, None, 0, None),
                NotReady::warming(WarmingPhase::ReleasingCoverage, 0, None, 0, None),
            ),
        ] {
            let envelope =
                ReadRefusal::NotServing(Demand::State(state.clone())).answer(&name("notes"));
            assert_eq!(
                envelope.detail(),
                &ErrorDetail::entry_not_ready(expected),
                "{state:?} refuses with another detail"
            );
            assert!(!envelope.message().is_empty());
        }

        let warming = TrustState::warming(WarmingPhase::Healing, 0, None, 3, Some(9));
        let unsettled =
            ReadRefusal::Unsettled(Demand::State(warming.clone())).answer(&name("notes"));
        assert_eq!(unsettled.code(), &ReasonCode::HostEntryNotReady);
        assert_eq!(
            unsettled.detail(),
            &ErrorDetail::entry_not_ready(NotReady::warming(
                WarmingPhase::Healing,
                0,
                None,
                3,
                Some(9)
            ))
        );
        assert_eq!(unsettled.message(), "this vault is still indexing a change");
        let control = ReadRefusal::NotServing(Demand::State(warming)).answer(&name("notes"));
        assert_ne!(control.message(), unsettled.message());

        let untrusted = ReadRefusal::NotServing(Demand::State(TrustState::untrusted(
            UntrustedReason::WatcherOverflow,
        )))
        .answer(&name("notes"));
        assert_eq!(
            untrusted.detail(),
            &ErrorDetail::entry_untrusted(UntrustedReason::WatcherOverflow)
        );
        let unknown = ReadRefusal::NotServing(Demand::UnknownVault).answer(&name("ledger"));
        assert_eq!(
            unknown.detail(),
            &ErrorDetail::unknown_vault(name("ledger"))
        );
    }

    /// Both an explicit `ReaderUnavailable` and a `Ready` demand arriving as a
    /// read refusal report `host/reader-unavailable`.
    #[test]
    fn reader_unavailable_and_ready_read_refusals_report_read_seam_down() {
        let explicit = ReadRefusal::ReaderUnavailable(ReaderUnavailable::new(
            "this coverage mints no read handle",
        ))
        .answer(&name("notes"));
        assert_eq!(
            explicit.detail(),
            &ErrorDetail::reader_unavailable("this coverage mints no read handle")
        );

        let ready =
            ReadRefusal::NotServing(Demand::State(TrustState::Ready)).answer(&name("notes"));
        assert_eq!(ready.code(), &ReasonCode::HostReaderUnavailable);
        let ErrorDetail::ReaderUnavailable { detail, .. } = ready.detail() else {
            panic!("a ready entry refused under another detail: {ready:?}");
        };
        assert!(
            detail.contains("ready") && detail.contains("this read"),
            "the account does not say the entry served every surface but this read: {detail}"
        );
    }
}

#[cfg(test)]
mod page_refusal_tests {
    use norn_store::{MAX_PAGE, PageRefusal, ReadBound, StoreError, TargetAmbiguity};
    use norn_wire::{
        AnswerShape, CandidateHead, CursorOrderChanged, ErrorDetail, GroupKey, Hint, PagedRows,
        ReadFailure, ReasonCode, RequestBound, RequestPart, ResolutionTarget,
    };

    use super::{ErrorEnvelope, PageRefused, page_refusal};

    /// What a store read refusal is, apart from what it carries.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Shape {
        UnreadableBound,
        DeclarationNotPinned,
        OrderChanged,
        CursorNotTaken,
        CursorOtherGrouping,
        CursorOtherDocument,
        SummaryNotPaged,
        EmptySummary,
        EmptyMembership,
        OutOfBound,
        UnknownPart,
        AmbiguousTarget,
        UnknownTarget,
        UnknownRule,
        UnknownField,
        UnreadableTarget,
        PartNotTaken,
        CountCursorExpired,
        CountResultBusy,
        CountResultCapacity,
        CountResultTooLarge,
        CountResultFailed,
        CountResultStorageFull,
        StoreDamaged,
        Store,
    }

    impl Shape {
        /// The shape after this one, and nothing at the end of the walk. The
        /// match carries no wildcard, so a shape minted without a place in the
        /// walk does not compile.
        const fn after(self) -> Option<Shape> {
            match self {
                Shape::UnreadableBound => Some(Shape::DeclarationNotPinned),
                Shape::DeclarationNotPinned => Some(Shape::OrderChanged),
                Shape::OrderChanged => Some(Shape::CursorNotTaken),
                Shape::CursorNotTaken => Some(Shape::CursorOtherGrouping),
                Shape::CursorOtherGrouping => Some(Shape::CursorOtherDocument),
                Shape::CursorOtherDocument => Some(Shape::SummaryNotPaged),
                Shape::SummaryNotPaged => Some(Shape::EmptySummary),
                Shape::EmptySummary => Some(Shape::EmptyMembership),
                Shape::EmptyMembership => Some(Shape::OutOfBound),
                Shape::OutOfBound => Some(Shape::UnknownPart),
                Shape::UnknownPart => Some(Shape::AmbiguousTarget),
                Shape::AmbiguousTarget => Some(Shape::UnknownTarget),
                Shape::UnknownTarget => Some(Shape::UnknownRule),
                Shape::UnknownRule => Some(Shape::UnknownField),
                Shape::UnknownField => Some(Shape::UnreadableTarget),
                Shape::UnreadableTarget => Some(Shape::PartNotTaken),
                Shape::PartNotTaken => Some(Shape::CountCursorExpired),
                Shape::CountCursorExpired => Some(Shape::CountResultBusy),
                Shape::CountResultBusy => Some(Shape::CountResultCapacity),
                Shape::CountResultCapacity => Some(Shape::CountResultTooLarge),
                Shape::CountResultTooLarge => Some(Shape::CountResultFailed),
                Shape::CountResultFailed => Some(Shape::CountResultStorageFull),
                Shape::CountResultStorageFull => Some(Shape::StoreDamaged),
                Shape::StoreDamaged => Some(Shape::Store),
                Shape::Store => None,
            }
        }
    }

    /// Every shape there is, walked from the first.
    fn every_shape() -> Vec<Shape> {
        let mut shapes = vec![Shape::UnreadableBound];
        while let Some(next) = shapes.last().expect("the walk starts at a shape").after() {
            assert!(!shapes.contains(&next), "{next:?} is reached twice");
            shapes.push(next);
        }
        shapes
    }

    /// The shape a sample is of. The match carries no wildcard, so a refusal
    /// or store error variant minted without a shape does not compile.
    fn shape(refusal: &PageRefusal) -> Shape {
        match refusal {
            PageRefusal::CountCursorExpired => Shape::CountCursorExpired,
            PageRefusal::CountResultBusy => Shape::CountResultBusy,
            PageRefusal::CountResultCapacity { .. } => Shape::CountResultCapacity,
            PageRefusal::CountResultTooLarge { .. } => Shape::CountResultTooLarge,
            PageRefusal::CountResultFailed { .. } => Shape::CountResultFailed,
            PageRefusal::CountResultStorageFull => Shape::CountResultStorageFull,
            PageRefusal::UnreadableBound { .. } => Shape::UnreadableBound,
            PageRefusal::DeclarationNotPinned { .. } => Shape::DeclarationNotPinned,
            PageRefusal::OrderChanged(_) => Shape::OrderChanged,
            PageRefusal::CursorNotTaken { .. } => Shape::CursorNotTaken,
            PageRefusal::CursorOtherGrouping { .. } => Shape::CursorOtherGrouping,
            PageRefusal::CursorOtherDocument { .. } => Shape::CursorOtherDocument,
            PageRefusal::SummaryNotPaged => Shape::SummaryNotPaged,
            PageRefusal::EmptySummary => Shape::EmptySummary,
            PageRefusal::EmptyMembership { .. } => Shape::EmptyMembership,
            PageRefusal::OutOfBound { .. } => Shape::OutOfBound,
            PageRefusal::UnknownPart { .. } => Shape::UnknownPart,
            PageRefusal::AmbiguousTarget(_) => Shape::AmbiguousTarget,
            PageRefusal::UnknownTarget { .. } => Shape::UnknownTarget,
            PageRefusal::UnknownRule { .. } => Shape::UnknownRule,
            PageRefusal::UnknownField { .. } => Shape::UnknownField,
            PageRefusal::UnreadableTarget { .. } => Shape::UnreadableTarget,
            PageRefusal::PartNotTaken { .. } => Shape::PartNotTaken,
            PageRefusal::Store(StoreError::Damaged { .. }) => Shape::StoreDamaged,
            PageRefusal::Store(
                StoreError::Path { .. }
                | StoreError::Sql { .. }
                | StoreError::Lifecycle { .. }
                | StoreError::Bound { .. }
                | StoreError::UnpinnedDeclaration { .. }
                | StoreError::KeySpace { .. }
                | StoreError::StoreJudged { .. }
                | StoreError::VacatedPlaceHoldsRow
                | StoreError::NotAContentFinding { .. }
                | StoreError::Entry { .. },
            ) => Shape::Store,
        }
    }

    fn target(text: &str) -> ResolutionTarget {
        ResolutionTarget::new(text).expect("a legal target")
    }

    /// Every store read refusal, paired with the code it is filed under and
    /// the whole detail it carries. The detail is pinned rather than the code
    /// alone, because what a client reads off a refusal is the payload.
    fn every_refusal() -> Vec<(PageRefusal, ReasonCode, ErrorDetail)> {
        let changed =
            || CursorOrderChanged::new("fingerprint-a", Some("fingerprint-b".to_string()));
        let head = || CandidateHead::new([], 2).expect("a head of two");
        let mut cases = vec![
            (
                PageRefusal::UnreadableBound {
                    key: "due".to_string(),
                    value: "soon".to_string(),
                },
                ReasonCode::VaultUnreadableBound,
                ErrorDetail::unreadable_bound("due", "soon"),
            ),
            (
                PageRefusal::DeclarationNotPinned {
                    declared_under: Some("fingerprint-a".to_string()),
                    pinned: None,
                },
                ReasonCode::HostReadFailed,
                ErrorDetail::read_failed(
                    ReadFailure::declaration_not_pinned(Some("fingerprint-a".to_string()), None),
                    PageRefusal::DeclarationNotPinned {
                        declared_under: Some("fingerprint-a".to_string()),
                        pinned: None,
                    }
                    .to_string(),
                ),
            ),
            (
                PageRefusal::OrderChanged(changed()),
                ReasonCode::VaultCursorOrderChanged,
                ErrorDetail::cursor_order_changed(changed()),
            ),
            (
                PageRefusal::CursorNotTaken {
                    cursor: PagedRows::Hit,
                    paged: PagedRows::Document,
                },
                ReasonCode::RequestCursorNotTaken,
                ErrorDetail::cursor_not_taken(PagedRows::Hit, PagedRows::Document),
            ),
            (
                PageRefusal::CursorOtherGrouping {
                    minted: vec![GroupKey::field("status")],
                    asked: vec![GroupKey::tag()],
                },
                ReasonCode::RequestCursorNotTaken,
                ErrorDetail::cursor_not_taken(PagedRows::Tally, PagedRows::Tally),
            ),
            (
                PageRefusal::CursorOtherDocument {
                    paged: PagedRows::DocumentFinding,
                    minted: "a.md".to_string(),
                    asked: "b.md".to_string(),
                },
                ReasonCode::RequestCursorNotTaken,
                ErrorDetail::cursor_not_taken(
                    PagedRows::DocumentFinding,
                    PagedRows::DocumentFinding,
                ),
            ),
            (
                PageRefusal::SummaryNotPaged,
                ReasonCode::RequestPartNotTaken,
                ErrorDetail::part_not_taken(RequestPart::Cursor, Some(AnswerShape::Summary)),
            ),
            (
                PageRefusal::EmptySummary,
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::empty_summary()),
            ),
            (
                PageRefusal::OutOfBound {
                    bound: ReadBound::SummaryGroups {
                        keys: 3,
                        limit: 500,
                    },
                    given: 1_500,
                },
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::summary_groups(3, 500, MAX_PAGE)),
            ),
            (
                PageRefusal::EmptyMembership {
                    key: "status".to_string(),
                },
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::empty_membership("status")),
            ),
            (
                PageRefusal::OutOfBound {
                    bound: ReadBound::Targets,
                    given: 101,
                },
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::targets(101, 100)),
            ),
            (
                PageRefusal::OutOfBound {
                    bound: ReadBound::Sections,
                    given: 21,
                },
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::sections(21, 20)),
            ),
            (
                PageRefusal::OutOfBound {
                    bound: ReadBound::PageRows,
                    given: 0,
                },
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::page_rows(0, MAX_PAGE)),
            ),
            (
                PageRefusal::OutOfBound {
                    bound: ReadBound::MembershipValues {
                        key: "status".to_string(),
                    },
                    given: 900,
                },
                ReasonCode::RequestOutOfBound,
                ErrorDetail::out_of_bound(RequestBound::membership_values(
                    "status",
                    900,
                    ReadBound::MembershipValues {
                        key: "status".to_string(),
                    }
                    .ceiling(),
                )),
            ),
            (
                PageRefusal::UnknownPart {
                    part: RequestPart::unknown("a sort key"),
                },
                ReasonCode::RequestPartNotTaken,
                ErrorDetail::part_not_taken(RequestPart::unknown("a sort key"), None),
            ),
            (
                PageRefusal::AmbiguousTarget(Box::new(TargetAmbiguity {
                    target: target("glossary"),
                    head: head(),
                    hint: Hint::resolves(target("glossary")),
                })),
                ReasonCode::VaultAmbiguousTarget,
                ErrorDetail::ambiguous_target(
                    target("glossary"),
                    head(),
                    Hint::resolves(target("glossary")),
                ),
            ),
            (
                PageRefusal::UnknownTarget {
                    target: target("nowhere"),
                },
                ReasonCode::VaultUnknownTarget,
                ErrorDetail::unknown_target(target("nowhere")),
            ),
            (
                PageRefusal::UnknownRule {
                    rule: "chores".to_string(),
                },
                ReasonCode::VaultUnknownRule,
                ErrorDetail::unknown_rule("chores"),
            ),
            (
                PageRefusal::UnknownField {
                    field: "stauts".to_string(),
                    did_you_mean: vec!["status".to_string()],
                },
                ReasonCode::VaultUnknownField,
                ErrorDetail::unknown_field("stauts", vec!["status".to_string()]),
            ),
            (
                PageRefusal::UnreadableTarget {
                    target: "[[gone".to_string(),
                },
                ReasonCode::RequestUnreadableTarget,
                ErrorDetail::unreadable_target("[[gone"),
            ),
            (
                PageRefusal::PartNotTaken {
                    part: RequestPart::Column,
                    answer: AnswerShape::Section,
                },
                ReasonCode::RequestPartNotTaken,
                ErrorDetail::part_not_taken(RequestPart::Column, Some(AnswerShape::Section)),
            ),
            (
                PageRefusal::Store(StoreError::Sql {
                    operation: "reading a page",
                    condition: Some("disk I/O error"),
                    message: "disk I/O error reading /data/notes/store.db".to_string(),
                }),
                ReasonCode::HostReadFailed,
                ErrorDetail::read_failed(
                    ReadFailure::statement(),
                    "reading a page failed: disk I/O error",
                ),
            ),
        ];
        for (refusal, cause) in [
            (
                PageRefusal::CountCursorExpired,
                ReadFailure::count_cursor_expired(),
            ),
            (
                PageRefusal::CountResultBusy,
                ReadFailure::count_result_busy(),
            ),
            (
                PageRefusal::CountResultCapacity {
                    retry_after_millis: Some(100),
                },
                ReadFailure::count_result_capacity(Some(100)),
            ),
            (
                PageRefusal::CountResultTooLarge { max_bytes: 8192 },
                ReadFailure::count_result_too_large(8192),
            ),
            (
                PageRefusal::CountResultStorageFull,
                ReadFailure::count_result(),
            ),
            (
                PageRefusal::CountResultFailed {
                    message: "scratch failed".to_string(),
                },
                ReadFailure::count_result(),
            ),
        ] {
            let detail = ErrorDetail::read_failed(cause, refusal.to_string());
            cases.push((refusal, ReasonCode::HostReadFailed, detail));
        }
        cases
    }

    /// Every store read refusal the store finds its derived data damaged for:
    /// the read seam answers it from the entry rather than as a failed read.
    fn every_damage() -> Vec<PageRefusal> {
        let damaged = || StoreError::Damaged {
            what: "reading a page met a database that is not readable: /data/notes/store.db"
                .to_string(),
        };
        vec![
            PageRefusal::Store(damaged()),
            PageRefusal::Store(StoreError::Entry {
                index: 2,
                path: "notes/today.md".to_string(),
                problem: Box::new(damaged()),
            }),
        ]
    }

    /// The envelope a refusal the read answers as it stands is told with.
    fn answered(refusal: PageRefusal) -> ErrorEnvelope {
        match page_refusal(refusal) {
            PageRefused::Answered(envelope) => envelope,
            PageRefused::Damaged(detail) => panic!("answered from the entry as damage: {detail}"),
        }
    }

    /// Every store read refusal reaches its code and detail, and every shape
    /// of `PageRefusal` is sampled.
    #[test]
    fn every_store_read_refusal_reaches_its_code_and_detail_and_covers_all_shapes() {
        let refusals = every_refusal();
        for (refusal, code, detail) in &refusals {
            let envelope = answered(refusal.clone());
            assert_eq!(
                envelope.code(),
                code,
                "{refusal:?} is filed under another code"
            );
            assert_eq!(
                envelope.detail(),
                detail,
                "{refusal:?} carries another detail"
            );
            assert_eq!(
                envelope.code(),
                &detail.code(),
                "{refusal:?} is filed under a code its detail does not name"
            );
            assert!(
                !envelope.message().is_empty(),
                "{refusal:?} refuses without saying so"
            );
        }

        let sampled: Vec<Shape> = refusals
            .iter()
            .map(|(r, _, _)| shape(r))
            .chain(every_damage().iter().map(shape))
            .collect();
        for expected in every_shape() {
            assert!(
                sampled.contains(&expected),
                "no refusal of shape {expected:?} is sampled"
            );
        }
    }

    /// Store damage, semantic engine refusals, and refused SQL/lifecycle
    /// statements redact database and sidecar paths, and damage routes to
    /// `PageRefused::Damaged`.
    #[test]
    fn damage_engine_and_statement_refusals_redact_database_and_sidecar_paths() {
        for refusal in every_damage() {
            let PageRefused::Damaged(detail) = page_refusal(refusal.clone()) else {
                panic!("{refusal:?} is answered as it stands rather than from the entry");
            };
            assert!(
                !detail.contains("store.db") && !detail.contains("/data"),
                "the damage names the database file: {detail}"
            );
        }

        let lifecycle = || norn_db::DbError::Lifecycle {
            operation: "preparing the sidecar's directory",
            path: std::path::PathBuf::from("/data/notes/semantic.sqlite3"),
            message: "denied: /data/notes".to_string(),
        };
        for refused in [
            norn_semantic::EngineError::Db(lifecycle()),
            norn_semantic::EngineError::Store(StoreError::from(lifecycle())),
            norn_semantic::EngineError::SidecarDamaged {
                what: "reading /data/notes/semantic.sqlite3 met a file that is not a database"
                    .to_string(),
            },
        ] {
            let told = super::engine_refusal_told(&refused);
            assert!(
                !told.contains("/data") && !told.contains("semantic.sqlite3"),
                "the refusal names the sidecar: {told}"
            );
        }

        let envelope = answered(PageRefusal::Store(StoreError::Lifecycle {
            operation: "opening the derived database",
            path: std::path::PathBuf::from("/data/notes/store.sqlite3"),
            message: "denied".to_string(),
        }));
        let ErrorDetail::ReadFailed { detail, .. } = envelope.detail() else {
            panic!("a refused statement refused under another detail: {envelope:?}");
        };
        assert!(
            !detail.contains("store.sqlite3") && !envelope.message().contains("store.sqlite3"),
            "the refusal names the database file: {envelope:?}"
        );
    }

    /// **No remedy for a history tells anyone to remove a file.** The cause
    /// it follows can name the log, which holds committed records.
    #[test]
    fn no_audit_remedy_reads_as_an_instruction_to_remove_a_file() {
        let name = norn_wire::VaultName::new("notes").unwrap();
        for cause in norn_wire::AuditFault::ALL {
            for recoverable in [None, Some(&name)] {
                let remedy = super::audit_remedy(cause, recoverable);
                assert!(!remedy.contains("remove"), "{cause:?}: {remedy}");
                // The command is named exactly where a recovery can help.
                assert_eq!(
                    remedy.contains("norn doctor --recover-audit --vault notes"),
                    recoverable.is_some() && cause != norn_wire::AuditFault::NewerFormat,
                    "{cause:?}: {remedy}"
                );
            }
        }
        let remedy = super::audit_remedy(norn_wire::AuditFault::Io, None);
        assert!(remedy.contains("delete none"));
    }
}
