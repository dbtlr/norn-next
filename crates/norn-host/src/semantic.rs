//! The semantic engines the host composes: one per enabled vault.
//!
//! This is the crate-map edge `norn-host → norn-semantic`, and the whole of
//! it. The host owns three things here and defines nothing past them:
//!
//! - **Delivery records what the section asks for, and opens nothing.** The
//!   config dispatch hands this set the vault's `[engine.semantic]` section;
//!   a section that enables the engine leaves a preparing slot (or keeps the
//!   running or preparing one it already has), an absent section (or
//!   `enabled = false`) closes it, and a section the engine refuses leaves a
//!   typed self-disabled state a status read reports. The sidecar open and
//!   the model setup — the initialization — run later, as a background unit
//!   on the host's background lane after the publication that committed the
//!   delivery, and an engine that cannot open is self-disabled there.
//!   What the section *means* is the engine's own ([`norn_semantic::Settings`]).
//!   The reading of the section itself — absent, disabled, malformed with the
//!   engine's refusal, or enabled — is retained beside the slot at the same
//!   delivery ([`SemanticEngines::section`]), and a refusal that no engine
//!   stands carries the reading taken under the same lookup as the slot it
//!   found missing, because "no engine stands" is answered differently for a
//!   vault that asked for none and one whose section could not be read.
//! - **The nudge is owed work, run on the background lane.** Every leg that
//!   ends holding a consistent lane-1 store — the increments, every heal
//!   (attach, recover, schema reload, and the store rebuild whose new epoch is
//!   exactly what a cursor must not sleep through), and the config-only
//!   reload, whose drain is what converges a corpus derived before its engine
//!   existed — records that the slot owes work ([`SemanticEngines::owe`]) and
//!   runs none of it; its wake puts the store in the lane's set. A lane unit
//!   ([`SemanticEngines::unit`]) holds no claim and no attachment: it reads
//!   the feed through a feed source the delivery owns, minted from the live
//!   store in the gate hold that committed the delivery, so it runs alongside
//!   the vault's reconciles and applies and never delays a publication. A
//!   drain failure never fails a leg: lane 2's contract is eventual
//!   consistency, so engine trouble is retained as the slot's own diagnostic,
//!   and sidecar damage resolves by the engine's rebuild floor, whose reset
//!   cursors the next units drain.
//! - **Answers come from the slot, gated by the slot alone.** A nearest
//!   answer needs the engine and its sidecar, never the vault's store, so it
//!   runs on the caller's thread and answers whenever a slot stands — the
//!   vault's trust label does not gate the capability. A status reads the
//!   report kept beside the slot rather than the slot itself, through the
//!   delivery the vault's entry committed with the fingerprints it publishes
//!   ([`DeliveredEngine`]), so it never reads this set. The `search` verb
//!   composes it through the read seam, so a search's vector rung answers only
//!   for an entry the seam serves, beside the snapshot its hold established.
//! - **An answer carries its own reading.** A nearest answer is sampled under
//!   the slot's lock together with the model it ran, the sidecar revision it
//!   was taken from and the engine's watermarks, so no unit lands between
//!   the rows and the reading that describes them. Freshness is those
//!   watermarks judged against the store reading the caller's own hold
//!   established ([`freshness`]).
//!
//! # Locking, and the guarantees it leans on
//!
//! The lock order is the entry gate, then the map lock, then a slot's lock;
//! a slot's binding — its retirement mark, its store lifetime and its feed
//! source — is a leaf under either of the last two. The map lock covers
//! lookup, delivery bookkeeping, publication and retirement's removal only —
//! never an engine open, a sidecar close, a unit, or an answer — so one
//! vault's work never holds another vault's. A publication takes the map lock
//! and the binding, never the slot lock, so it never waits for a unit. A unit
//! takes neither the entry gate nor the map lock while it holds the slot.
//!
//! **A unit touches the sidecar and the feed only under the slot lock, and
//! embeds holding none.** Its read phase and its commit are each one hold, and
//! each checks the slot's binding first: a unit that finds its delivery
//! retired or its store lifetime replaced discards its page. A search takes
//! the slot lock behind at most one hold of the lane's ([`Tickets`]). The
//! report beside each slot has a lock of its own, written as each hold ends
//! and read without the slot's lock, so a status never waits for a unit.
//!
//! **Retirement takes the slot lock, and only then gives back what it
//! guards.** A detach, a disable, a replacing delivery, a rebuild's discard
//! of the store and host shutdown mark the slot retired, or its store lifetime
//! gone, and take out the engine and the feed source under the slot lock,
//! then close both after releasing it, before the caller goes on — a detach
//! to release the maintainer lock, a rebuild to discard the store. Every
//! sidecar commit is made under the slot lock after the currency check, so no
//! commit reaches a sidecar after this host's maintainership of it ends, and
//! a retirement waits for at most one hold of the slot lock, never for an
//! embedding or a model setup.
//!
//! Every slot lock tolerates poison: a panic that escaped the engine never
//! becomes a second panic on a lane thread or a caller's thread. What it
//! leaves depends on where it escaped — an engine borrowed for a unit's hold
//! or a nearest answer stays in the slot, the feed source a unit had out goes
//! back to the binding ([`FeedOut`]), the work stays owed, and an engine taken
//! out for the sidecar-damage rebuild is abandoned, which every later reader
//! answers as the self-disabled state.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use norn_config::ConfigDirs;
use norn_config::vault::EngineConfig;
use norn_embed::{Model, StubEmbedder};
use norn_semantic::{
    Coverage, DrainStep, Engine, EngineError, NearestWork, Neighbor, ReadThroughs, Settings,
    SidecarRevision, Watermark, Watermarks,
};
use norn_store::{FeedSource, ReadThrough, StoreReading};
use norn_wire::{
    EmbeddingCoverage, EngineSection, EngineStatus, ErrorDetail, ErrorEnvelope, Freshness, Rung,
    RungSkipReason, VaultName,
};

use crate::lifecycle::BackgroundUnit;
use crate::refusal::engine_refusal_told;
use crate::reload::EngineConfigReceiver;

/// The sidecar's file, beside the vault's `store.sqlite3` in the same
/// derived directory.
pub(crate) const SIDECAR_FILE: &str = "semantic.sqlite3";

/// The engine name the semantic engine's config section is keyed by,
/// `[engine.semantic]`: the one engine this composition registers.
pub(crate) const SEMANTIC_ENGINE: &str = "semantic";

/// The model this composition embeds with, as `id/version`: the stub
/// embedder's, the one model an engine opens with.
pub(crate) fn embedding_model() -> String {
    norn_embed::Embedder::model(&StubEmbedder::new()).to_string()
}

/// One vault's engine, or the typed reason it is not running.
enum Slot {
    /// The delivered section enables the engine and none is open yet. The
    /// sidecar open and the model setup are owed: they run as a background
    /// unit once the publication that committed this delivery has been made
    /// ([`SemanticEngines::unit`]), never at the delivery itself.
    Preparing,
    Running {
        /// `None` only when a panic escaped the sidecar-damage rebuild, which
        /// takes the engine out of the slot to discard and reopen it; every
        /// reader maps that reading to a self-disabled answer. A panic inside an
        /// ordinary drain or a nearest answer borrows, and leaves the engine here.
        ///
        /// Behind a box, so that a slot costs what a self-disabled one costs:
        /// an engine carries its open connection and its outcome, and every
        /// slot in the map would otherwise be that wide whether it holds an
        /// engine or a refusal.
        engine: Option<Box<Engine>>,
        /// The most recent drain's failure, cleared by the next drain that
        /// succeeds. Latency, never correctness: the rows the failed drain
        /// did not write are still owed by the cursor, and the next nudge
        /// re-attempts them.
        last_drain_error: Option<String>,
    },
    /// The engine took itself out of service: its section was refused, its
    /// sidecar could not open, a rebuild after damage failed, or a panic
    /// abandoned it. The next config delivery is what re-attempts it.
    SelfDisabled { detail: String },
}

/// The reading every abandoned-by-a-panic path reports.
const ABANDONED: &str = "a panic abandoned the engine mid-operation";

/// What a status read reports for one vault.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SemanticStatus {
    /// No engine stands for this vault here and now: no delivered section
    /// enables one, or the vault is not attached. A slot fact, not an
    /// authoring fact — the serving surface composes the config beside it.
    Off,
    /// The delivered section enables an engine and it is not yet open: its
    /// initialization follows the publication that committed the section.
    Preparing,
    On {
        last_drain_error: Option<String>,
        /// The sidecar state the engine answers from now.
        sidecar: SidecarRevision,
        /// How far each feed was drained; judged against a store reading by
        /// [`freshness`].
        watermarks: Watermarks,
        /// How far the engine's two readers of the death feed have read it:
        /// what the death prune is handed, and what [`freshness`] judges
        /// against a reading's death floor.
        read_through: ReadThroughs,
        /// How many of the documents the engine would embed have embeddings,
        /// counted at the store state the last unit read, or the one it last
        /// counted whole while a count catches up; `None` until a unit has
        /// counted whole ([`Engine::coverage`]).
        coverage: Option<Coverage>,
    },
    SelfDisabled {
        detail: String,
    },
}

/// One nearest answer and the reading it was taken under, sampled together
/// under the slot's lock.
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticAnswer {
    /// The nearest paths, nearest first.
    pub neighbors: Vec<Neighbor>,
    /// The model the vectors were derived under and the query embedded with.
    pub model: Model,
    /// The sidecar state the rows came from.
    pub sidecar: SidecarRevision,
    /// How far each feed had been drained when the rows were read.
    pub watermarks: Watermarks,
    /// How far the engine's readers of the death feed had read it when the
    /// rows were read, which [`freshness`] judges against the death floor.
    pub read_through: ReadThroughs,
    /// What the scan read, scored and held.
    pub work: NearestWork,
}

/// How far an engine's derived state trails `store`, the reading the caller's
/// own hold was established at.
///
/// Each feed's lag is the store's generation less the generation its watermark
/// recorded, and the answer is the worse of the two: an answer is as stale as
/// its stalest input. A feed whose watermark was taken in another store
/// lifetime — or that has not completed a drain in any — is rescanning, because
/// a generation compared across two databases compares nothing, and rescanning
/// is worse than any count. A watermark past the reading, recorded by a drain
/// that completed after the hold was established, trails by nothing.
///
/// **An engine that has not read through the reading's death floor is
/// rescanning**, whatever its watermarks say: the death prune
/// removed deaths it had not read, so it reconciles before it reads on. The
/// judgment reads the engine's own read-through generation in the reading's
/// store epoch, never its death watermark alone, which a drain part way
/// through a long backlog leaves below a floor it has read past.
///
/// The `search` handler composes it with the store reading of the hold its
/// answer is taken under; the report `vault status` and `doctor` give a
/// vault's engine is its other caller, with the store reading
/// the vault's entry recorded where its last leg's lane-1 work committed.
pub fn freshness(
    watermarks: &Watermarks,
    read_through: &ReadThroughs,
    store: &StoreReading,
) -> Freshness {
    if read_through.engine_below_floor(store) {
        return Freshness::rescanning();
    }
    let lag = |watermark: &Option<Watermark>| match watermark {
        Some(watermark) if watermark.store_epoch == store.epoch() => {
            let behind = store
                .write_generation()
                .saturating_sub(watermark.generation);
            Some(u64::try_from(behind).unwrap_or(0))
        }
        Some(_) | None => None,
    };
    match (lag(&watermarks.documents), lag(&watermarks.tombstones)) {
        (Some(documents), Some(tombstones)) => Freshness::trailing(documents.max(tombstones)),
        _ => Freshness::rescanning(),
    }
}

/// Why a nearest answer was refused.
///
/// **This vocabulary stops at the host library.** Nothing here crosses a
/// wire: the serving surface that will carry semantic answers to a client
/// arrives with the verb charter, and its envelope mapping lands beside it
/// the way every host refusal's does (see `refusal.rs`). The variants are
/// typed so that mapping stays derivable rather than parsed from prose.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SemanticRefusal {
    /// No engine stands for this vault. `section` is the reading the last
    /// config delivery left, taken in the same lookup that found no slot, or
    /// `None` where no delivery stands — the vault is not attached, or was
    /// detached since.
    NoEngine { section: Option<EngineSection> },
    /// The delivered section enables an engine whose initialization has not
    /// yet run.
    Preparing,
    /// The engine took itself out of service; the detail is the slot's.
    SelfDisabled { detail: String },
    /// The engine is running and this answer failed.
    Failed { detail: String },
}

impl std::fmt::Display for SemanticRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SemanticRefusal::NoEngine { .. } => {
                write!(f, "no semantic engine stands for this vault")
            }
            SemanticRefusal::Preparing => {
                write!(f, "the semantic engine is preparing")
            }
            SemanticRefusal::SelfDisabled { detail } => {
                write!(f, "the semantic engine is out of service: {detail}")
            }
            SemanticRefusal::Failed { detail } => {
                write!(f, "the semantic answer failed: {detail}")
            }
        }
    }
}

impl std::error::Error for SemanticRefusal {}

/// The refusal a vector rung answers with, composed from a nearest refusal:
/// the one composition every vector refusal a search meets goes through,
/// rendered as its envelope.
///
/// That no engine stands is answered by the delivered section it was found
/// beside: a vault whose section is absent or disabled is told what to enable
/// (`engine/not-enabled`), and every other reading, and an engine that took
/// itself out of service, is `engine/unavailable` carrying the section's own
/// error or the engine's retained diagnostic. An engine that stands and
/// failed its answer is `engine/failed`.
pub fn compose_vector_refusal(refusal: SemanticRefusal) -> ErrorEnvelope {
    VectorRefusal::of(refusal).envelope()
}

/// What a nearest refusal means for the vector rung of a search: the vault's
/// enabled set does not hold the rung, it holds it and no engine stands for
/// it, or an engine stands and the answer failed.
///
/// It is the one product a search's vector rung is refused through, whichever
/// selection named the rung: a selection naming the rung exactly is refused
/// with [`VectorRefusal::envelope`], and the enabled selection leaves a rung
/// its set does not hold out silently, skips an unavailable one with
/// [`VectorRefusal::skip_reason`], and is refused by a failed one. The read seam
/// serves the entry wherever this is reached: it refuses a vault it does not
/// serve with the ordinary answer-reading refusal before any rung runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum VectorRefusal {
    /// The vault's enabled set does not hold the vector rung.
    NotEnabled { message: String, detail: String },
    /// The enabled set holds it, and no engine stands for it here and now.
    Unavailable { message: String, detail: String },
    /// An engine stands, and this answer failed.
    Failed { message: String, detail: String },
}

impl VectorRefusal {
    /// What `refusal` means for the vector rung.
    ///
    /// That no engine stands says nothing a client can act on by itself;
    /// whether the vault never enabled one is a fact about the delivered
    /// section, which the refusal carries from the lookup that found no slot.
    /// Composing it here is what lets a client be told what to do about it. A
    /// section that could not be read is delivered beside a self-disabled
    /// slot, so it answers as [`SemanticRefusal::SelfDisabled`], carrying the
    /// section's own error, rather than through this lookup.
    ///
    /// Both matches carry no wildcard, so a refusal or a section minted
    /// without a row here does not compile.
    pub(crate) fn of(refusal: SemanticRefusal) -> Self {
        match refusal {
            SemanticRefusal::NoEngine { section } => match section {
                // The vault has not asked for an engine, so there is nothing
                // unavailable — there is something to turn on.
                Some(EngineSection::Absent {} | EngineSection::Disabled {}) => {
                    VectorRefusal::NotEnabled {
                        message: "this vault answers no vector rung until its engine is enabled"
                            .to_string(),
                        detail:
                            "enable the engine section in .norn/config.toml and run vault reload"
                                .to_string(),
                    }
                }
                // A malformed section is delivered beside a self-disabled
                // slot, so a nearest refusal does not carry it with no engine;
                // the row answers what the section says, for the same reason
                // as the enabled row below.
                Some(EngineSection::Malformed { detail, .. }) => VectorRefusal::Unavailable {
                    message:
                        "this vault's engine section could not be read, so no engine stands for it"
                            .to_string(),
                    detail,
                },
                // An enabled section with no engine behind it is a slot the
                // delivery should have filled, and a delivery that reads an
                // enabled section always leaves one, so a nearest refusal does
                // not carry this pair. It is answered rather than panicked on,
                // because a wire mapping is not the place a host asserts its
                // own invariants.
                Some(EngineSection::Enabled {}) => VectorRefusal::Unavailable {
                    message: "this vault's engine is enabled and no engine stands for it"
                        .to_string(),
                    detail: "the engine slot is empty".to_string(),
                },
                // No delivery stands at all. A ready entry's delivery has
                // already happened, so a search does not reach this row; it is
                // answered for the same reason. A delivery never records the
                // undelivered reading, which is how a status renders the
                // absence of one, so it answers as that absence does.
                None | Some(EngineSection::Undelivered {}) => VectorRefusal::Unavailable {
                    message: "no engine section has been delivered to this vault".to_string(),
                    detail: "no engine section was delivered".to_string(),
                },
            },
            // The section enables the engine and its initialization is still
            // owed: unavailable for now, never disabled or failed.
            SemanticRefusal::Preparing => VectorRefusal::Unavailable {
                message: "this vault's engine is preparing, so it answers no vector rung yet"
                    .to_string(),
                detail: "the engine is preparing".to_string(),
            },
            // The engine took itself out of service. What the section says is
            // not the fact any more: the engine was delivered and stood down.
            SemanticRefusal::SelfDisabled { detail } => VectorRefusal::Unavailable {
                message: "this vault's engine is out of service, so it answers no vector rung"
                    .to_string(),
                detail,
            },
            // The engine stands and this answer failed.
            SemanticRefusal::Failed { detail } => VectorRefusal::Failed {
                message: "this vault's engine failed to answer the vector rung".to_string(),
                detail,
            },
        }
    }

    /// The vector rung of a host that composes no semantic engine: no vault it
    /// serves can enable one, so the enabled set holds no vector rung.
    pub(crate) fn not_composed() -> Self {
        VectorRefusal::NotEnabled {
            message: "this host answers no vector rung: it composes no semantic engine".to_string(),
            detail: "serve the vault from a host that composes the semantic engine".to_string(),
        }
    }

    /// The refusal a search naming the vector rung meets.
    pub(crate) fn envelope(self) -> ErrorEnvelope {
        match self {
            VectorRefusal::NotEnabled { message, detail } => ErrorEnvelope::new(
                message,
                ErrorDetail::engine_not_enabled(Rung::Vector, detail),
            ),
            VectorRefusal::Unavailable { message, detail } => ErrorEnvelope::new(
                message,
                ErrorDetail::engine_unavailable(Rung::Vector, detail),
            ),
            VectorRefusal::Failed { message, detail } => {
                ErrorEnvelope::new(message, ErrorDetail::engine_failed(Rung::Vector, detail))
            }
        }
    }

    /// Why the enabled selection skips the rung, where it skips it: only an
    /// enabled rung no engine stands for is skipped. A rung the enabled set
    /// does not hold is not in the selection to skip, and a failed answer is
    /// refused rather than skipped.
    pub(crate) fn skip_reason(&self) -> Option<RungSkipReason> {
        match self {
            VectorRefusal::Unavailable { detail, .. } => {
                Some(RungSkipReason::unavailable(detail.clone()))
            }
            VectorRefusal::NotEnabled { .. } | VectorRefusal::Failed { .. } => None,
        }
    }
}

/// What the last config delivery left for one vault: the section reading it
/// was delivered, and the slot that reading opened, where it opened one.
///
/// One entry under one lock, so a reader looking both up in one lookup sees
/// a pair one delivery produced.
struct Delivery {
    section: EngineSection,
    slot: Option<Arc<EngineSlot>>,
}

/// What one delivery left for a vault, as `vault status` and `doctor` report
/// it: the section reading, and the report cell of the slot it opened, where
/// it opened one.
///
/// **An entry commits one of these in the gate hold that publishes its
/// fingerprints**, and a status reads the committed one rather than the
/// delivery standing in this set. A leg delivers its config ahead of that
/// publication, so a status taken between the two reports the section and
/// the engine the published fingerprints were served beside, never the new
/// section beside the old fingerprints. It holds the report cell and not the
/// slot, so what the entry commits keeps no engine open: a slot a delivery
/// replaced is retired, and the cell it leaves reads as that slot last stood.
#[derive(Clone, Debug)]
pub(crate) struct DeliveredEngine {
    section: EngineSection,
    report: Option<Arc<Mutex<SemanticStatus>>>,
}

impl DeliveredEngine {
    /// The section this delivery read, and the report its slot's last act
    /// left, or [`SemanticStatus::Off`] where it opened no slot. The slot's
    /// own lock is not taken, so this never waits behind a unit.
    pub(crate) fn reading(&self) -> (EngineSection, SemanticStatus) {
        let status = self
            .report
            .as_ref()
            .map_or(SemanticStatus::Off, |report| tolerant(report).clone());
        (self.section.clone(), status)
    }
}

/// The store lifetime a slot's delivery was committed beside, the feed
/// source minted with it, and whether the delivery is retired.
///
/// **A leaf lock.** The gate hold that commits a delivery takes it under the
/// map lock and never takes the slot lock, so a publication never waits for
/// a unit; a unit takes it under the slot lock for its currency check; and no
/// thread holds it across anything but its own bookkeeping.
#[derive(Default)]
struct Binding {
    /// Set when the delivery retires: a detach, a disable, a replacing
    /// delivery, host shutdown. A retired slot is never current again.
    retired: bool,
    /// Moved at every lifetime the slot is bound to, so a unit that read
    /// under one lifetime finds it is not current under the next.
    serial: u64,
    lifetime: Option<Lifetime>,
}

/// One store lifetime a slot's delivery is committed beside.
struct Lifetime {
    epoch: String,
    /// The delivery's feed connection over this lifetime. `None` while a unit
    /// has it out, which it does only inside one hold of the slot lock.
    feed: Option<FeedSource>,
}

/// The order a slot's lock is handed out in to searches and to the lane.
///
/// A search takes a ticket before it takes the slot lock, and its ticket is
/// served once it holds the lock, or returns or unwinds before reaching it.
/// The lane, before it takes the lock, records the last ticket issued and
/// waits until every ticket up to it is served; a search whose ticket was
/// issued after that waits, before it reaches the lock, until the lane holds
/// it. The lock itself promises no order among its waiters, so the first half
/// is what keeps a lane thread that releases it from taking it straight back
/// ahead of a waiting search, and the second is what keeps a stream of later
/// searches from barging ahead of the lane: a search waits behind at most one
/// hold of the lane's, and continuous search delays the lane only by the
/// searches already waiting when it came.
#[derive(Default)]
struct Tickets {
    state: Mutex<TicketState>,
    served: Condvar,
}

#[derive(Default)]
struct TicketState {
    issued: u64,
    waiting: BTreeSet<u64>,
    /// The last ticket issued when the lane came to the lock, while the lane
    /// is coming to it: a later ticket waits until the lane holds it.
    lane_after: Option<u64>,
}

/// One search's place in the slot's order, served on its way out whatever
/// that way is.
struct Ticket<'a> {
    tickets: &'a Tickets,
    number: u64,
    served: bool,
}

impl Tickets {
    fn issue(&self) -> Ticket<'_> {
        let mut state = tolerant(&self.state);
        state.issued += 1;
        let number = state.issued;
        state.waiting.insert(number);
        Ticket {
            tickets: self,
            number,
            served: false,
        }
    }

    /// Come to the lock for the lane: record the last ticket issued, so every
    /// later one waits for the lane, and answer it where a ticket up to it
    /// still waits, which is what the lane yields to.
    fn lane_comes(&self) -> Option<u64> {
        let mut state = tolerant(&self.state);
        let last = state.issued;
        state.lane_after = Some(last);
        state
            .waiting
            .first()
            .is_some_and(|&first| first <= last)
            .then_some(last)
    }

    /// Wait until every ticket up to `last` is served, running `waits` once
    /// where there is a ticket to wait for.
    fn wait_until_served(&self, last: u64, waits: impl FnOnce()) {
        let mut state = tolerant(&self.state);
        let mut waits = Some(waits);
        while state.waiting.first().is_some_and(|&first| first <= last) {
            if let Some(waits) = waits.take() {
                waits();
            }
            state = self
                .served
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The lane holds the lock: the searches that came after it may go.
    /// Answers whether a ticket issued before the lane came still waits, which
    /// is a hold taken ahead of a waiting search.
    fn lane_holds(&self) -> bool {
        let mut state = tolerant(&self.state);
        let ahead = state
            .lane_after
            .take()
            .is_some_and(|after| state.waiting.first().is_some_and(|&first| first <= after));
        drop(state);
        self.served.notify_all();
        ahead
    }

    /// Wait, before the lock, while the lane came to it ahead of `ticket`.
    fn wait_behind_the_lane(&self, ticket: u64) {
        let mut state = tolerant(&self.state);
        while state.lane_after.is_some_and(|after| ticket > after) {
            state = self
                .served
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Ticket<'_> {
    fn serve(&mut self) {
        if std::mem::replace(&mut self.served, true) {
            return;
        }
        tolerant(&self.tickets.state).waiting.remove(&self.number);
        self.tickets.served.notify_all();
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.serve();
    }
}

/// What a slot owes, kept so that no owe is lost to a unit that ran beside it.
///
/// **An owe is a generation, and a unit settles only the owes it saw.** A leg
/// records an owe without the slot lock, so it can land while a unit is in
/// any phase. A unit reads the owes recorded so far before its read phase
/// takes its snapshot ([`Owed::seen`]), and where it ends with nothing more
/// to do it settles those and no later one ([`Owed::settle`]): an owe a leg
/// records after that snapshot, over work the snapshot did not see, stays
/// owed. Every other way a unit ends — more owed, a refusal, damage, a page
/// discarded, an unwind — settles nothing, so the work stays owed by default.
struct Owed {
    recorded: AtomicU64,
    settled: AtomicU64,
}

impl Owed {
    fn new(owed: bool) -> Self {
        Owed {
            recorded: AtomicU64::new(u64::from(owed)),
            settled: AtomicU64::new(0),
        }
    }

    /// Record that the slot owes a unit.
    fn owe(&self) {
        self.recorded.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether an owe is recorded that no unit has settled. The settled count
    /// is read first, so an owe recorded before this call and not settled is
    /// never missed.
    fn owes(&self) -> bool {
        let settled = self.settled.load(Ordering::Acquire);
        self.recorded.load(Ordering::Acquire) > settled
    }

    /// The owes recorded so far: what a unit reads before its snapshot.
    fn seen(&self) -> u64 {
        self.recorded.load(Ordering::Acquire)
    }

    /// Settle every owe up to `seen`, leaving any recorded after it owed.
    fn settle(&self, seen: u64) {
        self.settled.fetch_max(seen, Ordering::AcqRel);
    }

    /// Settle every owe recorded so far: a slot that took itself out of
    /// service owes nothing until a delivery replaces it.
    fn settle_all(&self) {
        self.settle(self.seen());
    }
}

/// One vault's engine slot, and the report of it a status reads.
///
/// **The report is read without the slot's lock.** Every act that changes the
/// slot writes the report while it still holds the slot — a delivery as it
/// makes the slot, and a unit as each of its holds ends, however it ends — and
/// a status reads the report alone. What a status reads is therefore the slot
/// as the last hold left it: during a unit's embedding, the slot as its read
/// phase left it.
///
/// **The slot's identity is the delivery's.** A delivery that keeps a slot
/// keeps this allocation, and one that replaces it makes another and retires
/// this one, so a unit holding this slot finds it retired: a detach and a
/// re-attach under the same section and store deliver a new slot, and a
/// result taken for the old one is refused.
struct EngineSlot {
    slot: Mutex<Slot>,
    /// Shared with every [`DeliveredEngine`] an entry committed over this
    /// slot, which reads it and nothing else of the slot.
    report: Arc<Mutex<SemanticStatus>>,
    /// The configuration this slot was delivered, which an initialization
    /// opens the engine under.
    settings: Settings,
    /// Whether the slot owes a unit: the initialization of a preparing slot,
    /// or feed a leg may have committed past the engine's positions. Read
    /// without the slot's lock, so the scheduler's cheap check never waits
    /// behind a unit.
    owed: Owed,
    binding: Mutex<Binding>,
    tickets: Tickets,
    /// Holds of the slot lock the lane has taken, which is what a search's
    /// wait is counted in.
    lane_holds: AtomicU64,
    /// Whether the lane holds the slot lock now: the hold a search taking its
    /// ticket waits behind first.
    lane_holding: AtomicBool,
}

impl EngineSlot {
    fn new(slot: Slot, settings: Settings) -> Arc<Self> {
        let report = Arc::new(Mutex::new(read_slot(&slot)));
        let owed = Owed::new(matches!(slot, Slot::Preparing));
        Arc::new(EngineSlot {
            slot: Mutex::new(slot),
            report,
            settings,
            owed,
            binding: Mutex::new(Binding::default()),
            tickets: Tickets::default(),
            lane_holds: AtomicU64::new(0),
            lane_holding: AtomicBool::new(false),
        })
    }

    /// The report the last act that held the slot left.
    fn report(&self) -> SemanticStatus {
        tolerant(&self.report).clone()
    }

    /// The serial of the store lifetime this slot is current under, or `None`
    /// where its delivery is retired or committed beside no lifetime yet.
    fn current(&self) -> Option<u64> {
        let binding = tolerant(&self.binding);
        (!binding.retired && binding.lifetime.is_some()).then_some(binding.serial)
    }

    fn retired(&self) -> bool {
        tolerant(&self.binding).retired
    }

    /// Take the slot lock for the lane: after every search already waiting
    /// for it has held it.
    fn lane_lock(&self, engines: &SemanticEngines) -> Held<'_> {
        if let Some(last) = self.tickets.lane_comes()
            && !engines.lane_skips_its_yield()
        {
            self.tickets.wait_until_served(last, || {
                #[cfg(test)]
                engines.hooks.run_as_the_lane_yields();
            });
        }
        let guard = tolerant(&self.slot);
        self.lane_holds.fetch_add(1, Ordering::SeqCst);
        self.lane_holding.store(true, Ordering::SeqCst);
        if self.tickets.lane_holds() {
            engines.count(|reading| reading.lane_holds_ahead_of_a_waiting_search += 1);
        }
        Held {
            slot: guard,
            engine_slot: self,
        }
    }

    /// Take the slot lock for a search, behind at most the one hold of the
    /// lane's already under way or about to begin.
    ///
    /// What it waited behind is counted in lane holds: the one under way when
    /// it took its ticket, and any the lane began while it waited. The flag is
    /// read before the count, and the lane counts a hold before it raises the
    /// flag, so no hold is counted twice.
    fn search_lock(&self, engines: &SemanticEngines) -> MutexGuard<'_, Slot> {
        let mut ticket = self.tickets.issue();
        let under_way = u64::from(self.lane_holding.load(Ordering::SeqCst));
        let before = self.lane_holds.load(Ordering::SeqCst);
        #[cfg(test)]
        engines.hooks.run_after_a_ticket();
        self.tickets.wait_behind_the_lane(ticket.number);
        let guard = tolerant(&self.slot);
        ticket.serve();
        let waited = under_way + (self.lane_holds.load(Ordering::SeqCst) - before);
        engines.count(|reading| {
            reading.most_lane_holds_a_search_waited =
                reading.most_lane_holds_a_search_waited.max(waited);
        });
        VECTOR_RUNG_WAITED.with(|rung| rung.set(rung.get().map(|sum| sum + waited)));
        guard
    }

    /// Take the feed source out of the binding for one hold, where the slot
    /// is current under `serial`.
    fn take_feed(&self, serial: u64) -> Option<FeedSource> {
        let mut binding = tolerant(&self.binding);
        if binding.retired || binding.serial != serial {
            return None;
        }
        binding.lifetime.as_mut()?.feed.take()
    }

    /// Put `feed` back where the binding is still the lifetime it came out
    /// of, or hand it back to be closed outside every lock.
    fn return_feed(&self, serial: u64, feed: FeedSource) -> Option<FeedSource> {
        let mut binding = tolerant(&self.binding);
        if binding.retired || binding.serial != serial {
            return Some(feed);
        }
        match binding.lifetime.as_mut() {
            Some(lifetime) if lifetime.feed.is_none() => {
                lifetime.feed = Some(feed);
                None
            }
            _ => Some(feed),
        }
    }
}

/// One hold of the lane's of a slot, which writes the slot's report as the
/// hold ends — on
/// every path out of it, an unwind included, so a panic that abandoned the
/// engine is reported as the self-disabled state every later reader of the
/// slot meets. A retired slot's report is left as the slot last stood: no
/// reader of a current delivery reads it.
struct Held<'a> {
    slot: MutexGuard<'a, Slot>,
    engine_slot: &'a EngineSlot,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.engine_slot.lane_holding.store(false, Ordering::SeqCst);
        if !self.engine_slot.retired() {
            *tolerant(&self.engine_slot.report) = read_slot(&self.slot);
        }
    }
}

/// A feed source out of its slot's binding for one hold of the slot lock,
/// put back on every way out of that hold.
///
/// **An unwind inside the read phase leaves the feed connection with the
/// engine**, as it leaves the engine in its slot: the guard returns the
/// source to the binding as the stack unwinds, so the next unit reads the
/// feed again. A source the binding no longer wants — its delivery retired
/// or its lifetime replaced while it was out — goes to the displaced set on
/// an unwind, which the next unit or detach closes outside every lock; on
/// the ordinary path [`FeedOut::give_back`] answers it for the caller to
/// close once the hold ends.
struct FeedOut<'a> {
    engines: &'a SemanticEngines,
    slot: &'a EngineSlot,
    serial: u64,
    feed: Option<FeedSource>,
}

impl FeedOut<'_> {
    fn source(&mut self) -> &mut FeedSource {
        self.feed
            .as_mut()
            .expect("a feed out of its binding until it is given back")
    }

    /// Put the source back, or answer it to be closed outside every lock.
    fn give_back(mut self) -> Option<FeedSource> {
        let feed = self.feed.take()?;
        self.slot.return_feed(self.serial, feed)
    }
}

impl Drop for FeedOut<'_> {
    fn drop(&mut self) {
        if let Some(feed) = self.feed.take()
            && let Some(closing) = self.slot.return_feed(self.serial, feed)
        {
            tolerant(&self.engines.displaced).push(closing);
        }
    }
}

/// What the host's semantic units have done, counted since the set was made.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SemanticReading {
    /// Background units that ran: initializations and drain steps.
    pub units: u64,
    /// Embedded pages committed to a sidecar.
    pub pages_committed: u64,
    /// Embedded pages discarded because their delivery or store lifetime
    /// retired while they were embedded.
    pub pages_discarded: u64,
    /// Initializations that installed an engine, or the self-disabled state
    /// of one whose sidecar would not open.
    pub initializations_installed: u64,
    /// Initializations refused because their delivery or store lifetime was
    /// no longer current.
    pub initializations_refused: u64,
    /// The most holds of a slot lock the lane began while one search waited
    /// for that lock.
    pub most_lane_holds_a_search_waited: u64,
    /// Holds of a slot lock the lane took while a search that took its ticket
    /// before the lane came to the lock had not yet held it.
    pub lane_holds_ahead_of_a_waiting_search: u64,
    /// The most lane holds one search's vector rung waited behind, across
    /// every hold of the slot lock the rung took ([`SemanticEngines::vector_rung`]).
    pub most_lane_holds_a_vector_rung_waited: u64,
}

thread_local! {
    /// The lane holds the vector rung running on this thread has waited
    /// behind so far, or `None` where no rung is running on it.
    static VECTOR_RUNG_WAITED: Cell<Option<u64>> = const { Cell::new(None) };
}

/// The host's set of semantic engines, one delivery per attached vault and a
/// slot per vault whose delivery asked for an engine.
pub struct SemanticEngines {
    dirs: ConfigDirs,
    vaults: Mutex<BTreeMap<VaultName, Delivery>>,
    /// Feed sources a publication displaced without a retirement, closed by
    /// the next unit or detach outside every lock rather than under the gate
    /// that displaced them.
    displaced: Mutex<Vec<FeedSource>>,
    reading: Mutex<SemanticReading>,
    /// What a case arranged to run inside a unit's holds and phases, and as a
    /// delivery returns.
    #[cfg(test)]
    hooks: tests::Hooks,
}

/// A lock that outlives the panic that poisoned it: the state under it is
/// judged by its readers, not abandoned with the unwinding thread.
fn tolerant<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `engine`'s `limit` nearest paths to `text` among those `admits`, with the
/// reading they were taken under, sampled in the caller's hold of its slot.
fn answer_nearest(
    engine: &Engine,
    text: &str,
    limit: usize,
    admits: impl Fn(&str) -> bool,
) -> Result<SemanticAnswer, SemanticRefusal> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_store::profiling::span("semantic.nearest_search");
    let nearest =
        engine
            .nearest_among(text, limit, admits)
            .map_err(|error| SemanticRefusal::Failed {
                detail: engine_refusal_told(&error),
            })?;
    Ok(SemanticAnswer {
        neighbors: nearest.neighbors,
        model: engine.model().clone(),
        sidecar: engine.revision(),
        watermarks: engine.watermarks().clone(),
        read_through: engine.read_through().clone(),
        work: nearest.work,
    })
}

/// `engine`'s `limit` nearest paths to `text` among `paths`, sought by primary
/// key on `document_vectors`, with the reading they were taken under.
fn answer_nearest_paths(
    engine: &Engine,
    text: &str,
    limit: usize,
    paths: &[&str],
) -> Result<SemanticAnswer, SemanticRefusal> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_store::profiling::span("semantic.nearest_search");
    let nearest = engine
        .nearest_among_paths(text, limit, paths)
        .map_err(|error| SemanticRefusal::Failed {
            detail: engine_refusal_told(&error),
        })?;
    Ok(SemanticAnswer {
        neighbors: nearest.neighbors,
        model: engine.model().clone(),
        sidecar: engine.revision(),
        watermarks: engine.watermarks().clone(),
        read_through: engine.read_through().clone(),
        work: nearest.work,
    })
}

/// What `slot` is doing, as a status read reports it.
fn read_slot(slot: &Slot) -> SemanticStatus {
    match slot {
        Slot::Preparing => SemanticStatus::Preparing,
        Slot::Running {
            engine: Some(engine),
            last_drain_error,
        } => SemanticStatus::On {
            last_drain_error: last_drain_error.clone(),
            sidecar: engine.revision(),
            watermarks: engine.watermarks().clone(),
            read_through: engine.read_through().clone(),
            coverage: engine.coverage(),
        },
        Slot::Running { engine: None, .. } => SemanticStatus::SelfDisabled {
            detail: ABANDONED.to_string(),
        },
        Slot::SelfDisabled { detail } => SemanticStatus::SelfDisabled {
            detail: detail.clone(),
        },
    }
}

/// A vault's engine slot as `vault status` and `doctor` report it, judged
/// against `store`: the lane-1 reading the vault's entry recorded where its
/// last leg's lane-1 work committed, where that leg owed the engine its work.
///
/// A standing engine's freshness is [`freshness`] — the judgment a search's
/// vector rung reports against its own snapshot's reading — of its watermarks
/// against `store`: the worse of the two feeds' lags, and rescanning where a
/// watermark names another store lifetime or a feed has none. It is `None`
/// where no feed has recorded a watermark or no store reading is recorded,
/// which is the wire's own reading of an engine that has reported nothing to
/// judge. Its coverage is the engine's own count, carried as the last hold of
/// the slot left it and judged against nothing: it describes the store state
/// that hold's unit read, or the one it last counted whole while a count
/// catches up, and is `None` until a unit has counted whole. The match
/// carries no wildcard, so a status minted without a report does not compile.
pub(crate) fn engine_status(status: SemanticStatus, store: Option<&StoreReading>) -> EngineStatus {
    match status {
        SemanticStatus::Off => EngineStatus::off(),
        SemanticStatus::Preparing => EngineStatus::preparing(),
        SemanticStatus::On {
            last_drain_error,
            watermarks,
            read_through,
            coverage,
            sidecar: _,
        } => {
            let recorded = watermarks.documents.is_some() || watermarks.tombstones.is_some();
            let freshness = store
                .filter(|_| recorded)
                .map(|store| freshness(&watermarks, &read_through, store));
            let coverage =
                coverage.map(|counted| EmbeddingCoverage::new(counted.embedded, counted.total));
            EngineStatus::on(last_drain_error, freshness, coverage)
        }
        SemanticStatus::SelfDisabled { detail } => EngineStatus::self_disabled(detail),
    }
}

impl SemanticEngines {
    pub fn new(dirs: ConfigDirs) -> Arc<Self> {
        Arc::new(SemanticEngines {
            dirs,
            vaults: Mutex::new(BTreeMap::new()),
            displaced: Mutex::new(Vec::new()),
            reading: Mutex::new(SemanticReading::default()),
            #[cfg(test)]
            hooks: tests::Hooks::default(),
        })
    }

    /// One vault's engine state, as its slot's report holds it.
    pub fn status(&self, vault: &VaultName) -> SemanticStatus {
        self.slot(vault)
            .map_or(SemanticStatus::Off, |slot| slot.report())
    }

    /// What this set's units have done.
    pub fn reading(&self) -> SemanticReading {
        *tolerant(&self.reading)
    }

    fn count(&self, counted: impl FnOnce(&mut SemanticReading)) {
        counted(&mut tolerant(&self.reading));
    }

    /// Whether a case arranged for the lane to take a slot lock without
    /// yielding to the searches waiting for it: the fault the count of lane
    /// holds taken ahead of a waiting search is kept to catch.
    fn lane_skips_its_yield(&self) -> bool {
        #[cfg(test)]
        {
            self.hooks.lane_skips_its_yield()
        }
        #[cfg(not(test))]
        {
            false
        }
    }

    /// Run one search's vector rung, `rung`, on this thread, and count the
    /// lane holds every hold of a slot lock it takes waits behind: a rung
    /// waits behind at most one, which
    /// [`SemanticReading::most_lane_holds_a_vector_rung_waited`] records.
    pub(crate) fn vector_rung<T>(&self, rung: impl FnOnce() -> T) -> T {
        let outer = VECTOR_RUNG_WAITED.with(|waited| waited.replace(Some(0)));
        let answered = rung();
        let waited = VECTOR_RUNG_WAITED
            .with(|waited| waited.replace(outer))
            .unwrap_or(0);
        self.count(|reading| {
            reading.most_lane_holds_a_vector_rung_waited =
                reading.most_lane_holds_a_vector_rung_waited.max(waited);
        });
        answered
    }

    /// The section reading the last config delivery handed `vault`, or `None`
    /// where no delivery stands for it — the vault is not attached, or was
    /// detached since.
    pub fn section(&self, vault: &VaultName) -> Option<EngineSection> {
        tolerant(&self.vaults)
            .get(vault)
            .map(|delivery| delivery.section.clone())
    }

    /// Commit the delivery standing for `vault` as published beside `store`,
    /// with the feed source minted from it, and answer what it left for its
    /// entry to commit as what a status reports, or `None` where no delivery
    /// stands.
    ///
    /// **This is the publication an owed initialization waits for.** It is
    /// called in the gate hold that publishes a leg's declaration, so the
    /// section, the slot's report cell and the store lifetime the entry
    /// committed are one instant, and the units that follow run for this
    /// delivery over this store lifetime alone. A slot already bound to this
    /// lifetime keeps the feed connection it holds, and the minted one, never
    /// opened, is let go. It takes the map lock and the slot's binding, never
    /// the slot lock, so it never waits for a unit, and does no I/O.
    pub(crate) fn publish_delivery(
        &self,
        vault: &VaultName,
        store: Option<&StoreReading>,
        feed: Option<FeedSource>,
    ) -> Option<DeliveredEngine> {
        let vaults = tolerant(&self.vaults);
        let delivery = vaults.get(vault)?;
        if let (Some(slot), Some(store), Some(feed)) = (&delivery.slot, store, feed)
            && feed.epoch() == store.epoch()
        {
            let mut binding = tolerant(&slot.binding);
            let bound = binding
                .lifetime
                .as_ref()
                .is_some_and(|lifetime| lifetime.epoch == store.epoch());
            if !binding.retired && !bound {
                binding.serial += 1;
                let displaced = binding.lifetime.replace(Lifetime {
                    epoch: store.epoch().to_string(),
                    feed: Some(feed),
                });
                if let Some(feed) = displaced.and_then(|lifetime| lifetime.feed) {
                    tolerant(&self.displaced).push(feed);
                }
            }
        }
        Some(DeliveredEngine {
            section: delivery.section.clone(),
            report: delivery.slot.as_ref().map(|slot| Arc::clone(&slot.report)),
        })
    }

    /// The `limit` nearest paths to `text` in `vault` with the reading they
    /// were taken under, or the typed refusal.
    ///
    /// [`SemanticEngines::nearest_among`] over every row the engine holds.
    pub fn nearest(
        &self,
        vault: &VaultName,
        text: &str,
        limit: usize,
    ) -> Result<SemanticAnswer, SemanticRefusal> {
        self.nearest_among(vault, text, limit, |_| true)
    }

    /// The `limit` nearest paths to `text` among those `admits`, in `vault`,
    /// with the reading they were taken under, or the typed refusal.
    ///
    /// Answers whenever a slot stands: the slot is this capability's gate, and
    /// a caller composing it over a vault's store — the `search` verb, through
    /// the read seam — gates it by that vault's trust label itself. Runs on the
    /// caller's thread against the engine and its sidecar alone — never the
    /// vault's store — and takes the slot's lock behind at most one hold of
    /// the lane's, holding it across the rows and the reading
    /// alike. The scan holds at most `limit` scored rows
    /// ([`Engine::nearest_among`]).
    pub fn nearest_among(
        &self,
        vault: &VaultName,
        text: &str,
        limit: usize,
        admits: impl Fn(&str) -> bool,
    ) -> Result<SemanticAnswer, SemanticRefusal> {
        self.with_engine(vault, |engine| answer_nearest(engine, text, limit, admits))
    }

    /// The `limit` nearest paths to `text` among `paths`, sought by primary
    /// key on `document_vectors` ([`Engine::nearest_among_paths`]).
    pub(crate) fn nearest_among_paths(
        &self,
        vault: &VaultName,
        text: &str,
        limit: usize,
        paths: &[&str],
    ) -> Result<SemanticAnswer, SemanticRefusal> {
        self.with_engine(vault, |engine| {
            answer_nearest_paths(engine, text, limit, paths)
        })
    }

    /// The nearest paths to `text` in `vault`, restricted as `restrict`
    /// decides from the engine's own watermarks and read-through generations,
    /// with the restriction and the
    /// reading they were taken under; or `restrict`'s own refusal, or the
    /// typed refusal that no engine answers.
    ///
    /// **One hold of the slot lock**: the watermarks the restriction is drawn
    /// from and the scan it bounds are one sample of the slot, so a search's
    /// vector rung waits behind at most one hold of the lane's. `restrict`
    /// runs only where an engine stands, so a refused rung draws no
    /// restriction; it answers how many rows the scan holds and what the scan
    /// scores a path by, through `admits`.
    pub(crate) fn nearest_restricted<R, E>(
        &self,
        vault: &VaultName,
        text: &str,
        restrict: impl FnOnce(&Watermarks, &ReadThroughs) -> Result<(usize, R), E>,
        admits: impl Fn(&R, &str) -> bool,
    ) -> Result<Result<(SemanticAnswer, R), E>, SemanticRefusal> {
        self.with_engine(vault, |engine| {
            let (limit, restriction) = match restrict(engine.watermarks(), engine.read_through()) {
                Ok(restricted) => restricted,
                Err(refused) => return Ok(Err(refused)),
            };
            let answer = answer_nearest(engine, text, limit, |path| admits(&restriction, path))?;
            Ok(Ok((answer, restriction)))
        })
    }

    /// Whether an engine stands for `vault` here and now and, where one does,
    /// how far it had drained each feed; or the refusal a nearest answer would
    /// meet instead, read through the lookup a nearest answer takes. A reading
    /// and not a reservation: an early hold reads it in place of the rung it
    /// does not sample, and a rung that answers samples the slot once, in
    /// [`SemanticEngines::nearest_restricted`].
    pub(crate) fn standing(&self, vault: &VaultName) -> Result<Watermarks, SemanticRefusal> {
        self.with_engine(vault, |engine| Ok(engine.watermarks().clone()))
    }

    /// Run `answer` against `vault`'s running engine under the slot's lock, or
    /// answer the refusal that no engine runs.
    fn with_engine<T>(
        &self,
        vault: &VaultName,
        answer: impl FnOnce(&Engine) -> Result<T, SemanticRefusal>,
    ) -> Result<T, SemanticRefusal> {
        // The slot and, where none stands, the section the refusal carries are
        // read under one map lock, so they are one delivery's.
        let slot = match tolerant(&self.vaults).get(vault) {
            None => return Err(SemanticRefusal::NoEngine { section: None }),
            Some(Delivery {
                section,
                slot: None,
            }) => {
                return Err(SemanticRefusal::NoEngine {
                    section: Some(section.clone()),
                });
            }
            Some(Delivery {
                slot: Some(slot), ..
            }) => Arc::clone(slot),
        };
        let held = slot.search_lock(self);
        let answered = match &*held {
            Slot::Preparing => Err(SemanticRefusal::Preparing),
            Slot::Running {
                engine: Some(engine),
                ..
            } => answer(engine),
            Slot::Running { engine: None, .. } => Err(SemanticRefusal::SelfDisabled {
                detail: ABANDONED.to_string(),
            }),
            Slot::SelfDisabled { detail } => Err(SemanticRefusal::SelfDisabled {
                detail: detail.clone(),
            }),
        };
        drop(held);
        #[cfg(test)]
        self.hooks.run_after_a_search_hold();
        answered
    }

    /// Record that a leg holding `vault`'s attachment may have committed
    /// lane-1 work the engine has not drained: the slot owes a unit. No
    /// semantic work runs here — the unit follows on the background lane,
    /// which the leg's wake starts.
    pub(crate) fn owe(&self, vault: &VaultName) {
        if let Some(slot) = self.slot(vault) {
            slot.owed.owe();
        }
    }

    /// Whether `vault`'s slot owes a unit that may run now: its delivery is
    /// committed beside a store lifetime and not retired, and it owes
    /// initialization or feed. Cheap and nonblocking — the map lock and the
    /// slot's binding, never the slot's own lock.
    pub(crate) fn owes_work(&self, vault: &VaultName) -> bool {
        #[cfg(test)]
        if self.hooks.owed_work_held() {
            return false;
        }
        tolerant(&self.vaults).get(vault).is_some_and(|delivery| {
            delivery
                .slot
                .as_ref()
                .is_some_and(|slot| slot.owed.owes() && slot.current().is_some())
        })
    }

    /// How far `vault`'s engine has read the death feed of the store epoch
    /// `store_epoch`, as one death-prune unit is handed it: the
    /// lower of its two readers' read-through generations, read from the
    /// report the slot's last hold left, never from the sidecar.
    ///
    /// `None` only where the vault's configuration turns the engine off — its
    /// section is absent or states it off — so no reader of the death feed
    /// stands for the vault. Every other engine counts as a reader, and one
    /// that has recorded nothing in the epoch has read nothing in it: an
    /// engine still preparing, self-disabled, or whose section could not be
    /// read, and a vault whose delivery is missing for a moment, each answer
    /// [`ReadThrough::Nothing`]. A report one hold old usually answers lower
    /// than the engine stands, which only keeps more deaths. It can answer
    /// higher while a hold that rebuilds the sidecar runs, until the hold's
    /// `Held::drop` publishes the fresh report. That is harmless: a fresh
    /// sidecar needs no death committed before its first page, and a death
    /// past the bound raises the floor, which the rebuilt engine then reads
    /// against its own first page.
    ///
    /// The map lock, then the report's leaf lock: the order a publication
    /// takes them in under the entry gate, so this is read under the gate
    /// too, and never waits behind a unit.
    pub(crate) fn read_through(&self, vault: &VaultName, store_epoch: &str) -> Option<ReadThrough> {
        let vaults = tolerant(&self.vaults);
        let Some(delivery) = vaults.get(vault) else {
            return Some(ReadThrough::Nothing);
        };
        match &delivery.section {
            EngineSection::Absent {} | EngineSection::Disabled {} => return None,
            _ => {}
        }
        let report = delivery.slot.as_ref().map(|slot| slot.report());
        Some(match report {
            Some(SemanticStatus::On { read_through, .. }) => {
                match read_through.lower_in(store_epoch) {
                    Some(generation) => ReadThrough::Through(generation),
                    None => ReadThrough::Nothing,
                }
            }
            _ => ReadThrough::Nothing,
        })
    }

    /// Run one background unit of `vault`'s owed semantic work, on a lane
    /// thread, holding no claim, no attachment and no entry gate.
    ///
    /// The unit is the initialization of a preparing slot — its model setup
    /// holding no lock, then the sidecar open or creation and its inspection
    /// or rebuild under the slot lock — or one step of a running engine's
    /// drain over the delivery's feed connection, in three phases:
    ///
    /// 1. under the slot lock, check that the delivery and its store lifetime
    ///    are current, and read one page in one snapshot of the feed — the
    ///    feed rows, their triage against the sidecar and the bodies to embed;
    ///    a reconcile or tombstone page, or a document page with nothing to
    ///    embed, commits here whole;
    /// 2. holding no lock, embed those bodies;
    /// 3. under the slot lock again, check currency once more and commit the
    ///    page and its cursor, or discard it where the delivery or store
    ///    lifetime retired meanwhile.
    ///
    /// Engine trouble never fails a leg: a drain failure is retained on the
    /// slot, an open failure leaves it self-disabled, and sidecar damage
    /// resolves by the engine's rebuild floor. Damage the feed read met in
    /// the store is answered to the lane, which hands it to the entry's
    /// damage judgment; an environmental refusal of the feed leaves the work
    /// owed.
    pub(crate) fn unit(&self, vault: &VaultName) -> BackgroundUnit {
        self.close_displaced();
        let Some(engine_slot) = self.slot(vault) else {
            return BackgroundUnit::NothingOwed;
        };
        if !engine_slot.owed.owes() {
            return BackgroundUnit::NothingOwed;
        }
        let Some(serial) = engine_slot.current() else {
            return BackgroundUnit::NothingOwed;
        };
        let mut held = engine_slot.lane_lock(self);
        match &mut *held.slot {
            Slot::Preparing => {
                drop(held);
                self.count(|reading| reading.units += 1);
                self.initialize(vault, &engine_slot, serial)
            }
            Slot::Running {
                engine: Some(_), ..
            } => {
                self.count(|reading| reading.units += 1);
                self.drain_step(held, serial)
            }
            slot @ Slot::Running { engine: None, .. } => {
                *slot = Slot::SelfDisabled {
                    detail: ABANDONED.to_string(),
                };
                engine_slot.owed.settle_all();
                BackgroundUnit::NothingOwed
            }
            Slot::SelfDisabled { .. } => {
                engine_slot.owed.settle_all();
                BackgroundUnit::NothingOwed
            }
        }
    }

    /// Set up the model holding no lock, then open the sidecar under the slot
    /// lock where the slot is still current under `serial` and preparing, and
    /// install what the open produced.
    ///
    /// **An initialization installs only while its delivery and store
    /// lifetime are current**: the slot is still the vault's — a disable, a
    /// replacing delivery, a detach and a re-attach each retire it — and its
    /// binding is the lifetime the unit read. A refused initialization opens
    /// nothing, and what its model setup made is let go after the slot lock.
    fn initialize(
        &self,
        vault: &VaultName,
        engine_slot: &EngineSlot,
        serial: u64,
    ) -> BackgroundUnit {
        // The slot was delivered enabling settings, and the stub is the one
        // embedder this composition opens an engine with. A model setup that
        // refuses opens nothing, so the sidecar stands as it was: what a
        // regeneration that failed before it began leaves behind.
        let setup: Result<Arc<dyn norn_embed::Embedder>, String> =
            Ok(Arc::new(StubEmbedder::new()));
        #[cfg(test)]
        let setup = setup.and_then(|embedder| match self.hooks.model_setup_refusal() {
            Some(detail) => Err(detail),
            None => Ok(embedder),
        });
        #[cfg(test)]
        self.hooks.run_before_install();
        let sidecar = self.dirs.derived_dir(vault).join(SIDECAR_FILE);
        let installed = {
            let mut held = engine_slot.lane_lock(self);
            let current =
                engine_slot.current() == Some(serial) && matches!(&*held.slot, Slot::Preparing);
            if current {
                *held.slot = match setup.map(|embedder| Engine::open(&sidecar, embedder)) {
                    Ok(Ok(engine)) => Slot::Running {
                        engine: Some(Box::new(engine)),
                        last_drain_error: None,
                    },
                    Ok(Err(error)) => Slot::SelfDisabled {
                        detail: format!(
                            "the sidecar did not open: {}",
                            engine_refusal_told(&error)
                        ),
                    },
                    Err(detail) => Slot::SelfDisabled {
                        detail: format!(
                            "the embedding model could not be set up, so the sidecar was left \
                             as it stands: {detail}"
                        ),
                    },
                };
                // A running engine owes the drain that converges it, which
                // the preparing slot's owe still records; an engine that did
                // not open owes nothing until a delivery.
                if matches!(&*held.slot, Slot::SelfDisabled { .. }) {
                    engine_slot.owed.settle_all();
                }
            }
            current
        };
        self.count(|reading| {
            if installed {
                reading.initializations_installed += 1;
            } else {
                reading.initializations_refused += 1;
            }
        });
        BackgroundUnit::Ran {
            owed: installed && engine_slot.owed.owes(),
        }
    }

    /// One step of a running engine, in the three phases
    /// [`SemanticEngines::unit`] states, its read phase run in `held`, the
    /// hold `unit` took.
    ///
    /// The owes the step answers for are those recorded before its read
    /// phase takes its snapshot, and it settles them only where it ends with
    /// nothing more owed ([`Owed`]).
    fn drain_step(&self, mut held: Held<'_>, serial: u64) -> BackgroundUnit {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_store::profiling::span("semantic.drain_step");
        let engine_slot = held.engine_slot;
        #[cfg(test)]
        self.hooks.run_inside_drain();
        // The binding moved on since `unit` read it: a later unit runs for
        // the lifetime that replaced it, or the delivery retired.
        let Some(feed) = engine_slot.take_feed(serial) else {
            return BackgroundUnit::Ran { owed: false };
        };
        let mut feed = FeedOut {
            engines: self,
            slot: engine_slot,
            serial,
            feed: Some(feed),
        };
        let epoch = feed.source().epoch().to_string();
        let seen = engine_slot.owed.seen();
        #[cfg(test)]
        self.hooks.run_with_the_feed_out();
        let step = match &mut *held.slot {
            Slot::Running {
                engine: Some(running),
                ..
            } => match feed.source().page() {
                Ok(mut page) => running.step(&mut page),
                Err(refused) => Err(EngineError::Store(refused)),
            },
            _ => Ok(DrainStep::Done(norn_semantic::DrainReport::default())),
        };
        #[cfg(test)]
        let step = if self.hooks.fail_next_step.swap(false, Ordering::SeqCst) {
            Err(EngineError::WrongWidth {
                path: "docs/alpha.md".to_string(),
                promised: 2,
                produced: 1,
            })
        } else {
            step
        };
        let closing = feed.give_back();
        #[cfg(test)]
        self.hooks.run_after_page_read();
        let pending = match step {
            Ok(DrainStep::Embed(pending)) => pending,
            Ok(DrainStep::Done(report)) => {
                let ended = self.ended(&mut held.slot, engine_slot, Ok(report.owed), &epoch, seen);
                drop(held);
                drop(closing);
                return ended;
            }
            Err(error) => {
                let ended = self.ended(&mut held.slot, engine_slot, Err(error), &epoch, seen);
                drop(held);
                drop(closing);
                return ended;
            }
        };
        drop(held);
        drop(closing);

        // Holding no lock: no search, publication or retirement waits for it.
        #[cfg(test)]
        self.hooks.run_inside_embedding();
        let embedded = {
            #[cfg(feature = "induced-failure")]
            let _embed = norn_store::profiling::span("semantic.embed");
            pending.embed()
        };

        let mut held = engine_slot.lane_lock(self);
        let current = engine_slot.current() == Some(serial);
        let Slot::Running {
            engine: Some(running),
            ..
        } = &mut *held.slot
        else {
            self.count(|reading| reading.pages_discarded += 1);
            return BackgroundUnit::Ran { owed: false };
        };
        if !current {
            // Retired while it embedded: the page commits nothing, and
            // settles nothing, so a lifetime that replaced it is still owed.
            self.count(|reading| reading.pages_discarded += 1);
            return BackgroundUnit::Ran { owed: false };
        }
        let committed = embedded.and_then(|page| running.commit(page));
        if committed.is_ok() {
            self.count(|reading| reading.pages_committed += 1);
        }
        let owed = committed.map(|report| report.owed);
        self.ended(&mut held.slot, engine_slot, owed, &epoch, seen)
    }

    /// Record how a step ended on the slot it holds, and answer it to the
    /// lane: whether more is owed, or the refusal or damage it met. `seen`
    /// is the owes the step's snapshot answers for, which only a step that
    /// leaves nothing more owed, or one that failed, settles.
    fn ended(
        &self,
        slot: &mut Slot,
        engine_slot: &EngineSlot,
        ended: Result<bool, EngineError>,
        epoch: &str,
        seen: u64,
    ) -> BackgroundUnit {
        let Slot::Running {
            engine,
            last_drain_error,
        } = slot
        else {
            return BackgroundUnit::Ran { owed: false };
        };
        let answer = match ended {
            Ok(more) => {
                *last_drain_error = None;
                if !more {
                    engine_slot.owed.settle(seen);
                }
                BackgroundUnit::Ran {
                    owed: engine_slot.owed.owes(),
                }
            }
            Err(error) if error.sidecar_damage().is_some() => {
                let taken = engine.take().expect("the engine this step ran on");
                match taken.discard_and_reopen() {
                    Ok(rebuilt) => {
                        *engine = Some(Box::new(rebuilt));
                        *last_drain_error = None;
                        // The rebuilt sidecar's reset cursors are the next
                        // unit's to drain: nothing is settled.
                        BackgroundUnit::Ran { owed: true }
                    }
                    Err(failed) => {
                        *slot = Slot::SelfDisabled {
                            detail: format!(
                                "the sidecar was damaged ({}) and its rebuild failed: {}",
                                engine_refusal_told(&error),
                                engine_refusal_told(&failed)
                            ),
                        };
                        engine_slot.owed.settle_all();
                        BackgroundUnit::Ran { owed: false }
                    }
                }
            }
            Err(EngineError::Store(error)) => {
                *last_drain_error = Some(crate::refusal::store_refusal_told(&error));
                match error.damage() {
                    // Not the engine's to heal: the entry judges it, for the
                    // lifetime this step read.
                    Some(_) => BackgroundUnit::StoreDamaged {
                        epoch: epoch.to_string(),
                        detail: crate::refusal::store_refusal_told(&error),
                    },
                    // The environment refused the read: nothing is settled,
                    // so the work stays owed.
                    None => BackgroundUnit::Refused,
                }
            }
            // A failed step settles what it saw: the rows it did not write
            // are still owed by the cursor, and a retry on every turn would
            // only repeat the refusal. An owe a leg recorded after its
            // snapshot is the next leg's commit, and is still owed.
            Err(error) => {
                *last_drain_error = Some(engine_refusal_told(&error));
                engine_slot.owed.settle(seen);
                BackgroundUnit::Ran {
                    owed: engine_slot.owed.owes(),
                }
            }
        };
        #[cfg(test)]
        self.hooks.run_as_drain_ends();
        answer
    }

    /// Close the feed sources a publication displaced, holding no lock.
    fn close_displaced(&self) {
        let displaced = std::mem::take(&mut *tolerant(&self.displaced));
        drop(displaced);
    }

    /// Give the vault's engine back with the rest of its entry's resources.
    ///
    /// Called from the lifecycle's detach, so an idled-out or deregistered
    /// vault holds no open sidecar or feed connection and answers nothing. The
    /// sidecar file is retained state: the next delivery adopts it, cursors
    /// intact.
    ///
    /// **The delivery retires before this returns** ([`Self::retire`]), so the
    /// caller releases the maintainer lock only after no sidecar commit of
    /// this host can follow. It waits for at most one hold of the slot lock
    /// by a unit in flight, never for an embedding or a model setup.
    pub(crate) fn detach(&self, vault: &VaultName) {
        let detached = tolerant(&self.vaults).remove(vault);
        if let Some(slot) = detached.and_then(|delivery| delivery.slot) {
            Self::retire(&slot, Retiring::Delivery);
        }
        self.close_displaced();
    }

    /// Retire `vault`'s delivery in place, leaving its map entry for
    /// [`Self::detach`] to remove: the retirement an attachment lost to an
    /// unwinding stack makes before its maintainer lock goes back.
    pub(crate) fn retire_delivery(&self, vault: &VaultName) {
        if let Some(slot) = self.slot(vault) {
            Self::retire(&slot, Retiring::Delivery);
        }
        self.close_displaced();
    }

    /// Retire the store lifetime `vault`'s delivery is committed beside, ahead
    /// of a rebuild's discard of the store: the feed connection and the
    /// engine close, and the slot prepares again for the lifetime the
    /// rebuild's publication commits. Waits as [`Self::detach`] does.
    pub(crate) fn retire_store(&self, vault: &VaultName) {
        if let Some(slot) = self.slot(vault) {
            Self::retire(&slot, Retiring::StoreLifetime);
        }
        self.close_displaced();
    }

    /// Retire every delivery, at host shutdown: a unit in flight finishes the
    /// phase it is in and commits nothing after it.
    pub(crate) fn retire_all(&self) {
        let slots: Vec<Arc<EngineSlot>> = tolerant(&self.vaults)
            .values()
            .filter_map(|delivery| delivery.slot.clone())
            .collect();
        for slot in slots {
            Self::retire(&slot, Retiring::Delivery);
        }
        self.close_displaced();
    }

    /// Retire `slot`'s delivery or its store lifetime: under the slot lock,
    /// mark it and take out the engine and the feed connection; then release
    /// the lock and close both.
    fn retire(slot: &EngineSlot, retiring: Retiring) {
        let (engine, feed) = {
            let mut held = tolerant(&slot.slot);
            let feed = {
                let mut binding = tolerant(&slot.binding);
                if retiring == Retiring::Delivery {
                    binding.retired = true;
                }
                binding.lifetime.take()
            };
            let engine = match &mut *held {
                Slot::Running { engine, .. } => {
                    let engine = engine.take();
                    *held = Slot::Preparing;
                    engine
                }
                Slot::Preparing | Slot::SelfDisabled { .. } => None,
            };
            if retiring == Retiring::StoreLifetime {
                *tolerant(&slot.report) = read_slot(&held);
                if matches!(&*held, Slot::Preparing) {
                    slot.owed.owe();
                }
            }
            (engine, feed)
        };
        drop(engine);
        drop(feed);
    }

    fn slot(&self, vault: &VaultName) -> Option<Arc<EngineSlot>> {
        tolerant(&self.vaults)
            .get(vault)
            .and_then(|delivery| delivery.slot.clone())
    }

    /// Record what a delivery left for `vault`.
    ///
    /// The slot it replaces is retired once the map lock is released, so a
    /// sidecar connection the replaced slot closes is never closed under that
    /// lock.
    ///
    /// A new delivery is bound to no store lifetime until the entry's next
    /// publishing gate hold commits it.
    fn deliver(&self, vault: &VaultName, section: EngineSection, slot: Option<Arc<EngineSlot>>) {
        let kept = slot.clone();
        let replaced = tolerant(&self.vaults).insert(vault.clone(), Delivery { section, slot });
        if let Some(replaced) = replaced.and_then(|delivery| delivery.slot)
            && !kept
                .as_ref()
                .is_some_and(|kept| Arc::ptr_eq(kept, &replaced))
        {
            Self::retire(&replaced, Retiring::Delivery);
        }
    }
}

/// What a retirement retires.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Retiring {
    /// The delivery itself: the slot is never current again.
    Delivery,
    /// The store lifetime the delivery is committed beside: the slot prepares
    /// again for the next.
    StoreLifetime,
}

impl EngineConfigReceiver for SemanticEngines {
    fn name(&self) -> &str {
        SEMANTIC_ENGINE
    }

    /// Delivery validates the section and records what it asks for; it
    /// opens nothing.
    ///
    /// A running engine re-delivered the configuration it runs under is kept
    /// as it stands — its sidecar, cursors and diagnostics are retained
    /// state, and re-opening them would say a reload changed something it did
    /// not — and so is a slot still preparing under that configuration. An
    /// enabling section otherwise leaves a preparing slot, whose sidecar open
    /// and model setup run on the background lane after the publication that
    /// commits it (`SemanticEngines::unit`). A refused or self-disabled slot
    /// is re-attempted from scratch, because a delivery is exactly the
    /// author's next try.
    ///
    /// No lock of this set is held across anything but the map's own
    /// bookkeeping, and nothing here touches the filesystem.
    fn receive(&self, vault: &VaultName, config: Option<&EngineConfig>) {
        self.delivered(vault, config);
        #[cfg(test)]
        self.hooks.run_after_delivery();
    }
}

impl SemanticEngines {
    /// What [`EngineConfigReceiver::receive`] delivers: the section reading
    /// `config` is, and the slot it opens, closes or keeps.
    fn delivered(&self, vault: &VaultName, config: Option<&EngineConfig>) {
        let Some(section) = config else {
            self.deliver(vault, EngineSection::absent(), None);
            return;
        };
        let settings = match Settings::from_section(section.table()) {
            Ok(settings) => settings,
            Err(refused) => {
                let detail = refused.to_string();
                self.deliver(
                    vault,
                    EngineSection::malformed(detail.clone()),
                    Some(EngineSlot::new(
                        Slot::SelfDisabled { detail },
                        Settings { enabled: false },
                    )),
                );
                return;
            }
        };
        if !settings.enabled {
            self.deliver(vault, EngineSection::disabled(), None);
            return;
        }
        if let Some(slot) = self.slot(vault)
            && slot.settings == settings
            && !slot.retired()
            && matches!(
                &*tolerant(&slot.slot),
                Slot::Preparing
                    | Slot::Running {
                        engine: Some(_),
                        ..
                    }
            )
        {
            return;
        }
        self.deliver(
            vault,
            EngineSection::enabled(),
            Some(EngineSlot::new(Slot::Preparing, settings)),
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! What a case arranges to run inside the engines' own critical sections.

    use std::sync::Mutex;

    use super::{SemanticEngines, tolerant};

    /// Something a case runs once, on whichever thread reaches it.
    type Arranged = Box<dyn FnOnce() + Send>;

    /// The places a case can arrange to run something inside.
    #[derive(Default)]
    pub(crate) struct Hooks {
        pub(super) fail_next_step: std::sync::atomic::AtomicBool,
        drain: Mutex<Option<Arranged>>,
        drain_end: Mutex<Option<Arranged>>,
        embedding: Mutex<Option<Arranged>>,
        delivery: Mutex<Option<Arranged>>,
        install: Mutex<Option<Arranged>>,
        ticket: Mutex<Option<Arranged>>,
        lane_yield: Mutex<Option<Arranged>>,
        page_read: Mutex<Option<Arranged>>,
        feed_out: Mutex<Option<Arranged>>,
        search_hold: Mutex<Option<Arranged>>,
        /// While set, no vault's engine owes work, so nothing starts a unit.
        owed_work_held: std::sync::atomic::AtomicBool,
        /// While set, the lane takes a slot lock without yielding to the
        /// searches already waiting for it.
        lane_skips_its_yield: std::sync::atomic::AtomicBool,
        /// While set, every initialization's model setup refuses for it.
        model_setup_refused: Mutex<Option<String>>,
    }

    fn run(arranged: &Mutex<Option<Arranged>>) {
        let arranged = tolerant(arranged).take();
        if let Some(arranged) = arranged {
            arranged();
        }
    }

    impl Hooks {
        pub(super) fn owed_work_held(&self) -> bool {
            self.owed_work_held
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        pub(super) fn lane_skips_its_yield(&self) -> bool {
            self.lane_skips_its_yield
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        pub(super) fn model_setup_refusal(&self) -> Option<String> {
            tolerant(&self.model_setup_refused).clone()
        }

        pub(super) fn run_inside_drain(&self) {
            run(&self.drain);
        }

        pub(super) fn run_as_drain_ends(&self) {
            run(&self.drain_end);
        }

        pub(super) fn run_inside_embedding(&self) {
            run(&self.embedding);
        }

        pub(super) fn run_before_install(&self) {
            run(&self.install);
        }

        pub(super) fn run_after_delivery(&self) {
            run(&self.delivery);
        }

        pub(super) fn run_after_a_ticket(&self) {
            run(&self.ticket);
        }

        pub(super) fn run_as_the_lane_yields(&self) {
            run(&self.lane_yield);
        }

        pub(super) fn run_after_page_read(&self) {
            run(&self.page_read);
        }

        pub(super) fn run_with_the_feed_out(&self) {
            run(&self.feed_out);
        }

        pub(super) fn run_after_a_search_hold(&self) {
            run(&self.search_hold);
        }
    }

    impl SemanticEngines {
        /// Refuse every initialization's model setup for `detail` from here
        /// on, or, with `None`, set models up again.
        pub(crate) fn refuse_model_setup(&self, detail: Option<&str>) {
            *tolerant(&self.hooks.model_setup_refused) = detail.map(str::to_owned);
        }

        /// Make the next step fail after reading its snapshot, without damaging the sidecar.
        pub(crate) fn fail_next_step(&self) {
            self.hooks
                .fail_next_step
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        /// Answer that no vault's engine owes work from here on, so no unit
        /// starts and an enabled engine stays as its delivery left it: a case
        /// reads an engine that is preparing without racing the wake that
        /// starts its initialization.
        pub(crate) fn hold_owed_work(&self) {
            self.hooks
                .owed_work_held
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        /// Answer owed work again after [`Self::hold_owed_work`]: the next
        /// wake runs the units the hold kept back.
        pub(crate) fn release_owed_work(&self) {
            self.hooks
                .owed_work_held
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }

        /// Whether the lane, from here on, takes a slot lock without yielding
        /// to the searches already waiting for it.
        pub(crate) fn lane_skips_its_yields(&self, skips: bool) {
            self.hooks
                .lane_skips_its_yield
                .store(skips, std::sync::atomic::Ordering::SeqCst);
        }

        /// Run `arranged` once, inside the next drain step of any vault's
        /// engine, while that step's read phase holds its slot and before it
        /// reads the feed.
        pub(crate) fn run_inside_next_drain(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.drain) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, as the next drain step of any vault's engine
        /// that ran its engine ends: once the step has recorded its outcome on
        /// the slot, and while it still holds the slot.
        pub(crate) fn run_as_next_drain_ends(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.drain_end) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, inside the next embedding phase of any vault's
        /// drain: after the page was read, before its bodies are embedded,
        /// with no lock of this set held.
        pub(crate) fn run_inside_next_embedding(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.embedding) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, inside the next initialization of any vault's
        /// engine: once the model is set up, before the slot lock is taken to
        /// open the sidecar and judge the install, with no lock of this set
        /// held.
        pub(crate) fn run_before_next_install(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.install) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, as the next delivery to any vault returns,
        /// once what it left is recorded and no lock of this set is held.
        pub(crate) fn run_after_next_delivery(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.delivery) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, in the next search to take a ticket for a
        /// slot's lock: after the ticket is issued, before the lock is taken.
        pub(crate) fn run_after_next_ticket(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.ticket) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, inside the next drain step of any vault's
        /// engine, while its read phase holds the slot with the feed source
        /// out of the binding, before the page is read.
        pub(crate) fn run_with_the_feed_next_out(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.feed_out) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, inside the next drain step of any vault's
        /// engine, once its read phase has read its page and ended the page's
        /// snapshot, before the step records its outcome, while it still
        /// holds the slot.
        pub(crate) fn run_after_next_page_read(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.page_read) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, in the next search to hold a slot's lock, as
        /// soon as it has let the lock go.
        pub(crate) fn run_after_next_search_hold(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.search_hold) = Some(Box::new(arranged));
        }

        /// Run `arranged` once, the next time the lane waits for a search's
        /// ticket to be served before it takes the slot lock, as it begins
        /// to wait.
        pub(crate) fn run_as_the_lane_next_yields(&self, arranged: impl FnOnce() + Send + 'static) {
            *tolerant(&self.hooks.lane_yield) = Some(Box::new(arranged));
        }
    }
}

#[cfg(test)]
mod ticket_tests {
    //! The order a slot's lock is handed out in, at the slot itself.

    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::time::Duration;

    use norn_config::ConfigDirs;
    use norn_semantic::Settings;

    use super::{EngineSlot, SemanticEngines, Slot};

    /// A set no case here opens anything under.
    fn engines() -> Arc<SemanticEngines> {
        SemanticEngines::new(ConfigDirs::new("/mock/config", "/mock/data").unwrap())
    }

    fn slot() -> Arc<EngineSlot> {
        EngineSlot::new(Slot::Preparing, Settings { enabled: true })
    }

    /// **A search that unwinds before it reaches the lock leaves the lane
    /// free.** Its ticket is served on the way out, so the lane, coming to
    /// the lock, finds no ticket to wait for and takes it.
    #[test]
    fn a_search_that_unwinds_before_the_lock_leaves_the_lane_free() {
        let (engines, slot) = (engines(), slot());
        engines.run_after_next_ticket(|| panic!("the search unwound before the lock"));
        let unwound = catch_unwind(AssertUnwindSafe(|| drop(slot.search_lock(&engines))));
        assert!(unwound.is_err(), "the search did not unwind");

        let (took, taken) = std::sync::mpsc::channel();
        let (lane_engines, lane_slot) = (Arc::clone(&engines), Arc::clone(&slot));
        std::thread::spawn(move || {
            drop(lane_slot.lane_lock(&lane_engines));
            took.send(()).unwrap();
        });
        taken
            .recv_timeout(Duration::from_secs(10))
            .expect("the lane waits for a ticket the unwound search left unserved");
    }

    /// **A lane hold taken ahead of a waiting search is counted.** A search
    /// holds its ticket and has not reached the lock; a lane arranged to skip
    /// its yield takes the lock ahead of it, and the count records that hold.
    /// Once the ticket is served, a lane that yields takes no hold ahead.
    #[test]
    fn a_lane_hold_taken_ahead_of_a_waiting_search_is_counted() {
        let (engines, slot) = (engines(), slot());
        let waiting = slot.tickets.issue();
        engines.lane_skips_its_yields(true);
        drop(slot.lane_lock(&engines));
        assert_eq!(engines.reading().lane_holds_ahead_of_a_waiting_search, 1);

        drop(waiting);
        engines.lane_skips_its_yields(false);
        drop(slot.lane_lock(&engines));
        assert_eq!(engines.reading().lane_holds_ahead_of_a_waiting_search, 1);
    }
}

#[cfg(test)]
mod composition_tests {
    use norn_wire::{EngineSection, ErrorDetail, ReasonCode, Rung};

    use super::{SemanticRefusal, compose_vector_refusal};

    /// Every section reading the host can hold. The match carries no wildcard,
    /// so a reading minted without a row here does not compile.
    fn every_section() -> Vec<EngineSection> {
        let sections = [
            EngineSection::undelivered(),
            EngineSection::absent(),
            EngineSection::disabled(),
            EngineSection::malformed("the `engine` table holds a string"),
            EngineSection::enabled(),
        ];
        for section in &sections {
            match section {
                EngineSection::Undelivered {}
                | EngineSection::Absent {}
                | EngineSection::Disabled {}
                | EngineSection::Malformed { .. }
                | EngineSection::Enabled {} => {}
            }
        }
        sections.to_vec()
    }

    /// Every refusal a nearest answer can be: no engine beside each section
    /// reading and beside no delivery, and the two refusals of an engine that
    /// stands. The match carries no wildcard, so a refusal minted without a
    /// row here does not compile.
    fn every_refusal() -> Vec<SemanticRefusal> {
        let mut refusals: Vec<SemanticRefusal> = every_section()
            .into_iter()
            .map(|section| SemanticRefusal::NoEngine {
                section: Some(section),
            })
            .collect();
        refusals.extend([
            SemanticRefusal::NoEngine { section: None },
            SemanticRefusal::Preparing,
            SemanticRefusal::SelfDisabled {
                detail: "the engine stood down".to_string(),
            },
            SemanticRefusal::Failed {
                detail: "the answer failed".to_string(),
            },
        ]);
        for refusal in &refusals {
            match refusal {
                SemanticRefusal::NoEngine { .. }
                | SemanticRefusal::Preparing
                | SemanticRefusal::SelfDisabled { .. }
                | SemanticRefusal::Failed { .. } => {}
            }
        }
        refusals
    }

    /// What one refusal composes to. The pairing is written out here rather
    /// than derived, so a composition that changes fails this table instead
    /// of agreeing with itself.
    fn expected(refusal: &SemanticRefusal) -> ErrorDetail {
        match refusal {
            SemanticRefusal::Failed { detail } => {
                ErrorDetail::engine_failed(Rung::Vector, detail.clone())
            }
            SemanticRefusal::SelfDisabled { detail } => {
                ErrorDetail::engine_unavailable(Rung::Vector, detail.clone())
            }
            SemanticRefusal::Preparing => {
                ErrorDetail::engine_unavailable(Rung::Vector, "the engine is preparing")
            }
            SemanticRefusal::NoEngine {
                section: Some(EngineSection::Absent {} | EngineSection::Disabled {}),
            } => ErrorDetail::engine_not_enabled(
                Rung::Vector,
                "enable the engine section in .norn/config.toml and run vault reload",
            ),
            SemanticRefusal::NoEngine {
                section: Some(EngineSection::Malformed { detail, .. }),
            } => ErrorDetail::engine_unavailable(Rung::Vector, detail.clone()),
            SemanticRefusal::NoEngine {
                section: Some(EngineSection::Enabled {}),
            } => ErrorDetail::engine_unavailable(Rung::Vector, "the engine slot is empty"),
            SemanticRefusal::NoEngine {
                section: None | Some(EngineSection::Undelivered {}),
            } => ErrorDetail::engine_unavailable(Rung::Vector, "no engine section was delivered"),
        }
    }

    /// Every refusal composes to its expected envelope and message, and only a
    /// vault that asked for no engine receives `engine/not-enabled`.
    #[test]
    fn every_refusal_composes_to_expected_envelope_and_not_enabled_gate() {
        for refusal in every_refusal() {
            let envelope = compose_vector_refusal(refusal.clone());
            let detail = expected(&refusal);
            assert_eq!(
                envelope.detail(),
                &detail,
                "{refusal:?} composes to another detail"
            );
            assert_eq!(envelope.code(), &detail.code());
            assert!(
                !envelope.message().is_empty(),
                "{refusal:?} refuses without saying so in words"
            );
            let not_enabled = envelope.code() == &ReasonCode::EngineNotEnabled;
            let asked_for_none = matches!(
                refusal,
                SemanticRefusal::NoEngine {
                    section: Some(EngineSection::Absent {} | EngineSection::Disabled {})
                }
            );
            assert_eq!(
                not_enabled, asked_for_none,
                "{refusal:?} is filed under the wrong code"
            );
        }
    }
}

#[cfg(test)]
mod freshness_tests {
    use norn_semantic::{
        ReadThroughGeneration, ReadThroughs, SidecarRevision, Watermark, Watermarks,
    };
    use norn_store::StoreReading;
    use norn_wire::{EngineStatus, Freshness};

    use super::{SemanticStatus, engine_status, freshness};

    fn at(store_epoch: &str, generation: i64) -> Option<Watermark> {
        Some(Watermark {
            store_epoch: store_epoch.to_string(),
            generation,
        })
    }

    fn marks(documents: Option<Watermark>, tombstones: Option<Watermark>) -> Watermarks {
        Watermarks {
            documents,
            tombstones,
        }
    }

    /// Freshness reflects the stalest feed, clamps watermarks ahead of the
    /// store reading to zero lag, and reports rescanning when either feed is
    /// missing or from another store epoch.
    #[test]
    fn freshness_takes_the_worse_feed_clamps_ahead_watermarks_and_rescans_mismatched_or_missing_feeds()
     {
        let store = StoreReading::of("store", 10);
        for (label, watermarks, expected) in [
            (
                "document feed stalest",
                marks(at("store", 7), at("store", 9)),
                Freshness::trailing(3),
            ),
            (
                "tombstone feed stalest",
                marks(at("store", 9), at("store", 6)),
                Freshness::trailing(4),
            ),
            (
                "caught up",
                marks(at("store", 10), at("store", 10)),
                Freshness::trailing(0),
            ),
            (
                "ahead watermarks clamp to zero",
                marks(at("store", 12), at("store", 11)),
                Freshness::trailing(0),
            ),
            (
                "document feed old epoch",
                marks(at("old", 10), at("store", 10)),
                Freshness::rescanning(),
            ),
            (
                "tombstone feed old epoch",
                marks(at("store", 10), at("old", 10)),
                Freshness::rescanning(),
            ),
            (
                "document feed missing",
                marks(None, at("store", 10)),
                Freshness::rescanning(),
            ),
            (
                "tombstone feed missing",
                marks(at("store", 10), None),
                Freshness::rescanning(),
            ),
            (
                "both feeds missing",
                Watermarks::default(),
                Freshness::rescanning(),
            ),
        ] {
            assert_eq!(
                freshness(&watermarks, &ReadThroughs::default(), &store),
                expected,
                "{label}: {watermarks:?}"
            );
        }
    }

    /// Both readers' read-through generations at `generation` in `store_epoch`.
    fn read_through_at(store_epoch: &str, generation: i64) -> ReadThroughs {
        let at = || {
            Some(ReadThroughGeneration {
                store_epoch: store_epoch.to_string(),
                generation,
            })
        };
        ReadThroughs {
            engine: at(),
            census: at(),
        }
    }

    /// **An engine that has not read through the death floor is rescanning,
    /// and one that has reads its lag from the watermarks**. The
    /// judgment is the engine's own read-through generation in the reading's
    /// epoch against the reading's floor: a death watermark below the floor
    /// alone is not rescanning, and a read-through generation in another
    /// epoch, or none, is below any floor.
    #[test]
    fn an_engine_below_the_death_floor_reads_rescanning_and_one_at_or_above_does_not() {
        let floored = StoreReading::of("store", 10).with_death_floor(Some(6));
        let watermarks = marks(at("store", 9), at("store", 4));
        assert_eq!(
            freshness(&watermarks, &read_through_at("store", 5), &floored),
            Freshness::rescanning(),
            "below the floor"
        );
        assert_eq!(
            freshness(&watermarks, &ReadThroughs::default(), &floored),
            Freshness::rescanning(),
            "a reader that recorded nothing is below any floor"
        );
        assert_eq!(
            freshness(&watermarks, &read_through_at("old", 9), &floored),
            Freshness::rescanning(),
            "a read-through generation of another epoch reads nothing of this one"
        );
        for read in [6, 8] {
            assert_eq!(
                freshness(&watermarks, &read_through_at("store", read), &floored),
                Freshness::trailing(6),
                "at or above the floor, the watermarks judge, the death watermark below \
                 the floor included"
            );
        }
        assert_eq!(
            freshness(
                &watermarks,
                &ReadThroughs::default(),
                &StoreReading::of("store", 10)
            ),
            Freshness::trailing(6),
            "a store with no floor is read through by every reader"
        );
        let mut status = on(watermarks.clone());
        if let SemanticStatus::On { read_through, .. } = &mut status {
            *read_through = read_through_at("store", 5);
        }
        assert_eq!(
            engine_status(status, Some(&floored)),
            EngineStatus::on(
                Some("the last drain refused".to_string()),
                Some(Freshness::rescanning()),
                Some(norn_wire::EmbeddingCoverage::new(2, 3)),
            ),
            "the status judges the reading the entry recorded, floor and all"
        );
    }

    /// A standing engine reported with its watermarks.
    fn on(watermarks: Watermarks) -> SemanticStatus {
        SemanticStatus::On {
            last_drain_error: Some("the last drain refused".to_string()),
            sidecar: SidecarRevision {
                epoch: "sidecar".to_string(),
                revision: 3,
            },
            watermarks,
            read_through: ReadThroughs::default(),
            coverage: Some(norn_semantic::Coverage {
                embedded: 2,
                total: 3,
            }),
        }
    }

    /// The standing engine report carrying `freshness`, and the coverage
    /// [`on`] counted.
    fn reported(freshness: Option<Freshness>) -> EngineStatus {
        EngineStatus::on(
            Some("the last drain refused".to_string()),
            freshness,
            Some(norn_wire::EmbeddingCoverage::new(2, 3)),
        )
    }

    /// **Engine status reports standing freshness matching `freshness()`,
    /// omits freshness when no watermark or store reading is present, and
    /// maps non-standing states directly.**
    #[test]
    fn engine_status_reports_standing_freshness_missing_readings_and_non_standing_states() {
        let store = StoreReading::of("store", 10);
        for (watermarks, freshness) in [
            (
                marks(at("store", 7), at("store", 9)),
                Freshness::trailing(3),
            ),
            (
                marks(at("old", 10), at("store", 10)),
                Freshness::rescanning(),
            ),
            (marks(at("store", 10), None), Freshness::rescanning()),
            (marks(None, at("store", 10)), Freshness::rescanning()),
        ] {
            assert_eq!(
                engine_status(on(watermarks.clone()), Some(&store)),
                reported(Some(freshness)),
                "{watermarks:?}"
            );
            assert_eq!(
                freshness,
                super::freshness(&watermarks, &ReadThroughs::default(), &store),
                "a status reports what a search reports"
            );
        }

        assert_eq!(
            engine_status(on(Watermarks::default()), Some(&store)),
            reported(None)
        );
        assert_eq!(
            engine_status(on(marks(at("store", 10), at("store", 10))), None),
            reported(None)
        );

        assert_eq!(
            engine_status(SemanticStatus::Off, Some(&store)),
            EngineStatus::off()
        );
        assert_eq!(
            engine_status(SemanticStatus::Preparing, Some(&store)),
            EngineStatus::preparing()
        );
        assert_eq!(
            engine_status(
                SemanticStatus::SelfDisabled {
                    detail: "the sidecar did not open".to_string()
                },
                Some(&store)
            ),
            EngineStatus::self_disabled("the sidecar did not open")
        );
    }
}
