//! The first-use guard: the host's side of the transition ledger, and the
//! rules version transitions follow (see "The rules this module carries").
//!
//! **No registration is opened lossily by a build that has not judged it.** An
//! attach reads the registration's ledger record under the vault's maintainer
//! lock, before it opens the main store, and decides here whether this build
//! may be meeting the registration's state for the first time. Where it may,
//! the installation check's own per-registration judgment
//! ([`crate::compatibility::judge_registration`]) runs over this one
//! registration with this build's readers, and its class decides the attach:
//! proceed, park under `vault/transition-withheld`, or fail as an unavailable
//! root fails. Once the main store has opened, one ledger mutation records the
//! activation.
//!
//! What a record means is decided here and nowhere else: when the guard runs,
//! whether consent still matches, what an activation leaves of a pending
//! record, what preparation writes, and what `vault status` reports of a
//! record. `norn-config` owns only the file's shape and its locked
//! read-modify-write.
//!
//! **Preparation** ([`prepare`]) is the one function both a serving host's
//! `transition_prepare` and the stopped-host step of `norn serve --prepare`
//! run: it revalidates each registration a reviewed report described, and
//! writes every `pending` record in one ledger mutation. It judges no
//! format, so a host of an older build that knows the verb prepares for a
//! newer one without reading its formats.
//!
//! # The rules this module carries
//!
//! What follows is the whole contract for version transitions; the
//! architecture names only the principle, and `docs/cli.md` the operator's
//! view of it.
//!
//! **No registration is opened lossily by a build that has not judged it.** The installation
//! check is a snapshot taken before an executable is replaced; this section is what holds
//! across the replacement, the restart and the first use after it. The host owns it end to
//! end: it writes one machine file, the **transition ledger**, decides every transition, and
//! is that file's only reader and writer. The installer and the CLI never read or write the
//! ledger or the registry, and a receipt or file an installer drops grants nothing.
//!
//! **The ledger.** `transitions.toml` in the channel's config directory, beside the registry,
//! mode `0600`, written through `norn-config`'s one locked mutation (its own
//! `.transitions.toml.lock`, the atomic rename and both fsyncs) and read under the same 1 MiB
//! cap. A running host keeps the ledger it last read or wrote, and parses the file again only
//! when the file at the name is no longer that one ([`HostLedger`]). It carries `version = 1`
//! and one table per registration name, `[vaults.<name>]`:
//!
//! | Key | Holds |
//! |---|---|
//! | `root`, `schema_source`, `poll_backend` | The registration the record was written for, field for field as the registry spells it. |
//! | `root_identity` | The root's identity when the record was written; absent where the root was unavailable. |
//! | `activated` | The build identity that last opened this registration safely. Absent until one has. |
//! | `pending` | A prepared transition, present from preparation until the safe activation that consumes it: `previous` and `target` build identities, `direction` (`upgrade`, `downgrade`, `same_version` or `unknown`), the class the target's check reported, and `offline = true` where the root was unavailable when it was prepared. |
//! | `pending.consent` | Regeneration consent for this registration only: the target build, the root identity and the discard the report named. Absent where none was given. |
//!
//! A record matches its registration when the three registration fields are equal. A record
//! that does not match was written for something else: its consent is void, and the record is
//! refreshed to the registry's fields by the next activation. Consent is never moved to
//! another root: an absent root identity, or one that differs from the root's identity now,
//! voids it. A ledger file this build refuses — a `version` above 1, a key under `pending` this
//! build does not read, a mode open to others, bytes that do not parse — parks every
//! registration under `host/transition-ledger-refused`, naming the path and the remedy; the
//! host still starts, answers status, doctor and the token verbs, and opens nothing. An absent
//! ledger is the normal state before any build has activated a vault.
//!
//! **When the guard runs.** An attach, after it takes the vault's maintainer lock and before it
//! opens the main store, reads the registration's record. The guard runs when this build may be
//! meeting the registration's state for the first time, and only then:
//!
//! - another build activated the registration;
//! - no build has activated it, and its derived directory already holds a store or a sidecar,
//!   which a build before the ledger wrote; or
//! - a `pending` record names this build as its `target`.
//!
//! Otherwise the attach is an ordinary attach and costs one look at the ledger, which the host
//! answers from the ledger it holds unless the file has changed: a restart of the same
//! build writes nothing, and a new registration, with no record and no derived state, attaches
//! as it always has and records its activation. Only a version change triggers the guard. A
//! model or engine change the user makes in the vault's own config, and a `vault set` of the
//! schema source or the watch setting, are not transitions, and the attach treats them as it
//! always has. Every path that opens a registration is an attach, so the guard covers startup,
//! the first demand, early reads, background work, MCP and the CLI alike; nothing is served
//! from the registration, early or otherwise, before the guard has decided.
//!
//! **What the guard decides.** It runs the installation check's own judgment over this one
//! registration, under the maintainer lock, with this build's readers, so a judgment made
//! before the replacement is never trusted at the moment of the open:
//!
//! | Class now | The attach |
//! |---|---|
//! | `compatible`, `lossless_work` | Proceeds. Where another build activated it, the attachment carries a `version_transition` advisory naming that build, this build, the direction and the planned work; compatible embeddings are kept and reconciled by model and input hash. |
//! | `embeddings_discarded` | Proceeds only with consent that still matches: a `pending` record whose `target` is this build, a matching record, an equal root identity and the same discard. Otherwise the entry parks under `vault/transition-withheld` (`regeneration_unapproved`), naming the discard and the two ways on: agent-assisted migration, or `norn vault rebuild --vault NAME` with regeneration approval. |
//! | `offline` | Fails as an attach over an unavailable root fails. The ledger is untouched, so the obligation stands until the root returns and a later attach runs the guard again. |
//! | `blocked` | Parks under `vault/transition-withheld` (`blocked`), carrying the check's findings: the cause, the path and the remedy. A rebuild cannot repair unreadable authored config, so the remedy names the migration. |
//!
//! Proceeding records the activation: once the main store has opened under this build, one
//! ledger mutation sets `activated` to this build and refreshes the three registration fields
//! and the root identity; activations that wait behind another's write share one mutation. The same mutation removes `pending` where its `target` is this build,
//! or where neither its `target` nor its `previous` is this build, since a safe check by a
//! third build supersedes it. A build equal to `pending.previous` never removes or rewrites
//! `pending`, so a host that kept serving the old build cannot consume what was prepared for
//! its successor. Nothing has published yet when the mutation lands; a crash before it leaves
//! the obligation, so the next attach runs the guard again. A failed open, a park and an
//! unavailable root record nothing. Each guarded attach is serialized by the maintainer lock
//! and the entry's normal lifecycle, so a withheld or blocked registration holds back no
//! other: its peers attach and serve as before.
//!
//! **What withdraws a transition park.** The guard's parks are withdrawn by the callers that
//! withdraw the registry's parks: a demand asking for the acquisition that classifies the
//! registration again, whose attach runs the guard again over what stands then, so a repaired
//! config, a repaired ledger or newly prepared consent takes effect at the next such demand. A
//! read withdraws neither, as it withdraws no park. A registration edit and an unregistration
//! are admitted over a transition park, unlike the registry's parks, because they are among
//! its remedies: an edit to the schema source answers a `blocked` park whose source names
//! nothing. So is `vault rebuild` ([`crate::rebuild`]), the recovery the park names: it judges
//! the registration with the same judgment, refuses what the guard would block, and otherwise
//! serves a fresh entry in place of the parked one and asks for its acquisition at once,
//! having recorded the regeneration it was approved for as consent this build's guard honors.
//! None of the three is admitted in the moment the attach that parked the vault is still
//! ending: an edit, an unregistration and a rebuild that would otherwise run are refused
//! `host/entry-held`, and the same command succeeds when sent again once that attach has
//! ended. A dry run of the rebuild is answered in that moment, and a rebuild its own judgment
//! refuses is refused for that.
//!
//! **Preparation.** `norn serve --prepare --report FILE` is the host-owned step a version change
//! runs after the operator has reviewed `serve --check`'s report and before the executable is
//! replaced. It is the composition root's second entry into the serving side, beside the check
//! (no vault request; the client reads neither the registry nor the ledger): std paths, a port, the report and the approvals go
//! in, and a `norn-wire` `TransitionReceipt` or refusal comes out, which the client renders
//! through the one rendering seam with `serve`'s `--format`. It runs from the build that is to
//! be installed. It reads the report (`-` reads stdin) and refuses with `serve/report-stale`
//! where the report's target build is not this build, or where, after it runs the check again
//! with its own readers, any registration's identity, class or planned work differs from the
//! report, so an approval binds only what was shown. It then builds one typed
//! `TransitionRequest`: the target build, and for each registration its fields, root identity,
//! class, and the approvals the flags grant. `--allow-offline` approves marking unavailable
//! roots dirty for a downgrade; an upgrade marks them without approval and says so.
//! `--approve-regeneration NAME`, once per vault, approves the discard the report names for that
//! vault. No other flag, and no `--yes` or `--force`, approves regeneration. A report whose
//! verdict is blocked, by a machine finding or a registration, refuses before anything is sent
//! with the finding's own code, and so does a discard left unapproved, as
//! `host/transition-unapproved` naming each such vault.
//!
//! The request goes to whichever host owns the channel, and never to two:
//!
//! 1. **Try `serve.lock`.** Taken: no host serves the channel. The step runs the host's
//!    preparation in this process under the lock — the registry read, each record revalidated,
//!    one ledger mutation — then frees the lock and exits. It binds no port, mints no token,
//!    starts no watcher, attaches nothing and opens no database.
//! 2. **The lock is held.** The step dials the endpoint with the start's dial bound and its
//!    verification. A verified `serving` host gets `transition_prepare` with the request, behind
//!    the bearer. A verified `draining` host, or no verified answer, is polled as a start polls,
//!    trying the lock again each time, within the release bound; when the bound passes, it
//!    refuses as a start does when its held-lock wait runs out (step 4 in `norn-serve`'s
//!    `start` module), naming what it observed.
//! 3. **A host that does not know the verb** answers `serve/unknown-verb`. The step refuses with
//!    `serve/host-unprepared`, naming the running build and telling the operator to stop that
//!    host and run the step again; nothing is written.
//!
//! The host's preparation revalidates each registration against the registry under the
//! registration lock: a name no longer registered is `host/unknown-vault`, a name registered
//! with other fields `host/registration-changed`, a root whose identity is not the one the
//! request carries `vault/root-changed`, and nothing is written for any registration when one
//! refuses. It derives each registration's `previous` build from the build of the host
//! answering the request where one answers, since that is the build installed, so that build's
//! own attach never takes the record for a third build's; otherwise from the record's
//! `activated`; otherwise `previous` is unknown. Only the stopped-host step has no such host.
//! `direction` compares the package versions of `previous` and `target` as semantic versions,
//! and an unknown `previous` is `unknown`. An unavailable root on a `downgrade` or `unknown`
//! transition without
//! `--allow-offline` refuses as `host/transition-unapproved`, since the preparation, not the
//! client, reads the record that decides the direction. It writes every `pending` record in one
//! ledger mutation, keeping `activated`, and answers a `TransitionReceipt` naming each record it
//! wrote with its direction. Preparation judges no format: it confirms that the report
//! describes the registrations that stand, so a host of an older build that knows the verb can
//! prepare for a newer one without reading its formats. A receipt lost to a timeout or a
//! dropped connection is `serve/outcome-unknown`, exit 7: the operator inspects `vault status`
//! before running the step again. Running it again with the same report writes the same
//! records.
//!
//! **The refusals' classes.** `host/transition-ledger-refused` is `Operator`: the file must
//! change. `vault/transition-withheld` is `Conflict` with `regeneration_unapproved`, since the
//! caller changes the state by approving or rebuilding, and `Operator` with `blocked`.
//! `host/transition-unapproved` and `serve/report-stale` are `Conflict`: the operator approves,
//! or checks and reviews again. `serve/host-unprepared` is `Operator`: a running host must be
//! stopped. `serve --prepare` exits 0 with a receipt, takes each refusal's exit from its class as
//! every client refusal does, exits 7 where the outcome is unknown, 2 on a usage error, and 1
//! where it could neither take the lock nor reach a verified host.
//!
//! **What a prepared record grants.** Only a build equal to its `target` reads its consent, so a
//! record prepared for a replacement that never landed grants the build still installed
//! nothing, and an explicit host that kept serving the old build attaches as before. A newer
//! version arriving while a record is pending leaves the obligation standing: that build's
//! guard runs, the consent is void for it, and an unavailable root stays dirty until a safe
//! check supersedes it. An unregistration removes the registration's record, except that one
//! keeping the derived state keeps the activated build and drops the pending record, since the
//! state it keeps is the activated build's; a `vault set` refreshes its registration fields and
//! voids its consent. Each is its own ledger mutation under the registration lock, after the
//! registry change it follows.
//!
//! **This build is the oldest downgrade destination.** A build before the ledger ignores it, so it
//! cannot honor a dirty marker or withhold a discard. The downgrade flow refuses any destination
//! older than the first build that reads ledger version 1, and every later ledger version keeps a
//! reader of version 1's guard in each build that may be downgraded to.
//!
//! **Reporting without an attach.** `vault status` carries each registration's `transition`: the
//! activated build, and a pending record's previous and target builds, direction, offline marker
//! and whether consent stands. A parked registration publishes its `vault/transition-withheld`
//! refusal as any park does, and a proceeding one carries its `version_transition` advisory.
//! `doctor` names a registration with a pending record, an offline marker or a withheld park as
//! wanting attention, and names a refused ledger as a machine finding. Until that attachment
//! first stands `Ready`, each answer read from it carries a `version_transition` answer
//! advisory, so a human client prints the upgrade or downgrade notice as a warning on stderr,
//! as it prints every answer advisory, and a machine client reads it in the answer's advisories;
//! a refusal reaches stderr as every refusal does. None of it is written inside a protocol
//! frame. The installation check classifies the ledger beside the registry and the token file:
//! absent, readable, or refused on the host's four grounds — its mode, a version above 1, a key
//! under `pending` this build does not read, or bytes that do not parse — each refusal naming
//! its path.
//!
//! **Who touches the ledger:**
//!
//! | Actor | Reads | Writes |
//! |---|---|---|
//! | An attach (`norn-host`) | The registration's record, under the maintainer lock | `activated`, the registration fields and root identity, and removal of `pending` where this build may remove it, after a safe open |
//! | Host startup, `vault status` and `doctor` (`norn-host`) | The file and each record, to report it | Nothing |
//! | Preparation (`norn-host`, in a serving host or under `serve.lock`) | Every record it writes | `pending` and its consent, in one mutation |
//! | Unregistration and `vault set` (`norn-host`) | The registration's record | Its removal, or, keeping the derived state, its pending record's removal; or its refreshed fields and voided consent; under the registration lock |
//! | `vault rebuild` (`norn-host`) | The ledger, to judge and report the rebuild | Where the attach it starts runs the guard, a `pending` record for this build carrying the consent the approval named, under the vault's maintainer lock ([`consent_for_rebuild`]) |
//! | The installation check (`norn-host`) | The file's mode, version, keys and bytes | Nothing |
//! | `norn-client`, an installer, `norn-mcp`, `norn-serve` | Nothing | Nothing |
//!
//! `norn-serve` passes `transition_prepare` and the stopped-host step to `norn-host`, which alone
//! calls `norn-config`'s ledger surface; like the registry surface, that surface is host-only
//! and carries a symbol lint.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use norn_config::transitions::{self, Consent, Ledger, Pending, Record};
use norn_config::{ConfigDirs, ConfigError};
use norn_wire::{
    CheckCost, CheckFinding, Compatibility, ErrorDetail, ErrorEnvelope, PendingTransition,
    PlannedWork, PreparedRecord, RootIdentity, TransitionDirection, TransitionReceipt,
    TransitionRegistration, TransitionRequest, TransitionWithheld, VaultName, VaultTransition,
};

use crate::Registration;
use crate::evidence::JobEvidence;
use crate::production::STORE_FILE;
use crate::semantic::SIDECAR_FILE;

/// The ledger's file name in the channel's config directory, as `norn-config`
/// names it; the host spells it only to name the file in a refusal.
const LEDGER_FILE: &str = "transitions.toml";

/// The subject a refused ledger is reported under, by the installation check
/// and by `doctor` alike.
pub(crate) const LEDGER_SUBJECT: &str = "transition ledger";

/// What parks an entry across a version change: a ledger this build refuses,
/// or the guard withholding this registration.
///
/// Withdrawn as the registry's parks are, by a demand asking for the
/// acquisition that classifies the registration again: that acquisition's
/// attach runs the guard again over what stands then. A read withdraws
/// neither. A registration edit and an unregistration are admitted over it
/// once the attach that left it has ended, because they are among its
/// remedies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransitionPark {
    /// The ledger reads as nothing this build accepts.
    LedgerRefused {
        /// The ledger file.
        path: String,
        /// Why this build refuses it, naming the file.
        detail: String,
        /// What the operator does about it.
        remedy: String,
    },
    /// The guard judged this registration and withheld it, saying why in
    /// `message`.
    Withheld {
        name: VaultName,
        withheld: TransitionWithheld,
        message: String,
    },
}

impl TransitionPark {
    /// This park in the wire vocabulary.
    pub(crate) fn answer(self) -> ErrorEnvelope {
        match self {
            TransitionPark::LedgerRefused {
                path,
                detail,
                remedy,
            } => ErrorEnvelope::new(
                format!(
                    "this build refuses the transition ledger, so it opens no vault: {detail}; \
                     {remedy}"
                ),
                ErrorDetail::transition_ledger_refused(path, remedy),
            ),
            TransitionPark::Withheld {
                name,
                withheld,
                message,
            } => ErrorEnvelope::new(message, ErrorDetail::transition_withheld(name, withheld)),
        }
    }
}

/// The transition ledger as one host reads and writes it: a parsed snapshot
/// kept between calls, so an attach does not parse every record of the file.
///
/// **The host is the ledger's only writer while it runs.** Preparation with
/// no host runs only under the channel's exclusive lock, which a running host
/// holds, and a running host's preparation, activations, rebuilds,
/// unregistrations and edits all write through this value. So the snapshot
/// is kept current by the host's own writes ([`transitions::mutate_held`]),
/// and every read and every mutation still compares the file's fingerprint
/// first ([`transitions::HeldLedger`]): any other change to the file — a
/// hand edit, a suite's arrangement, a write by anything else through the
/// locked mutation — is read again, and a file this build refuses is refused
/// as before. Every write still takes the ledger's lock, replaces the file
/// atomically and fsyncs it.
///
/// **Activations wait for one another's writes and land together.** Every
/// ledger write is a whole-file rewrite with two fsyncs, so attaches warming
/// at once after a version change would otherwise queue one rewrite each
/// behind the file's lock. An activation joins a queue instead; one waiting
/// attach takes everything queued and lands it in one mutation, computing
/// each record from the ledger as it stands under the lock, and every attach
/// in it is answered with that write's outcome before it publishes
/// ([`record_activation`]).
///
/// Each parse that ends in a reading the host keeps, and each replacement
/// written, is counted in the host's account ([`JobEvidence`]'s
/// `ledger_parses` and `ledger_writes`). A parse that ends in a refusal, or a
/// mutation whose write fails, is not counted.
pub(crate) struct HostLedger {
    dirs: ConfigDirs,
    /// Held across a whole read or mutation: the file's own lock serializes
    /// writers anyway, and nothing done under it takes this one again.
    held: Mutex<transitions::HeldLedger>,
    activations: Mutex<Activations>,
    /// Signalled whenever a batch of activations has an outcome.
    landed: Condvar,
    evidence: Arc<JobEvidence>,
}

/// One attach's activation, waiting to be written.
struct Activation {
    ticket: u64,
    build: String,
    registration: Registration,
    identity: String,
}

/// The activations asked for and not yet answered.
#[derive(Default)]
struct Activations {
    next_ticket: u64,
    /// Asked for, and not yet taken by a writer.
    waiting: Vec<Activation>,
    /// Whether an attach is writing a batch now.
    writing: bool,
    /// The outcome of each ticket written, until its attach takes it.
    outcomes: std::collections::HashMap<u64, Result<(), ConfigError>>,
}

/// The batch one attach is writing: where it does not answer every ticket in
/// it — a panic in the write — dropping it answers each with a failure and
/// lets the next attach write, so no waiting attach waits forever.
struct Writing<'ledger> {
    ledger: &'ledger HostLedger,
    tickets: Vec<u64>,
}

impl Writing<'_> {
    fn answer(mut self, outcome: &Result<(), ConfigError>) {
        let tickets = std::mem::take(&mut self.tickets);
        self.ledger.answer(tickets, outcome);
    }
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        if !self.tickets.is_empty() {
            let unfinished = Err(ConfigError::Io {
                operation: "writing",
                path: ledger_path(&self.ledger.dirs),
                message: "the write of this activation did not complete".to_string(),
            });
            self.ledger
                .answer(std::mem::take(&mut self.tickets), &unfinished);
        }
    }
}

impl HostLedger {
    pub(crate) fn new(dirs: ConfigDirs, evidence: Arc<JobEvidence>) -> Self {
        HostLedger {
            dirs,
            held: Mutex::default(),
            activations: Mutex::default(),
            landed: Condvar::new(),
            evidence,
        }
    }

    fn activations(&self) -> std::sync::MutexGuard<'_, Activations> {
        self.activations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// How many activations wait for a writer.
    #[cfg(test)]
    fn queued(&self) -> usize {
        self.activations().waiting.len()
    }

    /// Record `registration`'s activation by `build` at the root whose
    /// identity is `identity`, with whatever else waits to be written, and
    /// answer whether the write it landed in landed.
    fn activate(
        &self,
        build: &str,
        registration: &Registration,
        identity: String,
    ) -> Result<(), ConfigError> {
        let mut queue = self.activations();
        let ticket = queue.next_ticket;
        queue.next_ticket += 1;
        queue.waiting.push(Activation {
            ticket,
            build: build.to_owned(),
            registration: registration.clone(),
            identity,
        });
        loop {
            if let Some(outcome) = queue.outcomes.remove(&ticket) {
                return outcome;
            }
            if queue.writing {
                queue = self
                    .landed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            queue.writing = true;
            let batch = std::mem::take(&mut queue.waiting);
            drop(queue);
            let writing = Writing {
                ledger: self,
                tickets: batch.iter().map(|activation| activation.ticket).collect(),
            };
            let outcome = self.mutate(|ledger| {
                for activation in &batch {
                    let name = &activation.registration.name;
                    let next = activated(
                        &activation.build,
                        &activation.registration,
                        ledger.get(name),
                        &activation.identity,
                    );
                    ledger.insert(name.clone(), next);
                }
                Ok(())
            });
            writing.answer(&outcome);
            queue = self.activations();
        }
    }

    /// Answer each of `tickets` with `outcome`, and let the next waiting
    /// attach write.
    fn answer(&self, tickets: Vec<u64>, outcome: &Result<(), ConfigError>) {
        let mut queue = self.activations();
        queue.writing = false;
        for ticket in tickets {
            queue.outcomes.insert(ticket, outcome.clone());
        }
        drop(queue);
        self.landed.notify_all();
    }

    /// The channel's directories, whose ledger this is.
    pub(crate) fn dirs(&self) -> &ConfigDirs {
        &self.dirs
    }

    fn held(&self) -> std::sync::MutexGuard<'_, transitions::HeldLedger> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn count(&self, reading: transitions::Reading) {
        if reading == transitions::Reading::Parsed {
            self.evidence.count_ledger_parse();
        }
    }

    /// Answer `look` over the ledger as it stands, or the park every
    /// registration takes when this build refuses it.
    pub(crate) fn read<T>(&self, look: impl FnOnce(&Ledger) -> T) -> Result<T, TransitionPark> {
        let mut held = self.held();
        #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
        let (ledger, reading) = transitions::read_held(&self.dirs, &mut held)
            .map_err(|error| refused(&self.dirs, &error))?;
        let answer = look(ledger);
        self.count(reading);
        Ok(answer)
    }

    /// One locked read-modify-write of the ledger, as
    /// [`transitions::mutate`] makes it, from the snapshot where the file is
    /// unchanged since the host last read or wrote it.
    pub(crate) fn mutate<T>(
        &self,
        apply: impl FnOnce(&mut Ledger) -> Result<T, ConfigError>,
    ) -> Result<T, ConfigError> {
        let mut held = self.held();
        #[allow(clippy::disallowed_methods)] // The transition ledger is norn-host's.
        let (outcome, mutation) = transitions::mutate_held(&self.dirs, &mut held, apply)?;
        self.count(mutation.reading);
        if mutation.written {
            self.evidence.count_ledger_write();
        }
        Ok(outcome)
    }
}

pub(crate) fn ledger_path(dirs: &ConfigDirs) -> PathBuf {
    dirs.config_dir().join(LEDGER_FILE)
}

/// The park a ledger refusal raises, with the remedy the installation check
/// names for it.
fn refused(dirs: &ConfigDirs, error: &ConfigError) -> TransitionPark {
    let finding = crate::compatibility::machine_refusal(LEDGER_SUBJECT, error);
    TransitionPark::LedgerRefused {
        path: ledger_path(dirs).to_string_lossy().into_owned(),
        detail: finding.message,
        remedy: finding.remedy.unwrap_or_default(),
    }
}

/// Whether a record was written for this registration: the three
/// registration fields equal, as the registry spells them.
fn matches(record: &Record, registration: &Registration) -> bool {
    record.root == registration.root
        && record.schema_source == registration.schema_source
        && record.poll_backend == registration.poll_backend
}

/// The ledger's spelling of a root identity.
pub(crate) fn identity_text(identity: norn_fs::Identity) -> String {
    format!("{}:{}", identity.dev, identity.ino)
}

/// Whether the guard runs for an attach of `registration` by `build`: this
/// build may be meeting the registration's state for the first time.
///
/// - another build activated it;
/// - no build has, and the derived directory already holds a store or a
///   sidecar, which a build before the ledger wrote; or
/// - a pending record names this build as its target.
///
/// `holds_derived_state` is asked only where the answer turns on it.
fn guard_runs(
    build: &str,
    record: Option<&Record>,
    holds_derived_state: impl FnOnce() -> bool,
) -> bool {
    if record
        .and_then(|record| record.pending.as_ref())
        .is_some_and(|pending| pending.target == build)
    {
        return true;
    }
    match record.and_then(|record| record.activated.as_deref()) {
        Some(activated) => activated != build,
        None => holds_derived_state(),
    }
}

/// Whether the derived directory holds a store or a sidecar: a file at
/// either's name. Anything else there — a directory, a link — is no database
/// a build wrote, and the open refuses it as it always has.
#[allow(clippy::disallowed_methods)] // Observes only the derived directory, never vault inputs.
fn holds_derived_state(derived: &Path) -> bool {
    [STORE_FILE, SIDECAR_FILE].into_iter().any(|file| {
        std::fs::symlink_metadata(derived.join(file)).is_ok_and(|metadata| metadata.is_file())
    })
}

/// Whether `record` carries regeneration consent that still matches, for
/// `build` over `registration` at a root whose identity is `root_identity`
/// now, for `discard` where one is named: a pending record whose target is
/// this build, a record written for this registration, an equal root
/// identity, and the same discard.
fn consent_stands(
    build: &str,
    record: &Record,
    registration: &Registration,
    root_identity: Option<&str>,
    discard: Option<&str>,
) -> bool {
    let Some(pending) = &record.pending else {
        return false;
    };
    let Some(consent) = &pending.consent else {
        return false;
    };
    pending.target == build
        && consent.target == build
        && matches(record, registration)
        && root_identity.is_some_and(|now| now == consent.root_identity)
        && discard.is_none_or(|discard| discard == consent.discard)
}

/// What the guard decided for an attach that may go on.
#[derive(Debug)]
pub(crate) struct FirstUse {
    /// The record as the guard read it, which the activation is computed
    /// from.
    record: Option<Record>,
    /// The `version_transition` notice the attachment carries, where another
    /// build activated the registration.
    pub(crate) notice: Option<VersionTransition>,
    /// Whether the guard judged the root unavailable, so the attach fails as
    /// it fails over any unavailable root.
    pub(crate) offline: bool,
}

/// A transition the attachment carries: the build that last activated the
/// registration, this build, how they relate and what the attach owed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionTransition {
    pub previous: String,
    pub current: String,
    pub direction: TransitionDirection,
    pub work: Vec<PlannedWork>,
}

/// Decide an attach of `registration` by `build`, under the vault's
/// maintainer lock and before the main store opens.
///
/// `Ok` lets the attach go on: an ordinary attach, one the guard let
/// proceed, or one over an unavailable root, which the attach then fails as
/// it fails over any. `Err` is the park the attach ends in. What the guard's
/// judgment read is added to `cost`.
pub(crate) fn guard(
    ledger: &HostLedger,
    build: &str,
    registration: &Registration,
    cost: &mut CheckCost,
) -> Result<FirstUse, TransitionPark> {
    let dirs = &ledger.dirs;
    let record = ledger.read(|ledger| ledger.get(&registration.name).cloned())?;
    let derived = dirs.derived_dir(&registration.name);
    if !guard_runs(build, record.as_ref(), || holds_derived_state(&derived)) {
        return Ok(FirstUse {
            record,
            notice: None,
            offline: false,
        });
    }
    let (check, root_identity) = crate::compatibility::judge_registration(dirs, registration, cost);
    let previous = record
        .as_ref()
        .and_then(|record| record.activated.as_deref())
        .filter(|activated| *activated != build);
    let notice = previous.map(|previous| VersionTransition {
        previous: previous.to_string(),
        current: build.to_string(),
        direction: TransitionDirection::between(previous, build),
        work: check.work.clone(),
    });
    match check.compatibility {
        Compatibility::Compatible | Compatibility::LosslessWork => Ok(FirstUse {
            record,
            notice,
            offline: false,
        }),
        Compatibility::Offline => Ok(FirstUse {
            record,
            notice,
            offline: true,
        }),
        Compatibility::EmbeddingsDiscarded => {
            // The one spelling of the discard, which preparation records
            // consent under too.
            let discard = check.discard().unwrap_or_default().to_owned();
            let discard = discard.as_str();
            let identity = root_identity.map(identity_text);
            let consented = record.as_ref().is_some_and(|record| {
                consent_stands(
                    build,
                    record,
                    registration,
                    identity.as_deref(),
                    Some(discard),
                )
            });
            if consented {
                Ok(FirstUse {
                    record,
                    notice,
                    offline: false,
                })
            } else {
                let name = &registration.name;
                Err(TransitionPark::Withheld {
                    name: name.clone(),
                    message: format!(
                        "this build did not open `{name}`: opening it would discard its \
                         embeddings ({discard}), and no consent for that stands; migrate the \
                         vault with an agent's help, or run `norn vault rebuild --vault {name}` \
                         approving the regeneration"
                    ),
                    withheld: TransitionWithheld::regeneration_unapproved(discard, check.findings),
                })
            }
        }
        Compatibility::Blocked => {
            let name = &registration.name;
            let causes = check
                .findings
                .iter()
                .filter(|finding| finding.level == norn_wire::CheckLevel::Refusal)
                .map(|finding| finding.message.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            Err(TransitionPark::Withheld {
                name: name.clone(),
                message: format!(
                    "this build did not open `{name}`: {causes}; a rebuild cannot repair what \
                     this build cannot read, so repair the file or migrate the vault, then ask \
                     again"
                ),
                withheld: TransitionWithheld::blocked(check.findings),
            })
        }
    }
}

/// The record an activation by `build` leaves of `record`: `activated` set to
/// this build, the registration fields and root identity refreshed, and
/// `pending` removed where its target is this build, or where neither its
/// target nor its previous build is — a safe check by a third build
/// supersedes it. A build equal to `pending.previous` never removes or
/// rewrites it.
fn activated(
    build: &str,
    registration: &Registration,
    record: Option<&Record>,
    root_identity: &str,
) -> Record {
    let mut next = record
        .cloned()
        .unwrap_or_else(|| Record::new(registration.root.clone()));
    next.root = registration.root.clone();
    next.schema_source = registration.schema_source.clone();
    next.poll_backend = registration.poll_backend;
    next.root_identity = Some(root_identity.to_string());
    next.activated = Some(build.to_string());
    if next
        .pending
        .as_ref()
        .is_some_and(|pending| removable(build, pending))
    {
        next.pending = None;
    }
    next
}

fn removable(build: &str, pending: &Pending) -> bool {
    pending.target == build || pending.previous.as_deref() != Some(build)
}

/// Record that `build` opened `registration`'s main store safely, where the
/// record the guard read does not already say so.
///
/// A restart of the same build over an unchanged registration writes
/// nothing, and takes no lock. Otherwise one ledger mutation computes the
/// activation from the record as it stands under the ledger's lock, so a
/// record prepared meanwhile is judged as it is written; activations asked
/// for while another is being written share the next such mutation
/// ([`HostLedger`]).
///
/// **A mutation that does not land fails the attach**, answered as the
/// words of the refusal, before anything publishes. The record is what says
/// when the guard runs: serving on would leave it naming the previous build
/// over state this build now owns, and that build, started again, would open
/// the state without its guard. The obligation stands, so the next attach
/// judges the registration again once the ledger takes writes.
pub(crate) fn record_activation(
    ledger: &HostLedger,
    build: &str,
    registration: &Registration,
    first_use: &FirstUse,
    root_identity: norn_fs::Identity,
) -> Result<(), String> {
    let identity = identity_text(root_identity);
    let next = activated(build, registration, first_use.record.as_ref(), &identity);
    if first_use.record.as_ref() == Some(&next) {
        return Ok(());
    }
    ledger
        .activate(build, registration, identity)
        .map_err(|error| {
            format!(
                "the version change's activation could not be recorded in {}: {error}",
                ledger_path(&ledger.dirs).display()
            )
        })
}

/// Remove an unregistered vault's record: its own ledger mutation, after the
/// registry change it follows. An unregistration that keeps the derived
/// state (`keep_state`) keeps the record's activated build and root identity,
/// since that state is still the activated build's, and drops only its
/// pending record. A ledger that refuses the write leaves the record standing:
/// a later registration under the name with other fields does not match it,
/// so its consent is void there, and one with the same fields meets the
/// record as it was left.
pub(crate) fn forget(ledger: &HostLedger, name: &VaultName, keep_state: bool) {
    let _ = ledger.mutate(|ledger| {
        match ledger.get_mut(name) {
            Some(record) if keep_state => record.pending = None,
            _ => {
                ledger.remove(name);
            }
        }
        Ok(())
    });
}

/// Refresh an edited registration's record to its new fields and void its
/// consent: its own ledger mutation, after the registry change it follows. A
/// ledger that refuses the write leaves a record that no longer matches the
/// edited registration, so its consent is void for it; a later edit back to
/// the recorded fields voids the consent itself when its own write lands, and
/// only where that write is refused too does the consent stand again, for the
/// registration it was given for.
pub(crate) fn amended(ledger: &HostLedger, registration: &Registration) {
    let _ = ledger.mutate(|ledger| {
        if let Some(record) = ledger.get_mut(&registration.name) {
            record.root = registration.root.clone();
            record.schema_source = registration.schema_source.clone();
            record.poll_backend = registration.poll_backend;
            if let Some(pending) = &mut record.pending {
                pending.consent = None;
            }
        }
        Ok(())
    });
}

/// Whether the attach a rebuild of `registration` by `build` starts meets
/// the vault's state for the first time: whether the guard runs for it, over
/// the derived state the rebuild keeps. The rebuild discards the store, never
/// the sidecar, so derived state that stands now still stands then.
pub(crate) fn rebuild_meets_its_first_use(
    dirs: &ConfigDirs,
    build: &str,
    registration: &Registration,
    ledger: &Ledger,
) -> bool {
    let derived = dirs.derived_dir(&registration.name);
    guard_runs(build, ledger.get(&registration.name), || {
        holds_derived_state(&derived)
    })
}

/// Record the regeneration a rebuild was approved for as consent for
/// `build`, where the attach the rebuild starts runs the guard: one ledger
/// mutation, under the vault's maintainer lock, which the rebuild holds.
///
/// The record left is the one preparation would have written for `build`
/// with `--approve-regeneration`: a `pending` record whose `target` is this
/// build, carrying consent bound to the root's identity now and to the
/// `discard` the approval named, so the guard's own test of consent
/// ([`consent_stands`]) is what lets the attach proceed, and the activation
/// that follows consumes it. Its `previous` is the previous of a record
/// already pending for this build, and otherwise the build that activated the
/// registration. A record written for other registration fields is refreshed
/// to the registration first, as preparation refreshes it.
///
/// Where the guard will not run — this build activated the registration and
/// nothing is pending for it — nothing is written: the attach opens as an
/// ordinary attach, and a record pending for a successor stays as prepared,
/// since a build equal to its `previous` never rewrites it.
pub(crate) fn consent_for_rebuild(
    ledger: &HostLedger,
    build: &str,
    registration: &Registration,
    identity: norn_fs::Identity,
    discard: &str,
) -> Result<(), String> {
    let dirs = &ledger.dirs;
    ledger
        .mutate(|ledger| {
            let current = ledger.get(&registration.name);
            if !guard_runs(build, current, || true) {
                return Ok(());
            }
            let mut next = current
                .cloned()
                .unwrap_or_else(|| Record::new(registration.root.clone()));
            if current.is_none_or(|record| !matches(record, registration)) {
                next.root = registration.root.clone();
                next.schema_source = registration.schema_source.clone();
                next.poll_backend = registration.poll_backend;
                next.root_identity = Some(identity_text(identity));
            }
            let previous = match &next.pending {
                Some(pending) if pending.target == build => pending.previous.clone(),
                _ => next.activated.clone(),
            };
            let direction = previous
                .as_deref()
                .map_or(TransitionDirection::Unknown, |previous| {
                    TransitionDirection::between(previous, build)
                });
            next.pending = Some(Pending {
                previous,
                target: build.to_owned(),
                direction,
                class: Compatibility::EmbeddingsDiscarded,
                offline: false,
                consent: Some(Consent {
                    target: build.to_owned(),
                    root_identity: identity_text(identity),
                    discard: discard.to_owned(),
                }),
            });
            match ledger.get_mut(&registration.name) {
                // In place, so keys this build does not model stay.
                Some(record) => *record = next,
                None => {
                    ledger.insert(registration.name.clone(), next);
                }
            }
            Ok(())
        })
        .map_err(|error| {
            format!(
                "the approved regeneration could not be recorded in {}: {error}",
                ledger_path(dirs).display()
            )
        })
}

/// The wire's spelling of a root identity.
fn root_identity(identity: norn_fs::Identity) -> RootIdentity {
    RootIdentity::from_device_and_inode(identity.dev, identity.ino)
}

/// A registration of the request, confirmed against the one standing under
/// its name, with the identity its root answers with now.
struct Confirmed<'a> {
    asked: &'a TransitionRegistration,
    registration: &'a Registration,
    identity: Option<norn_fs::Identity>,
}

/// Confirm that `asked` still describes a registration among `standing`: a
/// name no longer registered is `host/unknown-vault`, one registered with
/// other fields `host/registration-changed`, and a root whose identity is
/// not the one the request carries `vault/root-changed`. A root unavailable
/// now carries no identity to differ, and is prepared as offline.
fn confirmed<'a>(
    standing: &'a [Registration],
    asked: &'a TransitionRegistration,
) -> Result<Confirmed<'a>, ErrorEnvelope> {
    let name = &asked.name;
    let registration = standing
        .iter()
        .find(|registration| registration.name == *name)
        .ok_or_else(|| crate::refusal::unknown_vault(name))?;
    if registration.root != asked.root
        || registration.schema_source != asked.schema_source
        || registration.poll_backend != asked.poll_backend
    {
        return Err(crate::refusal::registration_changed(name));
    }
    let identity = norn_fs::readable_directory(registration.root.as_path()).ok();
    if let (Some(expected), Some(found)) = (&asked.root_identity, identity.map(root_identity))
        && *expected != found
    {
        return Err(ErrorEnvelope::new(
            format!(
                "the root of `{name}` is another directory than the one the check judged; \
                 run the check again and review its report"
            ),
            ErrorDetail::root_changed(expected.clone(), found),
        ));
    }
    Ok(Confirmed {
        asked,
        registration,
        identity,
    })
}

/// The record preparation leaves of `record` for `confirmed`, prepared for
/// `target`, and the receipt line naming it. `previous` is the build of the
/// host `answering`, the build installed, which its own attach must not take
/// for a third build's; where no host answers, as in the stopped-host step,
/// it is the record's `activated`, and otherwise unknown.
fn prepared(
    target: &str,
    answering: Option<&str>,
    confirmed: &Confirmed<'_>,
    record: Option<&Record>,
) -> (Record, PreparedRecord) {
    let Confirmed {
        asked,
        registration,
        identity,
    } = confirmed;
    let previous = answering
        .map(str::to_owned)
        .or_else(|| record.and_then(|record| record.activated.clone()));
    let direction = previous
        .as_deref()
        .map_or(TransitionDirection::Unknown, |previous| {
            TransitionDirection::between(previous, target)
        });
    let identity = identity.map(identity_text);
    let consent = match (&asked.discard, &identity) {
        (Some(discard), Some(identity)) if asked.regeneration_approved => Some(Consent {
            target: target.to_owned(),
            root_identity: identity.clone(),
            discard: discard.clone(),
        }),
        _ => None,
    };
    let mut next = record
        .cloned()
        .unwrap_or_else(|| Record::new(registration.root.clone()));
    // A record written for something else is refreshed to the registration,
    // so the consent written beside it is not void on arrival.
    if record.is_none_or(|record| !matches(record, registration)) {
        next.root = registration.root.clone();
        next.schema_source = registration.schema_source.clone();
        next.poll_backend = registration.poll_backend;
        next.root_identity = identity.clone();
    }
    let offline = identity.is_none();
    let receipt = PreparedRecord::new(
        registration.name.clone(),
        previous.clone(),
        target,
        direction,
        offline,
        consent.is_some(),
    );
    next.pending = Some(Pending {
        previous,
        target: target.to_owned(),
        direction,
        class: asked.class,
        offline,
        consent,
    });
    (next, receipt)
}

/// Whether marking an unavailable root dirty for a transition in
/// `direction` needs `--allow-offline`: a downgrade or an unknown one does,
/// and an upgrade marks it without approval.
fn offline_needs_approval(direction: TransitionDirection) -> bool {
    matches!(
        direction,
        TransitionDirection::Downgrade | TransitionDirection::Unknown
    )
}

/// **Preparation**: write the `pending` record `request` asks for, for each
/// registration it describes, against the registrations `standing` now.
///
/// Called under the registration lock by a serving host, whose build is
/// `answering`, and under `serve.lock` by the stopped-host step, which
/// passes `None`. Each registration is revalidated first ([`confirmed`]),
/// and nothing is written for any when one refuses. The records are then
/// computed from the ledger as it stands under its lock, `activated` kept,
/// and an unavailable root on a downgrade or unknown transition without
/// approval refuses every write as `host/transition-unapproved`, naming
/// each such vault. Otherwise every record lands in one ledger mutation; a
/// run that changes nothing, as an identical re-run does, writes nothing.
pub(crate) fn prepare(
    ledger: &HostLedger,
    standing: &[Registration],
    answering: Option<&str>,
    request: &TransitionRequest,
) -> Result<TransitionReceipt, ErrorEnvelope> {
    let confirmed = request
        .registrations
        .iter()
        .map(|asked| confirmed(standing, asked))
        .collect::<Result<Vec<_>, _>>()?;
    let target = request.target.as_str();
    if confirmed.is_empty() {
        // Nothing to record, so no ledger is made for it.
        return Ok(TransitionReceipt::new(target, Vec::new()));
    }
    // Decided once over the ledger as read, so a refusal writes nothing, not
    // even the empty ledger a mutation of an absent file would leave; and
    // again under the ledger's lock, where the records are computed from
    // what stands.
    let decide = |ledger: &Ledger| {
        let mut unapproved = Vec::new();
        let mut planned = Vec::new();
        for confirmed in &confirmed {
            let name = &confirmed.asked.name;
            let (next, receipt) = prepared(target, answering, confirmed, ledger.get(name));
            if receipt.offline
                && offline_needs_approval(receipt.direction)
                && !confirmed.asked.allow_offline
            {
                unapproved.push(name.clone());
            }
            planned.push((name.clone(), next, receipt));
        }
        if unapproved.is_empty() {
            Ok(planned)
        } else {
            Err(unapproved)
        }
    };
    ledger
        .read(|read| decide(read).map(drop))
        .map_err(TransitionPark::answer)?
        .map_err(unapproved)?;
    let dirs = &ledger.dirs;
    let outcome = ledger
        .mutate(|ledger| {
            let planned = match decide(ledger) {
                Ok(planned) => planned,
                Err(vaults) => return Ok(Err(vaults)),
            };
            let mut records = Vec::with_capacity(planned.len());
            for (name, next, receipt) in planned {
                match ledger.get_mut(&name) {
                    // In place, so keys this build does not model stay.
                    Some(record) => *record = next,
                    None => {
                        ledger.insert(name, next);
                    }
                }
                records.push(receipt);
            }
            Ok(Ok(records))
        })
        .map_err(|error| refused(dirs, &error).answer())?;
    outcome
        .map(|records| TransitionReceipt::new(target, records))
        .map_err(unapproved)
}

/// The refusal of a preparation that would mark the unavailable roots of
/// `vaults` dirty without `--allow-offline`.
fn unapproved(vaults: Vec<VaultName>) -> ErrorEnvelope {
    let names = vaults
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    ErrorEnvelope::new(
        format!(
            "the root of {names} is unavailable, and preparing a downgrade or a transition from \
             an unknown build would mark it dirty; approve that with --allow-offline, or make \
             the root available and check again"
        ),
        ErrorDetail::transition_unapproved(vaults),
    )
}

/// The stopped-host step of `norn serve --prepare`: the host's preparation over the
/// registry file, run under `serve.lock`, which the caller holds, so no
/// host serves the channel and none can change the registry meanwhile. No
/// host answers, so `previous` is the record's `activated`, and unknown where
/// the record has none.
///
/// A registry this build cannot read is refused `host/registry-unwritable`,
/// naming the file; nothing is written.
pub fn prepare_stopped(
    dirs: &ConfigDirs,
    request: &TransitionRequest,
) -> Result<TransitionReceipt, ErrorEnvelope> {
    let standing: Vec<Registration> = crate::RegistryRead::load(dirs)
        .map_err(|error| {
            ErrorEnvelope::new(
                format!("the registry cannot be read, so nothing was prepared: {error}"),
                ErrorDetail::registry_unwritable(error.to_string()),
            )
        })?
        .into_entries()
        .collect();
    // No host runs, so no snapshot is kept beyond this one preparation.
    let ledger = HostLedger::new(dirs.clone(), Arc::default());
    prepare(&ledger, &standing, None, request)
}

/// The ledger as `vault status` and `doctor` report it, read once for a
/// reading of every entry.
#[derive(Debug, Default)]
pub struct LedgerReading {
    read: Option<Result<Ledger, TransitionPark>>,
}

impl LedgerReading {
    /// The ledger as `ledger` reads it now.
    pub(crate) fn of(ledger: &HostLedger) -> Self {
        LedgerReading {
            read: Some(ledger.read(Ledger::clone)),
        }
    }

    /// What the ledger records of `registration`: the activated build, and a
    /// pending record's builds, direction, offline marker and whether its
    /// consent stands for the build it was prepared for. `None` where it
    /// records nothing, or does not read.
    pub(crate) fn transition_of(&self, registration: &Registration) -> Option<VaultTransition> {
        let Some(Ok(ledger)) = &self.read else {
            return None;
        };
        let record = ledger.get(&registration.name)?;
        let pending = record.pending.as_ref().map(|pending| {
            let identity = norn_fs::readable_directory(registration.root.as_path())
                .ok()
                .map(identity_text);
            PendingTransition::new(
                pending.previous.clone(),
                pending.target.clone(),
                pending.direction,
                pending.offline,
                consent_stands(
                    &pending.target,
                    record,
                    registration,
                    identity.as_deref(),
                    None,
                ),
            )
        });
        Some(VaultTransition::new(record.activated.clone(), pending))
    }

    /// The machine finding a refused ledger is, for `doctor`.
    pub(crate) fn finding(&self) -> Option<CheckFinding> {
        match &self.read {
            Some(Err(TransitionPark::LedgerRefused {
                path,
                detail,
                remedy,
            })) => Some(
                CheckFinding::new(
                    norn_wire::CheckLevel::Refusal,
                    LEDGER_SUBJECT,
                    detail.clone(),
                )
                .at(path.clone())
                .remedy(remedy.clone()),
            ),
            Some(Err(TransitionPark::Withheld { .. }) | Ok(_)) | None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use norn_config::transitions::{Consent, Direction};
    use norn_wire::VaultRoot;

    use super::*;

    const THIS: &str = "0.2.0+bbbbbbbb";
    const OLD: &str = "0.1.0+aaaaaaaa";
    const NEWER: &str = "0.3.0+cccccccc";

    fn registration() -> Registration {
        Registration::new(
            VaultName::new("notes").unwrap(),
            VaultRoot::new("/vaults/notes").unwrap(),
        )
    }

    fn record(activated: Option<&str>, pending: Option<Pending>) -> Record {
        let mut record = Record::new(registration().root);
        record.activated = activated.map(str::to_string);
        record.root_identity = Some("1:2".into());
        record.pending = pending;
        record
    }

    fn pending(previous: Option<&str>, target: &str, consent: Option<Consent>) -> Pending {
        Pending {
            previous: previous.map(str::to_string),
            target: target.to_string(),
            direction: Direction::Upgrade,
            class: Compatibility::EmbeddingsDiscarded,
            offline: false,
            consent,
        }
    }

    fn consent(target: &str, identity: &str, discard: &str) -> Consent {
        Consent {
            target: target.to_string(),
            root_identity: identity.to_string(),
            discard: discard.to_string(),
        }
    }

    /// The guard runs only where this build may be meeting the state for the
    /// first time, and the derived directory is asked about only where no
    /// build activated the registration.
    #[test]
    fn the_guard_runs_on_the_three_contract_conditions_only() {
        let asked = std::cell::Cell::new(0);
        let derived = |holds: bool| {
            let asked = &asked;
            move || {
                asked.set(asked.get() + 1);
                holds
            }
        };
        assert!(!guard_runs(
            THIS,
            Some(&record(Some(THIS), None)),
            derived(true)
        ));
        assert_eq!(
            asked.get(),
            0,
            "an activated record asks nothing of the directory"
        );
        assert!(guard_runs(
            THIS,
            Some(&record(Some(OLD), None)),
            derived(false)
        ));
        assert!(!guard_runs(THIS, None, derived(false)));
        assert!(guard_runs(THIS, None, derived(true)));
        assert!(guard_runs(THIS, Some(&record(None, None)), derived(true)));
        assert!(guard_runs(
            THIS,
            Some(&record(Some(THIS), Some(pending(Some(THIS), THIS, None)))),
            derived(false)
        ));
        // Pending for another build changes nothing for this one.
        assert!(!guard_runs(
            THIS,
            Some(&record(Some(THIS), Some(pending(Some(THIS), NEWER, None)))),
            derived(false)
        ));
    }

    /// Consent matches only for this build as target, a record written for
    /// this registration, an equal root identity and the same discard.
    #[test]
    fn consent_matches_only_as_the_contract_states() {
        let given = |target: &str, identity: &str, discard: &str| {
            record(
                Some(OLD),
                Some(pending(
                    Some(OLD),
                    THIS,
                    Some(consent(target, identity, discard)),
                )),
            )
        };
        let stands = |record: &Record, registration: &Registration| {
            consent_stands(THIS, record, registration, Some("1:2"), Some("model x"))
        };
        assert!(stands(&given(THIS, "1:2", "model x"), &registration()));
        assert!(!stands(&given(NEWER, "1:2", "model x"), &registration()));
        assert!(!stands(&given(THIS, "1:3", "model x"), &registration()));
        assert!(!stands(&given(THIS, "1:2", "model y"), &registration()));
        let mut edited = registration();
        edited.poll_backend = Some(norn_config::registry::PollBackend::Poll);
        assert!(!stands(&given(THIS, "1:2", "model x"), &edited));
        // A pending record targeting another build grants this one nothing.
        let other = record(
            Some(OLD),
            Some(pending(
                Some(OLD),
                NEWER,
                Some(consent(THIS, "1:2", "model x")),
            )),
        );
        assert!(!stands(&other, &registration()));
        assert!(!consent_stands(
            THIS,
            &given(THIS, "1:2", "model x"),
            &registration(),
            None,
            Some("model x")
        ));
    }

    /// An activation removes a pending record targeting this build, and one
    /// neither naming this build as target nor as previous; a build equal to
    /// `previous` keeps it as it was.
    #[test]
    fn an_activation_removes_pending_only_where_this_build_may() {
        let at = |pending| {
            activated(
                THIS,
                &registration(),
                Some(&record(Some(OLD), pending)),
                "1:2",
            )
        };
        assert_eq!(at(Some(pending(Some(OLD), THIS, None))).pending, None);
        assert_eq!(at(Some(pending(Some(OLD), NEWER, None))).pending, None);
        let kept = pending(Some(THIS), NEWER, Some(consent(NEWER, "1:2", "d")));
        assert_eq!(at(Some(kept.clone())).pending, Some(kept));
        let fresh = activated(THIS, &registration(), None, "7:8");
        assert_eq!(fresh.activated.as_deref(), Some(THIS));
        assert_eq!(fresh.root_identity.as_deref(), Some("7:8"));
        assert_eq!(fresh.root, registration().root);
    }

    /// **Activations that wait behind a write land together**: while one
    /// activation's write is held back, the activations queued behind it are
    /// written in one more mutation, each attach is answered that its own
    /// landed, and a record prepared for a successor in the file is judged
    /// as it stands there, so it is kept.
    #[test]
    fn activations_waiting_behind_a_write_land_in_one_more_write() {
        let scratch = norn_testkit::scratch::Scratch::new("ledger-group-commit");
        let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
        let named = |index: usize| {
            Registration::new(
                VaultName::new(format!("vault-{index}")).unwrap(),
                VaultRoot::new(format!("/vaults/vault-{index}")).unwrap(),
            )
        };
        let successor = pending(Some(THIS), NEWER, None);
        #[allow(clippy::disallowed_methods)] // The case arranges the ledger.
        transitions::mutate(&dirs, |ledger| {
            let mut prepared = Record::new(named(3).root);
            prepared.pending = Some(successor.clone());
            ledger.insert(named(3).name, prepared);
            Ok(())
        })
        .unwrap();
        let evidence = Arc::new(crate::evidence::JobEvidence::default());
        let ledger = HostLedger::new(dirs.clone(), Arc::clone(&evidence));
        let fresh = FirstUse {
            record: None,
            notice: None,
            offline: false,
        };
        let identity = norn_fs::Identity { dev: 1, ino: 2 };
        std::thread::scope(|scope| {
            // The first activation's write waits on the snapshot this case
            // holds, so every later one queues behind it.
            let held = ledger.held();
            let attaches = (0..5)
                .map(|index| {
                    let (ledger, fresh) = (&ledger, &fresh);
                    let registration = named(index);
                    scope.spawn(move || {
                        record_activation(ledger, THIS, &registration, fresh, identity)
                    })
                })
                .collect::<Vec<_>>();
            while ledger.queued() < 4 {
                std::thread::yield_now();
            }
            drop(held);
            for attach in attaches {
                attach.join().unwrap().unwrap();
            }
        });
        assert_eq!(
            evidence.read().ledger_writes,
            2,
            "one write, and one for the rest"
        );
        #[allow(clippy::disallowed_methods)] // The case reads the ledger.
        let written = transitions::read(&dirs).unwrap();
        for index in 0..5 {
            assert_eq!(
                written
                    .get(&named(index).name)
                    .unwrap()
                    .activated
                    .as_deref(),
                Some(THIS)
            );
        }
        assert_eq!(
            written.get(&named(3).name).unwrap().pending,
            Some(successor)
        );
    }

    /// **A measurement, not a check**: the ledger's cost of warming `count`
    /// registrations through the real guard and activation, the attach's
    /// two ledger acts, for a same-build restart and a version change, by
    /// one attacher and by as many as a production host runs workers.
    /// Run by hand in a release build:
    /// `cargo test --release -p norn-host --lib ledger_warm_up_probe -- --ignored --nocapture`.
    #[test]
    #[ignore = "a release-build measurement, run by hand"]
    #[allow(clippy::disallowed_methods, clippy::disallowed_macros)] // A hand-run probe: it arranges roots and prints its measurement.
    fn ledger_warm_up_probe() {
        for count in [200, 1000] {
            for (scenario, activated) in [("same-build restart", THIS), ("version change", OLD)] {
                for attachers in [1, crate::production::WORKER_SLOTS] {
                    let scratch = norn_testkit::scratch::Scratch::new("ledger-probe");
                    let dirs =
                        ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
                    let registrations = (0..count)
                        .map(|index| {
                            let root = scratch.join(format!("vaults/vault-{index:04}"));
                            std::fs::create_dir_all(root.join(".norn")).unwrap();
                            Registration::new(
                                VaultName::new(format!("vault-{index:04}")).unwrap(),
                                VaultRoot::new(&root).unwrap(),
                            )
                        })
                        .collect::<Vec<_>>();
                    transitions::mutate(&dirs, |ledger| {
                        for registration in &registrations {
                            let identity =
                                norn_fs::readable_directory(registration.root.as_path()).unwrap();
                            let mut record = Record::new(registration.root.clone());
                            record.root_identity = Some(identity_text(identity));
                            record.activated = Some(activated.to_string());
                            ledger.insert(registration.name.clone(), record);
                        }
                        Ok(())
                    })
                    .unwrap();
                    let bytes = std::fs::metadata(dirs.config_dir().join(LEDGER_FILE))
                        .unwrap()
                        .len();
                    let evidence = Arc::new(crate::evidence::JobEvidence::default());
                    let ledger = HostLedger::new(dirs.clone(), Arc::clone(&evidence));
                    let next = std::sync::atomic::AtomicUsize::new(0);
                    let judged = std::sync::atomic::AtomicU64::new(0);
                    let started = std::time::Instant::now();
                    std::thread::scope(|scope| {
                        for _ in 0..attachers {
                            scope.spawn(|| {
                                let mut cost = CheckCost::default();
                                while let Some(registration) = registrations
                                    .get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                                {
                                    let first_use =
                                        guard(&ledger, THIS, registration, &mut cost).unwrap();
                                    let identity =
                                        norn_fs::readable_directory(registration.root.as_path())
                                            .unwrap();
                                    record_activation(
                                        &ledger,
                                        THIS,
                                        registration,
                                        &first_use,
                                        identity,
                                    )
                                    .unwrap();
                                }
                                judged.fetch_add(
                                    cost.registrations,
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                            });
                        }
                    });
                    let elapsed = started.elapsed();
                    let read = evidence.read();
                    #[allow(clippy::disallowed_methods)] // The probe checks what it measured.
                    let written = transitions::read(&dirs).unwrap();
                    assert!(
                        registrations.iter().all(|registration| written
                            .get(&registration.name)
                            .and_then(|record| record.activated.as_deref())
                            == Some(THIS)),
                        "every activation landed"
                    );
                    println!(
                        "probe count={count} scenario={scenario:?} attachers={attachers} \
                         ledger_bytes={bytes} total_ms={:.1} per_attach_ms={:.3} \
                         ledger_parses={} ledger_writes={} guard_judgments={}",
                        elapsed.as_secs_f64() * 1e3,
                        elapsed.as_secs_f64() * 1e3 / count as f64,
                        read.ledger_parses,
                        read.ledger_writes,
                        judged.into_inner(),
                    );
                }
            }
        }
    }

    #[test]
    fn a_reading_of_no_ledger_reports_nothing() {
        let reading = LedgerReading::default();
        assert_eq!(reading.transition_of(&registration()), None);
        assert_eq!(reading.finding(), None);
    }
}
